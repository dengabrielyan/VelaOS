use alloc::format;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, Ordering};

use rustls::crypto::CryptoProvider;
use rustls::RootCertStore;

use crate::error::{AbortReason, HttpError, TransportError};
use crate::http::ResponseParser;
use crate::limits::Limits;
use crate::sink::{BodySink, ResponseMeta};
use crate::tls::{build_client_config, TlsSession};
use crate::transport::{ConnectState, Connection, ReadStatus, Transport, WriteStatus};
use crate::url::{Scheme, Url, UrlError};

/// Thread-safe cancellation flag checked by an exchange on every poll.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

/// Per-request options.
#[derive(Clone, Debug, Default)]
pub struct RequestOptions {
    pub cancel: Option<CancelToken>,
    pub accept: Option<String>,
    pub user_agent: Option<String>,
    /// Preferred filename passed to a [`crate::DownloadSink`].
    pub preferred_filename: Option<String>,
}

/// Observable exchange phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    TlsHandshake,
    SendingRequest,
    ReceivingHeaders,
    ReceivingBody,
    Redirecting,
    Done,
    Failed,
    Cancelled,
}

/// Snapshot of an in-flight exchange for browser UI status/progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress<'a> {
    pub phase: Phase,
    pub url: &'a str,
    pub status: Option<u16>,
    pub bytes_received: u64,
    pub content_length: Option<u64>,
    pub redirects: u8,
}

/// Result of one non-blocking poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollOutcome {
    Pending,
    Done,
}

/// Reusable HTTP/HTTPS client configuration.
#[derive(Clone)]
pub struct WebClient {
    limits: Limits,
    roots: Arc<RootCertStore>,
    provider: Arc<CryptoProvider>,
    user_agent: String,
}

impl WebClient {
    /// Build a client with the Mozilla WebPKI root set and default limits.
    pub fn new(limits: Limits) -> Result<Self, HttpError> {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Self::with_roots(limits, roots)
    }

    /// Build a client with an explicit trust store (principally for tests or
    /// an OS-managed root store). Certificate verification is still always
    /// performed against this store.
    pub fn with_roots(limits: Limits, roots: RootCertStore) -> Result<Self, HttpError> {
        let limits = limits.clamped();
        let provider = Arc::new(rustls_rustcrypto::provider());
        Ok(Self {
            limits,
            roots: Arc::new(roots),
            provider,
            user_agent: String::from("RustOS-Browser/1.0"),
        })
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn set_user_agent(&mut self, user_agent: &str) -> Result<(), HttpError> {
        self.user_agent = validate_request_value(user_agent, "user-agent")?;
        Ok(())
    }

    /// Start one GET exchange. The host must call [`HttpExchange::poll`]
    /// from its cooperative main loop until `Pending` turns into `Done` or
    /// an error, while pumping `NetStack::poll` between calls.
    pub fn start_get<'a, T: Transport>(
        &self,
        url: &str,
        options: RequestOptions,
        wall_time_unix: Option<u64>,
        sink: &'a mut dyn BodySink,
    ) -> Result<HttpExchange<'a, T>, HttpError> {
        let parsed = Url::parse(url, self.limits.max_url_bytes).map_err(map_url_error)?;
        if parsed.scheme().is_secure() && wall_time_unix.is_none() {
            return Err(HttpError::ClockUnavailable);
        }
        let user_agent = validate_request_value(
            options
                .user_agent
                .as_deref()
                .unwrap_or(self.user_agent.as_str()),
            "user-agent",
        )?;
        let accept = validate_request_value(options.accept.as_deref().unwrap_or("*/*"), "accept")?;
        let mut exchange = HttpExchange {
            client: self.clone(),
            state: ExchangeState::NeedConnect,
            phase: Phase::Connecting,
            parser: ResponseParser::new(&self.limits),
            current: parsed,
            current_text: String::new(),
            redirects: 0,
            cancel: options.cancel,
            user_agent,
            accept,
            wall_time_unix,
            connection: None,
            tls: None,
            request_bytes: Vec::new(),
            request_pos: 0,
            request_queued: false,
            connected: false,
            sink,
            sink_begun: false,
            sink_finished: false,
            sink_aborted: false,
            status: None,
            content_length: None,
            bytes_received: 0,
            meta: None,
            error: None,
            start_ms: None,
            connect_started_ms: 0,
            last_activity_ms: 0,
            _transport: PhantomData,
        };
        exchange.request_bytes = exchange.build_request()?;
        exchange.current_text = exchange.current.to_string();
        Ok(exchange)
    }

    /// Start a GET exchange that owns its [`BodySink`] on the heap.
    ///
    /// This removes the borrow of a caller stack slot, which is useful for a
    /// `BrowserDriver` or any host state machine that stores transfers across
    /// frames. The heap allocation is stable; the exchange is dropped before
    /// the sink owner.
    pub fn start_get_owned<T: Transport>(
        &self,
        url: &str,
        options: RequestOptions,
        wall_time_unix: Option<u64>,
        sink: Box<dyn BodySink>,
    ) -> Result<OwnedHttpExchange<T>, HttpError> {
        let mut sink = sink;
        let ptr: *mut dyn BodySink = &mut *sink;
        // SAFETY: `sink` is a heap allocation owned by `OwnedHttpExchange`;
        // moving the owner does not move the heap value. Field declaration
        // order drops `exchange` (and any abort cleanup) before `_sink`.
        let sink_ref: &'static mut dyn BodySink = unsafe { &mut *ptr };
        let exchange = self.start_get::<T>(url, options, wall_time_unix, sink_ref)?;
        Ok(OwnedHttpExchange {
            exchange,
            _sink: sink,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExchangeState {
    NeedConnect,
    Connecting,
    Active,
    Done,
    Failed,
}

/// Non-blocking HTTP/HTTPS GET exchange.
pub struct HttpExchange<'a, T: Transport> {
    client: WebClient,
    state: ExchangeState,
    phase: Phase,
    parser: ResponseParser,
    current: Url,
    current_text: String,
    redirects: u8,
    cancel: Option<CancelToken>,
    user_agent: String,
    accept: String,
    wall_time_unix: Option<u64>,
    connection: Option<T::Connection>,
    tls: Option<TlsSession>,
    request_bytes: Vec<u8>,
    request_pos: usize,
    request_queued: bool,
    connected: bool,
    sink: &'a mut dyn BodySink,
    sink_begun: bool,
    sink_finished: bool,
    sink_aborted: bool,
    status: Option<u16>,
    content_length: Option<u64>,
    bytes_received: u64,
    meta: Option<ResponseMeta>,
    error: Option<HttpError>,
    start_ms: Option<u64>,
    connect_started_ms: u64,
    last_activity_ms: u64,
    _transport: PhantomData<fn() -> T>,
}

impl<'a, T: Transport> HttpExchange<'a, T> {
    /// Advance the exchange by a bounded amount of work.
    ///
    /// `now_ms` must be a monotonic millisecond clock. The method never
    /// blocks and never calls `NetStack::poll`; pump the network stack before
    /// calling it each tick.
    pub fn poll(&mut self, transport: &mut T, now_ms: u64) -> Result<PollOutcome, HttpError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        if self.state == ExchangeState::Done {
            return Ok(PollOutcome::Done);
        }
        if self.start_ms.is_none() {
            self.start_ms = Some(now_ms);
            self.connect_started_ms = now_ms;
            self.last_activity_ms = now_ms;
        }

        let max_ops = self.client.limits.max_operations_per_poll;
        for _ in 0..max_ops {
            if self.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                return self.fail(HttpError::Cancelled);
            }
            if let Some(error) = self.timeout_error(now_ms) {
                return self.fail(error);
            }

            match self.state {
                ExchangeState::NeedConnect => {
                    let connection = match transport.open(
                        self.current.host(),
                        self.current.effective_port(),
                        now_ms,
                    ) {
                        Ok(connection) => connection,
                        Err(error) => return self.fail(HttpError::from(error)),
                    };
                    self.connection = Some(connection);
                    self.state = ExchangeState::Connecting;
                    self.phase = Phase::Connecting;
                    self.connect_started_ms = now_ms;
                    self.last_activity_ms = now_ms;
                }
                ExchangeState::Connecting => {
                    let result = match self.connection.as_mut() {
                        Some(connection) => connection.poll_connect(now_ms),
                        None => Err(TransportError::Io("connection missing".into())),
                    };
                    match result {
                        Ok(ConnectState::Pending) => return Ok(PollOutcome::Pending),
                        Err(error) => return self.fail(HttpError::from(error)),
                        Ok(ConnectState::Connected) => {
                            self.connected = true;
                            self.last_activity_ms = now_ms;
                            if self.current.scheme().is_secure() {
                                let Some(wall_time) = self.wall_time_unix else {
                                    return self.fail(HttpError::ClockUnavailable);
                                };
                                let config = match build_client_config(
                                    self.client.roots.clone(),
                                    self.client.provider.clone(),
                                    wall_time,
                                ) {
                                    Ok(config) => config,
                                    Err(error) => return self.fail(error),
                                };
                                let mut tls = match TlsSession::new(
                                    config,
                                    self.current.host(),
                                    self.client.limits.max_tls_in_bytes,
                                    self.client.limits.max_tls_plain_bytes,
                                ) {
                                    Ok(tls) => tls,
                                    Err(error) => return self.fail(error),
                                };
                                if let Err(error) = tls.queue_app_data(&self.request_bytes) {
                                    return self.fail(error);
                                }
                                self.request_queued = true;
                                self.tls = Some(tls);
                                self.phase = Phase::TlsHandshake;
                            } else {
                                self.request_pos = 0;
                                self.phase = Phase::SendingRequest;
                            }
                            self.state = ExchangeState::Active;
                        }
                    }
                }
                ExchangeState::Active => {
                    let Some(outcome) = self.drive_active(now_ms)? else {
                        return Ok(PollOutcome::Pending);
                    };
                    match outcome {
                        ActiveOutcome::Done => return Ok(PollOutcome::Done),
                        ActiveOutcome::Redirected => continue,
                        ActiveOutcome::Pending => return Ok(PollOutcome::Pending),
                        ActiveOutcome::Continue => {}
                    }
                }
                ExchangeState::Done => return Ok(PollOutcome::Done),
                ExchangeState::Failed => {
                    return Err(self
                        .error
                        .clone()
                        .unwrap_or_else(|| HttpError::Internal("failed without error".into())));
                }
            }
        }
        if self.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return self.fail(HttpError::Cancelled);
        }
        if let Some(error) = self.timeout_error(now_ms) {
            return self.fail(error);
        }
        Ok(PollOutcome::Pending)
    }

    pub fn progress(&self) -> Progress<'_> {
        Progress {
            phase: self.phase,
            url: &self.current_text,
            status: self.status,
            bytes_received: self.bytes_received,
            content_length: self.content_length,
            redirects: self.redirects,
        }
    }

    pub fn current_url(&self) -> &Url {
        &self.current
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    pub fn bytes_received(&self) -> u64 {
        self.bytes_received
    }

    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    pub fn redirects(&self) -> u8 {
        self.redirects
    }

    pub fn meta(&self) -> Option<&ResponseMeta> {
        self.meta.as_ref()
    }

    pub fn is_done(&self) -> bool {
        self.state == ExchangeState::Done
    }

    pub fn error(&self) -> Option<&HttpError> {
        self.error.as_ref()
    }

    fn timeout_error(&self, now_ms: u64) -> Option<HttpError> {
        let start = self.start_ms?;
        if now_ms.saturating_sub(start) >= self.client.limits.total_timeout_ms {
            return Some(HttpError::Timeout);
        }
        if !self.connected
            && matches!(self.state, ExchangeState::NeedConnect | ExchangeState::Connecting)
            && now_ms.saturating_sub(self.connect_started_ms) >= self.client.limits.connect_timeout_ms
        {
            return Some(HttpError::ConnectTimeout);
        }
        if self.connected
            && now_ms.saturating_sub(self.last_activity_ms) >= self.client.limits.idle_timeout_ms
        {
            return Some(HttpError::Timeout);
        }
        None
    }

    fn build_request(&self) -> Result<Vec<u8>, HttpError> {
        let target = self.current.request_target();
        let host = self.current.host_header();
        let mut request = Vec::with_capacity(
            128 + target.len() + host.len() + self.user_agent.len() + self.accept.len(),
        );
        request.extend_from_slice(b"GET ");
        request.extend_from_slice(target.as_bytes());
        request.extend_from_slice(b" HTTP/1.1\r\nHost: ");
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(b"\r\nUser-Agent: ");
        request.extend_from_slice(self.user_agent.as_bytes());
        request.extend_from_slice(b"\r\nAccept: ");
        request.extend_from_slice(self.accept.as_bytes());
        // Google and many geo-aware sites otherwise select a Unicode script
        // (for example Georgian or CJK) that the compact RustOS bitmap fonts
        // cannot draw.  Prefer the languages covered by the system faces;
        // pages may still request other scripts and report a glyph warning.
        request.extend_from_slice(b"\r\nAccept-Language: en-US,en;q=0.9,ru;q=0.8");
        request.extend_from_slice(
            b"\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        );
        if request.len() > self.client.limits.max_header_bytes {
            return Err(HttpError::HeaderTooLarge);
        }
        Ok(request)
    }

    /// Returns `None` when blocked waiting for the network; caller turns that
    /// into `PollOutcome::Pending` without treating it as an error.
    fn drive_active(
        &mut self,
        now_ms: u64,
    ) -> Result<Option<ActiveOutcome>, HttpError> {
        let mut progressed = false;
        let mut plain = Vec::new();
        let mut pending = false;
        let mut eof = false;

        if self.tls.is_some() {
            let (poll_result, tls_plain, tls_eof, handshake_complete) = {
                let connection = self
                    .connection
                    .as_mut()
                    .ok_or_else(|| HttpError::Internal("TLS without connection".into()))?;
                let tls = self
                    .tls
                    .as_mut()
                    .ok_or_else(|| HttpError::Internal("TLS state missing".into()))?;
                let poll_result = tls.poll(connection);
                let available = tls.plaintext_available();
                let mut plain = Vec::new();
                if available > 0 {
                    plain.resize(available, 0);
                    let count = tls.read_plain(&mut plain);
                    plain.truncate(count);
                }
                let eof = tls.transport_eof() && tls.plaintext_available() == 0;
                (
                    poll_result,
                    plain,
                    eof,
                    tls.handshake_complete(),
                )
            };
            let tls_progress = match poll_result {
                Ok(progress) => progress,
                Err(error) => return self.fail_owned(error).map(|_| None),
            };
            if tls_progress || !tls_plain.is_empty() {
                progressed = true;
            }
            if handshake_complete
                && matches!(
                    self.phase,
                    Phase::TlsHandshake | Phase::SendingRequest | Phase::Connecting
                )
            {
                self.phase = Phase::ReceivingHeaders;
                progressed = true;
            }
            pending = !tls_progress && tls_plain.is_empty() && !tls_eof;
            plain = tls_plain;
            eof = tls_eof;
        } else {
            if self.request_pos < self.request_bytes.len() {
                let result = {
                    let connection = self
                        .connection
                        .as_mut()
                        .ok_or_else(|| HttpError::Internal("connection missing".into()))?;
                    connection.write(&self.request_bytes[self.request_pos..])
                };
                match result {
                    Ok(WriteStatus::WouldBlock) => return Ok(None),
                    Ok(WriteStatus::Written(0)) => {
                        return self
                            .fail_owned(HttpError::Transport(TransportError::Io(
                                "transport wrote zero bytes".into(),
                            )))
                            .map(|_| None);
                    }
                    Ok(WriteStatus::Written(count)) => {
                        self.request_pos = self
                            .request_pos
                            .checked_add(count)
                            .ok_or_else(|| HttpError::Internal("request offset overflow".into()))?;
                        if self.request_pos > self.request_bytes.len() {
                            return self
                                .fail_owned(HttpError::Transport(TransportError::Io(
                                    "transport overreported write".into(),
                                )))
                                .map(|_| None);
                        }
                        progressed = true;
                        if self.request_pos == self.request_bytes.len() {
                            self.phase = Phase::ReceivingHeaders;
                        }
                    }
                    Err(error) => return self.fail_owned(HttpError::from(error)).map(|_| None),
                }
            }
            if self.request_pos >= self.request_bytes.len() {
                let mut buffer = [0u8; 8192];
                let result = {
                    let connection = self
                        .connection
                        .as_mut()
                        .ok_or_else(|| HttpError::Internal("connection missing".into()))?;
                    connection.read(&mut buffer)
                };
                match result {
                    Ok(ReadStatus::WouldBlock) => pending = true,
                    Ok(ReadStatus::Eof) => {
                        eof = true;
                        progressed = true;
                    }
                    Ok(ReadStatus::Data(0)) => pending = true,
                    Ok(ReadStatus::Data(count)) => {
                        if count > buffer.len() {
                            return self
                                .fail_owned(HttpError::Transport(TransportError::Io(
                                    "transport overreported read".into(),
                                )))
                                .map(|_| None);
                        }
                        plain.extend_from_slice(&buffer[..count]);
                        progressed = true;
                    }
                    Err(error) => return self.fail_owned(HttpError::from(error)).map(|_| None),
                }
            }
        }

        if progressed {
            self.last_activity_ms = now_ms;
        }
        if !plain.is_empty() {
            if let Err(error) = self.parser.feed(&plain) {
                return self.fail_owned(error).map(|_| None);
            }
        }
        if eof {
            if let Err(error) = self.parser.eof() {
                return self.fail_owned(error).map(|_| None);
            }
            self.phase = Phase::ReceivingBody;
        }
        match self.process_parser_events(now_ms)? {
            ActiveOutcome::Done => return Ok(Some(ActiveOutcome::Done)),
            ActiveOutcome::Redirected => return Ok(Some(ActiveOutcome::Redirected)),
            ActiveOutcome::Pending | ActiveOutcome::Continue => {}
        }
        if pending {
            return Ok(Some(ActiveOutcome::Pending));
        }
        if !progressed {
            return Ok(Some(ActiveOutcome::Pending));
        }
        Ok(Some(ActiveOutcome::Continue))
    }

    fn process_parser_events(&mut self, now_ms: u64) -> Result<ActiveOutcome, HttpError> {
        let _informational = self.parser.take_informational();
        if let Some(redirect) = self.parser.take_redirect() {
            return self.handle_redirect(redirect, now_ms);
        }
        if let Some(head) = self.parser.take_head() {
            if self.sink_begun {
                return self.fail_owned(HttpError::Internal(
                    "response parser produced a second final head".into(),
                ));
            }
            self.status = Some(head.status);
            self.content_length = head.content_length;
            let meta = ResponseMeta {
                status: head.status,
                url: self.current.clone(),
                headers: head.headers,
                content_type: head.content_type,
                content_length: head.content_length,
                content_encoding: head.content_encoding,
                bytes: 0,
            };
            if let Err(error) = self.sink.begin(&meta) {
                return self.fail_owned(HttpError::Sink(error));
            }
            self.sink_begun = true;
            self.meta = Some(meta);
            self.phase = Phase::ReceivingBody;
            self.last_activity_ms = now_ms;
        }

        let body = self.parser.take_body();
        if !body.is_empty() {
            if !self.sink_begun {
                return self.fail_owned(HttpError::Internal(
                    "body arrived before response head".into(),
                ));
            }
            if let Err(error) = self.sink.write(&body) {
                return self.fail_owned(HttpError::Sink(error));
            }
            self.bytes_received = self.bytes_received.saturating_add(body.len() as u64);
            if let Some(meta) = self.meta.as_mut() {
                meta.bytes = self.bytes_received;
            }
            self.phase = Phase::ReceivingBody;
            self.last_activity_ms = now_ms;
        }

        if self.parser.is_finished() {
            if !self.sink_begun {
                return self.fail_owned(HttpError::Protocol(
                    "response finished without a final head".into(),
                ));
            }
            let total = self.parser.body_bytes();
            if let Err(error) = self.sink.finish(total) {
                return self.fail_owned(HttpError::Sink(error));
            }
            self.sink_finished = true;
            self.bytes_received = total;
            if let Some(meta) = self.meta.as_mut() {
                meta.bytes = total;
            }
            self.close_connection(false);
            self.state = ExchangeState::Done;
            self.phase = Phase::Done;
            return Ok(ActiveOutcome::Done);
        }
        Ok(ActiveOutcome::Continue)
    }

    fn handle_redirect(
        &mut self,
        redirect: crate::http::RedirectTarget,
        now_ms: u64,
    ) -> Result<ActiveOutcome, HttpError> {
        let next_count = self
            .redirects
            .checked_add(1)
            .ok_or(HttpError::TooManyRedirects {
                limit: self.client.limits.max_redirects,
            })?;
        if next_count > self.client.limits.max_redirects {
            return self.fail_owned(HttpError::TooManyRedirects {
                limit: self.client.limits.max_redirects,
            });
        }
        let next = match self
            .current
            .resolve(&redirect.location, self.client.limits.max_url_bytes)
        {
            Ok(next) => next,
            Err(error) => return self.fail_owned(map_url_error(error)),
        };
        if self.current.scheme() == Scheme::Https && next.scheme() == Scheme::Http {
            return self.fail_owned(HttpError::InsecureRedirect(next.to_string()));
        }
        if next.scheme().is_secure() && self.wall_time_unix.is_none() {
            return self.fail_owned(HttpError::ClockUnavailable);
        }
        self.close_connection(false);
        self.redirects = next_count;
        self.phase = Phase::Redirecting;
        self.current = next;
        self.current_text = self.current.to_string();
        self.parser = ResponseParser::new(&self.client.limits);
        self.status = None;
        self.content_length = None;
        self.bytes_received = 0;
        self.request_pos = 0;
        self.request_queued = false;
        self.connected = false;
        self.state = ExchangeState::NeedConnect;
        self.phase = Phase::Connecting;
        self.connect_started_ms = now_ms;
        self.last_activity_ms = now_ms;
        match self.build_request() {
            Ok(request) => self.request_bytes = request,
            Err(error) => return self.fail_owned(error),
        }
        Ok(ActiveOutcome::Redirected)
    }

    fn close_connection(&mut self, abort: bool) {
        self.tls = None;
        if let Some(connection) = self.connection.as_mut() {
            if abort {
                connection.abort();
            } else {
                connection.close();
            }
        }
        self.connection = None;
        self.connected = false;
        self.request_queued = false;
    }

    fn fail_owned(&mut self, error: HttpError) -> Result<ActiveOutcome, HttpError> {
        let _ = self.fail(error)?;
        unreachable!()
    }

    fn fail(&mut self, error: HttpError) -> Result<PollOutcome, HttpError> {
        if !self.sink_finished && !self.sink_aborted {
            self.sink.abort(error.abort_reason());
            self.sink_aborted = true;
        }
        self.close_connection(true);
        self.phase = if error == HttpError::Cancelled {
            Phase::Cancelled
        } else {
            Phase::Failed
        };
        self.state = ExchangeState::Failed;
        self.error = Some(error.clone());
        Err(error)
    }
}

enum ActiveOutcome {
    Continue,
    Pending,
    Redirected,
    Done,
}

impl<T: Transport> Drop for HttpExchange<'_, T> {
    fn drop(&mut self) {
        if self.state != ExchangeState::Done && self.state != ExchangeState::Failed {
            if !self.sink_finished && !self.sink_aborted {
                self.sink.abort(AbortReason::Other);
                self.sink_aborted = true;
            }
            self.close_connection(true);
        }
    }
}

/// Heap-owned [`HttpExchange`] whose [`BodySink`] lives in the same object.
pub struct OwnedHttpExchange<T: Transport> {
    // Field order is safety-critical: exchange is dropped first so it can
    // still abort/close using `_sink`, then the sink allocation is freed.
    exchange: HttpExchange<'static, T>,
    _sink: Box<dyn BodySink>,
}

impl<T: Transport> OwnedHttpExchange<T> {
    pub fn poll(&mut self, transport: &mut T, now_ms: u64) -> Result<PollOutcome, HttpError> {
        self.exchange.poll(transport, now_ms)
    }

    pub fn progress(&self) -> Progress<'_> {
        self.exchange.progress()
    }

    pub fn current_url(&self) -> &Url {
        self.exchange.current_url()
    }

    pub fn status(&self) -> Option<u16> {
        self.exchange.status()
    }

    pub fn bytes_received(&self) -> u64 {
        self.exchange.bytes_received()
    }

    pub fn content_length(&self) -> Option<u64> {
        self.exchange.content_length()
    }

    pub fn redirects(&self) -> u8 {
        self.exchange.redirects()
    }

    pub fn meta(&self) -> Option<&ResponseMeta> {
        self.exchange.meta()
    }

    pub fn is_done(&self) -> bool {
        self.exchange.is_done()
    }

    pub fn error(&self) -> Option<&HttpError> {
        self.exchange.error()
    }
}

fn validate_request_value(value: &str, name: &str) -> Result<String, HttpError> {
    if value.is_empty() || value.len() > 512 {
        return Err(HttpError::Protocol(format!(
            "invalid {name} header length"
        )));
    }
    if value
        .bytes()
        .any(|b| !(0x20..=0x7e).contains(&b))
    {
        return Err(HttpError::Protocol(format!(
            "invalid character in {name} header"
        )));
    }
    Ok(value.to_string())
}

fn map_url_error(error: UrlError) -> HttpError {
    match error {
        UrlError::UnsupportedScheme | UrlError::UnsupportedIpv6 => {
            HttpError::UnsupportedUrl(error.to_string())
        }
        other => HttpError::InvalidUrl(other.to_string()),
    }
}
