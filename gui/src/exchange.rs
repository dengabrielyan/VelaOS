//! PC Exchange window: bounded listing model and painting for Files.
//!
//! The widget never touches disks. `release` fills the listing from
//! [`crate::exchange::ExchangeUi`] adapter methods and consumes
//! [`ExchangeAction`] values returned by [`ExchangeUi::take_action`].
//! Downloads and Shared are persistent locations supplied by the kernel
//! exchange service; opening an `.exe` never happens implicitly here.

use core::fmt::Write as _;

use rustos_console::surface::Surface;
use rustos_console::text::Color;
use rustos_console::Rect;

use crate::geom::{contains, Point};
use crate::icons::Icon;
use crate::input::Key;
use crate::layout;
use crate::paint::Painter;
use crate::theme;

/// Predefined `Downloads` object id in the persistent exchange tree.
pub const DOWNLOADS: u16 = 1;
/// Predefined `Shared` object id in the persistent exchange tree.
pub const SHARED: u16 = 2;
/// Maximum rows held by the bounded Exchange window listing.
pub const MAX_ROWS: usize = 128;
pub const MAX_NAME: usize = 96;
pub const MAX_PATH: usize = 256;
pub const MAX_MESSAGE: usize = 128;

const TOOLBAR_H: usize = 38;
const SIDEBAR_W: usize = 140;
const HEADER_H: usize = 28;
const ROW_H: usize = 27;
const IMPORT_W: usize = 112;
const IMPORT_H: usize = 26;

const TEXT: Color = Color::from_hex(0x142b40);
const DIM: Color = Color::from_hex(0x4f6374);
const LINE: Color = Color::from_hex(0xd6e1e6);
const WHITE: Color = Color::from_hex(0xffffff);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExchangeRoot {
    Downloads,
    Shared,
}

impl ExchangeRoot {
    pub const fn id(self) -> u16 {
        match self {
            Self::Downloads => DOWNLOADS,
            Self::Shared => SHARED,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Downloads => "Downloads",
            Self::Shared => "Shared",
        }
    }
}

/// One entry displayed in the Exchange list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExchangeEntry {
    pub id: u16,
    pub parent: u16,
    name: [u8; MAX_NAME],
    name_len: usize,
    pub size: u32,
    pub dir: bool,
}

impl ExchangeEntry {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
}

/// Action queued for the kernel/release adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExchangeAction {
    /// Activate an entry: host opens directories or previews/runs files.
    Activate(u16),
    /// Move to the parent of the given directory id.
    Up(u16),
    /// Retry importing the selected host pack into `Shared`.
    ImportShared,
    /// Switch to Downloads or Shared root.
    SwitchRoot(ExchangeRoot),
    /// Reload the current directory.
    Refresh,
}

#[derive(Clone, Copy)]
struct FixedText<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> FixedText<N> {
    const fn new() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    fn set(&mut self, text: &str) {
        self.len = 0;
        for ch in text.chars() {
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if self.len + bytes.len() > N {
                break;
            }
            self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len();
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// Bounded state of the PC Exchange window.
pub struct ExchangeUi {
    root: ExchangeRoot,
    directory: u16,
    path: FixedText<MAX_PATH>,
    entries: [Option<ExchangeEntry>; MAX_ROWS],
    count: usize,
    selected: usize,
    top: usize,
    persistent: bool,
    share_present: bool,
    free_bytes: u64,
    message: FixedText<MAX_MESSAGE>,
    pending: Option<ExchangeAction>,
}

impl Default for ExchangeUi {
    fn default() -> Self {
        Self::new()
    }
}

impl ExchangeUi {
    pub const fn new() -> Self {
        Self {
            root: ExchangeRoot::Downloads,
            directory: DOWNLOADS,
            path: FixedText::new(),
            entries: [None; MAX_ROWS],
            count: 0,
            selected: 0,
            top: 0,
            persistent: false,
            share_present: false,
            free_bytes: 0,
            message: FixedText::new(),
            pending: None,
        }
    }

    /// Client bounds with the rounded bottom corners reserved (like Viewer).
    pub fn bounds(client: Rect) -> Rect {
        layout::viewer_bounds(client)
    }

    pub fn root(&self) -> ExchangeRoot {
        self.root
    }

    pub fn directory(&self) -> u16 {
        self.directory
    }

    pub fn path(&self) -> &str {
        self.path.as_str()
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entry(&self, index: usize) -> Option<&ExchangeEntry> {
        if index >= self.count {
            return None;
        }
        self.entries[index].as_ref()
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected(&self) -> Option<&ExchangeEntry> {
        self.entry(self.selected)
    }

    pub fn top(&self) -> usize {
        self.top
    }

    pub fn persistent(&self) -> bool {
        self.persistent
    }

    pub fn share_present(&self) -> bool {
        self.share_present
    }

    pub fn free_bytes(&self) -> u64 {
        self.free_bytes
    }

    pub fn message(&self) -> &str {
        self.message.as_str()
    }

    pub fn set_location(&mut self, root: ExchangeRoot, directory: u16, path: &str) {
        self.root = root;
        self.directory = directory;
        self.path.set(path);
    }

    pub fn set_status(
        &mut self,
        persistent: bool,
        share_present: bool,
        free_bytes: u64,
        message: &str,
    ) {
        self.persistent = persistent;
        self.share_present = share_present;
        self.free_bytes = free_bytes;
        self.message.set(message);
    }

    pub fn clear_entries(&mut self) {
        self.entries = [None; MAX_ROWS];
        self.count = 0;
        self.selected = 0;
        self.top = 0;
    }

    pub fn push_entry(
        &mut self,
        id: u16,
        parent: u16,
        name: &str,
        size: u32,
        dir: bool,
    ) -> bool {
        if self.count == MAX_ROWS {
            return false;
        }
        let mut entry = ExchangeEntry {
            id,
            parent,
            name: [0; MAX_NAME],
            name_len: 0,
            size,
            dir,
        };
        for ch in name.chars() {
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if entry.name_len + bytes.len() > MAX_NAME {
                break;
            }
            entry.name[entry.name_len..entry.name_len + bytes.len()].copy_from_slice(bytes);
            entry.name_len += bytes.len();
        }
        self.entries[self.count] = Some(entry);
        self.count += 1;
        true
    }

    pub fn finish_entries(&mut self, rows: usize) {
        if self.count == 0 {
            self.selected = 0;
            self.top = 0;
        } else {
            self.selected = self.selected.min(self.count - 1);
            self.scroll_into_view(rows.max(1));
        }
    }

    pub fn refresh(&mut self) {
        self.pending = Some(ExchangeAction::Refresh);
    }

    pub fn take_action(&mut self) -> Option<ExchangeAction> {
        self.pending.take()
    }

    pub fn has_pending_action(&self) -> bool {
        self.pending.is_some()
    }

    pub fn select(&mut self, index: usize, rows: usize) -> bool {
        if self.count == 0 {
            return false;
        }
        let index = index.min(self.count - 1);
        if index == self.selected {
            return false;
        }
        self.selected = index;
        self.scroll_into_view(rows);
        true
    }

    pub fn next(&mut self, rows: usize) -> bool {
        if self.count == 0 {
            return false;
        }
        self.select((self.selected + 1) % self.count, rows)
    }

    pub fn prev(&mut self, rows: usize) -> bool {
        if self.count == 0 {
            return false;
        }
        self.select((self.selected + self.count - 1) % self.count, rows)
    }

    pub fn scroll_into_view(&mut self, rows: usize) {
        let rows = rows.max(1);
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + rows {
            self.top = self.selected + 1 - rows;
        }
        let max_top = self.count.saturating_sub(rows);
        if self.top > max_top {
            self.top = max_top;
        }
    }

    pub fn activate_selected(&mut self) -> bool {
        let Some(entry) = self.entry(self.selected) else {
            return false;
        };
        let id = entry.id;
        self.pending = Some(ExchangeAction::Activate(id));
        true
    }

    pub fn rows_for_client(client: Rect) -> usize {
        let bounds = Self::bounds(client);
        let body_h = bounds.h.saturating_sub(TOOLBAR_H);
        let list_w = bounds.w.saturating_sub(SIDEBAR_W);
        if list_w == 0 {
            return 0;
        }
        body_h.saturating_sub(HEADER_H) / ROW_H
    }

    pub fn row_rect(client: Rect, visible: usize) -> Rect {
        let bounds = Self::bounds(client);
        let list_x = bounds.x + SIDEBAR_W.min(bounds.w);
        let list_w = bounds.w.saturating_sub(SIDEBAR_W);
        Rect::new(
            list_x,
            bounds.y + TOOLBAR_H + HEADER_H + visible * ROW_H,
            list_w,
            ROW_H,
        )
    }

    pub fn row_at(&self, client: Rect, point: Point) -> Option<usize> {
        let bounds = Self::bounds(client);
        let rows = Self::rows_for_client(client);
        for visible in 0..rows {
            if contains(Self::row_rect(client, visible), point) {
                return Some(self.top + visible).filter(|&index| index < self.count);
            }
        }
        let _ = bounds;
        None
    }

    pub fn sidebar_rect(client: Rect, root: ExchangeRoot) -> Rect {
        let bounds = Self::bounds(client);
        let index = if root == ExchangeRoot::Downloads { 0 } else { 1 };
        Rect::new(
            bounds.x + 8,
            bounds.y + TOOLBAR_H + 10 + index * 36,
            SIDEBAR_W.saturating_sub(16),
            32,
        )
    }

    pub fn import_button_rect(client: Rect) -> Rect {
        let bounds = Self::bounds(client);
        Rect::new(
            bounds.right().saturating_sub(IMPORT_W + 10),
            bounds.y + (TOOLBAR_H - IMPORT_H) / 2,
            IMPORT_W,
            IMPORT_H,
        )
    }

    /// Route a semantic key while Exchange is focused. Returns repaint needed.
    pub fn handle_key(&mut self, key: Key, client: Rect) -> bool {
        let rows = Self::rows_for_client(client).max(1);
        match key {
            Key::Up => self.prev(rows),
            Key::Down => self.next(rows),
            Key::PageUp => {
                let index = self.selected.saturating_sub(rows);
                self.select(index, rows)
            }
            Key::PageDown => {
                let index = (self.selected + rows).min(self.count.saturating_sub(1));
                self.select(index, rows)
            }
            Key::Home => self.select(0, rows),
            Key::End => self.select(self.count.saturating_sub(1), rows),
            Key::Enter => self.activate_selected(),
            Key::Backspace => {
                self.pending = Some(ExchangeAction::Up(self.directory));
                true
            }
            Key::Tab => {
                let root = match self.root {
                    ExchangeRoot::Downloads => ExchangeRoot::Shared,
                    ExchangeRoot::Shared => ExchangeRoot::Downloads,
                };
                self.pending = Some(ExchangeAction::SwitchRoot(root));
                true
            }
            Key::Char(b'r' | b'R') if self.persistent => {
                self.pending = Some(ExchangeAction::Refresh);
                true
            }
            _ => false,
        }
    }

    /// Route one left-button press inside the window client.
    pub fn handle_click(&mut self, point: Point, client: Rect) -> bool {
        let bounds = Self::bounds(client);
        if !contains(bounds, point) {
            return false;
        }
        for root in [ExchangeRoot::Downloads, ExchangeRoot::Shared] {
            if contains(Self::sidebar_rect(client, root), point) && self.root != root {
                self.pending = Some(ExchangeAction::SwitchRoot(root));
                return true;
            }
        }
        if self.share_present && contains(Self::import_button_rect(client), point) {
            self.pending = Some(ExchangeAction::ImportShared);
            return true;
        }
        if let Some(index) = self.row_at(client, point) {
            return self.select(index, Self::rows_for_client(client).max(1));
        }
        false
    }

    /// Double click selects the row and activates it explicitly.
    pub fn handle_double_click(&mut self, point: Point, client: Rect) -> bool {
        let Some(index) = self.row_at(client, point) else {
            return false;
        };
        let rows = Self::rows_for_client(client).max(1);
        self.select(index, rows);
        self.activate_selected()
    }

    pub fn handle_wheel(&mut self, wheel: i8, client: Rect) -> bool {
        if self.count == 0 {
            return false;
        }
        let rows = Self::rows_for_client(client).max(1);
        let old = self.top;
        if wheel < 0 {
            self.top = (self.top + 1).min(self.count.saturating_sub(rows));
        } else if wheel > 0 {
            self.top = self.top.saturating_sub(1);
        }
        if self.top != old {
            let last = (self.top + rows - 1).min(self.count - 1);
            if self.selected < self.top {
                self.selected = self.top;
            } else if self.selected > last {
                self.selected = last;
            }
            true
        } else {
            false
        }
    }

    /// Paint the visible client rectangle clipped to `dirty`.
    pub fn paint(&self, surface: &mut Surface<'_>, client: Rect, dirty: Rect) {
        let bounds = Self::bounds(client);
        let clip = bounds.intersect(&dirty);
        if clip.is_empty() {
            return;
        }
        let mut p = Painter::new(surface, clip);
        p.fill_rect(bounds, theme::WINDOW_CLIENT);

        let toolbar = Rect::new(bounds.x, bounds.y, bounds.w, TOOLBAR_H);
        p.fill_rect(toolbar, theme::FM_HEADER_BG);
        p.fill_rect(
            Rect::new(toolbar.x, toolbar.bottom().saturating_sub(1), toolbar.w, 1),
            LINE,
        );
        p.icon(
            Icon::Downloads,
            toolbar.x as i32 + 12,
            toolbar.y as i32 + 9,
            20,
            theme::ACCENT_STRONG,
            255,
        );
        let path_text = if self.path.as_str().is_empty() {
            self.root.label()
        } else {
            self.path.as_str()
        };
        p.text(
            &rustos_type::SANS_SEMIBOLD_14,
            toolbar.x as i32 + 40,
            toolbar.y as i32 + 10,
            fit_text(path_text, 56),
            TEXT,
            255,
        );
        let import = Self::import_button_rect(client);
        if !import.is_empty() {
            let enabled = self.share_present && self.persistent;
            let bg = if enabled {
                theme::ACCENT
            } else {
                Color::from_hex(0xc9d5df)
            };
            p.fill_round_rect(import, 7, bg, 255);
            p.text_centered(
                &rustos_type::SANS_SEMIBOLD_12,
                (import.x + import.w / 2) as i32,
                import.y as i32 + 5,
                "Import host",
                if enabled { WHITE } else { DIM },
                255,
            );
        }

        let body_y = bounds.y + TOOLBAR_H;
        let body_h = bounds.h.saturating_sub(TOOLBAR_H);
        let sidebar = Rect::new(bounds.x, body_y, SIDEBAR_W.min(bounds.w), body_h);
        p.fill_rect(sidebar, theme::FM_SIDEBAR_BG);
        if sidebar.right() < bounds.right() {
            p.fill_rect(
                Rect::new(sidebar.right() - 1, sidebar.y, 1, sidebar.h),
                LINE,
            );
        }
        for root in [ExchangeRoot::Downloads, ExchangeRoot::Shared] {
            let r = Self::sidebar_rect(client, root);
            if r.is_empty() || !contains(bounds, Point::new(r.x as i32 + 1, r.y as i32 + 1)) {
                continue;
            }
            if self.root == root {
                p.fill_round_rect(r, 7, theme::FM_SIDEBAR_ACTIVE, 255);
            }
            p.icon(
                if root == ExchangeRoot::Downloads {
                    Icon::Downloads
                } else {
                    Icon::Desktop
                },
                r.x as i32 + 8,
                r.y as i32 + 7,
                18,
                theme::ACCENT_STRONG,
                255,
            );
            p.text(
                &rustos_type::SANS_14,
                r.x as i32 + 34,
                r.y as i32 + 7,
                root.label(),
                TEXT,
                255,
            );
        }
        let status_y = body_y + 92;
        if body_h > 116 && bounds.w >= SIDEBAR_W {
            let mut p1 = FixedText::<48>::new();
            if self.persistent {
                p1.set("persistent disk");
            } else {
                p1.set("exchange unavailable");
            }
            p.text(
                &rustos_type::SANS_12,
                sidebar.x as i32 + 12,
                status_y as i32,
                p1.as_str(),
                if self.persistent { theme::SUCCESS } else { DIM },
                255,
            );
            if !self.message.as_str().is_empty() && body_h > 150 {
                p.text(
                    &rustos_type::SANS_12,
                    sidebar.x as i32 + 12,
                    status_y as i32 + 20,
                    self.message.as_str(),
                    DIM,
                    255,
                );
            }
        }

        let list_x = bounds.x + SIDEBAR_W.min(bounds.w);
        let list_w = bounds.w.saturating_sub(SIDEBAR_W);
        if list_w == 0 || body_h <= HEADER_H {
            return;
        }
        let header = Rect::new(list_x, body_y, list_w, HEADER_H);
        p.fill_rect(header, theme::WINDOW_CLIENT);
        p.text(
            &rustos_type::SANS_SEMIBOLD_12,
            list_x as i32 + 14,
            header.y as i32 + 8,
            "NAME",
            DIM,
            255,
        );
        p.text_right(
            &rustos_type::SANS_SEMIBOLD_12,
            list_x.saturating_add(list_w).saturating_sub(16) as i32,
            header.y as i32 + 8,
            "SIZE",
            DIM,
            255,
        );
        p.fill_rect(
            Rect::new(header.x, header.bottom().saturating_sub(1), header.w, 1),
            LINE,
        );

        let rows = Self::rows_for_client(client);
        for visible in 0..rows {
            let rect = Self::row_rect(client, visible);
            if rect.is_empty() || rect.bottom() > bounds.bottom() {
                break;
            }
            let index = self.top + visible;
            let Some(entry) = self.entry(index) else {
                break;
            };
            if index == self.selected {
                p.fill_rect(rect, theme::FM_SELECTED);
                p.fill_rect(Rect::new(rect.x, rect.y, 3, rect.h), theme::ACCENT);
            }
            let icon = if entry.dir {
                Icon::Files
            } else {
                Icon::FileText
            };
            p.icon(
                icon,
                rect.x as i32 + 12,
                rect.y as i32 + 5,
                17,
                if entry.dir {
                    theme::FM_DIR
                } else {
                    theme::FM_FILE
                },
                255,
            );
            let fg = if index == self.selected {
                theme::FM_SELECTED_TEXT
            } else {
                TEXT
            };
            p.text(
                &rustos_type::SANS_14,
                rect.x as i32 + 36,
                rect.y as i32 + 6,
                fit_text(entry.name(), 42),
                fg,
                255,
            );
            let mut size = FixedText::<24>::new();
            if entry.dir {
                size.set("<DIR>");
            } else if entry.size < 1024 {
                let _ = write!(&mut size, "{} B", entry.size);
            } else if entry.size < 1024 * 1024 {
                let _ = write!(&mut size, "{} KiB", entry.size / 1024);
            } else {
                let _ = write!(&mut size, "{} MiB", entry.size / (1024 * 1024));
            }
            p.text_right(
                &rustos_type::SANS_12,
                rect.right().saturating_sub(16) as i32,
                rect.y as i32 + 8,
                size.as_str(),
                if index == self.selected {
                    theme::FM_SELECTED_TEXT
                } else {
                    DIM
                },
                255,
            );
        }

        if self.count == 0 {
            let msg = if !self.persistent {
                "Exchange storage is not connected"
            } else if self.root == ExchangeRoot::Shared {
                "No imported files. Use Import host or put files in vm/share/inbox."
            } else {
                "No downloads yet"
            };
            p.text(
                &rustos_type::SANS_14,
                list_x as i32 + 20,
                (body_y + HEADER_H + 22) as i32,
                msg,
                DIM,
                255,
            );
        }
    }
}

fn fit_text(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl<const N: usize> core::fmt::Write for FixedText<N> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for ch in text.chars() {
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if self.len + bytes.len() > N {
                return Err(core::fmt::Error);
            }
            self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with_rows() -> ExchangeUi {
        let mut ui = ExchangeUi::new();
        ui.set_location(ExchangeRoot::Shared, SHARED, "Exchange / Shared");
        ui.clear_entries();
        assert!(ui.push_entry(3, SHARED, "Отчёт за год.txt", 900, false));
        assert!(ui.push_entry(4, SHARED, "папка с пробелами", 0, true));
        assert!(ui.push_entry(5, SHARED, "program.exe", 120_000, false));
        ui.finish_entries(5);
        ui
    }

    #[test]
    fn bounded_listing_selection_navigation_and_actions() {
        let mut ui = state_with_rows();
        assert_eq!(ui.len(), 3);
        assert_eq!(ui.selected().unwrap().name(), "Отчёт за год.txt");
        let client = Rect::new(100, 80, 640, 420);
        assert!(ui.handle_key(Key::Down, client));
        assert_eq!(ui.selected().unwrap().name(), "папка с пробелами");
        assert!(ui.handle_key(Key::Enter, client));
        assert_eq!(ui.take_action(), Some(ExchangeAction::Activate(4)));
        assert!(ui.handle_key(Key::Backspace, client));
        assert_eq!(ui.take_action(), Some(ExchangeAction::Up(SHARED)));

        assert!(ui.handle_key(Key::Tab, client));
        assert_eq!(
            ui.take_action(),
            Some(ExchangeAction::SwitchRoot(ExchangeRoot::Downloads))
        );

        let downloads = ExchangeUi::sidebar_rect(client, ExchangeRoot::Downloads);
        assert!(ui.handle_click(
            Point::new(downloads.x as i32 + 4, downloads.y as i32 + 4),
            client
        ));
        assert_eq!(
            ui.take_action(),
            Some(ExchangeAction::SwitchRoot(ExchangeRoot::Downloads))
        );
    }

    #[test]
    fn import_action_is_available_only_with_share_and_click_hit_tests_rows() {
        let mut ui = state_with_rows();
        let client = Rect::new(20, 30, 600, 360);
        let import = ExchangeUi::import_button_rect(client);
        let point = Point::new(import.x as i32 + 3, import.y as i32 + 3);
        ui.set_status(true, false, 1024, "");
        assert!(!ui.handle_click(point, client));
        assert_eq!(ui.take_action(), None);

        ui.set_status(true, true, 1024, "ready");
        assert!(ui.handle_click(point, client));
        assert_eq!(ui.take_action(), Some(ExchangeAction::ImportShared));

        let row = ExchangeUi::row_rect(client, 2);
        let row_point = Point::new(row.x as i32 + 8, row.y as i32 + 4);
        assert!(ui.handle_double_click(row_point, client));
        assert_eq!(ui.take_action(), Some(ExchangeAction::Activate(5)));
    }

    #[test]
    fn row_capacity_is_bounded_and_utf8_names_are_preserved() {
        let mut ui = ExchangeUi::new();
        for index in 0..MAX_ROWS + 5 {
            let name = format!("файл с пробелами {index}");
            let accepted = ui.push_entry(index as u16, DOWNLOADS, &name, index as u32, false);
            assert_eq!(accepted, index < MAX_ROWS);
        }
        assert_eq!(ui.len(), MAX_ROWS);
        assert_eq!(ui.entry(MAX_ROWS - 1).unwrap().name(), "файл с пробелами 127");
    }

    #[test]
    fn paging_and_wheel_keep_selection_visible() {
        let client = Rect::new(0, 0, 640, 360);
        let rows = ExchangeUi::rows_for_client(client);
        assert!(rows > 0);
        let mut ui = ExchangeUi::new();
        for index in 0..50u16 {
            ui.push_entry(index + 10, DOWNLOADS, "item", 0, false);
        }
        ui.finish_entries(rows);
        for _ in 0..rows + 2 {
            ui.handle_key(Key::Down, client);
        }
        assert!(ui.selected_index() >= ui.top());
        assert!(ui.selected_index() < ui.top() + rows);
        let top = ui.top();
        assert!(ui.handle_wheel(-1, client));
        assert!(ui.top() >= top);
        assert!(ui.handle_key(Key::Home, client));
        assert_eq!(ui.selected_index(), 0);
    }
}
