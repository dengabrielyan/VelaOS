//! Host contract tests for the fixed-capacity UTF-8 text editor model.

use std::mem::size_of;

use rustos_text_editor::*;

#[test]
fn limits_and_struct_size_contract() {
    assert_eq!(MAX_TEXT_BYTES, 8192);
    assert_eq!(MAX_HISTORY_ENTRIES, 128);
    assert_eq!(MAX_HISTORY_BYTES, 32768);
    assert_eq!(MAX_STRUCT_BYTES, 48 * 1024);
    let size = size_of::<TextEditor>();
    assert!(
        size <= MAX_STRUCT_BYTES,
        "TextEditor is {size} B, limit is {MAX_STRUCT_BYTES} B"
    );
    println!("size_of::<TextEditor>() = {size} B");

    let mut ed = TextEditor::new();
    assert!(ed.is_empty());
    assert_eq!(ed.len(), 0);
    assert_eq!(ed.text(), "");
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.anchor(), 0);
    assert!(!ed.has_selection());
    assert_eq!(ed.selection(), None);
    assert_eq!(ed.selected_text(), "");
    assert_eq!(ed.remaining_capacity(), MAX_TEXT_BYTES);
    assert_eq!(ed.line_count(), 1);
    assert_eq!(ed.line_range(0), Some((0, 0)));
    assert_eq!(ed.line_range(1), None);
    assert_eq!(ed.cursor_line_column(), (0, 0));
    assert!(!ed.can_undo());
    assert!(!ed.can_redo());
    assert_eq!(ed.undo_depth(), 0);
    assert_eq!(ed.redo_depth(), 0);
    assert_eq!(ed.history_bytes(), 0);
    assert!(!ed.undo());
    assert!(!ed.redo());

    let defaulted = TextEditor::default();
    assert!(defaulted.is_empty());
}

#[test]
fn typing_utf8_editing_and_line_metadata() {
    let mut ed = TextEditor::new();
    assert!(!ed.backspace());
    assert!(!ed.delete());
    assert!(!ed.delete_selection());
    assert!(!ed.move_left(false));
    assert!(!ed.move_right(false));
    assert!(!ed.move_up(false));
    assert!(!ed.move_down(false));
    assert!(!ed.move_home(false));
    assert!(!ed.move_end(false));
    assert!(!ed.move_doc_start(false));
    assert!(!ed.move_doc_end(false));

    let sample = "Привет, мир!\nЁлка — 100 ₽";
    let mut expected = String::new();
    for ch in sample.chars() {
        assert!(ed.insert_char(ch));
        expected.push(ch);
        assert_eq!(ed.text(), expected);
        assert_eq!(ed.len(), expected.len());
        assert_eq!(ed.cursor(), expected.len());
        assert_eq!(ed.anchor(), expected.len());
        assert!(!ed.has_selection());
        assert!(!ed.insert_str(""));
    }
    assert_eq!(ed.undo_depth(), sample.chars().count());
    assert!(ed.can_undo());
    assert_eq!(ed.line_count(), 2);
    let newline = sample.find('\n').unwrap();
    assert_eq!(ed.line_range(0), Some((0, newline)));
    assert_eq!(ed.line_range(1), Some((newline + 1, sample.len())));
    assert_eq!(ed.line_range(2), None);
    assert_eq!(ed.cursor_line_column(), (1, "Ёлка — 100 ₽".chars().count()));

    // Backspace removes the whole 3-byte ruble sign, not individual bytes.
    let mut after_backspace = expected.clone();
    after_backspace.pop();
    assert!(ed.backspace());
    assert_eq!(ed.text(), after_backspace);
    assert_eq!(ed.cursor(), after_backspace.len());
    assert_eq!(ed.len(), after_backspace.len());

    // A 2-byte Cyrillic scalar is removed as one character too.
    assert!(ed.insert_str("я"));
    assert_eq!(ed.cursor(), after_backspace.len() + 2);
    assert!(ed.backspace());
    assert_eq!(ed.text(), after_backspace);
    assert_eq!(ed.cursor(), after_backspace.len());

    // Insert in the middle of UTF-8 text at a valid character boundary.
    assert!(ed.load("aбв"));
    assert!(ed.set_cursor(1));
    assert_eq!(ed.line_column(1), Some((0, 1)));
    assert!(ed.insert_char('Ж'));
    assert_eq!(ed.text(), "aЖбв");
    assert_eq!(ed.cursor(), 3);
    assert_eq!(ed.line_column(ed.cursor()), Some((0, 2)));

    // Forward Delete removes the scalar under/after the cursor.
    assert!(ed.set_cursor(1));
    assert!(ed.delete());
    assert_eq!(ed.text(), "aбв");
    assert_eq!(ed.cursor(), 1);
    assert!(ed.set_cursor(ed.len()));
    assert!(!ed.delete());
    assert!(ed.set_cursor(0));
    assert!(!ed.backspace());
    assert!(ed.delete());
    assert_eq!(ed.text(), "бв");
}

#[test]
fn utf8_boundaries_invalid_offsets_and_line_columns() {
    let mut ed = TextEditor::new();
    assert!(ed.load("aбв"));
    assert!(ed.set_cursor(1));
    assert!(!ed.set_cursor(2)); // inside 'б'
    assert!(!ed.set_cursor(usize::MAX));
    assert_eq!(ed.cursor(), 1);
    assert!(!ed.set_selection(3, 2)); // cursor inside 'б'
    assert!(!ed.set_selection(2, 3)); // anchor inside 'б'
    assert_eq!(ed.anchor(), 1);
    assert_eq!(ed.cursor(), 1);

    assert!(ed.load("аб\nвгд\n\nё"));
    assert_eq!(ed.line_count(), 4);
    assert_eq!(ed.line_range(0), Some((0, 4)));
    assert_eq!(ed.line_range(1), Some((5, 11)));
    assert_eq!(ed.line_range(2), Some((12, 12)));
    assert_eq!(ed.line_range(3), Some((13, 15)));
    assert_eq!(ed.line_range(4), None);
    assert_eq!(ed.line_column(0), Some((0, 0)));
    assert_eq!(ed.line_column(2), Some((0, 1)));
    assert_eq!(ed.line_column(4), Some((0, 2)));
    assert_eq!(ed.line_column(5), Some((1, 0)));
    assert_eq!(ed.line_column(6), None);
    assert_eq!(ed.line_column(11), Some((1, 3)));
    assert_eq!(ed.line_column(12), Some((2, 0)));
    assert_eq!(ed.line_column(13), Some((3, 0)));
    assert_eq!(ed.line_column(15), Some((3, 1)));
    assert_eq!(ed.line_column(16), None);

    assert!(ed.set_cursor(11));
    assert_eq!(ed.cursor_line_column(), (1, 3));
    assert!(ed.load(""));
    assert_eq!(ed.line_count(), 1);
    assert_eq!(ed.line_range(0), Some((0, 0)));
}

#[test]
fn selection_movement_and_replacement() {
    let mut ed = TextEditor::new();
    assert!(ed.load("Hello, мир!\nSecond строка\nEnd"));

    assert!(ed.set_selection(0, 5));
    assert_eq!(ed.selection(), Some((0, 5)));
    assert_eq!(ed.selected_text(), "Hello");
    assert!(ed.has_selection());
    assert_eq!(ed.anchor(), 0);
    assert_eq!(ed.cursor(), 5);
    assert!(ed.move_left(false)); // collapse to selection start
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.anchor(), 0);
    assert!(!ed.has_selection());
    assert!(!ed.move_left(false));

    // Right without Shift collapses a reversed selection to its end.
    assert!(ed.set_selection(5, 0));
    assert!(ed.has_selection());
    assert!(ed.move_right(false));
    assert_eq!(ed.cursor(), 5);
    assert_eq!(ed.anchor(), 5);
    assert!(!ed.has_selection());

    // Shift+Left and Shift+Right move the active cursor and keep the anchor.
    assert!(ed.set_cursor(2));
    assert!(ed.move_left(true));
    assert_eq!(ed.anchor(), 2);
    assert_eq!(ed.cursor(), 1);
    assert_eq!(ed.selection(), Some((1, 2)));
    assert!(ed.move_left(true));
    assert_eq!(ed.selection(), Some((0, 2)));
    assert!(ed.move_right(true));
    assert_eq!(ed.selection(), Some((1, 2)));
    assert!(ed.move_right(true));
    assert_eq!(ed.anchor(), 2);
    assert_eq!(ed.cursor(), 2);
    assert_eq!(ed.selection(), None);

    // Select-all / clear-selection.
    let len = ed.len();
    assert!(ed.select_all());
    assert_eq!(ed.selection(), Some((0, len)));
    assert_eq!(ed.selected_text(), ed.text());
    assert_eq!(ed.anchor(), 0);
    assert_eq!(ed.cursor(), len);
    assert!(ed.clear_selection());
    assert_eq!(ed.anchor(), len);
    assert_eq!(ed.cursor(), len);
    assert!(!ed.clear_selection());
    assert!(!ed.set_cursor(len + 1));
    assert_eq!(ed.cursor(), len);

    // Deleting a selection is one undoable edit restoring its direction.
    assert!(ed.load("Hello, мир!"));
    assert!(ed.set_selection(0, 5));
    assert!(ed.delete_selection());
    assert_eq!(ed.text(), ", мир!");
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.anchor(), 0);
    assert!(ed.undo());
    assert_eq!(ed.text(), "Hello, мир!");
    assert_eq!(ed.anchor(), 0);
    assert_eq!(ed.cursor(), 5);
    assert_eq!(ed.selected_text(), "Hello");
    assert!(ed.redo());
    assert_eq!(ed.text(), ", мир!");
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.anchor(), 0);

    // Insertion replaces a selection and collapses after the new text.
    assert!(ed.load("Hello, мир!"));
    assert!(ed.set_selection(0, 5));
    assert!(ed.insert_str("Привет"));
    assert_eq!(ed.text(), "Привет, мир!");
    let inserted_len = "Привет".len();
    assert_eq!(ed.cursor(), inserted_len);
    assert_eq!(ed.anchor(), inserted_len);
    assert!(!ed.has_selection());
    assert!(ed.undo());
    assert_eq!(ed.text(), "Hello, мир!");
    assert_eq!(ed.anchor(), 0);
    assert_eq!(ed.cursor(), 5);
    assert_eq!(ed.selected_text(), "Hello");
    assert!(ed.redo());
    assert_eq!(ed.text(), "Привет, мир!");
    assert_eq!(ed.cursor(), inserted_len);

    // Reversed selection direction is preserved by undo/redo.
    assert!(ed.load("abcdef"));
    assert!(ed.set_selection(5, 2)); // anchor 5, cursor 2
    assert_eq!(ed.selection(), Some((2, 5)));
    assert_eq!(ed.selected_text(), "cde");
    assert!(ed.insert_char('X'));
    assert_eq!(ed.text(), "abXf");
    assert_eq!(ed.cursor(), 3);
    assert_eq!(ed.anchor(), 3);
    assert!(ed.undo());
    assert_eq!(ed.text(), "abcdef");
    assert_eq!(ed.anchor(), 5);
    assert_eq!(ed.cursor(), 2);
    assert_eq!(ed.selected_text(), "cde");
    assert!(ed.redo());
    assert_eq!(ed.text(), "abXf");
    assert_eq!(ed.anchor(), 3);
    assert_eq!(ed.cursor(), 3);

    // Empty replacement removes a selection, like cut/delete.
    assert!(ed.load("abcdef"));
    assert!(ed.set_selection(1, 4));
    assert!(ed.insert_str(""));
    assert_eq!(ed.text(), "aef");
    assert_eq!(ed.cursor(), 1);
    assert!(ed.undo());
    assert_eq!(ed.text(), "abcdef");
    assert_eq!(ed.selection(), Some((1, 4)));
}

#[test]
fn line_navigation_prefers_column_and_resets_on_horizontal_moves() {
    let mut ed = TextEditor::new();
    // Offsets: line0 "абвгд" 0..10, line1 "ёж" 11..15, line2 empty 16,
    // line3 "1234567" 17..24, line4 "конец" 25..35.
    assert!(ed.load("абвгд\nёж\n\n1234567\nконец"));

    assert!(ed.set_cursor(6)); // line 0, scalar column 3
    assert_eq!(ed.cursor_line_column(), (0, 3));
    assert!(!ed.move_up(false));
    assert_eq!(ed.cursor(), 6);
    assert!(!ed.move_up(true));
    assert_eq!(ed.cursor(), 6);

    assert!(ed.move_down(false)); // line 1 clamps to column 2
    assert_eq!(ed.cursor(), 15);
    assert_eq!(ed.cursor_line_column(), (1, 2));
    assert!(ed.move_down(false)); // empty line 2, column 0 clamped
    assert_eq!(ed.cursor(), 16);
    assert!(ed.move_down(false)); // line 3 restores preferred column 3
    assert_eq!(ed.cursor(), 20);
    assert_eq!(ed.cursor_line_column(), (3, 3));
    assert!(ed.move_down(false)); // line 4: 3 Cyrillic scalars = 6 bytes
    assert_eq!(ed.cursor(), 31);
    assert_eq!(ed.cursor_line_column(), (4, 3));
    assert!(!ed.move_down(false));
    assert_eq!(ed.cursor(), 31);

    assert!(ed.move_up(false));
    assert_eq!(ed.cursor(), 20);
    assert!(ed.move_up(false));
    assert_eq!(ed.cursor(), 16);
    assert!(ed.move_up(false));
    assert_eq!(ed.cursor(), 15);
    assert!(ed.move_up(false));
    assert_eq!(ed.cursor(), 6);
    assert_eq!(ed.cursor_line_column(), (0, 3));
    assert!(!ed.move_up(false));

    // Horizontal movement invalidates the preferred vertical column.
    assert!(ed.set_cursor(8)); // line 0, column 4
    assert!(ed.move_down(false)); // line 1 clamps to column 2
    assert_eq!(ed.cursor(), 15);
    assert!(ed.move_left(false)); // now column 1; resets goal
    assert_eq!(ed.cursor(), 13);
    assert!(ed.move_up(false)); // line 0 column 1
    assert_eq!(ed.cursor(), 2);
    assert_eq!(ed.cursor_line_column(), (0, 1));

    // Shift+Down extends from the anchor; Shift+Up back collapses it.
    assert!(ed.set_cursor(6));
    assert!(ed.move_down(true));
    assert_eq!(ed.cursor(), 15);
    assert_eq!(ed.anchor(), 6);
    assert_eq!(ed.selection(), Some((6, 15)));
    assert_eq!(ed.selected_text(), "гд\nёж");
    assert!(ed.move_up(true));
    assert_eq!(ed.cursor(), 6);
    assert_eq!(ed.anchor(), 6);
    assert_eq!(ed.selection(), None);

    // Home / End / document bounds with and without selection.
    let _ = ed.set_cursor(6); // already at 6 after Shift+Up
    assert!(ed.move_home(false));
    assert_eq!(ed.cursor(), 0);
    assert!(ed.move_end(false));
    assert_eq!(ed.cursor(), 10);
    assert!(ed.set_cursor(6));
    assert!(ed.move_home(true));
    assert_eq!(ed.anchor(), 6);
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.selection(), Some((0, 6)));
    assert!(ed.move_end(true));
    assert_eq!(ed.anchor(), 6);
    assert_eq!(ed.cursor(), 10);
    assert_eq!(ed.selection(), Some((6, 10)));

    assert!(ed.move_doc_start(false));
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.anchor(), 0);
    assert!(ed.move_doc_end(true));
    assert_eq!(ed.anchor(), 0);
    assert_eq!(ed.cursor(), ed.len());
    assert_eq!(ed.selected_text(), ed.text());
    assert!(ed.move_doc_start(true));
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.anchor(), 0);
    assert_eq!(ed.selection(), None);
    let len = ed.len();
    assert!(ed.set_cursor(6));
    assert!(ed.move_doc_end(true));
    assert_eq!(ed.anchor(), 6);
    assert_eq!(ed.cursor(), len);
    assert_eq!(ed.selection(), Some((6, len)));
    assert!(ed.move_doc_start(true));
    assert_eq!(ed.anchor(), 6);
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.selection(), Some((0, 6)));
}

#[test]
fn undo_redo_branching_and_selection_state() {
    let mut ed = TextEditor::new();
    assert!(ed.insert_str("a"));
    assert!(ed.insert_str("b"));
    assert!(ed.insert_str("c"));
    assert_eq!(ed.text(), "abc");
    assert_eq!(ed.undo_depth(), 3);
    assert_eq!(ed.redo_depth(), 0);

    assert!(ed.undo());
    assert_eq!(ed.text(), "ab");
    assert_eq!(ed.cursor(), 2);
    assert_eq!(ed.redo_depth(), 1);
    assert!(ed.undo());
    assert_eq!(ed.text(), "a");
    assert_eq!(ed.cursor(), 1);
    assert_eq!(ed.redo_depth(), 2);

    // New edit truncates the redo branch.
    assert!(ed.insert_str("d"));
    assert_eq!(ed.text(), "ad");
    assert_eq!(ed.cursor(), 2);
    assert_eq!(ed.undo_depth(), 2);
    assert_eq!(ed.redo_depth(), 0);
    assert!(!ed.can_redo());
    assert!(!ed.redo());

    assert!(ed.undo());
    assert_eq!(ed.text(), "a");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
    assert_eq!(ed.cursor(), 0);
    assert!(!ed.undo());
    assert!(ed.redo());
    assert_eq!(ed.text(), "a");
    assert!(ed.redo());
    assert_eq!(ed.text(), "ad");
    assert!(!ed.redo());
}

#[test]
fn fixed_history_entry_limit_evicts_oldest_edits() {
    let mut ed = TextEditor::new();
    let total = MAX_HISTORY_ENTRIES + 10;
    let mut expected = String::new();
    for i in 0..total {
        let ch = (b'a' + (i % 26) as u8) as char;
        expected.push(ch);
        assert!(ed.insert_char(ch));
    }
    assert_eq!(ed.text(), expected);
    assert_eq!(ed.undo_depth(), MAX_HISTORY_ENTRIES);
    assert_eq!(ed.history_bytes(), MAX_HISTORY_ENTRIES);

    for _ in 0..MAX_HISTORY_ENTRIES {
        assert!(ed.undo());
    }
    assert!(!ed.undo());
    let prefix: String = expected.chars().take(total - MAX_HISTORY_ENTRIES).collect();
    assert_eq!(ed.text(), prefix);
    assert_eq!(ed.cursor(), prefix.len());
    assert_eq!(ed.redo_depth(), MAX_HISTORY_ENTRIES);

    for _ in 0..MAX_HISTORY_ENTRIES {
        assert!(ed.redo());
    }
    assert!(!ed.redo());
    assert_eq!(ed.text(), expected);
    assert_eq!(ed.cursor(), expected.len());
}

#[test]
fn fixed_history_byte_limit_evicts_oldest_edits_and_compacts_pool() {
    let block_a = "A".repeat(4096);
    let block_b = "B".repeat(4096);
    let mut ed = TextEditor::new();
    assert!(ed.load(&block_a));

    for round in 0..6 {
        assert!(ed.select_all());
        let target = if round % 2 == 0 { &block_b } else { &block_a };
        assert!(ed.insert_str(target));
        assert_eq!(ed.text(), target);
        assert_eq!(ed.cursor(), 4096);
        assert!(ed.undo_depth() <= 4);
        assert!(ed.history_bytes() <= MAX_HISTORY_BYTES);
    }
    assert_eq!(ed.undo_depth(), 4);
    assert_eq!(ed.history_bytes(), MAX_HISTORY_BYTES);

    for _ in 0..4 {
        assert!(ed.undo());
    }
    assert!(!ed.undo());
    assert_eq!(ed.text(), block_a);
    assert_eq!(ed.redo_depth(), 4);
    for _ in 0..4 {
        assert!(ed.redo());
    }
    assert!(!ed.redo());
    assert_eq!(ed.text(), block_a);

    // A single maximum-size insertion stores one 8192-byte delta.
    let big = "x".repeat(MAX_TEXT_BYTES);
    let mut ed = TextEditor::new();
    assert!(ed.insert_str(&big));
    assert_eq!(ed.text(), big);
    assert_eq!(ed.history_bytes(), MAX_TEXT_BYTES);
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
    assert!(ed.redo());
    assert_eq!(ed.text(), big);
    assert_eq!(ed.cursor(), MAX_TEXT_BYTES);
}

#[test]
fn capacity_overflow_is_atomic_and_history_stays_safe() {
    let fill = "a".repeat(MAX_TEXT_BYTES - 2);
    let mut ed = TextEditor::new();
    assert!(ed.load(&fill));
    assert!(ed.set_cursor(ed.len()));
    assert_eq!(ed.remaining_capacity(), 2);
    assert!(ed.insert_str("я")); // exactly fills 8192 bytes
    assert_eq!(ed.len(), MAX_TEXT_BYTES);
    assert_eq!(ed.remaining_capacity(), 0);

    let full = ed.text().to_owned();
    let cursor = ed.cursor();
    let depth = ed.undo_depth();
    let history_bytes = ed.history_bytes();
    assert!(!ed.insert_char('x'));
    assert!(!ed.insert_str("!"));
    assert!(!ed.insert_str("xyz"));
    assert_eq!(ed.text(), full);
    assert_eq!(ed.cursor(), cursor);
    assert_eq!(ed.anchor(), cursor);
    assert_eq!(ed.undo_depth(), depth);
    assert_eq!(ed.redo_depth(), 0);
    assert_eq!(ed.history_bytes(), history_bytes);

    // Backspace frees bytes and remains undoable.
    assert!(ed.backspace());
    assert_eq!(ed.len(), MAX_TEXT_BYTES - 2);
    assert_eq!(ed.cursor(), MAX_TEXT_BYTES - 2);
    assert!(ed.undo());
    assert_eq!(ed.text(), full);
    assert_eq!(ed.cursor(), MAX_TEXT_BYTES);
    assert!(ed.redo());
    assert_eq!(ed.len(), MAX_TEXT_BYTES - 2);

    // Same-length replacement at full capacity works; one extra byte is
    // rejected atomically while selection, text, history stay untouched.
    let base = "a".repeat(MAX_TEXT_BYTES);
    assert!(ed.load(&base));
    assert!(ed.set_selection(0, 2));
    assert!(ed.insert_str("bb"));
    assert_eq!(ed.len(), MAX_TEXT_BYTES);
    assert_eq!(&ed.text()[..2], "bb");
    assert_eq!(ed.cursor(), 2);

    assert!(ed.set_selection(0, 2));
    let before = ed.text().to_owned();
    let depth = ed.undo_depth();
    let history_bytes = ed.history_bytes();
    assert!(!ed.insert_str("xyz")); // 8192 - 2 + 3 > 8192
    assert_eq!(ed.text(), before);
    assert_eq!(ed.selection(), Some((0, 2)));
    assert_eq!(ed.undo_depth(), depth);
    assert_eq!(ed.history_bytes(), history_bytes);

    // Oversized load and oversized insertion from empty are rejected whole.
    let too_big = "z".repeat(MAX_TEXT_BYTES + 1);
    assert!(!ed.load(&too_big));
    assert_eq!(ed.text(), before);
    assert_eq!(ed.undo_depth(), depth);
    assert_eq!(ed.selection(), Some((0, 2)));

    let mut empty = TextEditor::new();
    assert!(!empty.insert_str(&too_big));
    assert!(empty.is_empty());
    assert_eq!(empty.cursor(), 0);
    assert_eq!(empty.anchor(), 0);
    assert_eq!(empty.undo_depth(), 0);
    assert_eq!(empty.history_bytes(), 0);
}

#[test]
fn load_clear_and_remaining_capacity() {
    let mut ed = TextEditor::new();
    assert!(ed.load("one\nдва"));
    assert_eq!(ed.cursor(), 0);
    assert_eq!(ed.remaining_capacity(), MAX_TEXT_BYTES - "one\nдва".len());
    assert!(ed.insert_char('!'));
    assert!(ed.can_undo());
    assert!(ed.load(""));
    assert!(ed.is_empty());
    assert_eq!(ed.cursor(), 0);
    assert!(!ed.can_undo());
    assert!(!ed.can_redo());
    assert_eq!(ed.history_bytes(), 0);
    assert_eq!(ed.line_count(), 1);
    assert!(ed.insert_char('я'));
    assert_eq!(ed.text(), "я");
    ed.clear();
    assert!(ed.is_empty());
    assert!(!ed.can_undo());
    assert_eq!(ed.cursor(), 0);
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: usize,
}

fn snapshot(ed: &TextEditor) -> Snapshot {
    Snapshot {
        text: ed.text().to_owned(),
        cursor: ed.cursor(),
        anchor: ed.anchor(),
    }
}

struct RefHistory {
    entries: Vec<(Snapshot, Snapshot, usize)>,
    undo_index: usize,
    pool: usize,
}

impl RefHistory {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            undo_index: 0,
            pool: 0,
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.undo_index = 0;
        self.pool = 0;
    }

    fn record(&mut self, before: Snapshot, after: Snapshot, stored: usize) {
        while self.entries.len() > self.undo_index {
            let removed = self.entries.pop().unwrap();
            self.pool -= removed.2;
        }
        while self.entries.len() >= MAX_HISTORY_ENTRIES || self.pool + stored > MAX_HISTORY_BYTES {
            let removed = self.entries.remove(0);
            self.pool -= removed.2;
        }
        self.entries.push((before, after, stored));
        self.pool += stored;
        self.undo_index = self.entries.len();
    }

    fn undo(&mut self, ed: &mut TextEditor) {
        if self.undo_index == 0 {
            assert!(!ed.undo());
            return;
        }
        self.undo_index -= 1;
        let expected = self.entries[self.undo_index].0.clone();
        assert!(ed.undo());
        assert_eq!(snapshot(ed), expected);
    }

    fn redo(&mut self, ed: &mut TextEditor) {
        if self.undo_index >= self.entries.len() {
            assert!(!ed.redo());
            return;
        }
        let expected = self.entries[self.undo_index].1.clone();
        assert!(ed.redo());
        self.undo_index += 1;
        assert_eq!(snapshot(ed), expected);
    }
}

fn prev_boundary(s: &str, pos: usize) -> usize {
    let mut i = pos;
    while i > 0 {
        i -= 1;
        if s.as_bytes()[i] & 0xC0 != 0x80 {
            return i;
        }
    }
    0
}

fn next_boundary(s: &str, pos: usize) -> usize {
    if pos >= s.len() {
        s.len()
    } else {
        pos + s[pos..].chars().next().unwrap().len_utf8()
    }
}

fn check_invariants(ed: &TextEditor, hist: &RefHistory, expected: &Snapshot) {
    let text = ed.text();
    assert_eq!(snapshot(ed), *expected);
    assert_eq!(ed.len(), text.len());
    assert!(text.is_char_boundary(ed.cursor()));
    assert!(text.is_char_boundary(ed.anchor()));
    assert!(ed.cursor() <= text.len());
    assert!(ed.anchor() <= text.len());
    assert_eq!(ed.is_empty(), text.is_empty());
    assert_eq!(ed.remaining_capacity(), MAX_TEXT_BYTES - text.len());
    assert_eq!(ed.has_selection(), ed.cursor() != ed.anchor());
    match ed.selection() {
        Some((start, end)) => {
            assert_eq!(start, ed.cursor().min(ed.anchor()));
            assert_eq!(end, ed.cursor().max(ed.anchor()));
            assert_eq!(ed.selected_text(), &text[start..end]);
        }
        None => {
            assert_eq!(ed.cursor(), ed.anchor());
            assert_eq!(ed.selected_text(), "");
        }
    }

    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(ed.line_count(), lines.len());
    let mut start = 0usize;
    for (line, body) in lines.iter().enumerate() {
        let end = start + body.len();
        assert_eq!(ed.line_range(line), Some((start, end)));
        start = end + 1;
    }
    assert_eq!(ed.line_range(lines.len()), None);

    let line_start = text[..ed.cursor()].rfind('\n').map_or(0, |index| index + 1);
    let line = text[..line_start]
        .bytes()
        .filter(|&byte| byte == b'\n')
        .count();
    let column = text[line_start..ed.cursor()].chars().count();
    assert_eq!(ed.cursor_line_column(), (line, column));
    assert_eq!(ed.line_column(ed.cursor()), Some((line, column)));

    assert_eq!(ed.undo_depth(), hist.undo_index);
    assert_eq!(ed.redo_depth(), hist.entries.len() - hist.undo_index);
    assert_eq!(ed.history_bytes(), hist.pool);
    assert_eq!(ed.can_undo(), hist.undo_index > 0);
    assert_eq!(ed.can_redo(), hist.undo_index < hist.entries.len());
}

#[test]
fn randomized_history_and_utf8_invariants() {
    const CHARS: [char; 11] = ['a', 'Z', '0', ' ', '\n', 'б', 'ё', 'Ж', '₽', '—', '😀'];
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            self.0 >> 16
        }
        fn range(&mut self, limit: usize) -> usize {
            (self.next() as usize) % limit
        }
        fn boolean(&mut self) -> bool {
            self.next() & 1 == 0
        }
    }

    let mut ed = TextEditor::new();
    let mut hist = RefHistory::new();
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut expected_after_ref: Option<Snapshot> = None;

    for step in 0..2500 {
        let before = snapshot(&ed);
        let selection_len = if before.anchor == before.cursor {
            0
        } else {
            before.anchor.abs_diff(before.cursor)
        };
        match rng.range(100) {
            0..=24 => {
                let ch = CHARS[rng.range(CHARS.len())];
                let added = ch.len_utf8();
                let stored = selection_len + added;
                let fits = before.text.len() - selection_len + added <= MAX_TEXT_BYTES;
                let changed = ed.insert_char(ch);
                assert_eq!(changed, fits, "step {step}: insert_char");
                if changed {
                    let after = snapshot(&ed);
                    hist.record(before, after.clone(), stored);
                    expected_after_ref = Some(after);
                } else {
                    assert_eq!(snapshot(&ed), before);
                }
            }
            25..=32 => {
                let count = rng.range(7);
                let mut text = String::new();
                for _ in 0..count {
                    text.push(CHARS[rng.range(CHARS.len())]);
                }
                let stored = selection_len + text.len();
                let fits = before.text.len() - selection_len + text.len() <= MAX_TEXT_BYTES;
                let expect_change = fits && (selection_len > 0 || !text.is_empty());
                let changed = ed.insert_str(&text);
                assert_eq!(changed, expect_change, "step {step}: insert_str");
                if changed {
                    let after = snapshot(&ed);
                    hist.record(before, after.clone(), stored);
                    expected_after_ref = Some(after);
                } else {
                    assert_eq!(snapshot(&ed), before);
                }
            }
            33..=35 => {
                // Larger paste/replacement exercises byte-pool eviction.
                let count = rng.range(600) + 1;
                let ch = CHARS[rng.range(11)];
                let text: String = core::iter::repeat_n(ch, count).collect();
                let stored = selection_len + text.len();
                if before.text.len() - selection_len + text.len() <= MAX_TEXT_BYTES {
                    let changed = ed.insert_str(&text);
                    assert!(changed);
                    let after = snapshot(&ed);
                    hist.record(before, after.clone(), stored);
                    expected_after_ref = Some(after);
                } else {
                    assert!(!ed.insert_str(&text));
                    assert_eq!(snapshot(&ed), before);
                }
            }
            36..=44 => {
                let removed = if selection_len > 0 {
                    selection_len
                } else if before.cursor > 0 {
                    before.cursor - prev_boundary(&before.text, before.cursor)
                } else {
                    0
                };
                let changed = ed.backspace();
                assert_eq!(changed, removed > 0, "step {step}: backspace");
                if changed {
                    let after = snapshot(&ed);
                    hist.record(before, after.clone(), removed);
                    expected_after_ref = Some(after);
                } else {
                    assert_eq!(snapshot(&ed), before);
                }
            }
            45..=52 => {
                let removed = if selection_len > 0 {
                    selection_len
                } else if before.cursor < before.text.len() {
                    next_boundary(&before.text, before.cursor) - before.cursor
                } else {
                    0
                };
                let changed = ed.delete();
                assert_eq!(changed, removed > 0, "step {step}: delete");
                if changed {
                    let after = snapshot(&ed);
                    hist.record(before, after.clone(), removed);
                    expected_after_ref = Some(after);
                } else {
                    assert_eq!(snapshot(&ed), before);
                }
            }
            53 => {
                let changed = ed.delete_selection();
                assert_eq!(changed, selection_len > 0);
                if changed {
                    let after = snapshot(&ed);
                    hist.record(before, after.clone(), selection_len);
                    expected_after_ref = Some(after);
                } else {
                    assert_eq!(snapshot(&ed), before);
                }
            }
            54..=65 => {
                let extend = rng.boolean();
                let left = rng.boolean();
                if left {
                    ed.move_left(extend);
                } else {
                    ed.move_right(extend);
                }
            }
            66..=76 => {
                let extend = rng.boolean();
                match rng.range(6) {
                    0 => {
                        ed.move_up(extend);
                    }
                    1 => {
                        ed.move_down(extend);
                    }
                    2 => {
                        ed.move_home(extend);
                    }
                    3 => {
                        ed.move_end(extend);
                    }
                    4 => {
                        ed.move_doc_start(extend);
                    }
                    _ => {
                        ed.move_doc_end(extend);
                    }
                }
            }
            77..=84 => {
                hist.undo(&mut ed);
            }
            85..=92 => {
                hist.redo(&mut ed);
            }
            93..=95 => {
                let mut boundaries: Vec<usize> =
                    before.text.char_indices().map(|(index, _)| index).collect();
                boundaries.push(before.text.len());
                let target = boundaries[rng.range(boundaries.len())];
                ed.set_cursor(target);
            }
            96..=98 => {
                let mut boundaries: Vec<usize> =
                    before.text.char_indices().map(|(index, _)| index).collect();
                boundaries.push(before.text.len());
                let anchor = boundaries[rng.range(boundaries.len())];
                let cursor = boundaries[rng.range(boundaries.len())];
                ed.set_selection(anchor, cursor);
            }
            _ => {
                assert!(ed.load(""));
                hist.clear();
            }
        }

        let state = if let Some(after) = expected_after_ref.take() {
            after
        } else {
            // Navigation, selection, undo/redo and loads: the snapshot is
            // checked above for undo/redo; for cursor ops sync the reference
            // state from the model, then validate all structural invariants.
            snapshot(&ed)
        };
        check_invariants(&ed, &hist, &state);
    }
}
