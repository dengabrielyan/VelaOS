//! Fixed-capacity model of the GUI File Manager listing.
//!
//! The kernel fills it from the mounted FAT32 VFS; the GUI paints it and
//! turns row clicks into selection changes. Keeping the model here makes the
//! capacity, name handling and scrolling host-testable without a framebuffer.

/// Maximum bytes of one displayed file name.
pub const NAME_MAX: usize = 64;
/// Maximum rows kept (the FAT root of a small ESP is far below this).
pub const MAX_ENTRIES: usize = 96;

/// One row of the listing.
#[derive(Clone, Copy)]
pub struct FileEntry {
    name: [u8; NAME_MAX],
    name_len: usize,
    /// File size in bytes (0 for directories).
    pub size: u64,
    /// True for a directory.
    pub is_dir: bool,
}

impl FileEntry {
    /// Build an entry, truncating the name at [`NAME_MAX`].
    pub fn new(name: &str, size: u64, is_dir: bool) -> Self {
        let mut entry = Self {
            name: [0; NAME_MAX],
            name_len: 0,
            size,
            is_dir,
        };
        for byte in name.bytes().take(NAME_MAX) {
            entry.name[entry.name_len] = byte;
            entry.name_len += 1;
        }
        entry
    }

    /// The displayed name.
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
}

/// A bounded, scrollable listing with one selected row.
pub struct FileBrowser {
    entries: [Option<FileEntry>; MAX_ENTRIES],
    count: usize,
    selected: usize,
    top: usize,
    cwd: [u8; 260],
    cwd_len: usize,
}

impl Default for FileBrowser {
    fn default() -> Self {
        Self::new()
    }
}

impl FileBrowser {
    /// An empty listing at the root.
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_ENTRIES],
            count: 0,
            selected: 0,
            top: 0,
            cwd: [0; 260],
            cwd_len: 0,
        }
    }

    /// Forget every row.
    pub fn clear(&mut self) {
        self.entries = [None; MAX_ENTRIES];
        self.count = 0;
        self.selected = 0;
        self.top = 0;
    }

    /// Append a row; rows past [`MAX_ENTRIES`] are dropped.
    pub fn push(&mut self, entry: FileEntry) -> bool {
        if self.count == MAX_ENTRIES {
            return false;
        }
        self.entries[self.count] = Some(entry);
        self.count += 1;
        true
    }

    /// Number of rows.
    pub const fn len(&self) -> usize {
        self.count
    }

    /// True when no row is loaded.
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Row by index.
    pub fn entry(&self, index: usize) -> Option<&FileEntry> {
        if index >= self.count {
            return None;
        }
        self.entries[index].as_ref()
    }

    /// Selected row index.
    pub const fn selected_index(&self) -> usize {
        self.selected
    }

    /// Selected row.
    pub fn selected(&self) -> Option<&FileEntry> {
        self.entry(self.selected)
    }

    /// Index of the first painted row.
    pub const fn top(&self) -> usize {
        self.top
    }

    /// Select a row (clamped) and keep it visible in `rows` painted rows.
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

    /// Select the next row (wrapping).
    pub fn next(&mut self, rows: usize) -> bool {
        if self.count == 0 {
            return false;
        }
        self.select((self.selected + 1) % self.count, rows)
    }

    /// Select the previous row (wrapping).
    pub fn prev(&mut self, rows: usize) -> bool {
        if self.count == 0 {
            return false;
        }
        self.select((self.selected + self.count - 1) % self.count, rows)
    }

    /// Adjust `top` so the selected row is inside the first `rows` rows.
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

    /// Set the directory shown in the header.
    pub fn set_cwd(&mut self, path: &str) {
        self.cwd_len = 0;
        for byte in path.bytes().take(self.cwd.len()) {
            self.cwd[self.cwd_len] = byte;
            self.cwd_len += 1;
        }
    }

    /// The directory shown in the header.
    pub fn cwd(&self) -> &str {
        core::str::from_utf8(&self.cwd[..self.cwd_len]).unwrap_or("/")
    }

    /// Rows that fit in a client area of `height` pixels below the header.
    pub fn rows_for_height(height: usize, header: usize, row_height: usize) -> usize {
        height.saturating_sub(header + 4) / row_height.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(count: usize) -> FileBrowser {
        let mut browser = FileBrowser::new();
        for index in 0..count {
            let mut name = [b'x'; 3];
            name[1] = b'0' + (index % 10) as u8;
            let text = core::str::from_utf8(&name).unwrap();
            browser.push(FileEntry::new(text, index as u64, index % 2 == 0));
        }
        browser
    }

    #[test]
    fn capacity_is_bounded() {
        let mut browser = FileBrowser::new();
        for index in 0..MAX_ENTRIES + 5 {
            let accepted = browser.push(FileEntry::new("x", index as u64, false));
            assert_eq!(accepted, index < MAX_ENTRIES);
        }
        assert_eq!(browser.len(), MAX_ENTRIES);
    }

    #[test]
    fn names_are_truncated_at_the_limit() {
        let long = "a".repeat(NAME_MAX + 20);
        let entry = FileEntry::new(&long, 1, false);
        assert_eq!(entry.name().len(), NAME_MAX);
    }

    #[test]
    fn selection_wraps_and_scrolls() {
        let mut browser = filled(30);
        assert_eq!(browser.selected_index(), 0);
        for _ in 0..10 {
            browser.next(5);
        }
        assert_eq!(browser.selected_index(), 10);
        assert_eq!(browser.top(), 6, "selected row must stay visible");
        browser.prev(5);
        assert_eq!(browser.selected_index(), 9);
        assert!(browser.select(0, 5));
        assert_eq!(browser.top(), 0);
        assert!(!browser.select(0, 5), "same row is not a change");
        assert!(browser.select(usize::MAX, 5));
        assert_eq!(browser.selected_index(), 29);
    }

    #[test]
    fn empty_browser_ignores_navigation() {
        let mut browser = FileBrowser::new();
        assert!(!browser.next(5));
        assert!(!browser.prev(5));
        assert!(browser.selected().is_none());
    }

    #[test]
    fn cwd_is_stored_and_truncated() {
        let mut browser = FileBrowser::new();
        browser.set_cwd("/EFI/RustOS");
        assert_eq!(browser.cwd(), "/EFI/RustOS");
        let long = "/".repeat(400);
        browser.set_cwd(&long);
        assert_eq!(browser.cwd().len(), 260);
    }

    #[test]
    fn rows_for_height() {
        assert_eq!(FileBrowser::rows_for_height(300, 24, 18), 15);
        assert_eq!(FileBrowser::rows_for_height(10, 24, 18), 0);
    }
}
