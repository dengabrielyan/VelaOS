//! Host integration through the real `rustos-web-client` HTTP state machine
//! and a real local TCP HTTP server (no preloaded page, no host browser).
//!
//! This uses a blocking host transport for simplicity; the guest adapter uses
//! the same `WebClient`/`HttpExchange`/`BodySink` calls from the kernel loop.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustos_browser::{
    Browser, BrowserDriver, BrowserErrorKind, DriverSink, FetchCommand, FetchKind, LoadState,
};
#[cfg(feature = "web-client")]
use rustos_browser::WebClientDriver;
use rustos_web_client::{
    CancelToken, Connection, DownloadFile, DownloadInfo, DownloadSink, Downloads, HttpError,
    Limits, MemorySink, PollOutcome, ReadStatus, RequestOptions, ResponseMeta, SinkError,
    Transport, TransportError, WebClient, WriteStatus,
};

fn download_payload() -> Vec<u8> {
    // R06: exercise a file larger than 48 KiB through the real web-client
    // DownloadSink path (the guest exchange path is covered by QEMU tooling).
    let mut data = Vec::with_capacity(49 * 1024 + 37 + 27);
    for i in 0..(49 * 1024 + 37usize) {
        data.push((i * 29 + 7) as u8);
    }
    data.extend_from_slice(b"RUSTOS-WEB-CLIENT-EXACT-DATA");
    data
}

fn page_html() -> Vec<u8> {
    b"<!doctype html><html><head><title>Local Real HTTP</title></head><body>\
      <h1>Fetched through web-client</h1>\
      <p>Real TCP on localhost, \xd0\xbf\xd1\x80\xd0\xb8\xd0\xb2\xd0\xb5\xd1\x82. \
      <a href=\"/next.html\">next page</a> and \
      <a href=\"/file.bin\" download>download file</a>.</p>\
      <p>Also <a href=\"/redirect\">redirect link</a>.</p></body></html>"
        .to_vec()
}

struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    requests: Arc<std::sync::atomic::AtomicUsize>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let req_thread = requests.clone();
        let handle = thread::spawn(move || {
            let payload = download_payload();
            let html = page_html();
            while !stop_thread.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        req_thread.fetch_add(1, Ordering::AcqRel);
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut request = Vec::new();
                        let mut buf = [0u8; 1024];
                        loop {
                            match stream.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    request.extend_from_slice(&buf[..n]);
                                    if request.windows(4).any(|w| w == b"\r\n\r\n")
                                        || request.len() > 16 * 1024
                                    {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let first = request
                            .split(|&b| b == b'\r' || b == b'\n')
                            .next()
                            .unwrap_or(&[]);
                        let path = first
                            .split(|&b| b == b' ')
                            .nth(1)
                            .and_then(|p| core::str::from_utf8(p).ok())
                            .unwrap_or("/");
                        let (status, ctype, body, extra): (
                            &str,
                            &str,
                            Vec<u8>,
                            &str,
                        ) = match path {
                            "/page.html" => ("200 OK", "text/html; charset=utf-8", html.clone(), ""),
                            "/next.html" => (
                                "200 OK",
                                "text/html; charset=utf-8",
                                b"<title>Next Real Page</title><p>Second local HTTP page.</p>".to_vec(),
                                "",
                            ),
                            "/file.bin" => (
                                "200 OK",
                                "application/octet-stream",
                                payload.clone(),
                                "",
                            ),
                            "/redirect" => (
                                "302 Found",
                                "text/plain",
                                Vec::new(),
                                "Location: /next.html\r\n",
                            ),
                            "/404" => (
                                "404 Not Found",
                                "text/plain",
                                b"missing".to_vec(),
                                "",
                            ),
                            _ => (
                                "404 Not Found",
                                "text/plain",
                                b"not found".to_vec(),
                                "",
                            ),
                        };
                        let head = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            stop,
            handle: Some(handle),
            requests,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct StdTransport;

impl Transport for StdTransport {
    type Connection = StdConnection;

    fn open(
        &mut self,
        host: &str,
        port: u16,
        _now_ms: u64,
    ) -> Result<Self::Connection, TransportError> {
        let mut last = None;
        for address in (host, port)
            .to_socket_addrs()
            .map_err(|e| TransportError::Dns(e.to_string()))?
        {
            match TcpStream::connect(address) {
                Ok(stream) => {
                    stream
                        .set_nonblocking(true)
                        .map_err(|e| TransportError::Io(e.to_string()))?;
                    return Ok(StdConnection { stream });
                }
                Err(error) => last = Some(error),
            }
        }
        Err(TransportError::Io(
            last.map(|e| e.to_string())
                .unwrap_or_else(|| "no address".into()),
        ))
    }
}

struct StdConnection {
    stream: TcpStream,
}

impl Connection for StdConnection {
    fn poll_connect(
        &mut self,
        _now_ms: u64,
    ) -> Result<rustos_web_client::ConnectState, TransportError> {
        Ok(rustos_web_client::ConnectState::Connected)
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<ReadStatus, TransportError> {
        match self.stream.read(buf) {
            Ok(0) => Ok(ReadStatus::Eof),
            Ok(n) => Ok(ReadStatus::Data(n)),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Ok(ReadStatus::WouldBlock)
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                Ok(ReadStatus::WouldBlock)
            }
            Err(error) => Err(TransportError::Io(error.to_string())),
        }
    }

    fn write(&mut self, buf: &[u8]) -> Result<WriteStatus, TransportError> {
        match self.stream.write(buf) {
            Ok(0) => Ok(WriteStatus::WouldBlock),
            Ok(n) => Ok(WriteStatus::Written(n)),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Ok(WriteStatus::WouldBlock)
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                Ok(WriteStatus::WouldBlock)
            }
            Err(error) => Err(TransportError::Io(error.to_string())),
        }
    }

    fn close(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

#[derive(Clone)]
struct SavedFile {
    name: String,
    path: String,
    bytes: Vec<u8>,
}

struct HostDownloads {
    files: Rc<RefCell<Vec<SavedFile>>>,
}

struct HostDownloadFile {
    files: Rc<RefCell<Vec<SavedFile>>>,
    index: usize,
    name: String,
}

impl Downloads for HostDownloads {
    type File = HostDownloadFile;

    fn create(
        &mut self,
        suggested_name: &str,
        _expected_len: Option<u64>,
    ) -> Result<Self::File, SinkError> {
        let mut files = self.files.borrow_mut();
        let mut name = suggested_name.to_string();
        if files.iter().any(|f| f.name == name) {
            let (stem, ext) = match name.rfind('.') {
                Some(dot) => (name[..dot].to_string(), name[dot..].to_string()),
                None => (name.clone(), String::new()),
            };
            let mut n = 1;
            loop {
                let candidate = format!("{stem}-{n}{ext}");
                if !files.iter().any(|f| f.name == candidate) {
                    name = candidate;
                    break;
                }
                n += 1;
            }
        }
        let index = files.len();
        files.push(SavedFile {
            name: name.clone(),
            path: format!("Downloads/{name}"),
            bytes: Vec::new(),
        });
        Ok(HostDownloadFile {
            files: self.files.clone(),
            index,
            name,
        })
    }
}

impl DownloadFile for HostDownloadFile {
    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        self.files.borrow_mut()[self.index]
            .bytes
            .extend_from_slice(chunk);
        Ok(())
    }

    fn finish(self) -> Result<DownloadInfo, SinkError> {
        let files = self.files.borrow();
        let file = &files[self.index];
        Ok(DownloadInfo {
            name: self.name.clone(),
            path: Some(file.path.clone()),
            bytes: file.bytes.len() as u64,
        })
    }

    fn abort(self) {
        self.files.borrow_mut()[self.index].bytes.clear();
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
        HttpError::Transport(TransportError::Dns(_)) => BrowserErrorKind::Dns,
        HttpError::Transport(_) => BrowserErrorKind::Connect,
        _ => BrowserErrorKind::Other,
    }
}

struct RealDriver {
    client: WebClient,
    transport: StdTransport,
    jobs: VecDeque<FetchCommand>,
    files: Rc<RefCell<Vec<SavedFile>>>,
}

impl RealDriver {
    fn new(files: Rc<RefCell<Vec<SavedFile>>>) -> Self {
        Self {
            client: WebClient::new(Limits::default()).expect("web client"),
            transport: StdTransport,
            jobs: VecDeque::new(),
            files,
        }
    }

}

impl BrowserDriver for RealDriver {
    fn begin(&mut self, request: &FetchCommand) -> Result<(), BrowserErrorKind> {
        self.jobs.push_back(*request);
        Ok(())
    }

    fn cancel(&mut self, id: u32) {
        if let Some(pos) = self.jobs.iter().position(|j| j.id == id) {
            self.jobs.remove(pos);
        }
    }

    fn poll(&mut self, sink: &mut dyn DriverSink) -> bool {
        let Some(req) = self.jobs.pop_front() else {
            return false;
        };
        let now_wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .ok();
        let cancel = CancelToken::new();
        let mut now = 1_000u64;
        match req.kind {
            FetchKind::Navigate => {
                let mut memory = MemorySink::new(256 * 1024);
                let options = RequestOptions {
                    cancel: Some(cancel.clone()),
                    ..RequestOptions::default()
                };
                let mut exchange = match self.client.start_get::<StdTransport>(
                    req.url.as_str(),
                    options,
                    now_wall,
                    &mut memory,
                ) {
                    Ok(exchange) => exchange,
                    Err(error) => {
                        sink.on_failed(req.id, map_http_error(&error), &error.to_string());
                        return true;
                    }
                };
                let mut result = Ok(PollOutcome::Pending);
                for _ in 0..20_000 {
                    result = exchange.poll(&mut self.transport, now);
                    match result {
                        Ok(PollOutcome::Done) => break,
                        Ok(PollOutcome::Pending) => {
                            now += 1;
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
                let meta = exchange.meta().cloned();
                let status = meta.as_ref().map_or(0, |m: &ResponseMeta| m.status);
                let final_url = meta
                    .as_ref()
                    .map(|m| format!("{}", m.url))
                    .unwrap_or_default();
                let ctype = meta
                    .as_ref()
                    .and_then(|m| m.content_type.clone())
                    .unwrap_or_default();
                let clen = meta.as_ref().and_then(|m| m.content_length);
                drop(exchange);
                match result {
                    Err(error) => {
                        sink.on_failed(req.id, map_http_error(&error), &error.to_string());
                    }
                    Ok(PollOutcome::Done) => {
                        sink.on_headers(req.id, status, &final_url, &ctype, clen);
                        if status < 400 {
                            for chunk in memory.bytes().chunks(113) {
                                sink.on_chunk(req.id, chunk);
                            }
                            sink.on_finished(req.id);
                        }
                    }
                    Ok(PollOutcome::Pending) => {
                        sink.on_failed(req.id, BrowserErrorKind::Timeout, "host poll limit");
                    }
                }
            }
            FetchKind::Download => {
                let mut downloads = HostDownloads {
                    files: self.files.clone(),
                };
                let preferred = req.suggested_name.as_str();
                let mut download_sink = DownloadSink::new(&mut downloads, Some(preferred));
                let options = RequestOptions {
                    cancel: Some(cancel.clone()),
                    preferred_filename: Some(preferred.to_string()),
                    ..RequestOptions::default()
                };
                let mut exchange = match self.client.start_get::<StdTransport>(
                    req.url.as_str(),
                    options,
                    now_wall,
                    &mut download_sink,
                ) {
                    Ok(exchange) => exchange,
                    Err(error) => {
                        sink.on_failed(req.id, map_http_error(&error), &error.to_string());
                        return true;
                    }
                };
                let mut result = Ok(PollOutcome::Pending);
                for _ in 0..20_000 {
                    result = exchange.poll(&mut self.transport, now);
                    match result {
                        Ok(PollOutcome::Done) => break,
                        Ok(PollOutcome::Pending) => {
                            now += 1;
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
                let meta = exchange.meta().cloned();
                let status = meta.as_ref().map_or(0, |m: &ResponseMeta| m.status);
                let final_url = meta
                    .as_ref()
                    .map(|m| format!("{}", m.url))
                    .unwrap_or_default();
                let ctype = meta
                    .as_ref()
                    .and_then(|m| m.content_type.clone())
                    .unwrap_or_default();
                let clen = meta.as_ref().and_then(|m| m.content_length);
                drop(exchange);
                match result {
                    Err(error) => {
                        sink.on_failed(req.id, map_http_error(&error), &error.to_string());
                    }
                    Ok(PollOutcome::Done) => {
                        sink.on_headers(req.id, status, &final_url, &ctype, clen);
                        if status < 400 {
                            if let Some(info) = download_sink.take_info() {
                                let path = info.path.unwrap_or_else(|| {
                                    format!("Downloads/{}", info.name)
                                });
                                sink.on_download_progress(req.id, info.bytes, Some(info.bytes));
                                sink.on_download_finished(
                                    req.id,
                                    &info.name,
                                    &path,
                                    info.bytes,
                                );
                            } else {
                                sink.on_failed(
                                    req.id,
                                    BrowserErrorKind::Storage,
                                    "download produced no file",
                                );
                            }
                        }
                    }
                    Ok(PollOutcome::Pending) => {
                        sink.on_failed(req.id, BrowserErrorKind::Timeout, "host poll limit");
                    }
                }
            }
        }
        true
    }
}

fn pump(browser: &mut Browser, driver: &mut RealDriver) {
    for _ in 0..20 {
        browser.poll(driver);
        if !driver.jobs.is_empty() {
            continue;
        }
        // Driver processes one job synchronously per poll; one extra poll
        // flushes any queued command or observes the finished state.
        if !browser.poll(driver) {
            break;
        }
    }
}

#[cfg(feature = "web-client")]
static NOW_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);

#[cfg(feature = "web-client")]
fn test_now_ms() -> u64 {
    NOW_MS.fetch_add(5, Ordering::Relaxed)
}

#[cfg(feature = "web-client")]
fn test_wall_time() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

#[cfg(feature = "web-client")]
fn pump_driver(browser: &mut Browser, driver: &mut WebClientDriver<StdTransport, HostDownloads>) {
    for _ in 0..3000 {
        browser.poll(driver);
        if browser.state() != LoadState::Connecting
            && browser.state() != LoadState::Receiving
            && browser.active_download().is_none()
        {
            // One more poll flushes any queued command.
            if !browser.poll(driver) {
                break;
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn real_web_client_fetch_links_redirect_and_exact_download() {
    let server = Server::start();
    let files = Rc::new(RefCell::new(Vec::new()));
    let mut driver = RealDriver::new(files.clone());
    let mut browser = Browser::new();

    let page_url = server.url("/page.html");
    assert!(browser.navigate(&page_url));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.title(), "Local Real HTTP");
    let text = browser.page_text();
    assert!(text.contains("Fetched through web-client"), "{text:?}");
    assert!(text.contains("привет"), "{text:?}");
    assert_eq!(browser.link_count(), 3);
    assert_eq!(browser.link_text(0), Some("next page"));
    assert_eq!(browser.link_url(0), Some("/next.html"));
    assert_eq!(browser.link_text(1), Some("download file"));
    assert!(browser.link_is_download(1));
    assert!(server.requests.load(Ordering::Acquire) >= 1);

    // Real download through web-client's DownloadSink into the store.
    assert!(browser.activate_link(1));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.downloads().len(), 1);
    assert_eq!(browser.downloads()[0].state, rustos_browser::DownloadState::Saved);
    assert_eq!(browser.downloads()[0].name.as_str(), "file.bin");
    assert_eq!(browser.downloads()[0].saved_path.as_str(), "Downloads/file.bin");
    let expected = download_payload();
    assert_eq!(browser.downloads()[0].received, expected.len() as u64);
    assert_eq!(files.borrow().len(), 1);
    assert_eq!(files.borrow()[0].bytes, expected);
    assert!(browser.open_download_in_files(0));
    let open = browser.take_open_in_files().unwrap();
    assert_eq!(open.file.as_str(), "file.bin");
    assert_eq!(open.path.as_str(), "Downloads/file.bin");

    // Downloading does not navigate away; relative link navigation follows.
    assert_eq!(browser.current_url(), page_url);
    assert!(browser.activate_link(0));
    assert_eq!(browser.current_url(), server.url("/next.html"));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.title(), "Next Real Page");

    // Redirect is followed by web-client and updates the browser's final URL.
    let redirect_url = server.url("/redirect");
    assert!(browser.navigate(&redirect_url));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.current_url(), server.url("/next.html"));
    assert_eq!(browser.title(), "Next Real Page");
    assert!(browser.can_back());

    // HTTP 404 maps to an explicit error page.
    let missing_url = server.url("/404");
    assert!(browser.navigate(&missing_url));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Failed);
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::HttpStatus(404)));
}

#[cfg(feature = "web-client")]
#[test]
fn reusable_web_client_driver_handles_navigation_and_download() {
    let server = Server::start();
    let files = Rc::new(RefCell::new(Vec::new()));
    let downloads: &'static mut HostDownloads = Box::leak(Box::new(HostDownloads {
        files: files.clone(),
    }));
    let mut driver = WebClientDriver::new(StdTransport, downloads, test_now_ms, test_wall_time)
        .expect("driver");
    let mut browser = Browser::new();
    let page_url = server.url("/page.html");
    assert!(browser.navigate(&page_url));
    pump_driver(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.title(), "Local Real HTTP");
    assert!(browser.page_text().contains("Fetched through web-client"));
    assert_eq!(browser.link_count(), 3);

    assert!(browser.activate_link(1));
    pump_driver(&mut browser, &mut driver);
    assert_eq!(browser.downloads().len(), 1);
    assert_eq!(
        browser.downloads()[0].state,
        rustos_browser::DownloadState::Saved
    );
    assert_eq!(browser.downloads()[0].name.as_str(), "file.bin");
    assert_eq!(browser.downloads()[0].saved_path.as_str(), "Downloads/file.bin");
    let expected = download_payload();
    assert_eq!(browser.downloads()[0].received, expected.len() as u64);
    assert_eq!(files.borrow()[0].bytes, expected);

    // Cancellation/failed HTTP status through the reusable driver: 404 must
    // not be committed as a downloaded file.
    let missing = server.url("/404");
    assert!(browser.download_url(&missing));
    pump_driver(&mut browser, &mut driver);
    let failed = browser
        .downloads()
        .iter()
        .find(|d| d.name.as_str() == "404")
        .or_else(|| browser.downloads().iter().find(|d| d.state == rustos_browser::DownloadState::Failed))
        .expect("failed download entry");
    assert_eq!(failed.state, rustos_browser::DownloadState::Failed);
    assert_eq!(failed.saved_path.as_str(), "");
    assert_eq!(files.borrow().len(), 1);
}
