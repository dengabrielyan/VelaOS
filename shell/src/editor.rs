//! A fixed-capacity line editor with optional history.
//!
//! The editor is a pure state machine: feed it key bytes and it reports what
//! the shell should do ([`Edit`]). It never panics on arbitrary input and
//! only ever stores printable ASCII, so [`LineEditor::line`] is always valid
//! UTF-8.
//!
//! Supported keys:
//!
//! * printable ASCII `0x20..=0x7e` - inserted and echoed;
//! * `\r` / `\n` (Enter) - [`Edit::Line`]; the second half of a CRLF pair is
//!   swallowed;
//! * Backspace (`0x08`) and DEL (`0x7f`) - [`Edit::Backspace`];
//! * Ctrl+C (`0x03`) - [`Edit::Cancel`], the line is discarded;
//! * Ctrl+D (`0x04`) - [`Edit::Eof`] on an empty line, ignored otherwise;
//! * Tab (`0x09`) - inserted as one space;
//! * `ESC [ A` / `ESC [ B` (and `ESC O A` / `ESC O B`) - history Up/Down,
//!   reported as [`Edit::Repaint`] because the whole line changed;
//! * every other byte - ignored (non-ASCII/UTF-8 bytes are dropped, never
//!   half-inserted, so the line cannot be corrupted).
//!
//! After handling [`Edit::Line`] the caller must read [`LineEditor::line`]
//! and then call [`LineEditor::commit_line`] to store it in history and
//! reset the editor.

/// Default maximum line length in bytes.
pub const DEFAULT_MAX_LINE: usize = 128;

/// Default number of history entries (0 disables history).
pub const DEFAULT_HISTORY: usize = 8;

/// A [`LineEditor`] with the default line length and history size.
pub type DefaultLineEditor = LineEditor<DEFAULT_MAX_LINE, DEFAULT_HISTORY>;

/// What a fed byte did to the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Consumed with no visible effect.
    Ignored,
    /// A printable byte was appended; echo it.
    Echo(u8),
    /// One byte was removed; erase one column on screen.
    Backspace,
    /// The line is full; the byte was dropped.
    Full,
    /// The whole line changed (history recall); redraw it.
    Repaint,
    /// Enter: a complete line is ready in [`LineEditor::line`].
    Line,
    /// Ctrl+C: the line was discarded.
    Cancel,
    /// Ctrl+D on an empty line: end of input.
    Eof,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Escape {
    None,
    Esc,
    Csi,
    Ss3,
}

/// A fixed-capacity line editor.
///
/// `MAX` is the line length in bytes, `HISTORY` the number of remembered
/// lines. Both default to kernel-friendly values; use smaller ones in tests
/// or on memory-constrained targets.
pub struct LineEditor<const MAX: usize = DEFAULT_MAX_LINE, const HISTORY: usize = DEFAULT_HISTORY> {
    buffer: [u8; MAX],
    len: usize,
    history: [[u8; MAX]; HISTORY],
    history_len: [usize; HISTORY],
    history_start: usize,
    history_count: usize,
    /// 0 = editing the draft, 1 = newest history entry, 2 = older, ...
    navigation: usize,
    draft: [u8; MAX],
    draft_len: usize,
    escape: Escape,
    newline_twin: Option<u8>,
}

impl<const MAX: usize, const HISTORY: usize> LineEditor<MAX, HISTORY> {
    /// An empty editor.
    pub const fn new() -> Self {
        Self {
            buffer: [0; MAX],
            len: 0,
            history: [[0; MAX]; HISTORY],
            history_len: [0; HISTORY],
            history_start: 0,
            history_count: 0,
            navigation: 0,
            draft: [0; MAX],
            draft_len: 0,
            escape: Escape::None,
            newline_twin: None,
        }
    }

    /// The current line. Always printable ASCII, hence valid UTF-8.
    pub fn line(&self) -> &str {
        core::str::from_utf8(&self.buffer[..self.len]).unwrap_or("")
    }

    /// The current line as raw bytes.
    pub fn line_bytes(&self) -> &[u8] {
        &self.buffer[..self.len]
    }

    /// Current line length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the current line is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Maximum line length in bytes (`MAX`).
    pub const fn capacity(&self) -> usize {
        MAX
    }

    /// Number of history entries currently stored.
    pub fn history_len(&self) -> usize {
        self.history_count
    }

    /// Discard the current line, the draft and any history navigation.
    pub fn clear(&mut self) {
        self.len = 0;
        self.navigation = 0;
        self.draft_len = 0;
    }

    /// Store the finished line in history (if non-empty and new) and reset
    /// the editor. Call after handling [`Edit::Line`].
    pub fn commit_line(&mut self) {
        self.push_history();
        self.clear();
    }

    /// Feed one key byte.
    pub fn feed(&mut self, byte: u8) -> Edit {
        // CRLF and LFCR are pairs. Two consecutive Enter presses are
        // distinct commands, even when both came from the PS/2 decoder.
        if self.newline_twin.take() == Some(byte) {
            return Edit::Ignored;
        }
        // A partial escape sequence must not consume Enter or Ctrl+C.
        if byte.is_ascii_control() {
            self.escape = Escape::None;
        }
        match self.escape {
            Escape::Esc => {
                self.escape = match byte {
                    b'[' => Escape::Csi,
                    b'O' => Escape::Ss3,
                    _ => Escape::None,
                };
                return Edit::Ignored;
            }
            Escape::Csi => {
                // CSI ends with a byte in 0x40..=0x7e; parameters precede it.
                if (0x40..=0x7e).contains(&byte) {
                    self.escape = Escape::None;
                    return match byte {
                        b'A' => self.history_up(),
                        b'B' => self.history_down(),
                        _ => Edit::Ignored,
                    };
                }
                return Edit::Ignored;
            }
            Escape::Ss3 => {
                self.escape = Escape::None;
                return match byte {
                    b'A' => self.history_up(),
                    b'B' => self.history_down(),
                    _ => Edit::Ignored,
                };
            }
            Escape::None => {}
        }
        match byte {
            0x1b => {
                self.escape = Escape::Esc;
                Edit::Ignored
            }
            b'\r' | b'\n' => {
                self.newline_twin = Some(if byte == b'\r' { b'\n' } else { b'\r' });
                Edit::Line
            }
            0x08 | 0x7f => self.backspace(),
            0x03 => {
                self.clear();
                Edit::Cancel
            }
            0x04 => {
                if self.len == 0 {
                    Edit::Eof
                } else {
                    Edit::Ignored
                }
            }
            0x09 => self.insert(b' '),
            0x20..=0x7e => self.insert(byte),
            _ => Edit::Ignored,
        }
    }

    fn insert(&mut self, byte: u8) -> Edit {
        if self.len >= MAX {
            return Edit::Full;
        }
        self.buffer[self.len] = byte;
        self.len += 1;
        Edit::Echo(byte)
    }

    fn backspace(&mut self) -> Edit {
        if self.len == 0 {
            return Edit::Ignored;
        }
        self.len -= 1;
        Edit::Backspace
    }

    fn push_history(&mut self) {
        if HISTORY == 0 || self.len == 0 {
            return;
        }
        if self.history_count > 0 {
            let newest = self.history_index(1);
            if self.history_len[newest] == self.len
                && self.history[newest][..self.len] == self.buffer[..self.len]
            {
                return;
            }
        }
        let slot = if self.history_count < HISTORY {
            let slot = (self.history_start + self.history_count) % HISTORY;
            self.history_count += 1;
            slot
        } else {
            let slot = self.history_start;
            self.history_start = (self.history_start + 1) % HISTORY;
            slot
        };
        self.history[slot][..self.len].copy_from_slice(&self.buffer[..self.len]);
        self.history_len[slot] = self.len;
    }

    /// Index of the `newest_first`-th history entry (1 = newest).
    fn history_index(&self, newest_first: usize) -> usize {
        (self.history_start + self.history_count - newest_first) % HISTORY
    }

    fn load_history(&mut self, newest_first: usize) {
        let slot = self.history_index(newest_first);
        let len = self.history_len[slot];
        self.buffer[..len].copy_from_slice(&self.history[slot][..len]);
        self.len = len;
    }

    fn history_up(&mut self) -> Edit {
        if self.navigation >= self.history_count {
            return Edit::Ignored;
        }
        if self.navigation == 0 {
            self.draft[..self.len].copy_from_slice(&self.buffer[..self.len]);
            self.draft_len = self.len;
        }
        self.navigation += 1;
        self.load_history(self.navigation);
        Edit::Repaint
    }

    fn history_down(&mut self) -> Edit {
        if self.navigation == 0 {
            return Edit::Ignored;
        }
        self.navigation -= 1;
        if self.navigation == 0 {
            let len = self.draft_len;
            self.buffer[..len].copy_from_slice(&self.draft[..len]);
            self.len = len;
        } else {
            self.load_history(self.navigation);
        }
        Edit::Repaint
    }
}

impl<const MAX: usize, const HISTORY: usize> Default for LineEditor<MAX, HISTORY> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_str<const M: usize, const H: usize>(
        editor: &mut LineEditor<M, H>,
        text: &str,
    ) -> Vec<Edit> {
        text.bytes().map(|byte| editor.feed(byte)).collect()
    }

    fn submit<const M: usize, const H: usize>(editor: &mut LineEditor<M, H>, line: &str) {
        type_str(editor, line);
        assert_eq!(editor.feed(b'\r'), Edit::Line);
        assert_eq!(editor.line(), line);
        editor.commit_line();
    }

    #[test]
    fn typing_echoes_and_builds_the_line() {
        let mut editor = LineEditor::<16, 4>::new();
        assert_eq!(editor.feed(b'h'), Edit::Echo(b'h'));
        assert_eq!(editor.feed(b'i'), Edit::Echo(b'i'));
        assert_eq!(editor.line(), "hi");
        assert_eq!(editor.line_bytes(), b"hi");
        assert_eq!(editor.len(), 2);
        assert!(!editor.is_empty());
        assert_eq!(editor.capacity(), 16);
    }

    #[test]
    fn backspace_removes_one_byte_and_stops_at_empty() {
        let mut editor = LineEditor::<16, 4>::new();
        type_str(&mut editor, "ab");
        assert_eq!(editor.feed(0x08), Edit::Backspace);
        assert_eq!(editor.line(), "a");
        assert_eq!(editor.feed(0x7f), Edit::Backspace);
        assert!(editor.is_empty());
        assert_eq!(editor.feed(0x08), Edit::Ignored);
    }

    #[test]
    fn enter_returns_line_and_swallows_the_crlf_twin() {
        let mut editor = LineEditor::<16, 4>::new();
        type_str(&mut editor, "ls");
        assert_eq!(editor.feed(b'\r'), Edit::Line);
        // The line stays available until commit_line.
        assert_eq!(editor.line(), "ls");
        editor.commit_line();
        assert_eq!(editor.feed(b'\n'), Edit::Ignored);
        assert!(editor.is_empty());

        type_str(&mut editor, "x");
        assert_eq!(editor.feed(b'\n'), Edit::Line);
        editor.commit_line();
        assert_eq!(editor.feed(b'\r'), Edit::Ignored);
    }

    #[test]
    fn repeated_enters_and_interrupted_escape_sequences() {
        let mut editor = LineEditor::<16, 4>::new();
        for byte in b"\r\r\r" {
            assert_eq!(editor.feed(*byte), Edit::Line);
            editor.commit_line();
        }
        assert_eq!(editor.feed(b'\n'), Edit::Ignored);
        assert_eq!(editor.feed(b'\n'), Edit::Line);
        type_str(&mut editor, "mem\x1b[");
        assert_eq!(editor.feed(3), Edit::Cancel);
        assert!(editor.is_empty());
        type_str(&mut editor, "help\x1b");
        assert_eq!(editor.feed(b'\r'), Edit::Line);
        assert_eq!(editor.line(), "help");
    }

    #[test]
    fn ctrl_c_cancels_and_resets() {
        let mut editor = LineEditor::<16, 4>::new();
        type_str(&mut editor, "oops");
        assert_eq!(editor.feed(0x03), Edit::Cancel);
        assert!(editor.is_empty());
        // A following Enter is a fresh line, not a CRLF twin.
        assert_eq!(editor.feed(b'y'), Edit::Echo(b'y'));
    }

    #[test]
    fn ctrl_d_is_eof_only_on_an_empty_line() {
        let mut editor = LineEditor::<16, 4>::new();
        type_str(&mut editor, "a");
        assert_eq!(editor.feed(0x04), Edit::Ignored);
        assert_eq!(editor.feed(0x08), Edit::Backspace);
        assert_eq!(editor.feed(0x04), Edit::Eof);
    }

    #[test]
    fn max_line_length_drops_extra_bytes() {
        let mut editor = LineEditor::<4, 0>::new();
        assert_eq!(editor.feed(b'a'), Edit::Echo(b'a'));
        assert_eq!(editor.feed(b'b'), Edit::Echo(b'b'));
        assert_eq!(editor.feed(b'c'), Edit::Echo(b'c'));
        assert_eq!(editor.feed(b'd'), Edit::Echo(b'd'));
        assert_eq!(editor.feed(b'e'), Edit::Full);
        assert_eq!(editor.line(), "abcd");
        assert_eq!(editor.len(), 4);
    }

    #[test]
    fn tab_becomes_a_space() {
        let mut editor = LineEditor::<8, 0>::new();
        assert_eq!(editor.feed(b'\t'), Edit::Echo(b' '));
        assert_eq!(editor.line(), " ");
    }

    #[test]
    fn high_bytes_and_stray_controls_are_ignored() {
        let mut editor = LineEditor::<16, 4>::new();
        for byte in [0x00, 0x01, 0x02, 0x05, 0x1f, 0x80, 0x9f, 0xc3, 0xa9, 0xff] {
            assert_eq!(editor.feed(byte), Edit::Ignored, "byte {byte:#04x}");
        }
        assert!(editor.is_empty());
        assert!(editor.line().is_ascii());
    }

    #[test]
    fn every_byte_is_safe_and_the_line_stays_utf8() {
        let mut editor = LineEditor::<8, 2>::new();
        for byte in 0..=u8::MAX {
            editor.feed(byte);
            assert!(editor.line().is_ascii());
            assert!(editor.len() <= 8);
            editor.commit_line();
        }
    }

    #[test]
    fn zero_capacity_editor_is_safe() {
        let mut editor = LineEditor::<0, 0>::new();
        for byte in 0..=u8::MAX {
            let _ = editor.feed(byte);
            assert!(editor.is_empty());
        }
        assert_eq!(editor.capacity(), 0);
        assert_eq!(editor.history_len(), 0);
    }

    #[test]
    fn history_up_down_walks_entries_and_restores_the_draft() {
        let mut editor = LineEditor::<16, 4>::new();
        submit(&mut editor, "one");
        submit(&mut editor, "two");
        assert_eq!(editor.history_len(), 2);

        type_str(&mut editor, "draft");
        assert_eq!(editor.feed(0x1b), Edit::Ignored); // ESC
        assert_eq!(editor.feed(b'['), Edit::Ignored);
        assert_eq!(editor.feed(b'A'), Edit::Repaint);
        assert_eq!(editor.line(), "two");
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        assert_eq!(editor.feed(b'['), Edit::Ignored);
        assert_eq!(editor.feed(b'A'), Edit::Repaint);
        assert_eq!(editor.line(), "one");
        // Already at the oldest entry.
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        assert_eq!(editor.feed(b'['), Edit::Ignored);
        assert_eq!(editor.feed(b'A'), Edit::Ignored);
        // Back down to "two", then to the saved draft.
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        assert_eq!(editor.feed(b'['), Edit::Ignored);
        assert_eq!(editor.feed(b'B'), Edit::Repaint);
        assert_eq!(editor.line(), "two");
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        assert_eq!(editor.feed(b'['), Edit::Ignored);
        assert_eq!(editor.feed(b'B'), Edit::Repaint);
        assert_eq!(editor.line(), "draft");
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        assert_eq!(editor.feed(b'['), Edit::Ignored);
        assert_eq!(editor.feed(b'B'), Edit::Ignored);
    }

    #[test]
    fn ss3_arrows_work_too() {
        let mut editor = LineEditor::<8, 2>::new();
        submit(&mut editor, "hi");
        type_str(&mut editor, "\x1bOA");
        assert_eq!(editor.line(), "hi");
        type_str(&mut editor, "\x1bOB");
        assert!(editor.is_empty());
    }

    #[test]
    fn unknown_escape_sequences_are_consumed() {
        let mut editor = LineEditor::<8, 2>::new();
        type_str(&mut editor, "hi");
        // Home: ESC [ H is one complete CSI sequence.
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        assert_eq!(editor.feed(b'['), Edit::Ignored);
        assert_eq!(editor.feed(b'H'), Edit::Ignored);
        // Parameterised sequence: ESC [ 1 ; 5 C (Ctrl+Right).
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        for byte in b"[1;5C" {
            assert_eq!(editor.feed(*byte), Edit::Ignored);
        }
        // The editor is still usable and did not insert the sequence bytes.
        assert_eq!(editor.line(), "hi");
        assert_eq!(editor.feed(b'x'), Edit::Echo(b'x'));
    }

    #[test]
    fn escape_swallows_the_next_plain_key() {
        let mut editor = LineEditor::<8, 0>::new();
        assert_eq!(editor.feed(0x1b), Edit::Ignored);
        assert_eq!(editor.feed(b'x'), Edit::Ignored);
        assert!(editor.is_empty());
        assert_eq!(editor.feed(b'y'), Edit::Echo(b'y'));
    }

    #[test]
    fn history_skips_empty_lines_and_duplicates() {
        let mut editor = LineEditor::<8, 4>::new();
        submit(&mut editor, "");
        submit(&mut editor, "same");
        submit(&mut editor, "same");
        submit(&mut editor, "other");
        assert_eq!(editor.history_len(), 2);
        type_str(&mut editor, "\x1b[A");
        assert_eq!(editor.line(), "other");
        type_str(&mut editor, "\x1b[A");
        assert_eq!(editor.line(), "same");
    }

    #[test]
    fn history_ring_keeps_the_newest_entries() {
        let mut editor = LineEditor::<8, 2>::new();
        submit(&mut editor, "a");
        submit(&mut editor, "b");
        submit(&mut editor, "c");
        assert_eq!(editor.history_len(), 2);
        type_str(&mut editor, "\x1b[A");
        assert_eq!(editor.line(), "c");
        type_str(&mut editor, "\x1b[A");
        assert_eq!(editor.line(), "b");
        type_str(&mut editor, "\x1b[A");
        assert_eq!(editor.line(), "b");
    }

    #[test]
    fn history_can_be_disabled() {
        let mut editor = LineEditor::<8, 0>::new();
        submit(&mut editor, "x");
        assert_eq!(editor.history_len(), 0);
        type_str(&mut editor, "\x1b[A");
        assert!(editor.is_empty());
    }

    #[test]
    fn commit_line_resets_navigation_and_draft() {
        let mut editor = LineEditor::<8, 4>::new();
        submit(&mut editor, "one");
        type_str(&mut editor, "draft");
        type_str(&mut editor, "\x1b[A");
        assert_eq!(editor.line(), "one");
        assert_eq!(editor.feed(b'\r'), Edit::Line);
        editor.commit_line();
        assert!(editor.is_empty());
        type_str(&mut editor, "\x1b[A");
        assert_eq!(editor.line(), "one");
    }

    #[test]
    fn default_editor_is_empty() {
        let editor = DefaultLineEditor::default();
        assert!(editor.is_empty());
        assert_eq!(editor.capacity(), DEFAULT_MAX_LINE);
        assert_eq!(editor.history_len(), 0);
    }
}
