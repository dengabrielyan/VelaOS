//! Compact single-entry clipboard for RustOS.
//!
//! The crate is `#![no_std]`, has no dependencies, performs no heap
//! allocation, uses no `unsafe`, and stores either one UTF-8 text entry or one
//! file-manager item.

#![no_std]

/// Maximum UTF-8 byte length accepted by [`Clipboard::set_text`].
pub const TEXT_CAPACITY: usize = 8192;

#[derive(Clone, Copy)]
enum Entry {
    Empty,
    Text,
    Item { id: u16, cut: bool },
}

/// Single-entry clipboard with inline text storage.
#[derive(Clone)]
pub struct Clipboard {
    entry: Entry,
    text_len: usize,
    text: [u8; TEXT_CAPACITY],
}

impl Clipboard {
    /// Creates an empty clipboard; usable in a `const` initializer.
    pub const fn new() -> Self {
        Self {
            entry: Entry::Empty,
            text_len: 0,
            text: [0; TEXT_CAPACITY],
        }
    }

    /// Clears the current entry.
    pub fn clear(&mut self) {
        self.entry = Entry::Empty;
        self.text_len = 0;
    }

    /// Stores `text` as the current entry.
    ///
    /// Returns `true` on success. If `text` is longer than
    /// [`TEXT_CAPACITY`] bytes, returns `false` without truncating and leaves
    /// the previous entry untouched.
    pub fn set_text(&mut self, text: &str) -> bool {
        let bytes = text.as_bytes();
        if bytes.len() > TEXT_CAPACITY {
            return false;
        }
        self.text[..bytes.len()].copy_from_slice(bytes);
        self.text_len = bytes.len();
        self.entry = Entry::Text;
        true
    }

    /// Returns the current text entry, or `None` for an empty/item entry.
    pub fn text(&self) -> Option<&str> {
        match self.entry {
            Entry::Text => core::str::from_utf8(&self.text[..self.text_len]).ok(),
            Entry::Empty | Entry::Item { .. } => None,
        }
    }

    /// Replaces the current entry with a file-manager item.
    pub fn set_item(&mut self, id: u16, cut: bool) {
        self.entry = Entry::Item { id, cut };
        self.text_len = 0;
    }

    /// Returns `(id, cut)` if the current entry is an item.
    pub fn item(&self) -> Option<(u16, bool)> {
        match self.entry {
            Entry::Item { id, cut } => Some((id, cut)),
            Entry::Empty | Entry::Text => None,
        }
    }

    /// Clears the entry only when it is an item with matching `id`.
    ///
    /// Text entries and items with another id are left untouched.
    pub fn invalidate(&mut self, id: u16) {
        if let Entry::Item { id: current, .. } = self.entry {
            if current == id {
                self.entry = Entry::Empty;
                self.text_len = 0;
            }
        }
    }
}

impl Default for Clipboard {
    fn default() -> Self {
        Self::new()
    }
}
