//! Fixed-capacity UTF-8 text buffers used by the browser state.

use core::fmt;

/// Fixed-capacity UTF-8 string with no allocator.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    pub const fn new() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Replace the contents, keeping the longest prefix that fits on a UTF-8
    /// character boundary. Returns `true` if the whole string fit.
    pub fn set(&mut self, text: &str) -> bool {
        self.clear();
        self.push_str(text)
    }

    /// Append text, truncating at a character boundary when full.
    pub fn push_str(&mut self, text: &str) -> bool {
        let mut all = true;
        for ch in text.chars() {
            if !self.push_char(ch) {
                all = false;
                break;
            }
        }
        all
    }

    pub fn push_char(&mut self, ch: char) -> bool {
        let mut encoded = [0u8; 4];
        let bytes = ch.encode_utf8(&mut encoded).as_bytes();
        if self.len + bytes.len() > N {
            return false;
        }
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        true
    }

    /// Append one ASCII byte (used by the address-bar editor).
    pub fn push_byte(&mut self, byte: u8) -> bool {
        if byte >= 0x80 || self.len >= N {
            return false;
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        true
    }

    /// Remove the last UTF-8 character.
    pub fn pop_char(&mut self) -> bool {
        if self.len == 0 {
            return false;
        }
        let mut len = self.len - 1;
        while len > 0 && (self.bytes[len] & 0xC0) == 0x80 {
            len -= 1;
        }
        self.len = len;
        true
    }

    /// Truncate to at most `len` bytes, backing up to a character boundary.
    pub fn truncate(&mut self, len: usize) {
        let mut len = len.min(self.len);
        // When `len == self.len` there is no byte at `bytes[len]` to inspect
        // (and for a full `Text<N>` that index is even out of bounds).
        while len > 0 && len < self.len && (self.bytes[len] & 0xC0) == 0x80 {
            len -= 1;
        }
        self.len = len;
    }

    /// Truncate to at most `len` bytes and return the removed suffix length.
    pub fn remove_from(&mut self, len: usize) {
        self.truncate(len);
    }

    pub fn replace_from(&mut self, start: usize, replacement: &str) -> bool {
        let start = start.min(self.len);
        let mut start = start;
        while start > 0 && start < self.len && (self.bytes[start] & 0xC0) == 0x80 {
            start -= 1;
        }
        self.len = start;
        self.push_str(replacement)
    }
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> fmt::Debug for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl<const N: usize> fmt::Write for Text<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.push_str(s) {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_full_buffer_and_utf8_boundaries_are_safe() {
        let mut full = Text::<4>::new();
        assert!(full.push_str("abcd"));
        full.truncate(4);
        assert_eq!(full.as_str(), "abcd");

        // "Привет" is 12 bytes; truncating inside a two-byte Cyrillic
        // character must back up and keep valid UTF-8.
        let mut ru = Text::<32>::new();
        assert!(ru.push_str("Привет"));
        ru.truncate(7);
        assert_eq!(ru.as_str(), "При");
        assert_eq!(ru.len(), 6);
        ru.truncate(1);
        assert_eq!(ru.as_str(), "");
        ru.truncate(0);
        assert!(ru.is_empty());
    }
}
