//! Line editor for the GUI terminal window.
//!
//! The `rustos-gui` terminal widget owns the scrollback and draws it; this
//! session owns the *input* line because the widget's own `enter` executes
//! its built-in demo commands. The kernel GUI feeds every edited line to the
//! real `rustos-shell` dispatcher instead, so the editor is kept here, in the
//! host-testable library half.
//!
//! It is a plain byte editor with a small history ring: printable ASCII is
//! inserted, Backspace deletes, Enter submits, Up/Down recall history. It
//! never panics on any byte value.

/// Maximum bytes in one command line.
pub const LINE_MAX: usize = 128;
/// History entries kept.
pub const HISTORY: usize = 8;

/// A fixed-capacity ASCII line.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Line {
    buf: [u8; LINE_MAX],
    len: usize,
}

impl Default for Line {
    fn default() -> Self {
        Self::new()
    }
}

impl Line {
    /// An empty line.
    pub const fn new() -> Self {
        Self {
            buf: [0; LINE_MAX],
            len: 0,
        }
    }

    /// The line as text (always valid ASCII).
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("?")
    }

    /// Number of bytes.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True when nothing is stored.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Forget every byte.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Append one printable ASCII byte if there is room.
    pub fn push_byte(&mut self, byte: u8) -> bool {
        if self.len == LINE_MAX || !(0x20..=0x7e).contains(&byte) {
            return false;
        }
        self.buf[self.len] = byte;
        self.len += 1;
        true
    }

    /// Append a string, dropping bytes that do not fit.
    pub fn push_str(&mut self, text: &str) {
        for byte in text.bytes() {
            if !self.push_byte(byte) {
                break;
            }
        }
    }

    /// Remove the last byte.
    pub fn pop(&mut self) -> Option<u8> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        Some(self.buf[self.len])
    }

    /// Copy another line into this one.
    pub fn copy_from(&mut self, other: &Line) {
        self.buf = other.buf;
        self.len = other.len;
    }
}

/// Result of feeding one byte to the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// A printable byte was inserted; redraw the line.
    Echo,
    /// A byte was removed; redraw the line.
    Backspace,
    /// Enter: the line is complete, call [`TerminalSession::take_command`].
    Submit,
    /// Up/Down replaced the line with a history entry; redraw it.
    Recall,
    /// Ignored (non-printable, full, empty history, ...).
    Ignored,
}

/// Input line plus history.
pub struct TerminalSession {
    line: Line,
    cursor: usize,
    history: [Line; HISTORY],
    history_len: usize,
    history_index: usize,
    draft: Line,
}

impl Default for TerminalSession {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalSession {
    /// An empty session.
    pub const fn new() -> Self {
        Self {
            line: Line::new(),
            cursor: 0,
            history: [Line::new(); HISTORY],
            history_len: 0,
            history_index: 0,
            draft: Line::new(),
        }
    }

    /// The line being edited.
    pub fn line(&self) -> &Line {
        &self.line
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn move_to(&mut self, index: usize) -> Edit {
        let next = index.min(self.line.len);
        if next == self.cursor { return Edit::Ignored; }
        self.cursor = next;
        Edit::Recall
    }

    pub fn delete(&mut self) -> Edit {
        if self.cursor == self.line.len { return Edit::Ignored; }
        self.line.buf.copy_within(self.cursor + 1..self.line.len, self.cursor);
        self.line.len -= 1;
        Edit::Backspace
    }

    /// Number of history entries.
    pub const fn history_len(&self) -> usize {
        self.history_len
    }

    /// Feed one byte (raw keyboard value).
    pub fn feed(&mut self, byte: u8) -> Edit {
        match byte {
            b'\r' | b'\n' => Edit::Submit,
            0x08 | 0x7f => {
                if self.cursor == 0 { return Edit::Ignored; }
                self.cursor -= 1;
                self.delete()
            }
            0x1b => Edit::Ignored, // escape sequences are consumed elsewhere
            0x20..=0x7e => {
                if self.line.len == LINE_MAX { return Edit::Ignored; }
                self.line.buf.copy_within(self.cursor..self.line.len, self.cursor + 1);
                self.line.buf[self.cursor] = byte;
                self.cursor += 1;
                self.line.len += 1;
                Edit::Echo
            }
            _ => Edit::Ignored,
        }
    }

    /// Recall the previous history entry (Up arrow).
    pub fn history_up(&mut self) -> Edit {
        if self.history_index <= self.history_len.saturating_sub(HISTORY) {
            return Edit::Ignored;
        }
        if self.history_index == self.history_len {
            self.draft.copy_from(&self.line);
        }
        self.history_index -= 1;
        self.line.copy_from(&self.history[self.history_index % HISTORY]);
        self.cursor = self.line.len;
        Edit::Recall
    }

    /// Recall the next history entry, or the saved draft (Down arrow).
    pub fn history_down(&mut self) -> Edit {
        if self.history_index >= self.history_len {
            return Edit::Ignored;
        }
        self.history_index += 1;
        if self.history_index == self.history_len {
            self.line.copy_from(&self.draft);
        } else {
            self.line.copy_from(&self.history[self.history_index % HISTORY]);
        }
        self.cursor = self.line.len;
        Edit::Recall
    }

    /// Take the submitted line, remember it in history and reset the editor.
    pub fn take_command(&mut self) -> Line {
        let command = self.line;
        self.line.clear();
        self.cursor = 0;
        self.history_index = self.history_len;
        self.draft.clear();
        if !command.is_empty() {
            self.history[self.history_len % HISTORY] = command;
            self.history_len += 1;
            self.history_index = self.history_len;
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_backspace_and_submit() {
        let mut session = TerminalSession::new();
        for byte in b"help" {
            assert_eq!(session.feed(*byte), Edit::Echo);
        }
        assert_eq!(session.line().as_str(), "help");
        assert_eq!(session.feed(0x7f), Edit::Backspace);
        assert_eq!(session.line().as_str(), "hel");
        assert_eq!(session.feed(b'\r'), Edit::Submit);
        let command = session.take_command();
        assert_eq!(command.as_str(), "hel");
        assert!(session.line().is_empty());
        assert_eq!(session.history_len(), 1);
    }

    #[test]
    fn non_printable_and_full_lines_are_ignored() {
        let mut session = TerminalSession::new();
        assert_eq!(session.feed(0x01), Edit::Ignored);
        for _ in 0..LINE_MAX {
            assert_eq!(session.feed(b'x'), Edit::Echo);
        }
        assert_eq!(session.feed(b'y'), Edit::Ignored);
        assert_eq!(session.line().len(), LINE_MAX);
    }

    #[test]
    fn history_recalls_and_restores_the_draft() {
        let mut session = TerminalSession::new();
        for text in ["first", "second"] {
            for byte in text.bytes() {
                session.feed(byte);
            }
            session.feed(b'\r');
            session.take_command();
        }
        assert_eq!(session.history_len(), 2);
        for byte in b"dra" {
            session.feed(*byte);
        }
        assert_eq!(session.history_up(), Edit::Recall);
        assert_eq!(session.line().as_str(), "second");
        assert_eq!(session.history_up(), Edit::Recall);
        assert_eq!(session.line().as_str(), "first");
        assert_eq!(session.history_up(), Edit::Ignored);
        assert_eq!(session.history_down(), Edit::Recall);
        assert_eq!(session.line().as_str(), "second");
        assert_eq!(session.history_down(), Edit::Recall);
        assert_eq!(session.line().as_str(), "dra");
    }

    #[test]
    fn history_ring_is_bounded() {
        let mut session = TerminalSession::new();
        for index in 0..HISTORY + 3 {
            let text = format!("cmd{}", index);
            for byte in text.bytes() {
                session.feed(byte);
            }
            session.feed(b'\r');
            session.take_command();
        }
        assert_eq!(session.history_len(), HISTORY + 3);
        // The most recent entry is recalled first.
        session.history_up();
        assert_eq!(session.line().as_str(), "cmd10");
        for _ in 1..HISTORY { assert_eq!(session.history_up(), Edit::Recall); }
        assert_eq!(session.line().as_str(), "cmd3");
        assert_eq!(session.history_up(), Edit::Ignored);
    }

    #[test]
    fn edits_in_the_middle_do_not_lose_the_suffix() {
        let mut session = TerminalSession::new();
        for ch in b"dirr" { session.feed(*ch); }
        session.move_to(1);
        session.delete();
        session.feed(b'i');
        session.move_to(3);
        session.feed(8);
        assert_eq!(session.cursor(), 2);
        assert_eq!(session.take_command().as_str(), "dir");
        assert_eq!(session.cursor(), 0);
        session.history_up();
        assert_eq!(session.cursor(), 3);
        assert_eq!(session.delete(), Edit::Ignored);
    }
}
