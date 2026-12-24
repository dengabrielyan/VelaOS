//! Allocation-free word wrapping and click-to-byte mapping for page text.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub start: usize,
    pub end: usize,
    pub next: usize,
}

fn is_extend(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200C..=0x200D
            | 0x20D0..=0x20FF
            | 0x302A..=0x302F
            | 0x3099..=0x309A
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0100..=0xE01EF
    )
}

/// Return the next visual row starting at `start` (a character boundary).
/// `Row::next` is the byte where the following row starts.
pub(crate) fn next_row(text: &str, cols: usize, start: usize) -> Option<Row> {
    if start >= text.len() {
        return None;
    }
    let cols = cols.max(1);
    let line_end = text[start..]
        .find('\n')
        .map_or(text.len(), |offset| start + offset);
    if start == line_end {
        let next = if line_end < text.len() {
            line_end + 1
        } else {
            text.len()
        };
        return Some(Row {
            start,
            end: start,
            next,
        });
    }
    let line = &text[start..line_end];
    let mut count = 0usize;
    let mut end = start;
    let mut last_break: Option<usize> = None;
    let mut pending_break: Option<usize> = None;
    let mut join_next = false;
    for (offset, ch) in line.char_indices() {
        let extend = join_next || is_extend(ch);
        if !extend {
            if pending_break.is_some() {
                last_break = pending_break;
            }
            if count >= cols {
                break;
            }
        }
        count = count.saturating_add(1);
        let char_end = start + offset + ch.len_utf8();
        end = char_end;
        join_next = ch == '\u{200D}';
        if extend || join_next {
            pending_break = None;
        } else if matches!(ch, ' ' | '-' | '/' | ',' | ';' | '\u{2013}' | '\u{2014}') {
            pending_break = Some(char_end);
        } else {
            pending_break = None;
        }
    }
    if end >= line_end {
        let next = if line_end < text.len() {
            line_end + 1
        } else {
            text.len()
        };
        return Some(Row {
            start,
            end: line_end,
            next,
        });
    }
    if let Some(break_end) = last_break {
        if break_end > start {
            return Some(Row {
                start,
                end: break_end,
                next: break_end,
            });
        }
    }
    if end == start {
        if let Some(ch) = line.chars().next() {
            end = start + ch.len_utf8();
        }
    }
    Some(Row {
        start,
        end,
        next: end,
    })
}

pub(crate) fn total_rows(text: &str, cols: usize) -> usize {
    if text.is_empty() {
        return 0;
    }
    let cols = cols.max(1);
    let mut rows = 0usize;
    let mut start = 0usize;
    while let Some(row) = next_row(text, cols, start) {
        rows += 1;
        if row.next <= start {
            break;
        }
        start = row.next;
    }
    rows
}

/// Byte offset of visual row `wanted`, or `text.len()` past the end.
pub(crate) fn row_start_byte(text: &str, cols: usize, wanted: usize) -> usize {
    let cols = cols.max(1);
    let mut start = 0usize;
    for _ in 0..wanted {
        match next_row(text, cols, start) {
            Some(row) => {
                if row.next <= start {
                    return text.len();
                }
                start = row.next;
            }
            None => return text.len(),
        }
    }
    if start >= text.len() {
        text.len()
    } else {
        start
    }
}

/// Visual row containing `byte` (clamped to the last row).
pub(crate) fn row_for_byte(text: &str, cols: usize, byte: usize) -> usize {
    if text.is_empty() {
        return 0;
    }
    let cols = cols.max(1);
    let byte = byte.min(text.len());
    let mut start = 0usize;
    let mut index = 0usize;
    let mut last = 0usize;
    while let Some(row) = next_row(text, cols, start) {
        last = index;
        if byte < row.next || row.next >= text.len() {
            return index;
        }
        if row.next <= start {
            break;
        }
        start = row.next;
        index += 1;
    }
    last
}

/// Byte offset of the character at display column `col` inside `row`.
pub(crate) fn byte_at_column(text: &str, row: Row, col: usize) -> Option<usize> {
    if row.start >= row.end {
        return Some(row.start.min(text.len()));
    }
    let slice = text.get(row.start..row.end)?;
    let mut current = 0usize;
    for (offset, _) in slice.char_indices() {
        if current >= col {
            return Some(row.start + offset);
        }
        current += 1;
    }
    Some(row.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(text: &str, cols: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut start = 0usize;
        while let Some(row) = next_row(text, cols, start) {
            out.push((row.start, row.end));
            if row.next <= start {
                break;
            }
            start = row.next;
        }
        out
    }

    #[test]
    fn wraps_words_utf8_and_empty_lines_safely() {
        assert_eq!(collect("aa bb", 4), vec![(0, 3), (3, 5)]);
        assert_eq!(collect("abcd", 4), vec![(0, 4)]);
        assert_eq!(collect("abcd", 3), vec![(0, 3), (3, 4)]);
        assert_eq!(collect("a\n\nb", 10), vec![(0, 1), (2, 2), (3, 4)]);
        let text = "Привет, мир!";
        let rows = collect(text, 4);
        assert!(!rows.is_empty());
        for (start, end) in rows {
            assert!(text.get(start..end).is_some());
        }
        // Combining mark stays with its base even if it exceeds the column.
        let combined = "a\u{0301}b";
        let rows = collect(combined, 1);
        assert_eq!(rows, vec![(0, 3), (3, 4)]);
    }

    #[test]
    fn row_index_and_column_mapping_are_consistent() {
        let text = "one two\nthree\n\nfour";
        let cols = 4;
        let rows = total_rows(text, cols);
        assert_eq!(rows, 6);
        for index in 0..rows {
            let start = row_start_byte(text, cols, index);
            assert_eq!(row_for_byte(text, cols, start), index);
            let row = next_row(text, cols, start).unwrap();
            assert_eq!(byte_at_column(text, row, 0), Some(row.start));
        }
        assert_eq!(row_start_byte(text, cols, rows), text.len());
        assert_eq!(row_start_byte(text, cols, rows + 5), text.len());
        let row = next_row("hello", 10, 0).unwrap();
        assert_eq!(byte_at_column("hello", row, 2), Some(2));
        assert_eq!(byte_at_column("hello", row, 99), Some(5));
    }
}
