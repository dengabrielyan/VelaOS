//! Optional guest driver binding `rustos-browser` to `rustos-web-client`.
//!
//! Enabled with the `web-client` feature. The kernel supplies:
//! * `T: Transport` — the net-stack/TCP/TLS byte transport adapter;
//! * `D: Downloads` — the exchange-backed persistent Downloads adapter;
//! * monotonic `now_ms` and wall-clock Unix time callbacks.
//!
//! The driver is non-blocking: each `poll` advances active exchanges by one
//! bounded `HttpExchange::poll` call. Body chunks are delivered to the
//! browser progressively; downloads are streamed directly through
//! `DownloadSink` into exchange and removed on error/cancel by `abort`.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ptr;

use rustos_web_client::{
    AbortReason, BodySink, CancelToken, DownloadInfo, DownloadSink, Downloads, HttpError,
    HttpExchange, Limits, PollOutcome, RequestOptions, ResponseMeta, SinkError, Transport,
    WebClient,
};

use crate::{
    BrowserDriver, BrowserErrorKind, DriverError, DriverSink, FetchCommand, FetchKind,
};

struct HeaderData {
    status: u16,
    final_url: String,
    content_type: String,
    content_length: Option<u64>,
}

#[derive(Default)]
struct SinkState {
    header: Option<HeaderData>,
    chunks: Vec<Vec<u8>>,
    finished: bool,
    aborted: bool,
}

struct ForwardSink {
    state: Rc<RefCell<SinkState>>,
}

impl BodySink for ForwardSink {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError> {
        self.state.borrow_mut().header = Some(HeaderData {
            status: meta.status,
            final_url: meta.url.to_string(),
            content_type: meta.content_type.clone().unwrap_or_default(),
            content_length: meta.content_length,
        });
        Ok(())
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        self.state.borrow_mut().chunks.push(chunk.to_vec());
        Ok(())
    }

    fn finish(&mut self, _total: u64) -> Result<(), SinkError> {
        self.state.borrow_mut().finished = true;
        Ok(())
    }

    fn abort(&mut self, _reason: AbortReason) {
        self.state.borrow_mut().aborted = true;
    }
}

struct ActiveNavigation<T: Transport> {
    id: u32,
    token: CancelToken,
    state: Rc<RefCell<SinkState>>,
    sink_box: *mut ForwardSink,
    exchange: Option<HttpExchange<'static, T>>,
    headers_sent: bool,
    finished_sent: bool,
}

impl<T: Transport> Drop for ActiveNavigation<T> {
    fn drop(&mut self) {
        // Drop the exchange first so its BodySink abort (if any) happens while
        // the leaked sink box is still alive.
        let _ = self.exchange.take();
        if !self.sink_box.is_null() {
            // SAFETY: the box was created with Box::into_raw in start_nav and
            // is reclaimed exactly once here (or in take/drop of the active).
            unsafe {
                drop(Box::from_raw(self.sink_box));
            }
            self.sink_box = ptr::null_mut();
        }
    }
}

#[derive(Default)]
struct DownloadMeta {
    status: Option<u16>,
    final_url: String,
    content_type: String,
    content_length: Option<u64>,
    rejected_status: Option<u16>,
}

struct CheckedDownloadSink<D: Downloads + 'static> {
    meta: Rc<RefCell<DownloadMeta>>,
    inner: DownloadSink<'static, D>,
}

impl<D: Downloads + 'static> BodySink for CheckedDownloadSink<D> {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError> {
        {
            let mut state = self.meta.borrow_mut();
            state.status = Some(meta.status);
            state.final_url = meta.url.to_string();
            state.content_type = meta.content_type.clone().unwrap_or_default();
            state.content_length = meta.content_length;
            if !(200..300).contains(&meta.status) {
                state.rejected_status = Some(meta.status);
                return Err(SinkError::Rejected(format!("HTTP status {}", meta.status)));
            }
        }
        self.inner.begin(meta)
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        self.inner.write(chunk)
    }

    fn finish(&mut self, total: u64) -> Result<(), SinkError> {
        self.inner.finish(total)
    }

    fn abort(&mut self, reason: AbortReason) {
        self.inner.abort(reason);
    }
}

struct ActiveDownload<T: Transport, D: Downloads + 'static> {
    id: u32,
    token: CancelToken,
    meta: Rc<RefCell<DownloadMeta>>,
    sink_box: *mut CheckedDownloadSink<D>,
    exchange: Option<HttpExchange<'static, T>>,
    headers_sent: bool,
    last_received: u64,
}

impl<T: Transport, D: Downloads + 'static> ActiveDownload<T, D> {
    fn finish_and_take_info(&mut self) -> (Option<DownloadInfo>, Option<u16>) {
        let _ = self.exchange.take();
        let rejected = self.meta.borrow().rejected_status;
        let info = if !self.sink_box.is_null() {
            // SAFETY: reclaim the sink box once after the exchange released
            // its mutable borrow; the pointer is nulled immediately.
            let mut boxed = unsafe { Box::from_raw(self.sink_box) };
            self.sink_box = ptr::null_mut();
            boxed.inner.take_info()
        } else {
            None
        };
        (info, rejected)
    }
}

impl<T: Transport, D: Downloads + 'static> Drop for ActiveDownload<T, D> {
    fn drop(&mut self) {
        let _ = self.exchange.take();
        if !self.sink_box.is_null() {
            // SAFETY: box was created with Box::into_raw in start_download and
            // is reclaimed once here after the exchange has been dropped.
            unsafe {
                drop(Box::from_raw(self.sink_box));
            }
            self.sink_box = ptr::null_mut();
        }
    }
}

/// Non-blocking guest driver over `rustos-web-client` and an exchange-backed
/// Downloads implementation.
pub struct WebClientDriver<T: Transport, D: Downloads + 'static> {
    client: WebClient,
    transport: T,
    downloads: *mut D,
    now_ms: fn() -> u64,
    wall_time_unix: fn() -> Option<u64>,
    nav: Option<ActiveNavigation<T>>,
    download: Option<ActiveDownload<T, D>>,
    download_queue: VecDeque<FetchCommand>,
}

impl<T: Transport, D: Downloads + 'static> WebClientDriver<T, D> {
    pub fn new(
        transport: T,
        downloads: &'static mut D,
        now_ms: fn() -> u64,
        wall_time_unix: fn() -> Option<u64>,
    ) -> Result<Self, HttpError> {
        Self::with_client(
            WebClient::new(Limits::default())?,
            transport,
            downloads,
            now_ms,
            wall_time_unix,
        )
    }

    pub fn with_client(
        client: WebClient,
        transport: T,
        downloads: &'static mut D,
        now_ms: fn() -> u64,
        wall_time_unix: fn() -> Option<u64>,
    ) -> Result<Self, HttpError> {
        Ok(Self {
            client,
            transport,
            downloads: downloads as *mut D,
            now_ms,
            wall_time_unix,
            nav: None,
            download: None,
            download_queue: VecDeque::new(),
        })
    }

    fn start_nav(&mut self, req: &FetchCommand) -> Result<(), BrowserErrorKind> {
        self.nav = None;
        let state = Rc::new(RefCell::new(SinkState::default()));
        let sink_box = Box::into_raw(Box::new(ForwardSink {
            state: state.clone(),
        }));
        // SAFETY: the leaked box lives until ActiveNavigation is dropped.
        let sink_ref: &'static mut ForwardSink = unsafe { &mut *sink_box };
        let token = CancelToken::new();
        let options = RequestOptions {
            cancel: Some(token.clone()),
            accept: Some("text/html,text/plain;q=0.9,*/*;q=0.8".to_string()),
            ..RequestOptions::default()
        };
        let wall = (self.wall_time_unix)();
        let exchange = match self
            .client
            .start_get::<T>(req.url.as_str(), options, wall, sink_ref)
        {
            Ok(exchange) => exchange,
            Err(error) => {
                // SAFETY: start_get failed before storing the sink reference.
                unsafe {
                    drop(Box::from_raw(sink_box));
                }
                return Err(map_http_error(&error));
            }
        };
        self.nav = Some(ActiveNavigation {
            id: req.id,
            token,
            state,
            sink_box,
            exchange: Some(exchange),
            headers_sent: false,
            finished_sent: false,
        });
        Ok(())
    }

    fn start_download(&mut self, req: &FetchCommand) -> Result<(), BrowserErrorKind> {
        let meta = Rc::new(RefCell::new(DownloadMeta::default()));
        let meta_clone = meta.clone();
        // SAFETY: the Downloads adapter lives for the lifetime of the kernel
        // and only one active DownloadSink borrows it at a time.
        let downloads_ref: &'static mut D = unsafe { &mut *self.downloads };
        let inner = DownloadSink::new(downloads_ref, Some(req.suggested_name.as_str()));
        let checked = CheckedDownloadSink {
            meta: meta_clone,
            inner,
        };
        let sink_box = Box::into_raw(Box::new(checked));
        // SAFETY: the leaked box lives until ActiveDownload::finish/drop.
        let sink_ref: &'static mut CheckedDownloadSink<D> = unsafe { &mut *sink_box };
        let token = CancelToken::new();
        let options = RequestOptions {
            cancel: Some(token.clone()),
            preferred_filename: Some(req.suggested_name.as_str().to_string()),
            ..RequestOptions::default()
        };
        let wall = (self.wall_time_unix)();
        let exchange = match self
            .client
            .start_get::<T>(req.url.as_str(), options, wall, sink_ref)
        {
            Ok(exchange) => exchange,
            Err(error) => {
                // SAFETY: start_get failed before storing the sink reference.
                unsafe {
                    drop(Box::from_raw(sink_box));
                }
                return Err(map_http_error(&error));
            }
        };
        self.download = Some(ActiveDownload {
            id: req.id,
            token,
            meta,
            sink_box,
            exchange: Some(exchange),
            headers_sent: false,
            last_received: 0,
        });
        Ok(())
    }

    fn poll_navigation(&mut self, sink: &mut dyn DriverSink) -> bool {
        let mut changed = false;
        let now = (self.now_ms)();
        let mut outcome: Result<PollOutcome, HttpError> = Ok(PollOutcome::Pending);
        if let Some(active) = self.nav.as_mut() {
            if let Some(exchange) = active.exchange.as_mut() {
                outcome = exchange.poll(&mut self.transport, now);
            }
            let (header, chunks, finished) = {
                let mut state = active.state.borrow_mut();
                (
                    state.header.take(),
                    core::mem::take(&mut state.chunks),
                    state.finished,
                )
            };
            if let Some(header) = header {
                sink.on_headers(
                    active.id,
                    header.status,
                    &header.final_url,
                    &header.content_type,
                    header.content_length,
                );
                active.headers_sent = true;
                changed = true;
            }
            for chunk in &chunks {
                sink.on_chunk(active.id, chunk);
                changed = true;
            }
            let done = matches!(outcome, Ok(PollOutcome::Done));
            if (finished || done) && !active.finished_sent {
                sink.on_finished(active.id);
                active.finished_sent = true;
                changed = true;
            }
            match &outcome {
                Err(error) => {
                    let kind = map_http_error(error);
                    sink.on_failed(active.id, kind, &error.to_string());
                    changed = true;
                }
                Ok(PollOutcome::Done) => {}
                Ok(PollOutcome::Pending) => return changed,
            }
        }
        if !matches!(outcome, Ok(PollOutcome::Pending)) {
            self.nav = None;
        }
        changed
    }

    fn poll_download(&mut self, sink: &mut dyn DriverSink) -> bool {
        let mut changed = false;
        let now = (self.now_ms)();
        let mut header_event = None;
        let mut progress_event = None;
        let mut failure: Option<HttpError> = None;
        let mut done = false;
        if let Some(active) = self.download.as_mut() {
            let meta_ref = active.meta.clone();
            if let Some(exchange) = active.exchange.as_mut() {
                match exchange.poll(&mut self.transport, now) {
                    Ok(PollOutcome::Done) => done = true,
                    Ok(PollOutcome::Pending) => {}
                    Err(error) => failure = Some(error),
                }
                let progress = exchange.progress();
                let meta = meta_ref.borrow();
                let status = meta.status.or(progress.status);
                if !active.headers_sent {
                    if let Some(status) = status {
                        let url = if !meta.final_url.is_empty() {
                            meta.final_url.clone()
                        } else {
                            progress.url.to_string()
                        };
                        header_event = Some((
                            active.id,
                            status,
                            url,
                            meta.content_type.clone(),
                            meta.content_length.or(progress.content_length),
                        ));
                    }
                }
                let received = progress.bytes_received;
                let total = meta.content_length.or(progress.content_length);
                drop(meta);
                if active.headers_sent && received != active.last_received {
                    active.last_received = received;
                    progress_event = Some((active.id, received, total));
                }
            }
            if let Some((id, status, url, ctype, clen)) = header_event.take() {
                sink.on_headers(id, status, &url, &ctype, clen);
                active.headers_sent = true;
                changed = true;
            }
            if let Some((id, received, total)) = progress_event {
                sink.on_download_progress(id, received, total);
                changed = true;
            }
        }
        if let Some(error) = failure {
            if let Some(active) = self.download.as_ref() {
                let id = active.id;
                let rejected = active.meta.borrow().rejected_status;
                if let Some(status) = rejected {
                    // Headers already marked the download Failed(HttpStatus).
                    sink.on_failed(
                        id,
                        BrowserErrorKind::HttpStatus(status),
                        &format!("HTTP status {}", status),
                    );
                } else {
                    sink.on_failed(id, map_http_error(&error), &error.to_string());
                }
            }
            self.download = None;
            changed = true;
            return changed;
        }
        if done {
            let mut active = self.download.take().unwrap();
            let id = active.id;
            let (info, rejected) = active.finish_and_take_info();
            drop(active);
            if let Some(info) = info {
                let path = info
                    .path
                    .clone()
                    .unwrap_or_else(|| format!("Downloads/{}", info.name));
                sink.on_download_finished(id, &info.name, &path, info.bytes);
                changed = true;
            } else if let Some(status) = rejected {
                sink.on_failed(
                    id,
                    BrowserErrorKind::HttpStatus(status),
                    &format!("HTTP status {}", status),
                );
                changed = true;
            } else {
                sink.on_failed(id, BrowserErrorKind::Storage, "download produced no file");
                changed = true;
            }
        }
        changed
    }
}

impl<T: Transport, D: Downloads + 'static> BrowserDriver for WebClientDriver<T, D> {
    fn begin(&mut self, request: &FetchCommand) -> Result<(), DriverError> {
        match request.kind {
            FetchKind::Navigate => self.start_nav(request),
            FetchKind::Download => {
                if self.download.is_some() {
                    self.download_queue.push_back(*request);
                    Ok(())
                } else {
                    self.start_download(request)
                }
            }
        }
    }

    fn cancel(&mut self, id: u32) {
        if self.nav.as_ref().is_some_and(|active| active.id == id) {
            if let Some(active) = self.nav.as_ref() {
                active.token.cancel();
            }
            self.nav = None;
        }
        if self.download.as_ref().is_some_and(|active| active.id == id) {
            if let Some(active) = self.download.as_ref() {
                active.token.cancel();
            }
            // Dropping the exchange aborts CheckedDownloadSink, which aborts
            // the staged exchange file; nothing is committed.
            self.download = None;
        }
        if let Some(pos) = self.download_queue.iter().position(|req| req.id == id) {
            self.download_queue.remove(pos);
        }
    }

    fn poll(&mut self, sink: &mut dyn DriverSink) -> bool {
        let mut changed = false;
        if self.nav.is_some() {
            changed |= self.poll_navigation(sink);
        }
        if self.download.is_some() {
            changed |= self.poll_download(sink);
        }
        // Start the next queued download and report any synchronous start
        // failure through the sink (keeps every browser entry terminal).
        if self.download.is_none() {
            while let Some(pending) = self.download_queue.pop_front() {
                match self.start_download(&pending) {
                    Ok(()) => break,
                    Err(kind) => {
                        sink.on_failed(pending.id, kind, "download request rejected");
                        changed = true;
                    }
                }
            }
        }
        changed
    }
}

fn map_http_error(error: &HttpError) -> BrowserErrorKind {
    match error {
        HttpError::InvalidUrl(_) | HttpError::UnsupportedUrl(_) => BrowserErrorKind::InvalidUrl,
        HttpError::ClockUnavailable | HttpError::EntropyUnavailable => BrowserErrorKind::Tls,
        HttpError::Certificate(_) | HttpError::Tls(_) => BrowserErrorKind::Tls,
        HttpError::ConnectTimeout | HttpError::Timeout => BrowserErrorKind::Timeout,
        HttpError::Cancelled => BrowserErrorKind::Cancelled,
        HttpError::BodyTooLarge { .. } | HttpError::HeaderTooLarge => BrowserErrorKind::TooLarge,
        HttpError::Sink(SinkError::Storage(_)) => BrowserErrorKind::Storage,
        HttpError::Sink(_) => BrowserErrorKind::Storage,
        HttpError::Transport(rustos_web_client::TransportError::Dns(_)) => BrowserErrorKind::Dns,
        HttpError::Transport(_) => BrowserErrorKind::Connect,
        HttpError::TooManyRedirects { .. } | HttpError::InsecureRedirect(_) => {
            BrowserErrorKind::Network
        }
        _ => BrowserErrorKind::Other,
    }
}
