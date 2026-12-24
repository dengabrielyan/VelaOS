use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use rustos_browser::{
    Browser, BrowserDriver, BrowserErrorKind, BrowserKey, DownloadState, DriverSink, FetchCommand,
    FetchKind, LoadState, MAX_DOWNLOADS, MAX_URL_BYTES,
};
use rustos_console::gop::PixelLayout;
use rustos_console::surface::Surface;
use rustos_console::text::Color;
use rustos_console::Rect;

const VIEW: Rect = Rect::new(12, 10, 620, 420);
const SENTINEL: Color = Color::from_hex(0x223344);

#[derive(Clone)]
struct SavedFile {
    name: String,
    path: String,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Store {
    files: Vec<SavedFile>,
}

struct Request {
    id: u32,
    kind: FetchKind,
    url: String,
    name: String,
    stage: u8,
    status: u16,
    final_url: Option<String>,
    payload: Vec<u8>,
    sent: usize,
    chunk_size: usize,
    fail: Option<(BrowserErrorKind, &'static str)>,
    is_404: bool,
}

struct MockDriver {
    store: Rc<RefCell<Store>>,
    requests: VecDeque<Request>,
    begins: Vec<FetchCommand>,
    canceled: Vec<u32>,
    polls: usize,
}

impl MockDriver {
    fn new(store: Rc<RefCell<Store>>) -> Self {
        Self {
            store,
            requests: VecDeque::new(),
            begins: Vec::new(),
            canceled: Vec::new(),
            polls: 0,
        }
    }

    fn busy(&self) -> bool {
        !self.requests.is_empty()
    }
}

fn page_one() -> String {
    "<!doctype html><html><head><title>Example Test Page</title>\
     <style>body { color: red; }</style>\
     <script>var secret = 'NEVER_SHOW_SCRIPT';</script></head><body>\
     <h1>RustOS Browser Test</h1>\
     <p>Hello &amp; welcome &mdash; русский текст, \
     <a href=\"/next\">Next page</a> and \
     <a href=\"/files/report.bin\" download>Download report</a>.</p>\
     <ul><li>First item</li><li>Second item with \
     <a href=\"relative.html\">relative link</a></li></ul>\
     <p>Tail paragraph for wrapping and pixel checks.</p></body></html>"
        .to_string()
}

fn page_two() -> String {
    let mut html = String::from(
        "<!doctype html><html><head><title>Second Page</title></head><body>\
         <h2>Second page heading</h2><p>Short intro with <a href=\"/\">home link</a>.</p><pre>",
    );
    for line in 0..40 {
        html.push_str(&format!("scroll line {line:02}\n"));
    }
    html.push_str("</pre></body></html>");
    html
}

fn download_payload(kind: &str) -> Vec<u8> {
    match kind {
        "report.bin" => {
            // Keep the regression payload above the old 48 KiB transfer
            // threshold so chunked streaming and exact-byte checks exercise
            // the same end-to-end path as R06.
            let mut data = Vec::with_capacity(49 * 1024 + 37 + 27);
            for i in 0..(49 * 1024 + 37usize) {
                data.push((i * 37 + 11) as u8);
            }
            data.extend_from_slice(b"RUSTOS-EXACT-DOWNLOAD-PAYLOAD");
            data
        }
        "other.bin" => (0..777usize).map(|i| (255 - (i * 13 % 256)) as u8).collect(),
        "slow.bin" => vec![0x5a; 4096],
        _ => b"generic-download-bytes".to_vec(),
    }
}

fn formatted_page() -> &'static str {
    "<!doctype html><html><head><title>Формат</title></head><body>\
     <h1>Title</h1><h2>Subtitle</h2><h3>Section</h3>\
     <p>Hello Привет — ქართული <a href=\"/a\">Advertising</a><a href=\"/b\">About</a></p>\
     <noscript><p>Enable JavaScript</p></noscript>\
     <ul><li>one</li><li>two</li></ul>\
     <ol><li>first</li><li>second</li></ol>\
     <blockquote>Quote</blockquote><hr>\
     <p><img alt=\"pic\"></p>\
     <table><tr><td>A</td><td>B</td></tr><tr><td>C</td><td>D</td></tr></table>\
     <script>secret_script()</script></body></html>"
}

fn make_request(request: &FetchCommand) -> Request {
    let url = request.url.as_str().to_string();
    let mut req = Request {
        id: request.id,
        kind: request.kind,
        url: url.clone(),
        name: request.suggested_name.as_str().to_string(),
        stage: 0,
        status: 200,
        final_url: None,
        payload: Vec::new(),
        sent: 0,
        chunk_size: 64,
        fail: None,
        is_404: false,
    };
    if url.contains("dns-fail") {
        req.fail = Some((BrowserErrorKind::Dns, "no such host"));
    } else if url.contains("timeout") {
        req.fail = Some((BrowserErrorKind::Timeout, "operation timed out"));
    } else if url.contains("begin-fail") {
        req.fail = Some((BrowserErrorKind::Connect, "connection refused"));
    } else if url.contains("/404") {
        req.status = 404;
        req.is_404 = true;
    } else if url.contains("/redirect") {
        req.final_url = Some("http://example.test/final".to_string());
        req.payload = b"<title>Final</title><p>Redirected final page.</p>".to_vec();
    } else if url.contains("/empty") {
        req.payload.clear();
    } else if url.contains("/files/fail.bin") {
        req.fail = Some((BrowserErrorKind::Storage, "Downloads full"));
    } else if url.contains("/formatted") {
        req.payload = formatted_page().as_bytes().to_vec();
        req.chunk_size = 37;
    } else if request.kind == FetchKind::Download {
        req.payload = download_payload(req.name.as_str());
        req.chunk_size = if req.name.contains("slow") { 256 } else { 512 };
    } else if url.ends_with("/next") {
        req.payload = page_two().into_bytes();
        req.chunk_size = 180;
    } else if url.ends_with("/relative.html") {
        req.payload = b"<title>Relative</title><p>Resolved relative link page.</p>".to_vec();
    } else if url.ends_with("/final") {
        req.payload = b"<title>Final</title><p>Redirected final page.</p>".to_vec();
    } else {
        req.payload = page_one().into_bytes();
        req.chunk_size = 113;
    }
    req
}

impl BrowserDriver for MockDriver {
    fn begin(&mut self, request: &FetchCommand) -> Result<(), BrowserErrorKind> {
        self.begins.push(*request);
        if request.url.as_str().contains("begin-fail") {
            return Err(BrowserErrorKind::Connect);
        }
        self.requests.push_back(make_request(request));
        Ok(())
    }

    fn cancel(&mut self, id: u32) {
        self.canceled.push(id);
        if let Some(pos) = self.requests.iter().position(|r| r.id == id) {
            self.requests.remove(pos);
        }
    }

    fn poll(&mut self, sink: &mut dyn DriverSink) -> bool {
        self.polls += 1;
        let Some(req) = self.requests.front_mut() else {
            return false;
        };
        if let Some((kind, detail)) = req.fail {
            let id = req.id;
            self.requests.pop_front();
            sink.on_failed(id, kind, detail);
            return true;
        }
        if req.stage == 0 {
            req.stage = 1;
            let id = req.id;
            let status = req.status;
            let final_url = req.final_url.clone();
            let total = if req.is_404 { None } else { Some(req.payload.len() as u64) };
            let ctype = if req.kind == FetchKind::Download {
                "application/octet-stream"
            } else {
                "text/html; charset=utf-8"
            };
            sink.on_headers(
                id,
                status,
                final_url.as_deref().unwrap_or(req.url.as_str()),
                ctype,
                total,
            );
            if req.is_404 {
                let id = req.id;
                self.requests.pop_front();
                // Some clients report non-2xx as a driver error as well; HTTP
                // headers already moved the browser into Failed(HttpStatus).
                sink.on_failed(id, BrowserErrorKind::HttpStatus(status), "HTTP status");
            }
            return true;
        }
        if req.kind == FetchKind::Download {
            let remaining = req.payload.len().saturating_sub(req.sent);
            if remaining > 0 {
                let take = remaining.min(req.chunk_size);
                req.sent += take;
                let id = req.id;
                let total = Some(req.payload.len() as u64);
                sink.on_download_progress(id, req.sent as u64, total);
                return true;
            }
            let id = req.id;
            let name = req.name.clone();
            let payload = req.payload.clone();
            self.requests.pop_front();
            // Collision-safe save like exchange should do.
            let mut actual = name.clone();
            if self.store.borrow().files.iter().any(|f| f.name == actual) {
                let (stem, ext) = match actual.rfind('.') {
                    Some(dot) => (actual[..dot].to_string(), actual[dot..].to_string()),
                    None => (actual.clone(), String::new()),
                };
                let mut n = 1usize;
                loop {
                    let candidate = format!("{stem}-{n}{ext}");
                    if !self.store.borrow().files.iter().any(|f| f.name == candidate) {
                        actual = candidate;
                        break;
                    }
                    n += 1;
                }
            }
            let path = format!("Downloads/{actual}");
            self.store.borrow_mut().files.push(SavedFile {
                name: actual.clone(),
                path: path.clone(),
                bytes: payload.clone(),
            });
            sink.on_download_finished(id, &actual, &path, payload.len() as u64);
            return true;
        }
        let remaining = req.payload.len().saturating_sub(req.sent);
        if remaining > 0 {
            let take = remaining.min(req.chunk_size);
            let start = req.sent;
            req.sent += take;
            let id = req.id;
            let chunk = &req.payload[start..start + take];
            let chunk_vec = chunk.to_vec();
            sink.on_chunk(id, &chunk_vec);
            return true;
        }
        let id = req.id;
        self.requests.pop_front();
        sink.on_finished(id);
        true
    }
}

fn pump(browser: &mut Browser, driver: &mut MockDriver) {
    for _ in 0..5000 {
        browser.poll(driver);
        if !driver.busy() {
            // One more poll flushes any command queued by a callback.
            if !browser.poll(driver) {
                break;
            }
        }
    }
}

fn snapshot(surface: &Surface<'_>, w: usize, h: usize) -> Vec<u32> {
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            out.push(surface.read_color(x, y).unwrap().to_u32());
        }
    }
    out
}

fn diff_count(a: &[u32], b: &[u32]) -> usize {
    a.iter().zip(b).filter(|(x, y)| x != y).count()
}

fn surface(w: usize, h: usize) -> Surface<'static> {
    let memory = vec![0u8; w * h * 4].into_boxed_slice();
    // SAFETY: the leaked memory has the exact stride/height contract and is
    // owned by the test for its lifetime.
    let memory: &'static mut [u8] = Box::leak(memory);
    unsafe { Surface::new(memory, w, h, w * 4, PixelLayout::Bgrx32) }
}

#[test]
fn navigate_html_titles_links_history_reload_and_scroll() {
    let store = Rc::new(RefCell::new(Store::default()));
    let mut driver = MockDriver::new(store);
    let mut browser = Browser::new();
    assert_eq!(browser.state(), LoadState::Idle);
    assert_eq!(browser.page_text(), "");

    assert!(browser.navigate("example.test"));
    assert_eq!(browser.state(), LoadState::Connecting);
    assert_eq!(browser.current_url(), "http://example.test/");
    assert_eq!(browser.address(), "http://example.test/");
    assert_eq!(browser.history_len(), 1);
    assert!(!browser.can_back());
    assert!(!browser.can_forward());

    // First poll delivers headers; second delivers the first body chunk, so
    // the Connecting -> Receiving status transitions are real.
    browser.poll(&mut driver);
    assert_eq!(browser.state(), LoadState::Receiving);
    assert_eq!(browser.response_status(), Some(200));
    browser.poll(&mut driver);
    assert_eq!(browser.state(), LoadState::Receiving);
    assert!(browser.page_text_received() > 0);
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.title(), "Example Test Page");
    let text = browser.page_text();
    assert!(text.contains("RustOS Browser Test"), "{text:?}");
    assert!(text.contains("Hello & welcome — русский текст"), "{text:?}");
    assert!(text.contains("First item"));
    assert!(text.contains("Download report"));
    assert!(!text.contains("NEVER_SHOW_SCRIPT"));
    assert!(!text.contains("color: red"));
    assert_eq!(browser.link_count(), 3);
    assert_eq!(browser.link_text(0), Some("Next page"));
    assert_eq!(browser.link_url(0), Some("/next"));
    assert_eq!(browser.link_text(1), Some("Download report"));
    assert_eq!(browser.link_url(1), Some("/files/report.bin"));
    assert!(browser.link_is_download(1));
    assert!(!browser.link_is_download(0));
    assert!(browser.status_line().as_str().starts_with("Done"));

    // Scroll a long second page via keyboard and wheel.
    browser.navigate("http://example.test/next");
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.title(), "Second Page");
    assert_eq!(browser.history_len(), 2);
    assert!(browser.can_back());
    assert_eq!(browser.scroll_top_row(), 0);
    let viewport = browser.page_viewport(VIEW);
    assert!(viewport.total_rows > viewport.visible_rows);
    assert!(browser.handle_key(BrowserKey::PageDown, false, false, VIEW));
    assert!(browser.scroll_top_row() > 0);
    assert!(browser.handle_wheel(-1, VIEW));
    assert!(browser.handle_key(BrowserKey::Home, false, false, VIEW));
    assert_eq!(browser.scroll_top_row(), 0);
    assert!(browser.handle_key(BrowserKey::End, false, false, VIEW));
    assert!(browser.scroll_top_row() > 0);
    assert!(!browser.handle_key(BrowserKey::End, false, false, VIEW));

    // Back/Forward use history and restore the right documents.
    assert!(browser.back());
    pump(&mut browser, &mut driver);
    assert_eq!(browser.current_url(), "http://example.test/");
    assert_eq!(browser.title(), "Example Test Page");
    assert!(browser.can_forward());
    assert!(browser.forward());
    pump(&mut browser, &mut driver);
    assert_eq!(browser.title(), "Second Page");
    assert!(browser.reload());
    pump(&mut browser, &mut driver);
    assert_eq!(browser.title(), "Second Page");
    assert_eq!(browser.history_len(), 2);

    // Relative link resolution and navigation by activating a link.
    assert!(browser.back());
    pump(&mut browser, &mut driver);
    assert_eq!(browser.link_url(2), Some("relative.html"));
    assert!(browser.activate_link(2));
    assert_eq!(browser.current_url(), "http://example.test/relative.html");
    pump(&mut browser, &mut driver);
    assert_eq!(browser.title(), "Relative");
    assert!(browser.page_text().contains("Resolved relative link page"));
}

#[test]
fn address_bar_editing_redirects_errors_and_cancel() {
    let store = Rc::new(RefCell::new(Store::default()));
    let mut driver = MockDriver::new(store);
    let mut browser = Browser::new();

    // Ctrl+L focuses/selects the address field; typing replaces it.
    assert!(browser.handle_key(BrowserKey::Char(0x0c), false, true, VIEW));
    assert!(browser.is_editing_address());
    for byte in b"example.test/redirect" {
        assert!(browser.handle_key(BrowserKey::Char(*byte), false, false, VIEW));
    }
    assert_eq!(browser.address(), "example.test/redirect");
    assert!(browser.handle_key(BrowserKey::Enter, false, false, VIEW));
    assert!(!browser.is_editing_address());
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.current_url(), "http://example.test/final");
    assert_eq!(browser.address(), "http://example.test/final");
    assert_eq!(browser.title(), "Final");
    assert!(browser.page_text().contains("Redirected final page"));

    // Escape while editing restores the committed URL.
    assert!(browser.handle_key(BrowserKey::Char(0x0c), false, true, VIEW));
    assert!(browser.handle_key(BrowserKey::Backspace, false, false, VIEW));
    assert!(browser.handle_key(BrowserKey::Escape, false, false, VIEW));
    assert_eq!(browser.address(), "http://example.test/final");
    assert!(!browser.is_editing_address());

    // DNS failure is reported and Retry reloads the same URL.
    assert!(browser.navigate("http://example.test/dns-fail"));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Failed);
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::Dns));
    assert_eq!(browser.error_detail(), "no such host");
    assert!(browser.page_text().is_empty());
    assert!(browser.status_line().as_str().contains("DNS"));

    // 404 headers produce an explicit HTTP status error.
    assert!(browser.navigate("http://example.test/404"));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Failed);
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::HttpStatus(404)));

    // Invalid/unsupported/too-long URLs never reach the driver.
    let begins_before = driver.begins.len();
    assert!(browser.navigate("ftp://example.test/file"));
    assert_eq!(browser.state(), LoadState::Failed);
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::UnsupportedScheme));
    assert!(browser.navigate("http://[bad host"));
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::InvalidUrl));
    let huge = format!("http://example.test/{}", "a".repeat(MAX_URL_BYTES + 20));
    assert!(browser.navigate(&huge));
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::UrlTooLong));
    pump(&mut browser, &mut driver);
    assert_eq!(driver.begins.len(), begins_before);

    // Timeout error from the driver.
    assert!(browser.navigate("http://example.test/timeout"));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Failed);
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::Timeout));

    // Slow page: partial content arrives, then cancellation aborts it.
    browser.navigate("http://example.test/next");
    browser.poll(&mut driver); // headers
    browser.poll(&mut driver); // first chunk
    assert_eq!(browser.state(), LoadState::Receiving);
    let partial = browser.page_text_received();
    assert!(partial > 0);
    assert!(browser.cancel());
    assert_eq!(browser.state(), LoadState::Cancelled);
    assert!(!browser.is_loading());
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Cancelled);
    assert!(browser.page_text_received() <= partial + 300);
    assert!(!driver.canceled.is_empty());
    // Reload after cancellation works.
    assert!(browser.reload());
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert!(browser.title() == "Second Page");

    // Synchronous begin() error path.
    assert!(browser.navigate("http://example.test/begin-fail"));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Failed);
    assert_eq!(browser.error_kind(), Some(BrowserErrorKind::Connect));
}

#[test]
fn real_download_saves_exact_bytes_opens_in_files_and_survives_restart() {
    let store = Rc::new(RefCell::new(Store::default()));
    let mut driver = MockDriver::new(store.clone());
    let mut browser = Browser::new();

    browser.navigate("http://example.test/");
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.link_text(1), Some("Download report"));
    assert!(browser.link_is_download(1));

    // Activate the download link: fetch through the driver and persist via
    // the exchange-like store.
    assert!(browser.activate_link(1));
    pump(&mut browser, &mut driver);
    let downloads = browser.downloads();
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[0].state, DownloadState::Saved);
    assert_eq!(downloads[0].name.as_str(), "report.bin");
    assert_eq!(downloads[0].saved_path.as_str(), "Downloads/report.bin");
    let expected = download_payload("report.bin");
    assert_eq!(downloads[0].received, expected.len() as u64);
    assert_eq!(downloads[0].total, Some(expected.len() as u64));
    assert_eq!(store.borrow().files.len(), 1);
    assert_eq!(store.borrow().files[0].bytes, expected);
    assert_eq!(store.borrow().files[0].path, "Downloads/report.bin");
    assert!(browser.status_line().as_str().contains("Download saved"));

    // Open in Files request carries the saved path/name.
    assert!(browser.open_download_in_files(0));
    let open = browser.take_open_in_files().expect("open in files request");
    assert_eq!(open.file.as_str(), "report.bin");
    assert_eq!(open.path.as_str(), "Downloads/report.bin");
    assert!(browser.take_open_in_files().is_none());

    // A cancelled download never reports a saved file and leaves no partial.
    assert!(browser.download_url("http://example.test/files/slow.bin"));
    browser.poll(&mut driver); // headers
    browser.poll(&mut driver); // progress 1
    assert!(browser.active_download().is_some());
    assert!(browser.cancel());
    pump(&mut browser, &mut driver);
    let slow = browser
        .downloads()
        .iter()
        .find(|d| d.name.as_str() == "slow.bin")
        .expect("slow entry");
    assert_eq!(slow.state, DownloadState::Cancelled);
    assert!(!store.borrow().files.iter().any(|f| f.name == "slow.bin"));
    assert!(slow.saved_path.is_empty());

    // Storage failure is reported on the download entry.
    assert!(browser.download_url("http://example.test/files/fail.bin"));
    pump(&mut browser, &mut driver);
    let failed = browser
        .downloads()
        .iter()
        .find(|d| d.name.as_str() == "fail.bin")
        .expect("failed entry");
    assert_eq!(failed.state, DownloadState::Failed);
    assert!(failed.error.as_str().contains("full")
        || failed.error.as_str().contains("Downloads"));

    // Restart the browser/driver with the same persistent store: downloading
    // the same URL again is collision-safe and both files keep exact bytes.
    let mut browser2 = Browser::new();
    let mut driver2 = MockDriver::new(store.clone());
    browser2.navigate("http://example.test/");
    pump(&mut browser2, &mut driver2);
    assert!(browser2.activate_link(1));
    pump(&mut browser2, &mut driver2);
    assert_eq!(browser2.downloads().len(), 1);
    assert_eq!(browser2.downloads()[0].state, DownloadState::Saved);
    assert_eq!(browser2.downloads()[0].name.as_str(), "report-1.bin");
    assert_eq!(
        browser2.downloads()[0].saved_path.as_str(),
        "Downloads/report-1.bin"
    );
    let files = &store.borrow().files;
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].bytes, expected);
    assert_eq!(files[1].bytes, expected);
    assert_ne!(files[0].name, files[1].name);
    assert!(browser2.open_download_in_files(0));
    let open2 = browser2.take_open_in_files().unwrap();
    assert_eq!(open2.file.as_str(), "report-1.bin");
}

#[test]
fn narrow_window_and_dirty_clipping_render_programmatically() {
    let store = Rc::new(RefCell::new(Store::default()));
    let mut driver = MockDriver::new(store);
    let mut browser = Browser::new();
    browser.navigate("http://example.test/");
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);

    let w = 680usize;
    let h = 460usize;
    let mut full_surface = surface(w, h);
    full_surface.fill(SENTINEL);
    browser.paint(&mut full_surface, VIEW, VIEW);
    // Outside bounds remains the sentinel; inside has painted pixels.
    for y in 0..h {
        for x in 0..w {
            let inside = x >= VIEW.x
                && x < VIEW.right()
                && y >= VIEW.y
                && y < VIEW.bottom();
            let px = full_surface.read_color(x, y).unwrap().to_u32();
            if !inside {
                assert_eq!(px, SENTINEL.to_u32(), "leak at {x},{y}");
            }
        }
    }
    let reference = snapshot(&full_surface, w, h);
    assert!(reference
        .iter()
        .any(|&p| p != 0xfcfdff && p != SENTINEL.to_u32()));
    // Full widget touches only its bounds.
    assert_eq!(full_surface.read_color(0, 0).unwrap(), SENTINEL);

    // Partial dirty redraws must equal the full redraw inside dirty and leave
    // every pixel outside dirty untouched.
    let dirty_cases = [
        Rect::default(),
        Rect::new(0, 0, 4, 4), // outside bounds
        Rect::new(VIEW.x + 10, VIEW.y + 6, 90, 28), // toolbar
        Rect::new(VIEW.x + 180, VIEW.y + 50, 2, 18), // tiny caret/address area
        Rect::new(VIEW.x + 60, VIEW.y + 150, 180, 20), // one text row
        Rect::new(VIEW.x, VIEW.y, VIEW.w, VIEW.h), // whole widget
        Rect::new(0, 0, w, h), // larger than bounds
    ];
    for dirty in dirty_cases {
        let mut partial = surface(w, h);
        partial.fill(SENTINEL);
        browser.paint(&mut partial, VIEW, dirty);
        let clipped = VIEW.intersect(&dirty).intersect(&Rect::new(0, 0, w, h));
        for y in 0..h {
            for x in 0..w {
                let got = partial.read_color(x, y).unwrap().to_u32();
                let inside = !clipped.is_empty()
                    && x >= clipped.x
                    && x < clipped.right()
                    && y >= clipped.y
                    && y < clipped.bottom();
                if inside {
                    assert_eq!(got, reference[y * w + x], "dirty mismatch at {x},{y}");
                } else {
                    assert_eq!(got, SENTINEL.to_u32(), "leak outside dirty at {x},{y}");
                }
            }
        }
    }

    // Focused address-bar rendering differs from the unfocused state.
    let before = snapshot(&full_surface, w, h);
    assert!(browser.focus_address());
    assert!(browser.handle_key(BrowserKey::Char(b'x'), false, false, VIEW));
    full_surface.fill(SENTINEL);
    browser.paint(&mut full_surface, VIEW, VIEW);
    let after = snapshot(&full_surface, w, h);
    assert!(diff_count(&before, &after) > 4);

    // Narrow window: still inside bounds and opens the downloads panel.
    browser.navigate("http://example.test/");
    pump(&mut browser, &mut driver);
    assert!(browser.activate_link(1));
    pump(&mut browser, &mut driver);
    assert!(browser.toggle_downloads());
    let narrow = Rect::new(5, 5, 260, 190);
    let mut narrow_surface = surface(290, 220);
    narrow_surface.fill(SENTINEL);
    browser.paint(&mut narrow_surface, narrow, narrow);
    for y in 0..220usize {
        for x in 0..290usize {
            let inside = x >= narrow.x
                && x < narrow.right()
                && y >= narrow.y
                && y < narrow.bottom();
            if !inside {
                assert_eq!(
                    narrow_surface.read_color(x, y).unwrap().to_u32(),
                    SENTINEL.to_u32(),
                    "narrow leak at {x},{y}"
                );
            }
        }
    }
    let panel_pixels = snapshot(&narrow_surface, 290, 220);
    assert!(panel_pixels.iter().any(|&p| p == 0xffffff));

    // Error page, idle page and empty page paint without touching outside.
    let idle = Browser::new();
    idle.paint(&mut narrow_surface, narrow, narrow);
    assert_eq!(idle.state(), LoadState::Idle);
    assert!(browser.navigate("http://example.test/dns-fail"));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Failed);
    narrow_surface.fill(SENTINEL);
    browser.paint(&mut narrow_surface, narrow, narrow);
    let error_pixels = snapshot(&narrow_surface, 290, 220);
    assert!(diff_count(&panel_pixels, &error_pixels) > 100);
}

#[test]
fn bounded_downloads_cancel_evicted_active_transfer_and_keep_driver_error_reason() {
    let store = Rc::new(RefCell::new(Store::default()));
    let mut driver = MockDriver::new(store.clone());
    let mut browser = Browser::new();
    for index in 0..MAX_DOWNLOADS {
        assert!(browser.download_url(&format!("http://example.test/files/part{index}.bin")));
    }
    assert_eq!(browser.downloads().len(), MAX_DOWNLOADS);
    assert_eq!(browser.downloads()[0].id, 1);
    // The seventh entry evicts the oldest bounded row; its staged transfer
    // must be cancelled in the host instead of being orphaned.
    assert!(browser.download_url("http://example.test/files/seven.bin"));
    assert_eq!(browser.downloads().len(), MAX_DOWNLOADS);
    assert!(!browser.downloads().iter().any(|entry| entry.id == 1));
    browser.poll(&mut driver);
    assert!(driver.canceled.contains(&1));

    // A synchronous driver.begin failure keeps a useful reason in the error
    // page/status instead of claiming the whole network driver is missing.
    let mut second = Browser::new();
    let mut second_driver = MockDriver::new(store.clone());
    assert!(second.navigate("http://example.test/begin-fail"));
    pump(&mut second, &mut second_driver);
    assert_eq!(second.state(), LoadState::Failed);
    assert_eq!(second.error_kind(), Some(BrowserErrorKind::Connect));
    assert_eq!(second.error_detail(), "Connection failed");

    // A failed download must not leak its HTTP status into the page status.
    let mut third = Browser::new();
    let mut third_driver = MockDriver::new(store);
    assert!(third.download_url("http://example.test/404"));
    pump(&mut third, &mut third_driver);
    let failed = third.downloads().first().expect("404 download entry");
    assert_eq!(failed.state, DownloadState::Failed);
    assert_eq!(failed.error.as_str(), "HTTP status 404");
    assert!(third.error_kind().is_none());
}

#[test]
fn formatted_document_uses_noscript_spacing_scripts_lists_and_rules() {
    let store = Rc::new(RefCell::new(Store::default()));
    let mut driver = MockDriver::new(store);
    let mut browser = Browser::new();
    assert!(browser.navigate("http://example.test/formatted"));
    pump(&mut browser, &mut driver);
    assert_eq!(browser.state(), LoadState::Ready);
    assert_eq!(browser.title(), "Формат");
    let text = browser.page_text();
    assert!(text.contains("Title\n\nSubtitle\n\nSection"), "{text:?}");
    assert!(text.contains("  Hello Привет — [other script] Advertising About"), "{text:?}");
    assert!(text.contains("Enable JavaScript"), "{text:?}");
    assert!(text.contains("- one\n- two"), "{text:?}");
    assert!(text.contains("1. first\n2. second"), "{text:?}");
    assert!(text.contains("> Quote"), "{text:?}");
    assert!(text.contains("----------------"), "{text:?}");
    assert!(text.contains("[pic]"), "{text:?}");
    assert!(text.contains("A B\nC D"), "{text:?}");
    assert!(!text.contains("secret_script"), "{text:?}");
    assert_eq!(browser.link_count(), 2);
    assert_eq!(browser.link_text(0), Some("Advertising"));
    assert_eq!(browser.link_text(1), Some("About"));
    assert_eq!(browser.link_url(0), Some("/a"));
    assert_eq!(browser.link_url(1), Some("/b"));
}
