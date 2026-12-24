#![no_std]
#![forbid(unsafe_code)]
//! `rustos-text-editor`: fixed-capacity UTF-8 document model for RustOS.
//!
//! This crate is deliberately only the editing state machine: no graphics,
//! no heap, no operating-system services and no dependencies. The complete
//! [`TextEditor`] value is at most 48 KiB and contains:
//!
//! * up to [`MAX_TEXT_BYTES`] (8192) bytes of valid UTF-8 document text;
//! * cursor and selection anchor as byte offsets at UTF-8 char boundaries;
//! * bounded undo/redo history: up to [`MAX_HISTORY_ENTRIES`] edits and
//!   [`MAX_HISTORY_BYTES`] bytes of delta storage.
//!
//! # Editing contract
//!
//! * Cursor and selection positions are byte offsets into [`TextEditor::text`],
//!   always on UTF-8 character boundaries. Selection is the ordered range
//!   between `anchor` and `cursor`; it is empty when they are equal.
//! * `insert_char`, `insert_str`, `backspace`, `delete` and
//!   `delete_selection` return `true` only when the document changed. If an
//!   insertion would exceed [`MAX_TEXT_BYTES`], the whole edit is rejected
//!   atomically (text, cursor, selection and history stay unchanged).
//! * Insertions replace the current selection and collapse the selection at
//!   the end of the inserted text. Backspace/Delete remove one Unicode scalar
//!   or the selected range and collapse the cursor at the deletion point.
//! * Navigation methods take `extend: bool`: `false` moves the cursor and
//!   clears selection; `true` keeps the anchor and extends/reduces selection.
//!   Left/Right without Shift collapse a non-empty selection to its start/end.
//!   Up/Down navigate by lines preserving a preferred Unicode-scalar column
//!   while moving vertically through shorter/longer lines.
//! * Only `'\n'` separates lines. `line_column` columns are Unicode scalar
//!   counts from the start of the line (no tab stops, combining-cluster or
//!   wide-character width calculation).
//! * Every document edit records one history entry with the removed bytes,
//!   inserted bytes and before/after cursor+selection positions. Undo/redo
//!   restore both text and selection/cursor exactly. When either fixed history
//!   limit is reached, the oldest undo entries are evicted; redo history is
//!   discarded on the next edit. Every valid edit fits in an empty history
//!   pool, so the most recent edit is always undoable.
//! * No operation allocates, panics on user input, or lets a length/offset
//!   exceed its fixed capacity.

use core::mem::size_of;

/// Maximum UTF-8 byte length of the document text.
pub const MAX_TEXT_BYTES: usize = 8192;
/// Maximum number of retained undo/redo edit entries.
pub const MAX_HISTORY_ENTRIES: usize = 128;
/// Maximum byte capacity of the undo/redo delta pool.
pub const MAX_HISTORY_BYTES: usize = 32768;
/// Hard upper bound for the complete `TextEditor` value.
pub const MAX_STRUCT_BYTES: usize = 48 * 1024;

#[derive(Clone, Copy)]
struct Entry {
    pos: u16,
    old_len: u16,
    new_len: u16,
    old_off: u16,
    new_off: u16,
    before_cursor: u16,
    before_anchor: u16,
    after_cursor: u16,
    after_anchor: u16,
}

impl Entry {
    const EMPTY: Self = Self {
        pos: 0,
        old_len: 0,
        new_len: 0,
        old_off: 0,
        new_off: 0,
        before_cursor: 0,
        before_anchor: 0,
        after_cursor: 0,
        after_anchor: 0,
    };
}

/// Fixed-capacity UTF-8 text editor state.
///
/// See the crate-level documentation for the full contract. All buffers are
/// inline; `size_of::<TextEditor>() <= MAX_STRUCT_BYTES` is checked at compile
/// time.
pub struct TextEditor {
    text: [u8; MAX_TEXT_BYTES],
    history_pool: [u8; MAX_HISTORY_BYTES],
    entries: [Entry; MAX_HISTORY_ENTRIES],
    text_len: u16,
    cursor: u16,
    anchor: u16,
    history_len: u16,
    entry_len: u8,
    undo_index: u8,
    goal_col: u16,
    goal_valid: bool,
}

const _: () = assert!(MAX_TEXT_BYTES <= u16::MAX as usize);
const _: () = assert!(MAX_HISTORY_BYTES <= u16::MAX as usize);
const _: () = assert!(MAX_HISTORY_ENTRIES <= u8::MAX as usize);
const _: () = assert!(size_of::<TextEditor>() <= MAX_STRUCT_BYTES);

impl Default for TextEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEditor {
    /// Create an empty editor with empty undo/redo history.
    pub const fn new() -> Self {
        Self {
            text: [0; MAX_TEXT_BYTES],
            history_pool: [0; MAX_HISTORY_BYTES],
            entries: [Entry::EMPTY; MAX_HISTORY_ENTRIES],
            text_len: 0,
            cursor: 0,
            anchor: 0,
            history_len: 0,
            entry_len: 0,
            undo_index: 0,
            goal_col: 0,
            goal_valid: false,
        }
    }

    /// Replace the document with `text`, clear history and move the cursor to
    /// offset 0. Returns `false` and changes nothing if `text` exceeds
    /// [`MAX_TEXT_BYTES`] UTF-8 bytes.
    pub fn load(&mut self, text: &str) -> bool {
        let bytes = text.as_bytes();
        if bytes.len() > MAX_TEXT_BYTES {
            return false;
        }
        self.text[..bytes.len()].copy_from_slice(bytes);
        self.text_len = bytes.len() as u16;
        self.cursor = 0;
        self.anchor = 0;
        self.history_len = 0;
        self.entry_len = 0;
        self.undo_index = 0;
        self.goal_col = 0;
        self.goal_valid = false;
        true
    }

    /// Reset to an empty document and clear history.
    pub fn clear(&mut self) {
        let _ = self.load("");
    }

    /// Current document text as a valid UTF-8 string slice.
    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.text_len as usize]).unwrap_or("")
    }

    /// Document length in UTF-8 bytes.
    pub fn len(&self) -> usize {
        self.text_len as usize
    }

    /// Whether the document is empty.
    pub fn is_empty(&self) -> bool {
        self.text_len == 0
    }

    /// Bytes still available before [`MAX_TEXT_BYTES`] is reached.
    pub fn remaining_capacity(&self) -> usize {
        MAX_TEXT_BYTES - self.text_len as usize
    }

    /// Cursor byte offset (always a UTF-8 character boundary).
    pub fn cursor(&self) -> usize {
        self.cursor as usize
    }

    /// Selection anchor byte offset (always a UTF-8 character boundary).
    pub fn anchor(&self) -> usize {
        self.anchor as usize
    }

    /// Whether a non-empty selection exists.
    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    /// Ordered selection byte range `(start, end)`, or `None` when collapsed.
    pub fn selection(&self) -> Option<(usize, usize)> {
        if self.cursor == self.anchor {
            None
        } else {
            let cursor = self.cursor as usize;
            let anchor = self.anchor as usize;
            Some(if cursor < anchor {
                (cursor, anchor)
            } else {
                (anchor, cursor)
            })
        }
    }

    /// Selected document slice, or `""` when there is no selection.
    pub fn selected_text(&self) -> &str {
        match self.selection() {
            Some((start, end)) => &self.text()[start..end],
            None => "",
        }
    }

    /// Number of lines; an empty document has one empty line.
    pub fn line_count(&self) -> usize {
        1 + self
            .text()
            .as_bytes()
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count()
    }

    /// Byte range `(start, end)` of `line` excluding its terminating `'\n'`,
    /// or `None` when `line >= line_count()`.
    pub fn line_range(&self, line: usize) -> Option<(usize, usize)> {
        let bytes = self.text().as_bytes();
        let mut start = 0usize;
        let mut current = 0usize;
        for (i, &byte) in bytes.iter().enumerate() {
            if byte == b'\n' {
                if current == line {
                    return Some((start, i));
                }
                current += 1;
                start = i + 1;
            }
        }
        (current == line).then_some((start, bytes.len()))
    }

    /// `(line, column)` for a valid UTF-8 byte offset. Column counts Unicode
    /// scalar values from the line start. Returns `None` for out-of-range or
    /// non-character-boundary offsets.
    pub fn line_column(&self, offset: usize) -> Option<(usize, usize)> {
        let text = self.text();
        if offset > text.len() || !text.is_char_boundary(offset) {
            return None;
        }
        Some(line_column_at(text, offset))
    }

    /// `(line, column)` of the current cursor.
    pub fn cursor_line_column(&self) -> (usize, usize) {
        line_column_at(self.text(), self.cursor as usize)
    }

    /// Move the cursor to `offset` (clearing selection). Returns `false`
    /// without changing state if `offset` is not a UTF-8 boundary in range.
    pub fn set_cursor(&mut self, offset: usize) -> bool {
        self.set_anchor_cursor(offset, offset)
    }

    /// Set selection anchor and cursor independently (useful for mouse
    /// selection). Both offsets must be UTF-8 character boundaries within the
    /// document. Returns whether state changed; invalid offsets leave state
    /// untouched and return `false`.
    pub fn set_selection(&mut self, anchor: usize, cursor: usize) -> bool {
        self.set_anchor_cursor(anchor, cursor)
    }

    /// Select the whole document.
    pub fn select_all(&mut self) -> bool {
        let len = self.text_len as usize;
        self.set_anchor_cursor(0, len)
    }

    /// Collapse selection to the cursor without moving it.
    pub fn clear_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        self.anchor = self.cursor;
        self.goal_valid = false;
        true
    }

    /// Insert one Unicode scalar, replacing any selection. Newline is `'\n'`.
    pub fn insert_char(&mut self, ch: char) -> bool {
        let mut buf = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buf);
        self.insert_str(encoded)
    }

    /// Insert a UTF-8 string, replacing any selection. The edit is rejected
    /// atomically if the resulting document would exceed [`MAX_TEXT_BYTES`].
    /// Returns `true` only if the document changed.
    pub fn insert_str(&mut self, text: &str) -> bool {
        let bytes = text.as_bytes();
        let (pos, old_len) = match self.selection() {
            Some((start, end)) => (start, end - start),
            None => (self.cursor as usize, 0),
        };
        if old_len == 0 && bytes.is_empty() {
            return false;
        }
        let after = match pos.checked_add(bytes.len()) {
            Some(after) if after <= MAX_TEXT_BYTES => after,
            _ => return false,
        };
        self.apply_edit(pos, old_len, bytes, after, after)
    }

    /// Backspace: remove the selection, or the scalar before the cursor.
    pub fn backspace(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        let cursor = self.cursor as usize;
        if cursor == 0 {
            return false;
        }
        let start = prev_char_boundary(self.text(), cursor);
        self.apply_edit(start, cursor - start, &[], start, start)
    }

    /// Delete: remove the selection, or the scalar after the cursor.
    pub fn delete(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        let cursor = self.cursor as usize;
        let len = self.text_len as usize;
        if cursor >= len {
            return false;
        }
        let end = next_char_boundary(self.text(), cursor);
        self.apply_edit(cursor, end - cursor, &[], cursor, cursor)
    }

    /// Delete the selected range as one undoable edit.
    pub fn delete_selection(&mut self) -> bool {
        let (start, end) = match self.selection() {
            Some(range) => range,
            None => return false,
        };
        self.apply_edit(start, end - start, &[], start, start)
    }

    /// Move left one scalar. Without `extend`, a selection collapses to its
    /// start instead of moving further.
    pub fn move_left(&mut self, extend: bool) -> bool {
        if !extend {
            if let Some((start, _)) = self.selection() {
                return self.apply_horizontal_move(start, false);
            }
        }
        let target = prev_char_boundary(self.text(), self.cursor as usize);
        self.apply_horizontal_move(target, extend)
    }

    /// Move right one scalar. Without `extend`, a selection collapses to its
    /// end instead of moving further.
    pub fn move_right(&mut self, extend: bool) -> bool {
        if !extend {
            if let Some((_, end)) = self.selection() {
                return self.apply_horizontal_move(end, false);
            }
        }
        let target = next_char_boundary(self.text(), self.cursor as usize);
        self.apply_horizontal_move(target, extend)
    }

    /// Move up one line preserving preferred scalar column, if a previous
    /// line exists. At the first line this is a no-op.
    pub fn move_up(&mut self, extend: bool) -> bool {
        let cursor = self.cursor as usize;
        let (target, goal) = {
            let text = self.text();
            let line_start = line_start_of(text, cursor);
            if line_start == 0 {
                return false;
            }
            let goal = if self.goal_valid {
                self.goal_col as usize
            } else {
                text[line_start..cursor].chars().count()
            };
            let prev_end = line_start - 1;
            let prev_start = line_start_of(text, prev_end);
            (offset_for_column(text, prev_start, prev_end, goal), goal)
        };
        self.goal_col = goal as u16;
        self.goal_valid = true;
        self.apply_vertical_move(target, extend)
    }

    /// Move down one line preserving preferred scalar column, if a next line
    /// exists. At the last line this is a no-op.
    pub fn move_down(&mut self, extend: bool) -> bool {
        let cursor = self.cursor as usize;
        let (target, goal) = {
            let text = self.text();
            let line_end = line_end_of(text, cursor);
            if line_end >= text.len() {
                return false;
            }
            let line_start = line_start_of(text, cursor);
            let goal = if self.goal_valid {
                self.goal_col as usize
            } else {
                text[line_start..cursor].chars().count()
            };
            let next_start = line_end + 1;
            let next_end = line_end_of(text, next_start);
            (offset_for_column(text, next_start, next_end, goal), goal)
        };
        self.goal_col = goal as u16;
        self.goal_valid = true;
        self.apply_vertical_move(target, extend)
    }

    /// Move to the start of the current line.
    pub fn move_home(&mut self, extend: bool) -> bool {
        let target = line_start_of(self.text(), self.cursor as usize);
        self.apply_horizontal_move(target, extend)
    }

    /// Move to the end of the current line (before `'\n'` or end of text).
    pub fn move_end(&mut self, extend: bool) -> bool {
        let target = line_end_of(self.text(), self.cursor as usize);
        self.apply_horizontal_move(target, extend)
    }

    /// Move to the start of the document.
    pub fn move_doc_start(&mut self, extend: bool) -> bool {
        self.apply_horizontal_move(0, extend)
    }

    /// Move to the end of the document.
    pub fn move_doc_end(&mut self, extend: bool) -> bool {
        let target = self.text_len as usize;
        self.apply_horizontal_move(target, extend)
    }

    /// Whether an applied edit can be undone.
    pub fn can_undo(&self) -> bool {
        self.undo_index > 0
    }

    /// Whether an undone edit can be redone.
    pub fn can_redo(&self) -> bool {
        self.undo_index < self.entry_len
    }

    /// Number of currently undoable edits.
    pub fn undo_depth(&self) -> usize {
        self.undo_index as usize
    }

    /// Number of currently redoable edits.
    pub fn redo_depth(&self) -> usize {
        (self.entry_len - self.undo_index) as usize
    }

    /// Bytes currently used in the undo/redo delta pool.
    pub fn history_bytes(&self) -> usize {
        self.history_len as usize
    }

    /// Undo the most recent edit, restoring text, cursor and selection.
    pub fn undo(&mut self) -> bool {
        let index = self.undo_index as usize;
        if index == 0 {
            return false;
        }
        let entry = self.entries[index - 1];
        let pos = entry.pos as usize;
        let new_len = entry.new_len as usize;
        let old_len = entry.old_len as usize;
        let old_off = entry.old_off as usize;
        if pos
            .checked_add(new_len)
            .is_none_or(|end| end > self.text_len as usize)
        {
            return false;
        }
        let old_end = old_off.checked_add(old_len);
        let bytes = match old_end {
            Some(end) if end <= self.history_pool.len() => &self.history_pool[old_off..end],
            _ => return false,
        };
        if !replace_in_text(&mut self.text, &mut self.text_len, pos, new_len, bytes) {
            return false;
        }
        self.cursor = entry.before_cursor;
        self.anchor = entry.before_anchor;
        self.undo_index -= 1;
        self.goal_valid = false;
        true
    }

    /// Redo the most recently undone edit, restoring cursor and selection.
    pub fn redo(&mut self) -> bool {
        let index = self.undo_index as usize;
        let count = self.entry_len as usize;
        if index >= count {
            return false;
        }
        let entry = self.entries[index];
        let pos = entry.pos as usize;
        let old_len = entry.old_len as usize;
        let new_len = entry.new_len as usize;
        let new_off = entry.new_off as usize;
        if pos
            .checked_add(old_len)
            .is_none_or(|end| end > self.text_len as usize)
        {
            return false;
        }
        let new_end = new_off.checked_add(new_len);
        let bytes = match new_end {
            Some(end) if end <= self.history_pool.len() => &self.history_pool[new_off..end],
            _ => return false,
        };
        if !replace_in_text(&mut self.text, &mut self.text_len, pos, old_len, bytes) {
            return false;
        }
        self.cursor = entry.after_cursor;
        self.anchor = entry.after_anchor;
        self.undo_index += 1;
        self.goal_valid = false;
        true
    }

    fn set_anchor_cursor(&mut self, anchor: usize, cursor: usize) -> bool {
        let text = self.text();
        if anchor > text.len()
            || cursor > text.len()
            || !text.is_char_boundary(anchor)
            || !text.is_char_boundary(cursor)
        {
            return false;
        }
        let new_anchor = anchor as u16;
        let new_cursor = cursor as u16;
        let changed = self.anchor != new_anchor || self.cursor != new_cursor;
        self.anchor = new_anchor;
        self.cursor = new_cursor;
        self.goal_valid = false;
        changed
    }

    fn apply_horizontal_move(&mut self, target: usize, extend: bool) -> bool {
        let new_cursor = target as u16;
        let new_anchor = if extend { self.anchor } else { new_cursor };
        let changed = self.cursor != new_cursor || self.anchor != new_anchor;
        if changed {
            self.cursor = new_cursor;
            self.anchor = new_anchor;
        }
        self.goal_valid = false;
        changed
    }

    fn apply_vertical_move(&mut self, target: usize, extend: bool) -> bool {
        let new_cursor = target as u16;
        let new_anchor = if extend { self.anchor } else { new_cursor };
        let changed = self.cursor != new_cursor || self.anchor != new_anchor;
        if changed {
            self.cursor = new_cursor;
            self.anchor = new_anchor;
        }
        changed
    }

    /// Record one edit in history and apply it atomically.
    fn apply_edit(
        &mut self,
        pos: usize,
        old_len: usize,
        insert: &[u8],
        after_cursor: usize,
        after_anchor: usize,
    ) -> bool {
        let len = self.text_len as usize;
        if pos > len || old_len > len - pos {
            return false;
        }
        let after_remove = len - old_len;
        let new_text_len = match after_remove.checked_add(insert.len()) {
            Some(new_len) if new_len <= MAX_TEXT_BYTES => new_len,
            _ => return false,
        };
        if old_len == 0 && insert.is_empty() {
            return false;
        }
        if after_cursor > new_text_len || after_anchor > new_text_len {
            return false;
        }
        let required = old_len + insert.len();
        debug_assert!(required <= 2 * MAX_TEXT_BYTES);

        let before_cursor = self.cursor;
        let before_anchor = self.anchor;

        // A new edit replaces any redo branch; bytes of discarded entries
        // were appended after the kept prefix, so its end is the new pool len.
        let mut count = self.entry_len as usize;
        let redo_start = self.undo_index as usize;
        if redo_start < count {
            count = redo_start;
            self.entry_len = count as u8;
            self.undo_index = count as u8;
            self.history_len = if count == 0 {
                0
            } else {
                let last = self.entries[count - 1];
                last.new_off + last.new_len
            };
        }

        // Evict oldest undo entries until both the entry count and byte pool
        // have room. All retained entries are applied at this point.
        let mut drop_count = 0usize;
        if count >= MAX_HISTORY_ENTRIES {
            drop_count = 1;
        }
        let mut freed = 0usize;
        for entry in &self.entries[..drop_count] {
            freed += entry.old_len as usize + entry.new_len as usize;
        }
        let history_len = self.history_len as usize;
        while drop_count < count && history_len + required > MAX_HISTORY_BYTES + freed {
            let entry = self.entries[drop_count];
            freed += entry.old_len as usize + entry.new_len as usize;
            drop_count += 1;
        }
        if drop_count > 0 {
            self.entries.copy_within(drop_count..count, 0);
            count -= drop_count;
            self.entry_len = count as u8;
            self.undo_index = count as u8;
            self.compact_history();
        }
        debug_assert!(self.history_len as usize + required <= MAX_HISTORY_BYTES);
        debug_assert!(count < MAX_HISTORY_ENTRIES);

        let old_off = self.history_len as usize;
        let new_off = old_off + old_len;
        let history_end = new_off + insert.len();
        if old_len > 0 {
            self.history_pool[old_off..new_off].copy_from_slice(&self.text[pos..pos + old_len]);
        }
        if !insert.is_empty() {
            self.history_pool[new_off..history_end].copy_from_slice(insert);
        }
        self.history_len = history_end as u16;

        if !replace_in_text(&mut self.text, &mut self.text_len, pos, old_len, insert) {
            self.history_len = old_off as u16;
            return false;
        }

        let entry = Entry {
            pos: pos as u16,
            old_len: old_len as u16,
            new_len: insert.len() as u16,
            old_off: old_off as u16,
            new_off: new_off as u16,
            before_cursor,
            before_anchor,
            after_cursor: after_cursor as u16,
            after_anchor: after_anchor as u16,
        };
        self.entries[count] = entry;
        count += 1;
        self.entry_len = count as u8;
        self.undo_index = count as u8;
        self.cursor = after_cursor as u16;
        self.anchor = after_anchor as u16;
        self.goal_valid = false;
        true
    }

    /// Repack active history bytes after dropping a prefix of entries and
    /// update every entry's stored offsets.
    fn compact_history(&mut self) {
        let count = self.entry_len as usize;
        let mut write = 0usize;
        for i in 0..count {
            let mut entry = self.entries[i];
            let old_len = entry.old_len as usize;
            let new_len = entry.new_len as usize;
            if old_len > 0 {
                let src = entry.old_off as usize;
                if src != write {
                    self.history_pool.copy_within(src..src + old_len, write);
                }
            }
            let new_old_off = write;
            write += old_len;
            if new_len > 0 {
                let src = entry.new_off as usize;
                if src != write {
                    self.history_pool.copy_within(src..src + new_len, write);
                }
            }
            entry.old_off = new_old_off as u16;
            entry.new_off = write as u16;
            write += new_len;
            self.entries[i] = entry;
        }
        self.history_len = write as u16;
    }
}

fn replace_in_text(
    buf: &mut [u8; MAX_TEXT_BYTES],
    text_len: &mut u16,
    pos: usize,
    remove: usize,
    insert: &[u8],
) -> bool {
    let len = *text_len as usize;
    if pos > len || remove > len - pos {
        return false;
    }
    let after_remove = len - remove;
    let new_len = match after_remove.checked_add(insert.len()) {
        Some(new_len) if new_len <= MAX_TEXT_BYTES => new_len,
        _ => return false,
    };
    let tail_start = pos + remove;
    let tail_len = len - tail_start;
    let dest_tail = pos + insert.len();
    if tail_len > 0 && dest_tail != tail_start {
        buf.copy_within(tail_start..tail_start + tail_len, dest_tail);
    }
    if !insert.is_empty() {
        buf[pos..pos + insert.len()].copy_from_slice(insert);
    }
    *text_len = new_len as u16;
    true
}

fn prev_char_boundary(text: &str, pos: usize) -> usize {
    let mut i = pos.min(text.len());
    while i > 0 {
        i -= 1;
        if text.as_bytes()[i] & 0xC0 != 0x80 {
            return i;
        }
    }
    0
}

fn next_char_boundary(text: &str, pos: usize) -> usize {
    let len = text.len();
    if pos >= len {
        return len;
    }
    match text[pos..].chars().next() {
        Some(ch) => pos + ch.len_utf8(),
        None => len,
    }
}

fn line_start_of(text: &str, pos: usize) -> usize {
    text.as_bytes()[..pos.min(text.len())]
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |i| i + 1)
}

fn line_end_of(text: &str, pos: usize) -> usize {
    let bytes = text.as_bytes();
    let start = pos.min(bytes.len());
    bytes[start..]
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(bytes.len(), |i| start + i)
}

fn line_column_at(text: &str, pos: usize) -> (usize, usize) {
    let line_start = line_start_of(text, pos);
    let line = text.as_bytes()[..line_start]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count();
    let column = text[line_start..pos].chars().count();
    (line, column)
}

fn offset_for_column(text: &str, line_start: usize, line_end: usize, column: usize) -> usize {
    let slice = &text[line_start..line_end];
    for (index, (offset, _)) in slice.char_indices().enumerate() {
        if index == column {
            return line_start + offset;
        }
    }
    line_end
}
