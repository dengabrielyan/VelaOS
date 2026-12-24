// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-browser` — an embeddable, allocator-free browser widget and
//! download manager for RustOS.
//!
//! The crate owns the browser state machine, streaming HTML subset parser,
//! readable page layout, address/history/scroll/link handling, download
//! manager and Lumen renderer. Network I/O and guest file persistence are
//! supplied by a [`BrowserDriver`] (the kernel adapter uses `rustos-web-client`
//! and `rustos-exchange`), so the state machine is fully host-testable.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

mod geometry;
mod html;
mod layout;
mod render;
mod text;
mod url;

#[cfg(feature = "web-client")]
extern crate alloc;
#[cfg(feature = "web-client")]
mod web_driver;

use core::cell::Cell;
use core::fmt::Write as _;

use rustos_console::surface::Surface;
use rustos_console::Rect;

pub use text::Text;
#[cfg(feature = "web-client")]
pub use web_driver::WebClientDriver;

use html::{Document, HtmlParser};
use url::UrlError;

pub const MAX_URL_BYTES: usize = 256;
pub const MAX_TITLE_BYTES: usize = 160;
pub const MAX_PAGE_TEXT_BYTES: usize = 24 * 1024;
pub const MAX_LINK_URL_BYTES: usize = 4096;
pub const MAX_LINKS: usize = 48;
pub const MAX_STYLE_SPANS: usize = 96;
pub const MAX_TAG_BYTES: usize = 384;
pub const MAX_HISTORY: usize = 12;
pub const MAX_DOWNLOADS: usize = 6;
pub const MAX_NAME_BYTES: usize = 96;
pub const MAX_PATH_BYTES: usize = 192;
pub const MAX_ERROR_BYTES: usize = 192;
pub const MAX_STATUS_BYTES: usize = 192;
pub const MAX_DOWNLOAD_ERROR_BYTES: usize = 128;
pub const WHEEL_ROWS: usize = 3;

/// Pending driver commands queued between frames.  Six downloads can each
/// need a cancel when the bounded manager evicts an active entry, plus the
/// active navigation reload/cancel and new fetch.
const COMMAND_QUEUE: usize = 16;

/// Page loading state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// Nothing requested yet.
    Idle,
    /// Request queued/started, waiting for response headers.
    Connecting,
    /// Headers received, body chunks are being parsed.
    Receiving,
    /// Response completed successfully.
    Ready,
    /// The active navigation was cancelled; partial text may remain.
    Cancelled,
    /// The active navigation failed; see [`Browser::error_kind`].
    Failed,
}

/// High-level failure categories reported by the browser/driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserErrorKind {
    InvalidUrl,
    UnsupportedScheme,
    UrlTooLong,
    Dns,
    Connect,
    Timeout,
    Tls,
    HttpStatus(u16),
    TooLarge,
    Storage,
    Network,
    Cancelled,
    Other,
}

impl BrowserErrorKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::InvalidUrl => "Invalid URL",
            Self::UnsupportedScheme => "Unsupported URL scheme",
            Self::UrlTooLong => "URL is too long",
            Self::Dns => "DNS lookup failed",
            Self::Connect => "Connection failed",
            Self::Timeout => "Connection timed out",
            Self::Tls => "TLS certificate/security error",
            Self::HttpStatus(_) => "HTTP error",
            Self::TooLarge => "Response is too large",
            Self::Storage => "Could not save download",
            Self::Network => "Network error",
            Self::Cancelled => "Cancelled",
            Self::Other => "Request failed",
        }
    }
}

/// Download entry state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadState {
    Active,
    Saved,
    Cancelled,
    Failed,
}

/// One entry in the download manager.
#[derive(Clone, Copy)]
pub struct DownloadInfo {
    pub id: u32,
    pub state: DownloadState,
    pub name: Text<MAX_NAME_BYTES>,
    pub saved_path: Text<MAX_PATH_BYTES>,
    pub received: u64,
    pub total: Option<u64>,
    pub error: Text<MAX_DOWNLOAD_ERROR_BYTES>,
}

impl DownloadInfo {
    const EMPTY: Self = Self {
        id: 0,
        state: DownloadState::Active,
        name: Text::new(),
        saved_path: Text::new(),
        received: 0,
        total: None,
        error: Text::new(),
    };
}

/// Keyboard event consumed by [`Browser::handle_key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserKey {
    Char(u8),
    Backspace,
    Delete,
    Enter,
    Escape,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Tab,
}

/// Request kind sent to the host driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchKind {
    Navigate,
    Download,
}

/// Complete request description queued by the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FetchCommand {
    pub id: u32,
    pub kind: FetchKind,
    /// Request URL without `#fragment`.
    pub url: Text<MAX_URL_BYTES>,
    /// Sanitised suggested filename for downloads (empty for navigation).
    pub suggested_name: Text<MAX_NAME_BYTES>,
}

/// Command consumed by the host driver in [`Browser::poll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserCommand {
    Fetch(FetchCommand),
    Cancel(u32),
}

/// Error returned synchronously by [`BrowserDriver::begin`].
pub type DriverError = BrowserErrorKind;

/// Host-side web client adapter contract.
///
/// `begin` receives an owned request descriptor; the driver must later report
/// events through the [`DriverSink`] passed to [`BrowserDriver::poll`]. For a
/// download the driver streams bytes through `rustos-web-client` into the
/// `rustos-exchange` Downloads sink and reports `on_download_progress` /
/// `on_download_finished`; a cancelled or failed download must clean up its
/// partial file and call `on_failed` with `Cancelled`/storage error.
pub trait BrowserDriver {
    fn begin(&mut self, request: &FetchCommand) -> Result<(), DriverError>;
    fn cancel(&mut self, id: u32);
    fn poll(&mut self, sink: &mut dyn DriverSink) -> bool;
}

/// Events pushed from the host driver into the browser state machine.
pub trait DriverSink {
    fn on_headers(
        &mut self,
        id: u32,
        status: u16,
        final_url: &str,
        content_type: &str,
        content_length: Option<u64>,
    );
    fn on_chunk(&mut self, id: u32, data: &[u8]);
    fn on_finished(&mut self, id: u32);
    fn on_failed(&mut self, id: u32, kind: BrowserErrorKind, detail: &str);
    fn on_download_progress(&mut self, id: u32, received: u64, total: Option<u64>);
    fn on_download_finished(&mut self, id: u32, filename: &str, saved_path: &str, size: u64);
}

/// Request to switch the desktop's Files window to the Downloads folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenInFiles {
    pub file: Text<MAX_NAME_BYTES>,
    pub path: Text<MAX_PATH_BYTES>,
}

/// Page viewport selected by `bounds`, useful for tests and host status logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageViewport {
    pub cols: usize,
    pub top_row: usize,
    pub total_rows: usize,
    pub visible_rows: usize,
}

/// Deterministic clickable rectangles for a client rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowserLayout {
    pub toolbar: Rect,
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    pub address: Rect,
    pub go: Rect,
    pub download_button: Rect,
    pub downloads_button: Rect,
    pub content: Rect,
    pub footer: Rect,
    pub page: Rect,
    pub scrollbar: Rect,
    pub visible_rows: usize,
    pub cols: usize,
}

/// Cached line/wrap measurements for immutable paint and viewport queries.
#[derive(Clone, Copy)]
struct PaintCache {
    total_cols: usize,
    total_rows: usize,
    top_cols: usize,
    top_row: usize,
    top_byte: usize,
}

impl PaintCache {
    const fn empty() -> Self {
        Self {
            total_cols: 0,
            total_rows: 0,
            top_cols: 0,
            top_row: 0,
            top_byte: 0,
        }
    }
}

/// Browser widget state.
pub struct Browser {
    doc: Document,
    parser: HtmlParser,
    state: LoadState,
    error_kind: Option<BrowserErrorKind>,
    error_detail: Text<MAX_ERROR_BYTES>,
    notice: Text<MAX_STATUS_BYTES>,
    current_url: Text<MAX_URL_BYTES>,
    address: Text<MAX_URL_BYTES>,
    address_cursor: usize,
    editing_address: bool,
    address_select_all: bool,
    history: [Text<MAX_URL_BYTES>; MAX_HISTORY],
    history_len: usize,
    history_index: usize,
    next_request_id: u32,
    nav_request: Option<u32>,
    downloads: [DownloadInfo; MAX_DOWNLOADS],
    download_count: usize,
    downloads_open: bool,
    commands: [Option<BrowserCommand>; COMMAND_QUEUE],
    command_count: usize,
    open_in_files: Option<OpenInFiles>,
    // Cached page layout for scroll/navigation.
    layout_valid: bool,
    layout_cols: usize,
    layout_total_rows: usize,
    top_row: usize,
    top_byte: usize,
    // Interior-mutable cache so `&self` paint/viewport calls after a load do
    // not rescan a large page on every tiny dirty repaint.
    paint_cache: Cell<PaintCache>,
    // Progress metadata for the current response.
    received: u64,
    content_length: Option<u64>,
    response_status: Option<u16>,
    poll_dirty: bool,
}

impl Default for Browser {
    fn default() -> Self {
        Self::new()
    }
}

impl Browser {
    pub const fn new() -> Self {
        Self {
            doc: Document::new(),
            parser: HtmlParser::new(),
            state: LoadState::Idle,
            error_kind: None,
            error_detail: Text::new(),
            notice: Text::new(),
            current_url: Text::new(),
            address: Text::new(),
            address_cursor: 0,
            editing_address: false,
            address_select_all: false,
            history: [Text::new(); MAX_HISTORY],
            history_len: 0,
            history_index: 0,
            next_request_id: 1,
            nav_request: None,
            downloads: [DownloadInfo::EMPTY; MAX_DOWNLOADS],
            download_count: 0,
            downloads_open: false,
            commands: [None; COMMAND_QUEUE],
            command_count: 0,
            open_in_files: None,
            layout_valid: false,
            layout_cols: 0,
            layout_total_rows: 0,
            top_row: 0,
            top_byte: 0,
            paint_cache: Cell::new(PaintCache::empty()),
            received: 0,
            content_length: None,
            response_status: None,
            poll_dirty: false,
        }
    }

    // ------------------------------------------------------------------
    // Public state accessors
    // ------------------------------------------------------------------

    pub fn state(&self) -> LoadState {
        self.state
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.state, LoadState::Connecting | LoadState::Receiving)
    }

    pub fn error_kind(&self) -> Option<BrowserErrorKind> {
        self.error_kind
    }

    pub fn error_detail(&self) -> &str {
        self.error_detail.as_str()
    }

    pub fn current_url(&self) -> &str {
        self.current_url.as_str()
    }

    pub fn address(&self) -> &str {
        self.address.as_str()
    }

    pub fn address_cursor(&self) -> usize {
        self.address_cursor
    }

    pub fn is_editing_address(&self) -> bool {
        self.editing_address
    }

    pub fn title(&self) -> &str {
        self.doc.title.as_str()
    }

    pub fn page_text(&self) -> &str {
        self.doc.text()
    }

    pub fn page_truncated(&self) -> bool {
        self.doc.truncated
    }

    pub fn link_count(&self) -> usize {
        self.doc.links().len()
    }

    pub fn link_url(&self, index: usize) -> Option<&str> {
        self.doc.links().get(index).map(|l| self.doc.link_url(l))
    }

    pub fn link_text(&self, index: usize) -> Option<&str> {
        let link = self.doc.links().get(index)?;
        self.doc
            .text()
            .get(link.text_start as usize..link.text_end as usize)
    }

    pub fn link_is_download(&self, index: usize) -> bool {
        self.doc.links().get(index).is_some_and(|l| l.download)
    }

    pub fn downloads(&self) -> &[DownloadInfo] {
        &self.downloads[..self.download_count]
    }

    pub fn downloads_open(&self) -> bool {
        self.downloads_open
    }

    pub fn active_download(&self) -> Option<&DownloadInfo> {
        self.downloads[..self.download_count]
            .iter()
            .find(|d| d.state == DownloadState::Active)
    }

    pub fn can_back(&self) -> bool {
        self.history_index > 0 && self.history_len > 0
    }

    pub fn can_forward(&self) -> bool {
        self.history_len > 0 && self.history_index + 1 < self.history_len
    }

    pub fn history_len(&self) -> usize {
        self.history_len
    }

    pub fn scroll_top_row(&self) -> usize {
        self.top_row
    }

    pub fn page_text_received(&self) -> u64 {
        self.received
    }

    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    pub fn response_status(&self) -> Option<u16> {
        self.response_status
    }

    pub fn take_open_in_files(&mut self) -> Option<OpenInFiles> {
        self.open_in_files.take()
    }

    /// Current page viewport for `bounds`. Caches wrap measurements without
    /// changing scroll state, so repeated queries are cheap.
    pub fn page_viewport(&self, bounds: Rect) -> PageViewport {
        let g = geometry::geometry(bounds);
        let total = self.cached_total_rows(g.cols);
        let max_top = total.saturating_sub(g.visible_rows.max(1));
        PageViewport {
            cols: g.cols,
            top_row: self.top_row.min(max_top),
            total_rows: total,
            visible_rows: g.visible_rows.min(total),
        }
    }

    /// Stable widget geometry for `bounds` (used by the shell, QA and tests).
    pub fn layout(&self, bounds: Rect) -> BrowserLayout {
        let g = geometry::geometry(bounds);
        BrowserLayout {
            toolbar: g.toolbar,
            back: g.back,
            forward: g.forward,
            reload: g.reload,
            address: g.address,
            go: g.go,
            download_button: g.download_btn,
            downloads_button: g.downloads_btn,
            content: g.content,
            footer: g.footer,
            page: g.page,
            scrollbar: g.scrollbar,
            visible_rows: g.visible_rows,
            cols: g.cols,
        }
    }

    pub fn downloads_panel_rect(&self, bounds: Rect) -> Rect {
        geometry::downloads_panel(geometry::geometry(bounds), self.download_count)
    }

    pub fn download_row_rect(&self, bounds: Rect, index: usize) -> Rect {
        if index >= self.download_count {
            return Rect::default();
        }
        let g = geometry::geometry(bounds);
        let panel = geometry::downloads_panel(g, self.download_count);
        geometry::downloads_row(panel, index)
    }

    pub fn download_action_rect(&self, bounds: Rect, index: usize) -> Rect {
        let row = self.download_row_rect(bounds, index);
        if row.is_empty() {
            Rect::default()
        } else {
            geometry::downloads_action_button(row)
        }
    }

    pub fn retry_button_rect(&self, bounds: Rect) -> Rect {
        geometry::retry_button(geometry::geometry(bounds))
    }

    /// Human-readable status footer text for host logs/tests.
    pub fn status_line(&self) -> Text<MAX_STATUS_BYTES> {
        let mut out = Text::new();
        if let Some(kind) = self.error_kind {
            let _ = write!(out, "{}", kind.label());
            if let BrowserErrorKind::HttpStatus(code) = kind {
                let _ = write!(out, " {}", code);
            }
            if !self.error_detail.is_empty() {
                let _ = write!(out, ": {}", self.error_detail.as_str());
            }
        } else if self.state == LoadState::Connecting {
            let _ = write!(out, "Connecting to {}...", self.current_url.as_str());
        } else if self.state == LoadState::Receiving {
            if let Some(total) = self.content_length.filter(|&t| t > 0) {
                let percent = (self.received.saturating_mul(100) / total).min(100);
                let _ = write!(out, "Loading {}... {}%", self.current_url.as_str(), percent);
            } else {
                let _ = write!(out, "Receiving {}... {} bytes", self.current_url.as_str(), self.received);
            }
        } else if let Some(download) = self.active_download() {
            let _ = write!(out, "Downloading {}", download.name.as_str());
            if let Some(total) = download.total.filter(|&t| t > 0) {
                let percent = (download.received.saturating_mul(100) / total).min(100);
                let _ = write!(out, "... {}%", percent);
            } else {
                let _ = write!(out, "... {} bytes", download.received);
            }
        } else if !self.notice.is_empty() {
            out.set(self.notice.as_str());
        } else if self.state == LoadState::Cancelled {
            out.set("Cancelled");
        } else if self.state == LoadState::Failed {
            out.set(self.error_kind.map_or("Request failed", |k| k.label()));
        } else if self.state == LoadState::Ready {
            if self.doc.truncated {
                out.set("Done (page truncated at preview limit)");
            } else {
                out.set("Done");
            }
        } else {
            out.set("Ready");
        }
        out
    }

    // ------------------------------------------------------------------
    // Addressing, history and navigation
    // ------------------------------------------------------------------

    fn reset_page_state(&mut self) {
        self.doc.reset();
        self.parser.reset();
        self.error_kind = None;
        self.error_detail.clear();
        self.notice.clear();
        self.layout_valid = false;
        self.layout_cols = 0;
        self.layout_total_rows = 0;
        self.top_row = 0;
        self.top_byte = 0;
        self.paint_cache.set(PaintCache::empty());
        self.received = 0;
        self.content_length = None;
        self.response_status = None;
    }

    fn queue_command(&mut self, command: BrowserCommand) {
        if self.command_count < self.commands.len() {
            self.commands[self.command_count] = Some(command);
            self.command_count += 1;
        }
    }

    fn pop_command(&mut self) -> Option<BrowserCommand> {
        if self.command_count == 0 {
            return None;
        }
        let command = self.commands[0].take();
        for i in 1..self.command_count {
            self.commands[i - 1] = self.commands[i];
        }
        self.command_count -= 1;
        command
    }

    fn alloc_request_id(&mut self) -> u32 {
        let id = self.next_request_id;
        let next = id.wrapping_add(1);
        self.next_request_id = if next == 0 { 1 } else { next };
        id
    }

    fn url_error_kind(error: UrlError) -> BrowserErrorKind {
        match error {
            UrlError::Empty | UrlError::Invalid => BrowserErrorKind::InvalidUrl,
            UrlError::UnsupportedScheme => BrowserErrorKind::UnsupportedScheme,
            UrlError::TooLong => BrowserErrorKind::UrlTooLong,
        }
    }

    fn show_url_error(&mut self, error: UrlError, input: &str) -> bool {
        self.reset_page_state();
        if let Some(old) = self.nav_request.take() {
            self.queue_command(BrowserCommand::Cancel(old));
        }
        self.error_kind = Some(Self::url_error_kind(error));
        self.error_detail.set(input);
        self.state = LoadState::Failed;
        self.editing_address = false;
        self.address_select_all = false;
        self.address.set(input);
        self.address_cursor = self.address.len();
        self.poll_dirty = true;
        true
    }

    pub fn set_url(&mut self, text: &str) -> bool {
        if self.address.as_str() == text {
            return false;
        }
        self.address.set(text);
        self.address_cursor = self.address.len();
        self.address_select_all = false;
        true
    }

    pub fn focus_address(&mut self) -> bool {
        let changed = !self.editing_address
            || self.address.as_str() != self.current_url.as_str()
            || !self.address_select_all;
        self.editing_address = true;
        self.address.set(self.current_url.as_str());
        self.address_cursor = self.address.len();
        self.address_select_all = true;
        self.poll_dirty = true;
        changed
    }

    fn blur_address(&mut self) -> bool {
        if !self.editing_address && self.address.as_str() == self.current_url.as_str() {
            return false;
        }
        self.editing_address = false;
        self.address_select_all = false;
        self.address.set(self.current_url.as_str());
        self.address_cursor = self.address.len();
        true
    }

    pub fn navigate(&mut self, input: &str) -> bool {
        let base = if self.current_url.is_empty() {
            None
        } else {
            Some(self.current_url.as_str())
        };
        let normalized = match url::normalize(input, base) {
            Ok(url) => url,
            Err(error) => return self.show_url_error(error, input),
        };
        self.editing_address = false;
        self.address_select_all = false;
        self.address.set(normalized.as_str());
        self.address_cursor = self.address.len();

        // Same-document fragment navigation does not perform another fetch.
        if let (Some(hash), Some(base_url)) = (normalized.as_str().find('#'), base) {
            let target = &normalized.as_str()[..hash];
            let current_no_frag = url::request_url(base_url);
            if target == current_no_frag {
                self.current_url.set(normalized.as_str());
                if self.history_len > 0 {
                    self.history[self.history_index].set(normalized.as_str());
                }
                self.top_row = 0;
                self.top_byte = 0;
                self.layout_valid = false;
                self.paint_cache.set(PaintCache::empty());
                self.poll_dirty = true;
                return true;
            }
        }
        self.navigate_normalized(normalized.as_str(), true)
    }

    fn navigate_normalized(&mut self, url: &str, record_history: bool) -> bool {
        if let Some(old) = self.nav_request.take() {
            self.queue_command(BrowserCommand::Cancel(old));
        }
        if record_history {
            self.push_history(url);
        } else if self.history_len > 0 {
            self.history[self.history_index].set(url);
        }
        self.current_url.set(url);
        self.address.set(url);
        self.address_cursor = self.address.len();
        self.editing_address = false;
        self.address_select_all = false;
        self.reset_page_state();
        self.state = LoadState::Connecting;
        let id = self.alloc_request_id();
        self.nav_request = Some(id);
        self.queue_command(BrowserCommand::Fetch(FetchCommand {
            id,
            kind: FetchKind::Navigate,
            url: Text::from_str_checked(url::request_url(url)),
            suggested_name: Text::new(),
        }));
        self.poll_dirty = true;
        true
    }

    fn push_history(&mut self, url: &str) {
        if self.history_len == 0 {
            self.history[0].set(url);
            self.history_len = 1;
            self.history_index = 0;
            return;
        }
        self.history_len = (self.history_index + 1).min(self.history_len);
        if self.history[self.history_index].as_str() == url {
            return;
        }
        if self.history_len < MAX_HISTORY {
            self.history[self.history_len].set(url);
            self.history_len += 1;
            self.history_index = self.history_len - 1;
        } else {
            for i in 1..MAX_HISTORY {
                self.history[i - 1] = self.history[i];
            }
            self.history[MAX_HISTORY - 1].set(url);
            self.history_index = MAX_HISTORY - 1;
        }
    }

    fn update_final_url(&mut self, final_url: &str) {
        if final_url.is_empty() {
            return;
        }
        let Ok(normalized) = url::normalize(final_url, None) else {
            return;
        };
        let text = normalized.as_str();
        if self.current_url.as_str() == text {
            return;
        }
        self.current_url.set(text);
        if !self.editing_address {
            self.address.set(text);
            self.address_cursor = self.address.len();
        }
        if self.history_len > 0 {
            self.history[self.history_index].set(text);
        }
    }

    pub fn reload(&mut self) -> bool {
        let source = if self.state == LoadState::Failed || self.current_url.is_empty() {
            Text::<MAX_URL_BYTES>::from_str_checked(self.address.as_str())
        } else {
            Text::<MAX_URL_BYTES>::from_str_checked(self.current_url.as_str())
        };
        if source.is_empty() {
            return false;
        }
        let base = if self.current_url.is_empty() {
            None
        } else {
            Some(self.current_url.as_str())
        };
        let normalized = match url::normalize(source.as_str(), base) {
            Ok(url) => url,
            Err(error) => return self.show_url_error(error, source.as_str()),
        };
        if let Some(old) = self.nav_request.take() {
            self.queue_command(BrowserCommand::Cancel(old));
        }
        self.editing_address = false;
        self.address_select_all = false;
        self.navigate_normalized(normalized.as_str(), false)
    }

    pub fn back(&mut self) -> bool {
        if !self.can_back() {
            return false;
        }
        self.history_index -= 1;
        let url = self.history[self.history_index];
        self.navigate_normalized(url.as_str(), false)
    }

    pub fn forward(&mut self) -> bool {
        if !self.can_forward() {
            return false;
        }
        self.history_index += 1;
        let url = self.history[self.history_index];
        self.navigate_normalized(url.as_str(), false)
    }

    pub fn cancel(&mut self) -> bool {
        if let Some(id) = self.nav_request.take() {
            self.queue_command(BrowserCommand::Cancel(id));
            self.state = LoadState::Cancelled;
            self.error_kind = None;
            self.notice.set("Cancelled");
            self.poll_dirty = true;
            return true;
        }
        if let Some(index) = self
            .downloads[..self.download_count]
            .iter()
            .position(|d| d.state == DownloadState::Active)
        {
            return self.cancel_download_by_id(self.downloads[index].id);
        }
        false
    }

    // ------------------------------------------------------------------
    // Downloads
    // ------------------------------------------------------------------

    fn add_download(&mut self, id: u32, name: &str) -> usize {
        if self.download_count == MAX_DOWNLOADS {
            let evicted = self.downloads[0];
            if evicted.state == DownloadState::Active {
                // The bounded manager is dropping the oldest row. Tell the
                // host to abort its staged transfer as well, otherwise the
                // orphaned transfer could still publish a file the UI no
                // longer tracks.
                self.queue_command(BrowserCommand::Cancel(evicted.id));
            }
            for i in 1..MAX_DOWNLOADS {
                self.downloads[i - 1] = self.downloads[i];
            }
            self.download_count -= 1;
        }
        let index = self.download_count;
        self.downloads[index] = DownloadInfo::EMPTY;
        self.downloads[index].id = id;
        self.downloads[index].state = DownloadState::Active;
        self.downloads[index].name.set(name);
        self.download_count += 1;
        index
    }

    fn find_download(&self, id: u32) -> Option<usize> {
        self.downloads[..self.download_count]
            .iter()
            .position(|d| d.id == id)
    }

    fn start_download_resolved(&mut self, url: &str, name_hint: Option<&str>) -> bool {
        let id = self.alloc_request_id();
        let suggested = match name_hint {
            Some(name) if !name.is_empty() => sanitize_name_hint(name),
            _ => url::suggested_filename(url),
        };
        self.add_download(id, suggested.as_str());
        self.queue_command(BrowserCommand::Fetch(FetchCommand {
            id,
            kind: FetchKind::Download,
            url: Text::from_str_checked(url::request_url(url)),
            suggested_name: suggested,
        }));
        self.notice.clear();
        self.poll_dirty = true;
        true
    }

    pub fn download_current(&mut self) -> bool {
        if self.current_url.is_empty() {
            return false;
        }
        let url = Text::<MAX_URL_BYTES>::from_str_checked(url::request_url(self.current_url.as_str()));
        self.start_download_resolved(url.as_str(), None)
    }

    pub fn download_url(&mut self, input: &str) -> bool {
        let base = if self.current_url.is_empty() {
            None
        } else {
            Some(self.current_url.as_str())
        };
        let url = match url::normalize(input, base) {
            Ok(url) => url,
            Err(error) => {
                let id = self.alloc_request_id();
                let index = self.add_download(id, "download.bin");
                self.downloads[index].state = DownloadState::Failed;
                self.downloads[index].error.set(Self::url_error_kind(error).label());
                self.downloads_open = true;
                self.poll_dirty = true;
                return true;
            }
        };
        self.start_download_resolved(url.as_str(), None)
    }

    fn cancel_download_by_id(&mut self, id: u32) -> bool {
        let Some(index) = self.find_download(id) else {
            return false;
        };
        if self.downloads[index].state != DownloadState::Active {
            return false;
        }
        self.downloads[index].state = DownloadState::Cancelled;
        self.queue_command(BrowserCommand::Cancel(id));
        self.poll_dirty = true;
        true
    }

    pub fn toggle_downloads(&mut self) -> bool {
        if self.download_count == 0 && !self.downloads_open {
            return false;
        }
        self.downloads_open = !self.downloads_open;
        self.poll_dirty = true;
        true
    }

    pub fn open_download_in_files(&mut self, index: usize) -> bool {
        let Some(info) = self.downloads.get(index).copied() else {
            return false;
        };
        if info.state != DownloadState::Saved {
            return false;
        }
        let mut path = Text::<MAX_PATH_BYTES>::new();
        if info.saved_path.is_empty() {
            path.set("Downloads/");
            path.push_str(info.name.as_str());
        } else {
            path.set(info.saved_path.as_str());
        }
        self.open_in_files = Some(OpenInFiles {
            file: info.name,
            path,
        });
        self.poll_dirty = true;
        true
    }

    pub fn cancel_download(&mut self, index: usize) -> bool {
        let Some(info) = self.downloads.get(index).copied() else {
            return false;
        };
        self.cancel_download_by_id(info.id)
    }

    // ------------------------------------------------------------------
    // Driver events / polling
    // ------------------------------------------------------------------

    pub fn on_headers(
        &mut self,
        id: u32,
        status: u16,
        final_url: &str,
        _content_type: &str,
        content_length: Option<u64>,
    ) {
        if self.nav_request == Some(id) {
            self.response_status = Some(status);
            self.content_length = content_length;
            if !final_url.is_empty() {
                self.update_final_url(final_url);
            }
            if status >= 400 || (300..400).contains(&status) {
                self.nav_request = None;
                self.state = LoadState::Failed;
                self.error_kind = Some(BrowserErrorKind::HttpStatus(status));
                let _ = write!(self.error_detail, "HTTP status {}", status);
                self.poll_dirty = true;
            } else {
                self.state = LoadState::Receiving;
                self.poll_dirty = true;
            }
            return;
        }
        if let Some(index) = self.find_download(id) {
            if self.downloads[index].state == DownloadState::Active {
                if status >= 400 || (300..400).contains(&status) {
                    self.downloads[index].state = DownloadState::Failed;
                    let mut detail = Text::<MAX_DOWNLOAD_ERROR_BYTES>::new();
                    let _ = write!(detail, "HTTP status {}", status);
                    self.downloads[index].error.set(detail.as_str());
                    self.poll_dirty = true;
                } else {
                    self.downloads[index].total = content_length;
                    self.poll_dirty = true;
                }
            }
        }
    }

    pub fn on_chunk(&mut self, id: u32, data: &[u8]) {
        if self.nav_request == Some(id)
            && matches!(self.state, LoadState::Connecting | LoadState::Receiving)
        {
            if self.state == LoadState::Connecting {
                self.state = LoadState::Receiving;
            }
            let before = self.doc.text_len();
            self.parser.feed(&mut self.doc, data);
            if self.doc.text_len() != before {
                self.layout_valid = false;
                self.paint_cache.set(PaintCache::empty());
            }
            self.received = self.received.saturating_add(data.len() as u64);
            self.poll_dirty = true;
            return;
        }
        if let Some(index) = self.find_download(id) {
            if self.downloads[index].state == DownloadState::Active {
                self.downloads[index].received =
                    self.downloads[index].received.saturating_add(data.len() as u64);
                self.poll_dirty = true;
            }
        }
    }

    pub fn on_finished(&mut self, id: u32) {
        if self.nav_request == Some(id) {
            self.parser.finish(&mut self.doc);
            self.layout_valid = false;
            self.paint_cache.set(PaintCache::empty());
            self.nav_request = None;
            self.state = LoadState::Ready;
            self.error_kind = None;
            self.error_detail.clear();
            self.notice.clear();
            self.poll_dirty = true;
        }
    }

    pub fn on_failed(&mut self, id: u32, kind: BrowserErrorKind, detail: &str) {
        if self.nav_request == Some(id) {
            self.nav_request = None;
            self.state = LoadState::Failed;
            self.error_kind = Some(kind);
            self.error_detail.set(detail);
            if self.error_detail.is_empty() {
                self.error_detail.set(kind.label());
            }
            self.poll_dirty = true;
            return;
        }
        if let Some(index) = self.find_download(id) {
            if self.downloads[index].state == DownloadState::Active {
                self.downloads[index].state = DownloadState::Failed;
                self.downloads[index].error.set(detail);
                if self.downloads[index].error.is_empty() {
                    self.downloads[index].error.set(kind.label());
                }
                self.poll_dirty = true;
            }
        }
    }

    pub fn on_download_progress(&mut self, id: u32, received: u64, total: Option<u64>) {
        if let Some(index) = self.find_download(id) {
            if self.downloads[index].state == DownloadState::Active {
                self.downloads[index].received = received;
                if total.is_some() {
                    self.downloads[index].total = total;
                }
                self.poll_dirty = true;
            }
        }
    }

    pub fn on_download_finished(
        &mut self,
        id: u32,
        filename: &str,
        saved_path: &str,
        size: u64,
    ) {
        let Some(index) = self.find_download(id) else {
            return;
        };
        if self.downloads[index].state != DownloadState::Active {
            return;
        }
        if !filename.is_empty() {
            self.downloads[index].name.set(filename);
        }
        if !saved_path.is_empty() {
            self.downloads[index].saved_path.set(saved_path);
        }
        self.downloads[index].state = DownloadState::Saved;
        self.downloads[index].received = size;
        self.downloads[index].total = Some(size);
        self.downloads[index].error.clear();
        self.notice.set("Download saved: ");
        self.notice.push_str(self.downloads[index].name.as_str());
        self.poll_dirty = true;
    }

    /// Flush queued driver commands and poll the host driver for events.
    pub fn poll(&mut self, driver: &mut dyn BrowserDriver) -> bool {
        let mut changed = false;
        while let Some(command) = self.pop_command() {
            match command {
                BrowserCommand::Cancel(id) => driver.cancel(id),
                BrowserCommand::Fetch(request) => {
                    if let Err(kind) = driver.begin(&request) {
                        self.on_failed(request.id, kind, kind.label());
                        changed = true;
                    }
                }
            }
        }
        self.poll_dirty = false;
        driver.poll(self);
        changed |= self.poll_dirty;
        self.poll_dirty = false;
        changed
    }

    // ------------------------------------------------------------------
    // Page layout / scrolling
    // ------------------------------------------------------------------

    fn ensure_layout(&mut self, cols: usize) -> usize {
        let cols = cols.max(1);
        if self.layout_valid && self.layout_cols == cols {
            return self.layout_total_rows;
        }
        let text = self.doc.text();
        let total = layout::total_rows(text, cols);
        if self.layout_valid && self.layout_cols != cols {
            let anchor = self.top_byte;
            self.top_row = layout::row_for_byte(text, cols, anchor);
        } else {
            self.top_row = self.top_row.min(total.saturating_sub(1));
        }
        self.layout_cols = cols;
        self.layout_total_rows = total;
        self.layout_valid = true;
        self.top_row = self
            .top_row
            .min(total.saturating_sub(1));
        self.top_byte = layout::row_start_byte(text, cols, self.top_row);
        self.paint_cache.set(PaintCache {
            total_cols: cols,
            total_rows: total,
            top_cols: cols,
            top_row: self.top_row,
            top_byte: self.top_byte,
        });
        total
    }

    fn visible_rows_for(bounds: Rect) -> usize {
        geometry::geometry(bounds).visible_rows.max(1)
    }

    fn scroll_rows(&mut self, bounds: Rect, delta: i32) -> bool {
        if delta == 0 || self.doc.text().is_empty() {
            return false;
        }
        let g = geometry::geometry(bounds);
        if g.visible_rows == 0 {
            return false;
        }
        let total = self.ensure_layout(g.cols);
        let max_top = total.saturating_sub(g.visible_rows);
        let target = if delta > 0 {
            self.top_row.saturating_add(delta as usize)
        } else {
            self.top_row.saturating_sub(delta.unsigned_abs() as usize)
        }
        .min(max_top);
        if target == self.top_row {
            return false;
        }
        self.top_row = target;
        self.top_byte = layout::row_start_byte(self.doc.text(), g.cols, target);
        let cache = self.paint_cache.get();
        self.paint_cache.set(PaintCache {
            top_cols: g.cols,
            top_row: target,
            top_byte: self.top_byte,
            ..cache
        });
        self.poll_dirty = true;
        true
    }

    pub fn handle_wheel(&mut self, wheel: i8, bounds: Rect) -> bool {
        if wheel == 0 {
            return false;
        }
        let rows = -(wheel as i32).saturating_mul(WHEEL_ROWS as i32);
        self.scroll_rows(bounds, rows)
    }

    fn scroll_to_row(&mut self, bounds: Rect, target: usize) -> bool {
        if self.doc.text().is_empty() {
            return false;
        }
        let g = geometry::geometry(bounds);
        if g.visible_rows == 0 {
            return false;
        }
        let total = self.ensure_layout(g.cols);
        let max_top = total.saturating_sub(g.visible_rows);
        let target = target.min(max_top);
        if target == self.top_row {
            return false;
        }
        self.top_row = target;
        self.top_byte = layout::row_start_byte(self.doc.text(), g.cols, target);
        let cache = self.paint_cache.get();
        self.paint_cache.set(PaintCache {
            top_cols: g.cols,
            top_row: target,
            top_byte: self.top_byte,
            ..cache
        });
        self.poll_dirty = true;
        true
    }

    // ------------------------------------------------------------------
    // Keyboard and pointer input
    // ------------------------------------------------------------------

    fn address_prev_boundary(&self, mut pos: usize) -> usize {
        let bytes = self.address.as_bytes();
        if pos == 0 {
            return 0;
        }
        pos = (pos - 1).min(bytes.len().saturating_sub(1));
        while pos > 0 && (bytes[pos] & 0xC0) == 0x80 {
            pos -= 1;
        }
        pos
    }

    fn address_next_boundary(&self, pos: usize) -> usize {
        let bytes = self.address.as_bytes();
        if pos >= bytes.len() {
            return bytes.len();
        }
        let mut next = pos + 1;
        while next < bytes.len() && (bytes[next] & 0xC0) == 0x80 {
            next += 1;
        }
        next
    }

    fn address_remove_range(&mut self, start: usize, end: usize) {
        let bytes = self.address.as_bytes();
        if start >= end || end > bytes.len() {
            return;
        }
        let mut temp = Text::<MAX_URL_BYTES>::new();
        for &b in &bytes[..start] {
            temp.push_byte(b);
        }
        for &b in &bytes[end..] {
            temp.push_byte(b);
        }
        self.address = temp;
        self.address_cursor = start;
    }

    fn address_insert(&mut self, byte: u8) {
        if byte < 0x20 || byte > 0x7e {
            return;
        }
        let bytes = self.address.as_bytes();
        let cursor = self.address_cursor.min(bytes.len());
        let mut temp = Text::<MAX_URL_BYTES>::new();
        for &b in &bytes[..cursor] {
            temp.push_byte(b);
        }
        if !temp.push_byte(byte) {
            return;
        }
        for &b in &bytes[cursor..] {
            if !temp.push_byte(b) {
                return;
            }
        }
        self.address = temp;
        self.address_cursor = cursor + 1;
    }

    fn commit_address(&mut self) -> bool {
        self.editing_address = false;
        self.address_select_all = false;
        let input = Text::<MAX_URL_BYTES>::from_str_checked(self.address.as_str());
        self.navigate(input.as_str())
    }

    pub fn handle_key(
        &mut self,
        key: BrowserKey,
        _shift: bool,
        ctrl: bool,
        bounds: Rect,
    ) -> bool {
        if ctrl {
            match key {
                BrowserKey::Char(0x0c) => {
                    // Ctrl+L: focus/select the address field.
                    self.focus_address();
                    return true;
                }
                BrowserKey::Char(0x12) => return self.reload(),
                BrowserKey::Char(0x04) => return self.download_current(),
                _ => {}
            }
        }

        if self.editing_address {
            match key {
                BrowserKey::Char(byte @ 0x20..=0x7e) if !ctrl => {
                    if self.address_select_all {
                        self.address.clear();
                        self.address_cursor = 0;
                        self.address_select_all = false;
                    }
                    self.address_insert(byte);
                    self.poll_dirty = true;
                    true
                }
                BrowserKey::Backspace => {
                    if self.address_select_all {
                        self.address.clear();
                        self.address_cursor = 0;
                        self.address_select_all = false;
                        self.poll_dirty = true;
                        true
                    } else if self.address_cursor > 0 {
                        let prev = self.address_prev_boundary(self.address_cursor);
                        let cursor = self.address_cursor;
                        self.address_remove_range(prev, cursor);
                        self.poll_dirty = true;
                        true
                    } else {
                        false
                    }
                }
                BrowserKey::Delete => {
                    if self.address_select_all {
                        self.address.clear();
                        self.address_cursor = 0;
                        self.address_select_all = false;
                        self.poll_dirty = true;
                        true
                    } else if self.address_cursor < self.address.len() {
                        let next = self.address_next_boundary(self.address_cursor);
                        let cursor = self.address_cursor;
                        self.address_remove_range(cursor, next);
                        self.poll_dirty = true;
                        true
                    } else {
                        false
                    }
                }
                BrowserKey::Left => {
                    if self.address_select_all {
                        self.address_select_all = false;
                        self.address_cursor = 0;
                        true
                    } else {
                        let prev = self.address_prev_boundary(self.address_cursor);
                        let changed = prev != self.address_cursor;
                        self.address_cursor = prev;
                        changed
                    }
                }
                BrowserKey::Right => {
                    if self.address_select_all {
                        self.address_select_all = false;
                        self.address_cursor = self.address.len();
                        true
                    } else {
                        let next = self.address_next_boundary(self.address_cursor);
                        let changed = next != self.address_cursor;
                        self.address_cursor = next;
                        changed
                    }
                }
                BrowserKey::Home => {
                    self.address_select_all = false;
                    if self.address_cursor != 0 {
                        self.address_cursor = 0;
                        true
                    } else {
                        false
                    }
                }
                BrowserKey::End => {
                    self.address_select_all = false;
                    let end = self.address.len();
                    if self.address_cursor != end {
                        self.address_cursor = end;
                        true
                    } else {
                        false
                    }
                }
                BrowserKey::Enter => self.commit_address(),
                BrowserKey::Escape => {
                    self.editing_address = false;
                    self.address_select_all = false;
                    self.address.set(self.current_url.as_str());
                    self.address_cursor = self.address.len();
                    self.poll_dirty = true;
                    true
                }
                _ => false,
            }
        } else {
            match key {
                BrowserKey::Backspace | BrowserKey::Left => self.back(),
                BrowserKey::Right => self.forward(),
                BrowserKey::Up => self.scroll_rows(bounds, -1),
                BrowserKey::Down => self.scroll_rows(bounds, 1),
                BrowserKey::PageUp => {
                    let rows = Self::visible_rows_for(bounds).saturating_sub(1).max(1);
                    self.scroll_rows(bounds, -(rows as i32))
                }
                BrowserKey::PageDown => {
                    let rows = Self::visible_rows_for(bounds).saturating_sub(1).max(1);
                    self.scroll_rows(bounds, rows as i32)
                }
                BrowserKey::Home => self.scroll_to_row(bounds, 0),
                BrowserKey::End => self.scroll_to_row(bounds, usize::MAX),
                BrowserKey::Enter => {
                    if self.state == LoadState::Failed || self.state == LoadState::Cancelled {
                        let input = Text::<MAX_URL_BYTES>::from_str_checked(self.address.as_str());
                        self.navigate(input.as_str())
                    } else if self.current_url.is_empty() {
                        self.focus_address()
                    } else {
                        false
                    }
                }
                BrowserKey::Escape => {
                    if self.cancel() {
                        true
                    } else if self.downloads_open {
                        self.downloads_open = false;
                        self.poll_dirty = true;
                        true
                    } else {
                        false
                    }
                }
                BrowserKey::Tab | BrowserKey::Delete => false,
                BrowserKey::Char(_) => false,
            }
        }
    }

    fn link_at_byte(&self, byte: usize) -> Option<usize> {
        self.doc.links().iter().position(|link| {
            byte >= link.text_start as usize && byte < link.text_end as usize
        })
    }

    fn click_link(&mut self, x: i32, y: i32, g: geometry::Geometry) -> bool {
        if g.page.is_empty() || self.doc.text().is_empty() || self.doc.links().is_empty() {
            return false;
        }
        if x < g.page.x as i32
            || x >= g.page.right() as i32
            || y < g.page.y as i32
            || y >= g.page.bottom() as i32
        {
            return false;
        }
        let cols = g.cols;
        let total = self.ensure_layout(cols);
        if total == 0 {
            return false;
        }
        let row_in_view = (y as usize - g.page.y) / geometry::LINE_H;
        if row_in_view >= g.visible_rows {
            return false;
        }
        let row_index = self.top_row + row_in_view;
        if row_index >= total {
            return false;
        }
        let start = layout::row_start_byte(self.doc.text(), cols, row_index);
        let Some(row) = layout::next_row(self.doc.text(), cols, start) else {
            return false;
        };
        let col = ((x - g.page.x as i32) as usize) / geometry::ADVANCE.max(1) as usize;
        let Some(byte) = layout::byte_at_column(self.doc.text(), row, col) else {
            return false;
        };
        let Some(link_index) = self.link_at_byte(byte) else {
            return false;
        };
        self.activate_link(link_index)
    }

    pub fn activate_link(&mut self, link_index: usize) -> bool {
        let Some(link) = self.doc.links().get(link_index).copied() else {
            return false;
        };
        let href = Text::<MAX_URL_BYTES>::from_str_checked(self.doc.link_url(&link));
        if link.download {
            let base = if self.current_url.is_empty() {
                None
            } else {
                Some(self.current_url.as_str())
            };
            match url::normalize(href.as_str(), base) {
                Ok(resolved) => return self.start_download_resolved(resolved.as_str(), None),
                Err(error) => {
                    let id = self.alloc_request_id();
                    let index = self.add_download(id, "download.bin");
                    self.downloads[index].state = DownloadState::Failed;
                    self.downloads[index].error.set(Self::url_error_kind(error).label());
                    self.downloads_open = true;
                    self.poll_dirty = true;
                    return true;
                }
            }
        }
        self.navigate(href.as_str())
    }

    pub fn handle_click(&mut self, bounds: Rect, x: i32, y: i32) -> bool {
        let g = geometry::geometry(bounds);
        let contains = |rect: Rect| geometry::contains(rect, x, y);
        if contains(g.back) {
            return self.back();
        }
        if contains(g.forward) {
            return self.forward();
        }
        if contains(g.reload) {
            return if self.is_loading() {
                self.cancel()
            } else {
                self.reload()
            };
        }
        if contains(g.address) {
            self.focus_address();
            return true;
        }
        if contains(g.go) {
            return self.commit_address();
        }
        if contains(g.download_btn) {
            return self.download_current();
        }
        if contains(g.downloads_btn) {
            return self.toggle_downloads();
        }

        if self.downloads_open && self.download_count > 0 {
            let panel = geometry::downloads_panel(g, self.download_count);
            if contains(panel) {
                for index in 0..self.download_count {
                    let row = geometry::downloads_row(panel, index);
                    let action = geometry::downloads_action_button(row);
                    if contains(action) {
                        let state = self.downloads[index].state;
                        match state {
                            DownloadState::Active => {
                                let id = self.downloads[index].id;
                                return self.cancel_download_by_id(id);
                            }
                            DownloadState::Saved => return self.open_download_in_files(index),
                            _ => return false,
                        }
                    }
                }
                return false;
            }
            if contains(g.content) {
                self.downloads_open = false;
                self.poll_dirty = true;
                return true;
            }
        }

        if self.state == LoadState::Failed && contains(geometry::retry_button(g)) {
            let input = Text::<MAX_URL_BYTES>::from_str_checked(self.address.as_str());
            return self.navigate(input.as_str());
        }
        if contains(g.page) {
            if self.click_link(x, y, g) {
                return true;
            }
            return self.blur_address();
        }
        false
    }

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    pub fn paint(&self, surface: &mut Surface<'_>, bounds: Rect, dirty: Rect) {
        render::paint(self, surface, bounds, dirty);
    }

    /// Accessors used by the renderer.
    pub(crate) fn document(&self) -> &Document {
        &self.doc
    }

    pub(crate) fn address_select_all(&self) -> bool {
        self.address_select_all
    }

    pub(crate) fn cached_top_byte(&self, cols: usize) -> usize {
        let text = self.doc.text();
        if self.layout_valid && self.layout_cols == cols {
            self.top_byte
        } else {
            let mut cache = self.paint_cache.get();
            if cache.top_cols == cols && cache.top_row == self.top_row {
                return cache.top_byte;
            }
            let top_byte = layout::row_start_byte(text, cols, self.top_row);
            cache.top_cols = cols;
            cache.top_row = self.top_row;
            cache.top_byte = top_byte;
            self.paint_cache.set(cache);
            top_byte
        }
    }

    pub(crate) fn cached_total_rows(&self, cols: usize) -> usize {
        if self.layout_valid && self.layout_cols == cols {
            self.layout_total_rows
        } else {
            let mut cache = self.paint_cache.get();
            if cache.total_cols == cols {
                return cache.total_rows;
            }
            let total = layout::total_rows(self.doc.text(), cols);
            cache.total_cols = cols;
            cache.total_rows = total;
            self.paint_cache.set(cache);
            total
        }
    }

    pub(crate) fn layout_valid_for(&self, cols: usize) -> bool {
        self.layout_valid && self.layout_cols == cols
    }
}

impl DriverSink for Browser {
    fn on_headers(
        &mut self,
        id: u32,
        status: u16,
        final_url: &str,
        content_type: &str,
        content_length: Option<u64>,
    ) {
        Browser::on_headers(self, id, status, final_url, content_type, content_length);
    }

    fn on_chunk(&mut self, id: u32, data: &[u8]) {
        Browser::on_chunk(self, id, data);
    }

    fn on_finished(&mut self, id: u32) {
        Browser::on_finished(self, id);
    }

    fn on_failed(&mut self, id: u32, kind: BrowserErrorKind, detail: &str) {
        Browser::on_failed(self, id, kind, detail);
    }

    fn on_download_progress(&mut self, id: u32, received: u64, total: Option<u64>) {
        Browser::on_download_progress(self, id, received, total);
    }

    fn on_download_finished(&mut self, id: u32, filename: &str, saved_path: &str, size: u64) {
        Browser::on_download_finished(self, id, filename, saved_path, size);
    }
}

impl<const N: usize> Text<N> {
    fn from_str_checked(s: &str) -> Self {
        let mut out = Self::new();
        out.set(s);
        out
    }
}

fn sanitize_name_hint(name: &str) -> Text<MAX_NAME_BYTES> {
    let mut out = Text::new();
    for ch in name.chars() {
        if ch == '/' || ch == '\\' || ch == '\0' || ch.is_control() {
            continue;
        }
        let mapped = if ch == ' ' || ch == ':' || ch == '*' || ch == '?' || ch == '"' || ch == '<' || ch == '>' || ch == '|' {
            '_'
        } else {
            ch
        };
        if out.len() + mapped.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        out.push_char(mapped);
    }
    if out.is_empty() || out.as_str() == "." || out.as_str() == ".." {
        out.set("download.bin");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOUNDS: Rect = Rect::new(0, 0, 620, 420);

    fn load_page(browser: &mut Browser, html: &[u8]) {
        browser.navigate("http://example.test/");
        let id = browser.nav_request.expect("navigation request");
        browser.on_headers(
            id,
            200,
            "http://example.test/",
            "text/html",
            Some(html.len() as u64),
        );
        for chunk in html.chunks(31) {
            browser.on_chunk(id, chunk);
        }
        browser.on_finished(id);
    }

    fn link_point(browser: &Browser, link_index: usize) -> (i32, i32) {
        let g = geometry::geometry(BOUNDS);
        let link = browser.doc.links()[link_index];
        let text = browser.page_text();
        let start = link.text_start as usize;
        let row_index = layout::row_for_byte(text, g.cols, start);
        let row_start = layout::row_start_byte(text, g.cols, row_index);
        let row = layout::next_row(text, g.cols, row_start).unwrap();
        let col = text[row_start..start].chars().count();
        let x = g.page.x as i32 + (col as i32) * geometry::ADVANCE + 2;
        let y = g.page.y as i32
            + ((row_index.saturating_sub(browser.top_row)) * geometry::LINE_H
                + geometry::LINE_H / 2) as i32;
        assert!(byte_at_click(browser, g, x, y).is_some());
        let _ = row;
        (x, y)
    }

    fn byte_at_click(
        browser: &Browser,
        g: geometry::Geometry,
        x: i32,
        y: i32,
    ) -> Option<usize> {
        let cols = g.cols;
        let row_in_view = (y as usize).saturating_sub(g.page.y) / geometry::LINE_H;
        let row_index = browser.top_row + row_in_view;
        let start = layout::row_start_byte(browser.page_text(), cols, row_index);
        let row = layout::next_row(browser.page_text(), cols, start)?;
        let col = ((x - g.page.x as i32) as usize) / geometry::ADVANCE as usize;
        layout::byte_at_column(browser.page_text(), row, col)
    }

    #[test]
    fn mouse_clicks_route_links_toolbar_and_download_panel() {
        let mut browser = Browser::new();
        let html = b"<html><body><h1>Click test</h1>\
            <p><a href=\"/next\">Next page</a> and \
            <a href=\"/files/data.bin\" download>get data</a>.</p>\
            <p>Rest of the page.</p></body></html>";
        load_page(&mut browser, html);
        assert_eq!(browser.state(), LoadState::Ready);
        assert_eq!(browser.link_count(), 2);

        // Click the first link using coordinates computed from the real layout.
        let (x, y) = link_point(&browser, 0);
        assert!(browser.handle_click(BOUNDS, x, y));
        assert_eq!(browser.state(), LoadState::Connecting);
        assert_eq!(browser.current_url(), "http://example.test/next");
        let g = geometry::geometry(BOUNDS);
        assert!(browser.handle_click(
            BOUNDS,
            (g.reload.x + g.reload.w / 2) as i32,
            (g.reload.y + g.reload.h / 2) as i32,
        ));
        assert_eq!(browser.state(), LoadState::Cancelled);

        // Fresh page: click the download link.
        let mut browser = Browser::new();
        load_page(&mut browser, html);
        let (x, y) = link_point(&browser, 1);
        assert!(browser.handle_click(BOUNDS, x, y));
        assert_eq!(browser.downloads().len(), 1);
        assert_eq!(browser.downloads()[0].state, DownloadState::Active);
        assert_eq!(browser.downloads()[0].name.as_str(), "data.bin");
        let id = browser.downloads()[0].id;
        browser.on_download_progress(id, 4, Some(8));
        browser.on_download_finished(id, "data.bin", "Downloads/data.bin", 8);
        assert_eq!(browser.downloads()[0].state, DownloadState::Saved);

        // Open the downloads panel with the List button, then click Open.
        let g = geometry::geometry(BOUNDS);
        assert!(browser.handle_click(
            BOUNDS,
            (g.downloads_btn.x + g.downloads_btn.w / 2) as i32,
            (g.downloads_btn.y + g.downloads_btn.h / 2) as i32,
        ));
        assert!(browser.downloads_open());
        let panel = geometry::downloads_panel(g, browser.downloads().len());
        let row = geometry::downloads_row(panel, 0);
        let action = geometry::downloads_action_button(row);
        assert!(browser.handle_click(
            BOUNDS,
            (action.x + action.w / 2) as i32,
            (action.y + action.h / 2) as i32,
        ));
        let open = browser.take_open_in_files().expect("open files request");
        assert_eq!(open.file.as_str(), "data.bin");
        assert_eq!(open.path.as_str(), "Downloads/data.bin");

        // Clicking the address field focuses and selects it; clicking the page
        // outside links blurs back to the current URL.
        assert!(browser.handle_click(
            BOUNDS,
            (g.address.x + 20) as i32,
            (g.address.y + 10) as i32,
        ));
        assert!(browser.is_editing_address());
        assert!(browser.address_select_all());
        // The downloads panel is still open, so the first page click closes
        // it and the next click blurs the address field.
        assert!(browser.handle_click(BOUNDS, g.page.x as i32 + 2, g.page.y as i32 + 2));
        assert!(browser.handle_click(BOUNDS, g.page.x as i32 + 2, g.page.y as i32 + 2));
        assert!(!browser.is_editing_address());
        assert_eq!(browser.address(), "http://example.test/");
    }

    #[test]
    fn address_editor_cursor_and_unicode_safety() {
        let mut browser = Browser::new();
        browser.focus_address();
        for byte in b"example.test/a" {
            assert!(browser.handle_key(BrowserKey::Char(*byte), false, false, BOUNDS));
        }
        assert!(browser.handle_key(BrowserKey::Left, false, false, BOUNDS));
        assert!(browser.handle_key(BrowserKey::Char(b'X'), false, false, BOUNDS));
        assert_eq!(browser.address(), "example.test/Xa");
        assert!(browser.handle_key(BrowserKey::Home, false, false, BOUNDS));
        assert!(browser.handle_key(BrowserKey::Delete, false, false, BOUNDS));
        assert_eq!(browser.address(), "xample.test/Xa");
        assert!(browser.handle_key(BrowserKey::End, false, false, BOUNDS));
        assert!(browser.handle_key(BrowserKey::Backspace, false, false, BOUNDS));
        assert_eq!(browser.address(), "xample.test/X");
    }
}
