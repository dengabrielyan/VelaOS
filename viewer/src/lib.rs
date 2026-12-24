//! `rustos-viewer` - an embeddable read-only file viewer for RustOS.
//!
//! The widget is designed for the read-only FAT32/VFS path in `rustos-vfs`:
//! the caller reads a whole file into a buffer (heap or static memory) and
//! hands a slice to [`Viewer::reset`]. `Viewer` keeps no references to the
//! slice and allocates no temporary file buffer on the stack; it keeps its
//! bounded preview representation inline so it can live in a GUI state struct
//! or a kernel static without an allocator.
//!
//! Features:
//! * scrollable UTF-8 text with CRLF/CR and tab-stop normalization;
//! * glyph-metric, UTF-8/grapheme-safe soft wrapping that preserves the
//!   reading anchor on resize;
//! * case-insensitive ASCII substring search with next/previous result,
//!   active highlight and counts;
//! * explicit empty-file and preview-limit states;
//! * binary files shown as offset + hex + ASCII, with ASCII substring search;
//! * painting into a caller rectangle with a separate dirty clip on
//!   [`rustos_console::Surface`], using the Lumen light GUI palette;
//! * cached line count, wrapping checkpoints, viewport/row state and match
//!   ordinal so repeated viewports/paints and tiny dirty repaints avoid full
//!   scans of large files.
//!
//! No dependency on `rustos-gui`: the only dependencies are the local
//! `rustos-console` and `rustos-type` crates.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

mod layout;
mod render;

use rustos_console::surface::Surface;
use rustos_console::Rect;

/// Fixed preview capacity. Files above this limit or whose tab-expanded form
/// does not fit enter [`ViewerMode::Limit`] without copying bytes.
pub const MAX_FILE_BYTES: usize = 32 * 1024;
/// Maximum bytes in the find query.
pub const MAX_QUERY_BYTES: usize = 64;
/// Tab stop width in monospace character cells.
pub const TAB_WIDTH: usize = 4;
/// Lines moved per PS/2 IntelliMouse wheel notch.
pub const WHEEL_ROWS: usize = 3;
/// Height of the light toolbar strip.
pub const TOOLBAR_H: usize = 36;
/// Height of the footer strip when the viewport is tall enough.
pub const FOOTER_H: usize = 22;

/// Current presentation state of the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerMode {
    /// Zero-byte file.
    Empty,
    /// Valid UTF-8 text (normalized CRLF/CR and tabs).
    Text,
    /// Binary data rendered as offset + hex + ASCII.
    Binary,
    /// File or normalized preview exceeds [`MAX_FILE_BYTES`].
    Limit,
}

/// Why a file entered [`ViewerMode::Limit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitReason {
    /// Source slice was larger than [`MAX_FILE_BYTES`].
    FileTooLarge,
    /// Source fit, but CRLF/tab normalization needed more than the fixed
    /// preview buffer.
    NormalizedTooLarge,
}

/// A semantic key event consumed by [`Viewer::handle_key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// Open/focus the find field (GUI mapping: Ctrl+F, i.e. `Key::Char(0x06)`).
    Find,
    /// Select the next match, wrapping at EOF.
    FindNext,
    /// Select the previous match, wrapping at BOF.
    FindPrev,
    /// Printable ASCII typed into the active find field.
    Char(u8),
    Backspace,
    /// In the find field: next match when the query is non-empty.
    Enter,
    /// Clear the query and leave find mode.
    Escape,
}

/// Visible row range for a given bounds rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Viewport {
    /// First visible visual row, zero based.
    pub top_row: usize,
    /// Total visual rows at the current width.
    pub total_rows: usize,
    /// Number of visual rows that fit (clamped to `total_rows`).
    pub visible_rows: usize,
}

impl Viewport {
    /// Rows after the visible window.
    pub const fn rows_below(self) -> usize {
        self.total_rows
            .saturating_sub(self.top_row)
            .saturating_sub(self.visible_rows)
    }
}

/// Embeddable file viewer state.
///
/// The state owns a fixed-capacity preview buffer and query buffer; it never
/// stores a borrowed `&[u8]`. `reset` reads directly from its slice argument
/// into that storage without copying the file through a stack buffer.
pub struct Viewer {
    data: [u8; MAX_FILE_BYTES],
    data_len: usize,
    total_bytes: usize,
    mode: ViewerMode,
    limit_reason: Option<LimitReason>,
    line_count_cache: usize,
    layout_cache: layout::LayoutCache,
    top_byte: usize,
    query: [u8; MAX_QUERY_BYTES],
    query_len: usize,
    search_active: bool,
    search_origin: usize,
    match_count: usize,
    current_match: Option<usize>,
    current_ordinal: Option<usize>,
}

impl Default for Viewer {
    fn default() -> Self {
        Self::new()
    }
}

impl Viewer {
    /// Empty viewer in [`ViewerMode::Empty`].
    pub const fn new() -> Self {
        Self {
            data: [0; MAX_FILE_BYTES],
            data_len: 0,
            total_bytes: 0,
            mode: ViewerMode::Empty,
            limit_reason: None,
            line_count_cache: 0,
            layout_cache: layout::LayoutCache::new(),
            top_byte: 0,
            query: [0; MAX_QUERY_BYTES],
            query_len: 0,
            search_active: false,
            search_origin: 0,
            match_count: 0,
            current_match: None,
            current_ordinal: None,
        }
    }

    fn clear_state(&mut self) {
        self.data_len = 0;
        self.total_bytes = 0;
        self.mode = ViewerMode::Empty;
        self.limit_reason = None;
        self.line_count_cache = 0;
        self.layout_cache.invalidate();
        self.top_byte = 0;
        self.query_len = 0;
        self.search_active = false;
        self.search_origin = 0;
        self.match_count = 0;
        self.current_match = None;
        self.current_ordinal = None;
    }

    /// Consume a file slice, replacing all previous state.
    ///
    /// The slice is read synchronously; no reference is retained. Empty input
    /// enters [`ViewerMode::Empty`], oversized input enters
    /// [`ViewerMode::Limit`], valid UTF-8 text is normalized into the inline
    /// preview buffer, and other input is copied for hex + ASCII viewing.
    pub fn reset(&mut self, bytes: &[u8]) {
        self.clear_state();
        self.total_bytes = bytes.len();
        if bytes.is_empty() {
            return;
        }
        if bytes.len() > MAX_FILE_BYTES {
            self.mode = ViewerMode::Limit;
            self.limit_reason = Some(LimitReason::FileTooLarge);
            return;
        }
        if is_text(bytes) {
            if self.normalize_text(core::str::from_utf8(bytes).unwrap_or("")) {
                self.mode = ViewerMode::Text;
                self.line_count_cache = count_lines(self.normalized_text());
            } else {
                self.data_len = 0;
                self.mode = ViewerMode::Limit;
                self.limit_reason = Some(LimitReason::NormalizedTooLarge);
            }
        } else {
            self.data[..bytes.len()].copy_from_slice(bytes);
            self.data_len = bytes.len();
            self.mode = ViewerMode::Binary;
        }
    }

    /// Enter the limit state without needing a buffer large enough to hold an
    /// oversized file. Use after `Vfs::stat` reports `total_bytes` over
    /// [`MAX_FILE_BYTES`].
    pub fn reset_limit(&mut self, total_bytes: usize) {
        self.clear_state();
        self.total_bytes = total_bytes;
        self.mode = ViewerMode::Limit;
        self.limit_reason = Some(LimitReason::FileTooLarge);
    }

    fn normalize_text(&mut self, text: &str) -> bool {
        let mut out = 0usize;
        let mut column = 0usize;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    if out >= MAX_FILE_BYTES {
                        return false;
                    }
                    self.data[out] = b'\n';
                    out += 1;
                    column = 0;
                }
                '\n' => {
                    if out >= MAX_FILE_BYTES {
                        return false;
                    }
                    self.data[out] = b'\n';
                    out += 1;
                    column = 0;
                }
                '\t' => {
                    let spaces = TAB_WIDTH - (column % TAB_WIDTH);
                    if out + spaces > MAX_FILE_BYTES {
                        return false;
                    }
                    for _ in 0..spaces {
                        self.data[out] = b' ';
                        out += 1;
                    }
                    column += spaces;
                }
                _ => {
                    let mut encoded = [0u8; 4];
                    let bytes = ch.encode_utf8(&mut encoded).as_bytes();
                    if out + bytes.len() > MAX_FILE_BYTES {
                        return false;
                    }
                    self.data[out..out + bytes.len()].copy_from_slice(bytes);
                    out += bytes.len();
                    column += 1;
                }
            }
        }
        self.data_len = out;
        true
    }

    /// Current mode.
    pub fn mode(&self) -> ViewerMode {
        self.mode
    }

    /// Explanation for [`ViewerMode::Limit`], if in that state.
    pub fn limit_reason(&self) -> Option<LimitReason> {
        self.limit_reason
    }

    /// Original source size reported to [`Self::reset`] or
    /// [`Self::reset_limit`].
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Bytes kept in the inline preview buffer.
    pub fn stored_bytes(&self) -> usize {
        self.data_len
    }

    /// Reading anchor: byte offset of the row that was at the top when the
    /// viewport was last scrolled. Kept unchanged across width changes so the
    /// same text stays near the top after soft rewrapping.
    pub fn anchor_byte(&self) -> usize {
        self.top_byte
    }

    /// CRLF/CR/tab-normalized UTF-8 text for [`ViewerMode::Text`], otherwise
    /// an empty string. The returned borrow points into `Viewer`.
    pub fn normalized_text(&self) -> &str {
        if self.mode == ViewerMode::Text {
            core::str::from_utf8(&self.data[..self.data_len]).unwrap_or("")
        } else {
            ""
        }
    }

    fn raw_data(&self) -> &[u8] {
        if self.mode == ViewerMode::Binary {
            &self.data[..self.data_len]
        } else {
            &[]
        }
    }

    /// Logical line count in normalized text (zero outside text mode).
    pub fn line_count(&self) -> usize {
        if self.mode == ViewerMode::Text {
            self.line_count_cache
        } else {
            0
        }
    }

    /// Current find query. Always valid UTF-8 (keyboard input is ASCII).
    pub fn query(&self) -> &str {
        core::str::from_utf8(&self.query[..self.query_len]).unwrap_or("")
    }

    /// Whether the find field is focused.
    pub fn search_active(&self) -> bool {
        self.search_active
    }

    /// Number of substring matches for the current query.
    pub fn match_count(&self) -> usize {
        self.match_count
    }

    /// Byte offset in the preview buffer of the active match.
    pub fn current_match_offset(&self) -> Option<usize> {
        self.current_match
    }

    /// One-based ordinal of the active match.
    pub fn current_match_ordinal(&self) -> Option<usize> {
        self.current_match?;
        self.current_ordinal
    }

    /// Current search-input rectangle for a paint/navigation rectangle.
    ///
    /// Returns [`Rect::default`] for non-searchable modes (`Empty`, `Limit`)
    /// and when the window is too narrow/short for the search field.
    pub fn search_rect(&self, bounds: Rect) -> Rect {
        if !self.searchable() { return Rect::default(); }
        layout::Metrics::new(bounds, self.mode, 0).search_field(bounds)
    }

    /// Visible row range and total wrapped row count for `bounds`.
    ///
    /// Repeated calls at the same content width, height and anchor reuse the
    /// cached wrapping layout; changing the width rebuilds it once.
    pub fn viewport(&self, bounds: Rect) -> Viewport {
        let metrics = layout::Metrics::new(bounds, self.mode, self.line_count());
        self.viewport_rect_internal(metrics)
    }

    fn viewport_rect_internal(&self, metrics: layout::Metrics) -> Viewport {
        match self.mode {
            ViewerMode::Text => {
                let text = self.normalized_text();
                if text.is_empty() {
                    return Viewport::default();
                }
                self.layout_cache.viewport(
                    text,
                    metrics.content.w as i32,
                    metrics.visible_rows,
                    self.top_byte,
                )
            }
            ViewerMode::Binary => {
                let data = self.raw_data();
                if data.is_empty() {
                    return Viewport::default();
                }
                let bytes_per_row = layout::binary_bytes_per_row(metrics.content.w as i32);
                let total = data.len().div_ceil(bytes_per_row);
                let capacity = metrics.visible_rows.max(1);
                let max_top = total.saturating_sub(capacity);
                let top = (self.top_byte / bytes_per_row).min(max_top);
                Viewport {
                    top_row: top,
                    total_rows: total,
                    visible_rows: metrics.visible_rows.min(total),
                }
            }
            ViewerMode::Empty | ViewerMode::Limit => Viewport::default(),
        }
    }

    fn row_start_for_metrics(&self, metrics: layout::Metrics, row: usize) -> usize {
        let width = metrics.content.w as i32;
        match self.mode {
            ViewerMode::Text => {
                self.layout_cache
                    .row_start_byte(self.normalized_text(), width, row)
            }
            ViewerMode::Binary => {
                row.saturating_mul(layout::binary_bytes_per_row(width))
            }
            ViewerMode::Empty | ViewerMode::Limit => 0,
        }
    }

    pub(crate) fn row_walker_at<'a>(
        &self,
        text: &'a str,
        width_px: i32,
        row: usize,
    ) -> layout::RowWalker<'a> {
        self.layout_cache.walker_at_row(text, width_px, row)
    }

    fn row_for_byte(&self, text: &str, width_px: i32, byte: usize) -> usize {
        self.layout_cache.row_for_byte(text, width_px, byte)
    }

    fn scroll_to_row(&mut self, target: usize, bounds: Rect) -> bool {
        let metrics = layout::Metrics::new(bounds, self.mode, self.line_count());
        let viewport = self.viewport_rect_internal(metrics);
        if viewport.total_rows == 0 {
            return false;
        }
        let capacity = metrics.visible_rows.max(1);
        let max_top = viewport.total_rows.saturating_sub(capacity);
        let target = target.min(max_top);
        let changed = target != viewport.top_row;
        self.top_byte = self.row_start_for_metrics(metrics, target);
        changed
    }

    fn scroll_rows(&mut self, delta: i32, bounds: Rect) -> bool {
        if delta == 0 {
            return false;
        }
        let current = self.viewport(bounds).top_row;
        let target = if delta > 0 {
            current.saturating_add(delta as usize)
        } else {
            current.saturating_sub(delta.unsigned_abs() as usize)
        };
        self.scroll_to_row(target, bounds)
    }

    fn bytes_match_at(&self, start: usize) -> bool {
        let qlen = self.query_len;
        if qlen == 0 || start.saturating_add(qlen) > self.data_len {
            return false;
        }
        for i in 0..qlen {
            if !self.data[start + i].eq_ignore_ascii_case(&self.query[i]) {
                return false;
            }
        }
        true
    }

    fn refresh_search(&mut self, bounds: Rect, from_origin: bool) -> bool {
        let old_current = self.current_match;
        let qlen = self.query_len;
        if qlen == 0
            || qlen > self.data_len
            || !matches!(self.mode, ViewerMode::Text | ViewerMode::Binary)
        {
            self.match_count = 0;
            self.current_match = None;
            self.current_ordinal = None;
            return old_current.is_some();
        }
        let data_len = self.data_len;
        let origin = if from_origin {
            self.search_origin.min(data_len)
        } else {
            self.top_byte.min(data_len)
        };
        let mut count = 0usize;
        let mut first = None;
        let mut from_origin_match = None;
        let mut from_origin_ordinal = None;
        let mut index = 0usize;
        while index + qlen <= data_len {
            if self.bytes_match_at(index) {
                count += 1;
                if first.is_none() {
                    first = Some(index);
                }
                if from_origin_match.is_none() && index >= origin {
                    from_origin_match = Some(index);
                    from_origin_ordinal = Some(count);
                }
            }
            index += 1;
        }
        self.match_count = count;
        if from_origin_match.is_some() {
            self.current_match = from_origin_match;
            self.current_ordinal = from_origin_ordinal;
        } else if first.is_some() {
            self.current_match = first;
            self.current_ordinal = Some(1);
        } else {
            self.current_match = None;
            self.current_ordinal = None;
        }
        let mut changed = old_current != self.current_match;
        if self.current_match.is_some() && self.reveal_match(bounds) {
            changed = true;
        }
        changed
    }

    fn cycle_match(&mut self, forward: bool, bounds: Rect) -> bool {
        let qlen = self.query_len;
        let Some(current) = self.current_match else {
            return false;
        };
        if qlen == 0 || self.match_count == 0 {
            return false;
        }
        let data_len = self.data_len;
        let mut chosen = None;
        let mut chosen_ordinal = None;
        if forward {
            let mut first: Option<(usize, usize)> = None;
            let mut ordinal = 0usize;
            let mut index = 0usize;
            while index + qlen <= data_len {
                if self.bytes_match_at(index) {
                    ordinal += 1;
                    if first.is_none() {
                        first = Some((index, ordinal));
                    }
                    if index > current {
                        chosen = Some(index);
                        chosen_ordinal = Some(ordinal);
                        break;
                    }
                }
                index += 1;
            }
            if chosen.is_none() {
                if let Some((offset, ord)) = first {
                    chosen = Some(offset);
                    chosen_ordinal = Some(ord);
                }
            }
        } else {
            let mut last = None;
            let mut last_ordinal = 0usize;
            let mut before = None;
            let mut before_ordinal = 0usize;
            let mut ordinal = 0usize;
            let mut index = 0usize;
            while index + qlen <= data_len {
                if self.bytes_match_at(index) {
                    ordinal += 1;
                    last = Some(index);
                    last_ordinal = ordinal;
                    if index < current {
                        before = Some(index);
                        before_ordinal = ordinal;
                    }
                }
                index += 1;
            }
            if before.is_some() {
                chosen = before;
                chosen_ordinal = Some(before_ordinal);
            } else if last.is_some() {
                chosen = last;
                chosen_ordinal = Some(last_ordinal);
            }
        }
        let Some(offset) = chosen else {
            return false;
        };
        self.current_match = Some(offset);
        self.current_ordinal = chosen_ordinal;
        let revealed = self.reveal_match(bounds);
        current != offset || revealed
    }

    fn reveal_match(&mut self, bounds: Rect) -> bool {
        let Some(offset) = self.current_match else {
            return false;
        };
        let metrics = layout::Metrics::new(bounds, self.mode, self.line_count());
        let viewport = self.viewport_rect_internal(metrics);
        let capacity = metrics.visible_rows.max(1);
        let row = match self.mode {
            ViewerMode::Text => {
                self.row_for_byte(self.normalized_text(), metrics.content.w as i32, offset)
            }
            ViewerMode::Binary => {
                offset / layout::binary_bytes_per_row(metrics.content.w as i32)
            }
            ViewerMode::Empty | ViewerMode::Limit => return false,
        };
        let target = if row < viewport.top_row {
            row
        } else if row >= viewport.top_row.saturating_add(capacity) {
            row.saturating_add(1).saturating_sub(capacity)
        } else {
            viewport.top_row
        };
        self.scroll_to_row(target, bounds)
    }

    fn searchable(&self) -> bool {
        matches!(self.mode, ViewerMode::Text | ViewerMode::Binary)
    }

    fn pop_query_char(&mut self) -> bool {
        if self.query_len == 0 {
            return false;
        }
        let mut len = self.query_len - 1;
        while len > 0 && (self.query[len] & 0xC0) == 0x80 {
            len -= 1;
        }
        self.query_len = len;
        true
    }

    /// Consume one semantic key. Returns `true` when visible state changed and
    /// the caller should repaint the viewer rectangle.
    pub fn handle_key(&mut self, key: ViewerKey, bounds: Rect) -> bool {
        let metrics = layout::Metrics::new(bounds, self.mode, self.line_count());
        let page = metrics.visible_rows.max(1).saturating_sub(1).max(1);
        match key {
            ViewerKey::Up => self.scroll_rows(-1, bounds),
            ViewerKey::Down => self.scroll_rows(1, bounds),
            ViewerKey::PageUp => self.scroll_rows(-(page as i32), bounds),
            ViewerKey::PageDown => self.scroll_rows(page as i32, bounds),
            ViewerKey::Home => self.scroll_to_row(0, bounds),
            ViewerKey::End => {
                let viewport = self.viewport(bounds);
                let max_top = viewport
                    .total_rows
                    .saturating_sub(metrics.visible_rows.max(1));
                self.scroll_to_row(max_top, bounds)
            }
            ViewerKey::Find => {
                if !self.searchable() {
                    return false;
                }
                let changed = !self.search_active;
                self.search_active = true;
                if changed {
                    let viewport = self.viewport_rect_internal(metrics);
                    self.search_origin = self.row_start_for_metrics(metrics, viewport.top_row);
                }
                changed
            }
            ViewerKey::FindNext | ViewerKey::FindPrev => {
                if !self.searchable() {
                    return false;
                }
                if self.query_len == 0 {
                    let changed = !self.search_active;
                    self.search_active = true;
                    if changed {
                        let viewport = self.viewport_rect_internal(metrics);
                        self.search_origin =
                            self.row_start_for_metrics(metrics, viewport.top_row);
                    }
                    return changed;
                }
                self.cycle_match(matches!(key, ViewerKey::FindNext), bounds)
            }
            ViewerKey::Char(byte) => {
                if !self.search_active
                    || !self.searchable()
                    || !(0x20..=0x7e).contains(&byte)
                    || self.query_len >= MAX_QUERY_BYTES
                {
                    return false;
                }
                self.query[self.query_len] = byte;
                self.query_len += 1;
                self.refresh_search(bounds, true);
                true
            }
            ViewerKey::Backspace => {
                if !self.search_active || !self.pop_query_char() {
                    return false;
                }
                self.refresh_search(bounds, true);
                true
            }
            ViewerKey::Enter => {
                if self.query_len == 0 {
                    false
                } else {
                    self.cycle_match(true, bounds)
                }
            }
            ViewerKey::Escape => {
                let changed =
                    self.search_active || self.query_len > 0 || self.current_match.is_some();
                self.search_active = false;
                self.query_len = 0;
                self.match_count = 0;
                self.current_match = None;
                self.current_ordinal = None;
                changed
            }
        }
    }

    /// Consume one IntelliMouse wheel notch using the PS/2 sign convention:
    /// negative scrolls toward EOF, positive toward BOF; one notch is
    /// [`WHEEL_ROWS`] visual rows. Returns `true` if the viewport moved.
    pub fn handle_wheel(&mut self, wheel: i8, bounds: Rect) -> bool {
        if wheel == 0 {
            return false;
        }
        let rows = -(wheel as i32).saturating_mul(WHEEL_ROWS as i32);
        self.scroll_rows(rows, bounds)
    }

    /// Paint the viewer into `bounds`, touching only pixels inside
    /// `bounds ∩ dirty ∩ surface`.
    ///
    /// Passing any dirty sub-rectangle produces exactly the same pixels inside
    /// that sub-rectangle as a full repaint; pixels outside are untouched.
    pub fn paint(&self, surface: &mut Surface<'_>, bounds: Rect, dirty: Rect) {
        render::paint(self, surface, bounds, dirty);
    }
}

fn is_text(bytes: &[u8]) -> bool {
    let Ok(text) = core::str::from_utf8(bytes) else {
        return false;
    };
    text.chars().all(|ch| {
        matches!(ch, '\n' | '\r' | '\t') || !ch.is_control()
    })
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut lines = 1usize;
    for byte in text.bytes() {
        if byte == b'\n' {
            lines += 1;
        }
    }
    if text.ends_with('\n') {
        lines = lines.saturating_sub(1);
    }
    lines.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustos_console::gop::PixelLayout;

    #[test]
    fn constructor_is_const_for_static_and_fields() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Viewer>();

        const VIEWER: Viewer = Viewer::new();
        assert_eq!(VIEWER.mode(), ViewerMode::Empty);
        assert_eq!(VIEWER.total_bytes(), 0);
        assert_eq!(VIEWER.line_count(), 0);
        assert_eq!(VIEWER.viewport(Rect::new(0, 0, 400, 300)).total_rows, 0);

        static STATIC_VIEWER: Viewer = Viewer::new();
        assert_eq!(STATIC_VIEWER.mode(), ViewerMode::Empty);
        assert_eq!(STATIC_VIEWER.stored_bytes(), 0);
        assert_eq!(STATIC_VIEWER.viewport(Rect::new(0, 0, 400, 300)).total_rows, 0);
    }

    #[test]
    fn empty_and_limit_modes_do_not_copy_oversize_data() {
        let mut viewer = Viewer::new();
        viewer.reset(&[]);
        assert_eq!(viewer.mode(), ViewerMode::Empty);
        assert_eq!(viewer.stored_bytes(), 0);

        let big = vec![b'x'; MAX_FILE_BYTES + 1];
        viewer.reset(&big);
        assert_eq!(viewer.mode(), ViewerMode::Limit);
        assert_eq!(viewer.limit_reason(), Some(LimitReason::FileTooLarge));
        assert_eq!(viewer.total_bytes(), MAX_FILE_BYTES + 1);
        assert_eq!(viewer.stored_bytes(), 0);

        viewer.reset_limit(123_456);
        assert_eq!(viewer.mode(), ViewerMode::Limit);
        assert_eq!(viewer.total_bytes(), 123_456);
        assert_eq!(viewer.stored_bytes(), 0);
    }

    #[test]
    fn crlf_and_tabs_are_normalized() {
        let mut viewer = Viewer::new();
        viewer.reset(b"a\r\nb\tc\r5\n");
        assert_eq!(viewer.mode(), ViewerMode::Text);
        assert_eq!(viewer.normalized_text(), "a\nb   c\n5\n");
        assert_eq!(viewer.line_count(), 3);

        // Tab stops restart per line and align to the next 4-column stop.
        viewer.reset(b"\tx\nab\tx\nabcd\tx");
        assert_eq!(viewer.normalized_text(), "    x\nab  x\nabcd    x");
        assert_eq!(viewer.line_count(), 3);
    }

    #[test]
    fn tab_expansion_over_limit_reports_limit_state() {
        let mut viewer = Viewer::new();
        let tabs = vec![b'\t'; MAX_FILE_BYTES / TAB_WIDTH + 1];
        viewer.reset(&tabs);
        assert_eq!(viewer.mode(), ViewerMode::Limit);
        assert_eq!(viewer.limit_reason(), Some(LimitReason::NormalizedTooLarge));
        assert_eq!(viewer.total_bytes(), tabs.len());
        assert_eq!(viewer.stored_bytes(), 0);
    }

    #[test]
    fn utf8_text_and_binary_classification() {
        let mut viewer = Viewer::new();
        viewer.reset("Привет\nмир".as_bytes());
        assert_eq!(viewer.mode(), ViewerMode::Text);
        assert_eq!(viewer.line_count(), 2);

        viewer.reset(&[0xff, 0x00, 0x01, b'A']);
        assert_eq!(viewer.mode(), ViewerMode::Binary);
        assert_eq!(viewer.line_count(), 0);

        // Valid UTF-8 containing a NUL is still a binary file.
        viewer.reset(b"abc\0def");
        assert_eq!(viewer.mode(), ViewerMode::Binary);
    }

    #[test]
    fn line_count_ignores_trailing_newline_sentinel() {
        let mut viewer = Viewer::new();
        viewer.reset(b"a\n");
        assert_eq!(viewer.line_count(), 1);
        viewer.reset(b"\n");
        assert_eq!(viewer.line_count(), 1);
        viewer.reset(b"a\n\n");
        assert_eq!(viewer.line_count(), 2);
    }

    #[test]
    fn wrapping_uses_mono_advance_and_word_boundaries() {
        let advance = layout::MONO_ADVANCE.max(1);
        assert_eq!(layout::total_rows("abcd", advance * 4), 1);
        assert_eq!(layout::total_rows("abcd", advance * 4 - 1), 2);
        // A fitting word boundary is preferred over a hard split.
        assert_eq!(layout::total_rows("aa bb", advance * 4), 2);
        let rows: Vec<_> = layout::RowWalker::new("aa bb", advance * 4)
            .map(|row| (row.seg_start, row.seg_end))
            .collect();
        assert_eq!(rows, vec![(0, 3), (3, 5)]);
        // UTF-8 never splits a code point when hard-wrapping.
        let text = "ééé";
        let count = layout::total_rows(text, advance * 2);
        assert_eq!(count, 2);
        for row in layout::RowWalker::new(text, advance * 2) {
            assert!(text.get(row.seg_start..row.seg_end).is_some());
        }
    }

    #[test]
    fn resize_maps_the_same_byte_anchor_into_the_new_wrap() {
        let mut viewer = Viewer::new();
        let mut text = String::new();
        for _ in 0..8 {
            text.push_str("one two three four five six seven eight nine ten eleven twelve\n");
        }
        viewer.reset(text.as_bytes());
        let narrow = Rect::new(0, 0, 170, 260);
        let wide = Rect::new(0, 0, 430, 260);
        assert!(viewer.viewport(narrow).total_rows > viewer.viewport(wide).total_rows);
        assert!(viewer.handle_key(ViewerKey::Down, narrow));
        assert!(viewer.handle_key(ViewerKey::Down, narrow));
        assert!(viewer.top_byte > 0);
        // The anchor byte remains the anchor after a width-only change.
        let anchor = viewer.top_byte;
        let wide_row = layout::row_for_byte(
            viewer.normalized_text(),
            layout::Metrics::new(wide, ViewerMode::Text, viewer.line_count()).content.w as i32,
            anchor,
        );
        let wide_metrics = layout::Metrics::new(wide, ViewerMode::Text, viewer.line_count());
        let wide_view = viewer.viewport(wide);
        let expected = wide_row.min(
            wide_view
                .total_rows
                .saturating_sub(wide_metrics.visible_rows.max(1)),
        );
        assert_eq!(wide_view.top_row, expected);
        // Pressing a navigation key at the new width normalizes to its row start.
        let before = viewer.viewport(wide).top_row;
        let changed = viewer.handle_key(ViewerKey::Down, wide);
        let after = viewer.viewport(wide).top_row;
        assert_eq!(changed, after != before);
    }

    fn row_texts(text: &str, width_px: i32) -> Vec<&str> {
        layout::RowWalker::new(text, width_px)
            .map(|row| text.get(row.seg_start..row.seg_end).unwrap_or("<bad-boundary>"))
            .collect()
    }

    #[test]
    fn unicode_wrapping_keeps_grapheme_clusters_and_utf8_boundaries() {
        let advance = layout::MONO_ADVANCE.max(1);
        // Combining acute stays attached to its base even when the cluster is
        // wider than the available column.
        assert_eq!(
            row_texts("a\u{0301}b", advance),
            vec!["a\u{0301}", "b"]
        );
        assert_eq!(
            row_texts("и\u{0301}я", advance),
            vec!["и\u{0301}", "я"]
        );
        // Emoji ZWJ sequence and regional-indicator flag are single clusters.
        assert_eq!(
            row_texts("a😀\u{200D}💻b", advance),
            vec!["a", "😀\u{200D}💻", "b"]
        );
        assert_eq!(row_texts("a🇷🇺b", advance), vec!["a", "🇷🇺", "b"]);
        // A non-breaking space is not a soft-wrap opportunity, so the whole
        // amount moves to the next row instead of breaking after the number.
        assert_eq!(
            row_texts("aa 100\u{00A0}₽", advance * 7),
            vec!["aa ", "100\u{00A0}₽"]
        );

        let sample = "Привет, мир! Ёжик №5 — 100\u{00A0}₽. \
                      😀\u{200D}💻 🇷🇺 a\u{0301}и\u{0301} 漢字 مرحبا\n\
                      вторая строка без пробелов_в_конце\n\n\
                      ещё одна ёлка";
        for cells in 1..=18usize {
            for width in [advance * cells as i32, advance * cells as i32 - 1] {
                if width <= 0 {
                    continue;
                }
                let mut reconstructed: Vec<String> = Vec::new();
                for row in layout::RowWalker::new(sample, width) {
                    let segment = sample
                        .get(row.seg_start..row.seg_end)
                        .unwrap_or_else(|| panic!("row split UTF-8 at {width}px: {row:?}"));
                    if reconstructed.len() <= row.line_no {
                        reconstructed.resize(row.line_no + 1, String::new());
                    }
                    reconstructed[row.line_no].push_str(segment);
                }
                let expected: Vec<&str> = sample.split('\n').collect();
                assert_eq!(reconstructed, expected, "width {width}px");
            }
        }
    }

    #[test]
    fn layout_cache_matches_naive_walker_for_rows_bytes_and_viewports() {
        let text = "Привет, мир!\n\nЁжик №5 — 100\u{00A0}₽.\n\
                    a\u{0301}и\u{0301} 😀\u{200D}💻 🇷🇺\n\
                    длинная_строка_без_пробелов_для_переноса\n\
                    short line\n";
        let advance = layout::MONO_ADVANCE.max(1);
        for width in [
            advance,
            advance * 2,
            advance * 3 - 1,
            advance * 5,
            advance * 11,
            advance * 64,
        ] {
            let cache = layout::LayoutCache::new();
            let total = cache.ensure(text, width);
            assert_eq!(total, layout::total_rows(text, width));
            assert_eq!(cache.ensure(text, width), total);
            for row in 0..total {
                let mut walker = cache.walker_at_row(text, width, row);
                let got = walker.next();
                let want = layout::RowWalker::new(text, width).nth(row);
                assert_eq!(got, want, "row {row} at {width}px");
                // Repeated access to the same row is served from the row cache.
                let mut again = cache.walker_at_row(text, width, row);
                assert_eq!(again.next(), want);
            }
            assert!(cache.walker_at_row(text, width, total).next().is_none());
            for byte in 0..=text.len() {
                assert_eq!(
                    cache.row_for_byte(text, width, byte),
                    layout::row_for_byte(text, width, byte),
                    "byte {byte} width {width}"
                );
            }
            for row in 0..=total + 2 {
                assert_eq!(
                    cache.row_start_byte(text, width, row),
                    layout::row_start_byte(text, width, row),
                    "row start {row} width {width}"
                );
            }
            for visible in [0usize, 1, 2, 5, 20, 100] {
                for anchor in [
                    0usize,
                    1,
                    7,
                    text.len() / 3,
                    text.len().saturating_sub(1),
                    text.len(),
                    usize::MAX,
                ] {
                    let clamped = anchor.min(text.len().saturating_sub(1));
                    let capacity = visible.max(1);
                    let max_top = total.saturating_sub(capacity);
                    let expected = Viewport {
                        top_row: layout::row_for_byte(text, width, clamped).min(max_top),
                        total_rows: total,
                        visible_rows: visible.min(total),
                    };
                    assert_eq!(
                        cache.viewport(text, width, visible, anchor),
                        expected,
                        "viewport width {width} visible {visible} anchor {anchor}"
                    );
                    assert_eq!(
                        cache.viewport(text, width, visible, anchor),
                        expected
                    );
                }
            }
        }

        let empty = layout::LayoutCache::new();
        assert_eq!(empty.ensure("", 16), 0);
        assert_eq!(empty.row_for_byte("", 16, 0), 0);
        assert_eq!(empty.row_start_byte("", 16, 0), 0);
        assert_eq!(empty.viewport("", 16, 5, 0), Viewport::default());
        assert!(empty.walker_at_row("", 16, 0).next().is_none());

        // Edge texts: only newlines, leading/trailing empty lines, combining
        // marks and emoji clusters.
        for edge in [
            "",
            "\n",
            "\n\n\n",
            "a\n",
            "a\n\nb",
            "a\n\n",
            "a",
            "a\u{0301}\u{0301}b",
            "😀\u{200D}💻",
        ] {
            for width in [1, 7, advance, advance * 2, advance * 3 - 1] {
                let cache = layout::LayoutCache::new();
                let total = cache.ensure(edge, width);
                assert_eq!(total, layout::total_rows(edge, width), "{edge:?} {width}");
                for row in 0..total {
                    let want = layout::RowWalker::new(edge, width).nth(row);
                    assert_eq!(
                        cache.walker_at_row(edge, width, row).next(),
                        want,
                        "edge row {row} in {edge:?} at {width}"
                    );
                }
                for byte in 0..=edge.len() {
                    assert_eq!(
                        cache.row_for_byte(edge, width, byte),
                        layout::row_for_byte(edge, width, byte),
                        "edge byte {byte} in {edge:?} at {width}"
                    );
                }
                for row in 0..=total + 1 {
                    assert_eq!(
                        cache.row_start_byte(edge, width, row),
                        layout::row_start_byte(edge, width, row),
                        "edge row start {row} in {edge:?} at {width}"
                    );
                }
            }
        }
    }

    #[test]
    fn repeated_viewport_paint_and_tiny_dirty_reuse_layout_cache() {
        let mut text = String::new();
        let mut index = 0usize;
        while text.len() + 96 <= MAX_FILE_BYTES {
            text.push_str(&format!(
                "Строка {index:04}: needle RustOS lumen — 100\u{00A0}₽.\n"
            ));
            index += 1;
        }
        assert!(text.len() <= MAX_FILE_BYTES);
        let bounds = Rect::new(0, 0, 720, 480);
        let mut viewer = Viewer::new();
        viewer.reset(text.as_bytes());
        assert_eq!(viewer.mode(), ViewerMode::Text);
        assert_eq!(viewer.line_count(), index);

        let first = viewer.viewport(bounds);
        assert_eq!(viewer.layout_cache.build_count(), 1);
        for _ in 0..25 {
            assert_eq!(viewer.viewport(bounds), first);
        }
        assert_eq!(viewer.layout_cache.build_count(), 1);

        let mut memory = vec![0u8; 720 * 480 * 4];
        let mut surface = unsafe {
            Surface::new(&mut memory, 720, 480, 720 * 4, PixelLayout::Bgrx32)
        };
        viewer.paint(&mut surface, bounds, bounds);
        let resumes_after_first_paint = viewer.layout_cache.row_resume_count();
        assert_eq!(viewer.layout_cache.build_count(), 1);
        viewer.paint(&mut surface, bounds, bounds);
        assert_eq!(
            viewer.layout_cache.row_resume_count(),
            resumes_after_first_paint
        );
        assert_eq!(viewer.layout_cache.build_count(), 1);

        assert!(viewer.handle_key(ViewerKey::Find, bounds));
        for byte in b"needle" {
            assert!(viewer.handle_key(ViewerKey::Char(*byte), bounds));
        }
        assert!(viewer.match_count() > 5);
        viewer.paint(&mut surface, bounds, bounds);
        let builds_while_searching = viewer.layout_cache.build_count();
        let resumes_while_searching = viewer.layout_cache.row_resume_count();
        assert_eq!(builds_while_searching, 1);

        // Tiny dirty rectangle over the search caret/toolbar must not touch
        // the body layout or resume any rows.
        let search = viewer.search_rect(bounds);
        assert!(!search.is_empty());
        let caret_dirty = Rect::new(search.x + search.w / 2, search.y + 6, 3, 16);
        viewer.paint(&mut surface, bounds, caret_dirty);
        assert_eq!(
            viewer.layout_cache.row_resume_count(),
            resumes_while_searching
        );
        assert_eq!(viewer.layout_cache.build_count(), builds_while_searching);

        // Dirty footer-only paint also skips the text rows.
        let footer_dirty = Rect::new(
            bounds.x + 10,
            bounds.bottom().saturating_sub(FOOTER_H) + 4,
            40,
            8,
        );
        viewer.paint(&mut surface, bounds, footer_dirty);
        assert_eq!(
            viewer.layout_cache.row_resume_count(),
            resumes_while_searching
        );

        // A single dirty body row resumes at most one row from a checkpoint,
        // never the whole file.
        let metrics = layout::Metrics::new(bounds, viewer.mode(), viewer.line_count());
        let row_dirty = Rect::new(
            metrics.content.x + 10,
            metrics.content.y + 30,
            40,
            10,
        );
        let before_row_dirty = viewer.layout_cache.row_resume_count();
        viewer.paint(&mut surface, bounds, row_dirty);
        assert!(
            viewer.layout_cache.row_resume_count().saturating_sub(before_row_dirty) <= 1
        );
        assert_eq!(viewer.layout_cache.build_count(), 1);

        // Scrolling one row keeps the same layout build and uses the cached
        // row checkpoint instead of rebuilding.
        let before_top = viewer.viewport(bounds).top_row;
        assert!(viewer.handle_key(ViewerKey::Down, bounds));
        assert_eq!(viewer.viewport(bounds).top_row, before_top + 1);
        assert_eq!(viewer.layout_cache.build_count(), 1);
        viewer.paint(&mut surface, bounds, bounds);
        assert_eq!(viewer.layout_cache.build_count(), 1);

        // A width change rebuilds the layout exactly once; repeated queries at
        // the new width are cache hits.
        let narrow = Rect::new(0, 0, 180, 480);
        let narrow_vp = viewer.viewport(narrow);
        assert!(narrow_vp.total_rows > first.total_rows);
        assert_eq!(viewer.layout_cache.build_count(), 2);
        for _ in 0..10 {
            assert_eq!(viewer.viewport(narrow), narrow_vp);
        }
        assert_eq!(viewer.layout_cache.build_count(), 2);

        // Resetting a new document invalidates the cache.
        viewer.reset(b"small reset");
        assert_eq!(viewer.viewport(bounds).total_rows, 1);
        assert_eq!(viewer.layout_cache.build_count(), 3);
    }

    fn naive_ordinal(viewer: &Viewer) -> Option<usize> {
        let current = viewer.current_match_offset()?;
        let qlen = viewer.query_len;
        if qlen == 0 {
            return None;
        }
        let mut ordinal = 0usize;
        let mut index = 0usize;
        while index + qlen <= viewer.data_len {
            if viewer.bytes_match_at(index) {
                ordinal += 1;
                if index == current {
                    return Some(ordinal);
                }
            }
            index += 1;
        }
        None
    }

    #[test]
    fn search_ordinal_cache_matches_naive_scan_through_cycles_and_edits() {
        let bounds = Rect::new(0, 0, 560, 300);
        let mut viewer = Viewer::new();
        viewer.reset("Привет RustOS, rustos и ещё RustOS в конце.".as_bytes());
        assert!(viewer.handle_key(ViewerKey::Find, bounds));
        for byte in b"rustos" {
            assert!(viewer.handle_key(ViewerKey::Char(*byte), bounds));
            assert_eq!(viewer.current_match_ordinal(), naive_ordinal(&viewer));
        }
        assert_eq!(viewer.match_count(), 3);
        assert_eq!(viewer.current_match_ordinal(), Some(1));
        for expected in [2usize, 3, 1] {
            assert!(viewer.handle_key(ViewerKey::Enter, bounds));
            assert_eq!(viewer.current_match_ordinal(), Some(expected));
            assert_eq!(viewer.current_match_ordinal(), naive_ordinal(&viewer));
        }
        assert!(viewer.handle_key(ViewerKey::FindPrev, bounds));
        assert_eq!(viewer.current_match_ordinal(), Some(3));
        assert_eq!(viewer.current_match_ordinal(), naive_ordinal(&viewer));
        assert!(viewer.handle_key(ViewerKey::Backspace, bounds));
        assert_eq!(viewer.query(), "rusto");
        assert_eq!(viewer.current_match_ordinal(), naive_ordinal(&viewer));
        assert!(viewer.handle_key(ViewerKey::Escape, bounds));
        assert_eq!(viewer.current_match_ordinal(), None);

        // Overlapping matches: "aa" occurs at offsets 0, 1, 2 and 3.
        viewer.reset(b"aaaaa");
        assert!(viewer.handle_key(ViewerKey::Find, bounds));
        for byte in b"aa" {
            assert!(viewer.handle_key(ViewerKey::Char(*byte), bounds));
        }
        assert_eq!(viewer.match_count(), 4);
        assert_eq!(viewer.current_match_offset(), Some(0));
        for expected in [(1usize, 2usize), (2, 3), (3, 4), (0, 1)] {
            assert!(viewer.handle_key(ViewerKey::Enter, bounds));
            assert_eq!(viewer.current_match_offset(), Some(expected.0));
            assert_eq!(viewer.current_match_ordinal(), Some(expected.1));
            assert_eq!(viewer.current_match_ordinal(), naive_ordinal(&viewer));
        }
        assert!(viewer.handle_key(ViewerKey::FindPrev, bounds));
        assert_eq!(viewer.current_match_offset(), Some(3));
        assert_eq!(viewer.current_match_ordinal(), Some(4));
        assert!(viewer.handle_key(ViewerKey::Backspace, bounds));
        assert_eq!(viewer.query(), "a");
        assert_eq!(viewer.match_count(), 5);
        assert_eq!(viewer.current_match_ordinal(), naive_ordinal(&viewer));
        assert_eq!(viewer.current_match_ordinal(), Some(1));
    }
}
