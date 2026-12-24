//! Widget state for the three demo applications.
//!
//! All of it is plain data with no drawing and no hardware access, so the
//! terminal line editor, command execution and file-manager selection are
//! unit tested on the host.

/// Capacity of one terminal line (including the prompt).
pub const LINE_MAX: usize = 160;
/// Logical scrollback lines. Each can occupy several rows in a narrow window.
pub const TERM_ROWS: usize = 96;

/// Fixed UTF-8 output or printable ASCII keyboard input.
#[derive(Clone, Copy, Debug)]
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
    /// Empty line.
    pub const fn new() -> Self {
        Self {
            buf: [0; LINE_MAX],
            len: 0,
        }
    }

    /// Visible text.
    pub fn as_str(&self) -> &str {
        // Output truncates at a Unicode scalar boundary.
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("?")
    }

    pub fn columns(&self) -> usize {
        self.as_str().chars().count()
    }

    pub fn segment(&self, first: usize, count: usize) -> &str {
        let s = self.as_str();
        if s.is_ascii() {
            return &s[first.min(s.len())..first.saturating_add(count).min(s.len())];
        }
        let mut chars = s.chars();
        for _ in 0..first {
            if chars.next().is_none() {
                return "";
            }
        }
        let tail = chars.as_str();
        &tail[..tail
            .char_indices()
            .nth(count)
            .map_or(tail.len(), |(index, _)| index)]
    }

    fn set_output(&mut self, text: &str) {
        self.clear();
        for ch in text.chars() {
            let ch = if ch.is_control() { ' ' } else { ch };
            if self.len + ch.len_utf8() > LINE_MAX {
                break;
            }
            self.len += ch.encode_utf8(&mut self.buf[self.len..]).len();
        }
    }

    /// Raw bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Number of bytes.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// No bytes stored.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Forget the contents.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Append one byte if it is printable ASCII and there is room.
    pub fn push_byte(&mut self, byte: u8) -> bool {
        if self.len == LINE_MAX || !(0x20..=0x7e).contains(&byte) {
            return false;
        }
        self.buf[self.len] = byte;
        self.len += 1;
        true
    }

    /// Append a string, truncating at the capacity.
    pub fn push_str(&mut self, text: &str) {
        for byte in text.bytes() {
            let byte = if byte == b'\n' || byte == b'\t' {
                b' '
            } else {
                byte
            };
            if !self.push_byte(byte) {
                break;
            }
        }
    }

    /// Append an unsigned decimal number.
    pub fn push_u64(&mut self, mut value: u64) {
        let mut digits = [0u8; 20];
        let mut n = 0;
        if value == 0 {
            self.push_byte(b'0');
            return;
        }
        while value > 0 && n < digits.len() {
            digits[n] = b'0' + (value % 10) as u8;
            value /= 10;
            n += 1;
        }
        while n > 0 {
            n -= 1;
            self.push_byte(digits[n]);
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
}

/// Hold a logical line and byte offset while reading history. This keeps
/// the same text in view after a resize changes the number of columns.
#[derive(Clone, Copy)]
struct Anchor {
    line: usize,
    byte: usize,
}

/// Numbering in visual rows after wrapping, excluding the live prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    pub total: usize,
    pub first: usize,
    pub visible: usize,
}

impl Viewport {
    pub fn rows_below(self) -> usize {
        self.total - self.first - self.visible
    }
}

/// Terminal emulator with a minimal line editor and built-in commands.
pub struct Terminal {
    lines: [Line; TERM_ROWS],
    head: usize,
    count: usize,
    anchor: Option<Anchor>,
    input: Line,
    cursor: usize,
    last_command: Line,
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Terminal {
    /// Terminal with a welcome banner.
    pub fn new() -> Self {
        let mut terminal = Self {
            lines: [Line::new(); TERM_ROWS],
            head: 0,
            count: 0,
            anchor: None,
            input: Line::new(),
            cursor: 0,
            last_command: Line::new(),
        };
        terminal.push("RustOS Desktop terminal");
        terminal.push("type 'help' for commands, 'demo.exe' to run a demo");
        terminal
    }

    /// Number of stored lines.
    pub fn line_count(&self) -> usize {
        self.count
    }

    /// Line by index (0 = oldest).
    pub fn line(&self, index: usize) -> Option<&Line> {
        (index < self.count).then(|| &self.lines[(self.head + index) % TERM_ROWS])
    }

    fn wraps(&self, columns: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.count).map(move |i| {
            self.lines[(self.head + i) % TERM_ROWS]
                .columns()
                .div_ceil(columns.max(1))
                .max(1)
        })
    }

    /// Map the anchor to the current text grid, clamping to a full page
    /// when a larger window exposes the end of the scrollback.
    pub fn viewport(&self, columns: usize, rows: usize) -> Viewport {
        let total = self.wraps(columns).sum::<usize>();
        let visible = rows.min(total);
        let last = total - visible;
        let first = self.anchor.map_or(last, |anchor| {
            let before = self.wraps(columns).take(anchor.line).sum::<usize>();
            (before + anchor.byte / columns.max(1)).min(last)
        });
        Viewport {
            total,
            first,
            visible,
        }
    }

    /// Positive distance moves toward older output. Never wrap at either end.
    pub fn scroll(&mut self, columns: usize, rows: usize, distance: isize) -> bool {
        if rows == 0 || columns == 0 {
            return false;
        }
        let view = self.viewport(columns, rows);
        let last = view.total - view.visible;
        let next = view
            .first
            .saturating_add_signed(distance.saturating_neg())
            .min(last);
        if next == last {
            self.anchor = None;
        } else if next != view.first {
            let mut part = next;
            let line = self
                .wraps(columns)
                .take_while(|&length| {
                    if part < length {
                        return false;
                    }
                    part -= length;
                    true
                })
                .count();
            self.anchor = Some(Anchor {
                line,
                byte: part * columns,
            });
        }
        view.first != next
    }

    /// Current input buffer.
    pub fn input(&self) -> &Line {
        &self.input
    }

    /// Replace the current input buffer (keeps the widget's editor in sync
    /// with an external shell editor such as kernel-v3's TerminalSession).
    pub fn set_input(&mut self, text: &str) {
        self.anchor = None;
        self.input.clear();
        self.input.push_str(text);
        self.cursor = self.input.len();
    }

    pub fn set_cursor(&mut self, index: usize) {
        self.cursor = index.min(self.input.len());
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn clear(&mut self) {
        self.count = 0;
        self.head = 0;
        self.anchor = None;
    }

    /// Last submitted command.
    pub fn last_command(&self) -> &Line {
        &self.last_command
    }

    /// Append a line to the scrollback (oldest is dropped when full).
    pub fn push(&mut self, text: &str) {
        self.anchor = None;
        let index = (self.head + self.count) % TERM_ROWS;
        if self.count == TERM_ROWS {
            self.head = (self.head + 1) % TERM_ROWS;
        } else {
            self.count += 1;
        }
        self.lines[index].set_output(text);
    }

    /// Type a printable character into the input line.
    pub fn type_char(&mut self, byte: u8) -> bool {
        let changed = self.input.push_byte(byte);
        self.cursor = self.input.len();
        if changed {
            self.anchor = None;
        }
        changed
    }

    /// Delete the last input character.
    pub fn backspace(&mut self) -> bool {
        let changed = self.input.pop().is_some();
        self.cursor = self.input.len();
        if changed {
            self.anchor = None;
        }
        changed
    }

    /// Submit the input line, executing it. Returns the executed command.
    pub fn enter(&mut self, ticks: u64) -> Line {
        let command = self.input;
        self.input.clear();
        self.cursor = 0;
        self.last_command = command;

        let mut echo = Line::new();
        echo.push_str("rustos> ");
        echo.push_str(command.as_str());
        self.push(echo.as_str());

        let text = command.as_str().trim();
        if text.is_empty() {
            return command;
        }
        let mut words = text.split_whitespace();
        let name = words.next().unwrap_or("");
        match name {
            "help" => {
                self.push("commands: help, echo <text>, clear, ticks, demo.exe, about");
            }
            "echo" => {
                let rest = text.strip_prefix("echo").unwrap_or("").trim_start();
                self.push(rest);
            }
            "clear" => self.clear(),
            "ticks" => {
                let mut line = Line::new();
                line.push_str("ticks: ");
                line.push_u64(ticks);
                line.push_str(" at 100 Hz");
                self.push(line.as_str());
            }
            "demo.exe" => {
                self.push("demo.exe: PE32+ x86-64 image, 2560 bytes (simulated)");
                self.push("hello from demo.exe - ExitProcess(0)");
            }
            "about" => {
                self.push("RustOS Desktop 0.3.0 - kernel-v3");
            }
            other => {
                let mut line = Line::new();
                line.push_str("unknown command: ");
                line.push_str(other);
                line.push_str(" (try help)");
                self.push(line.as_str());
            }
        }
        command
    }
}

/// Maximum bytes in a displayed file name.
pub const NAME_MAX: usize = 255;
/// Maximum rows held by the file manager (a FAT root is far below this).
pub const FM_MAX_ENTRIES: usize = 132;

/// One row of the file listing.
#[derive(Clone, Copy)]
pub struct FileEntry {
    name: [u8; NAME_MAX],
    name_len: usize,
    pub size: u64,
    pub dir: bool,
}

impl FileEntry {
    /// Build an entry, truncating the name at `NAME_MAX` on a char boundary.
    pub fn new(name: &str, size: u64, dir: bool) -> Self {
        let mut entry = Self {
            name: [0; NAME_MAX],
            name_len: 0,
            size,
            dir,
        };
        for ch in name.chars() {
            let mut buf = [0u8; 4];
            let bytes = ch.encode_utf8(&mut buf).as_bytes();
            if entry.name_len + bytes.len() > NAME_MAX {
                break;
            }
            entry.name[entry.name_len..entry.name_len + bytes.len()].copy_from_slice(bytes);
            entry.name_len += bytes.len();
        }
        entry
    }

    /// The displayed name.
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
}

const DEMO_ENTRIES: [(&str, u64, bool); 8] = [
    ("..", 0, true),
    ("DEMO", 0, true),
    ("docs", 0, true),
    ("readme.txt", 1842, false),
    ("demo.exe", 2560, false),
    ("kernel.efi", 131072, false),
    ("screen.ppm", 3072015, false),
    ("notes.md", 733, false),
];

/// ASCII keyboard search, shared by Start and Files. Non-ASCII FAT names
/// stay intact and can still match an ASCII substring.
pub(crate) fn matches_query(text: &str, query: &str) -> bool {
    query.is_empty()
        || text
            .as_bytes()
            .windows(query.len())
            .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
}

/// Selectable, scrollable file listing; the kernel fills it from FAT32.
pub struct FileManager {
    entries: [Option<FileEntry>; FM_MAX_ENTRIES],
    total: usize,
    visible: [u8; FM_MAX_ENTRIES],
    query: Line,
    searching: bool,
    count: usize,
    selected: usize,
    top: usize,
    cwd: [u8; 1024],
    cwd_len: usize,
}

impl Default for FileManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FileManager {
    /// Default listing used by the standalone UI tests and selftests.
    pub fn new() -> Self {
        let mut files = Self::empty();
        files.set_cwd("/");
        for (name, size, dir) in DEMO_ENTRIES {
            files.push(name, size, dir);
        }
        files
    }

    /// Empty listing at `/`.
    pub const fn empty() -> Self {
        Self {
            entries: [None; FM_MAX_ENTRIES],
            total: 0,
            visible: [0; FM_MAX_ENTRIES],
            query: Line::new(),
            searching: false,
            count: 0,
            selected: 0,
            top: 0,
            cwd: [0; 1024],
            cwd_len: 0,
        }
    }

    /// Forget every row and reset the directory to `/`.
    pub fn clear(&mut self) {
        self.total = 0;
        self.reset_search();
        self.set_cwd("/");
    }

    pub fn query(&self) -> &str {
        self.query.as_str()
    }

    pub fn searching(&self) -> bool {
        self.searching
    }

    pub fn begin_search(&mut self) {
        self.searching = true;
    }

    pub fn reset_search(&mut self) {
        self.searching = false;
        self.query.clear();
        self.filter();
    }

    pub fn edit_search(&mut self, byte: u8) {
        self.searching = true;
        if byte == 8 {
            self.query.pop();
        } else if self.query.len() < LINE_MAX {
            self.query.push_byte(byte);
        }
        self.filter();
    }

    fn filter(&mut self) {
        self.count = 0;
        self.selected = 0;
        self.top = 0;
        for index in 0..self.total {
            self.include_match(index);
        }
    }

    fn include_match(&mut self, index: usize) {
        if let Some(entry) = &self.entries[index] {
            if matches_query(entry.name(), self.query()) {
                self.visible[self.count] = index as u8;
                self.count += 1;
            }
        }
    }

    pub fn all_entries(&self) -> impl Iterator<Item = &FileEntry> {
        self.entries[..self.total].iter().flatten()
    }

    /// Set the directory shown in the header.
    pub fn set_cwd(&mut self, path: &str) {
        self.cwd_len = 0;
        for ch in path.chars() {
            let mut buf = [0u8; 4];
            let bytes = ch.encode_utf8(&mut buf).as_bytes();
            if self.cwd_len + bytes.len() > self.cwd.len() {
                break;
            }
            self.cwd[self.cwd_len..self.cwd_len + bytes.len()].copy_from_slice(bytes);
            self.cwd_len += bytes.len();
        }
    }

    /// The directory shown in the header.
    pub fn cwd(&self) -> &str {
        core::str::from_utf8(&self.cwd[..self.cwd_len]).unwrap_or("/")
    }

    /// Append a row; rows past the capacity are dropped.
    pub fn push(&mut self, name: &str, size: u64, dir: bool) -> bool {
        if self.total == FM_MAX_ENTRIES || name.len() > NAME_MAX {
            return false;
        }
        self.entries[self.total] = Some(FileEntry::new(name, size, dir));
        self.include_match(self.total);
        self.total += 1;
        true
    }

    /// Number of rows.
    pub const fn len(&self) -> usize {
        self.count
    }

    /// True when the listing has no rows.
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Row by index.
    pub fn entry(&self, index: usize) -> Option<&FileEntry> {
        self.entries[*self.visible[..self.count].get(index)? as usize].as_ref()
    }

    /// Index of the selected row.
    pub const fn selected_index(&self) -> usize {
        self.selected
    }

    /// Index of the first painted row.
    pub const fn top(&self) -> usize {
        self.top
    }

    /// Selected row, if any.
    pub fn selected(&self) -> Option<&FileEntry> {
        self.entry(self.selected)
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

    /// Keep the selected row inside the first `rows` painted rows.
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

    /// Rows that fit in a client area of `height` pixels below the header.
    pub fn rows_for_height(height: usize, header: usize, row_height: usize) -> usize {
        height.saturating_sub(header + 4) / row_height.max(1)
    }
}

/// Values shown by the About window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AboutInfo {
    pub ticks: u64,
    pub uptime_ms: u64,
    pub mouse_x: i32,
    pub mouse_y: i32,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_output_wraps_by_glyph_and_never_splits_utf8() {
        let mut t = Terminal::new();
        t.clear();
        t.push("Ёжик и ёлка");
        assert_eq!(t.viewport(4, 8).total, 3);
        assert_eq!(t.line(0).unwrap().segment(4, 4), " и ё");
        t.push(&("x".repeat(LINE_MAX - 1) + "я"));
        assert_eq!(t.line(1).unwrap().columns(), LINE_MAX - 1);
    }

    #[test]
    fn line_append_and_overflow() {
        let mut line = Line::new();
        line.push_str("hello");
        assert_eq!(line.as_str(), "hello");
        line.push_u64(12345);
        assert_eq!(line.as_str(), "hello12345");
        for _ in 0..LINE_MAX {
            line.push_byte(b'x');
        }
        assert_eq!(line.len(), LINE_MAX);
        assert_eq!(line.pop(), Some(b'x'));
        assert!(!line.push_byte(0x01)); // non-printable rejected
    }

    #[test]
    fn line_push_u64_zero_and_digits() {
        let mut line = Line::new();
        line.push_u64(0);
        assert_eq!(line.as_str(), "0");
        line.clear();
        line.push_u64(u64::MAX);
        assert_eq!(line.as_str(), "18446744073709551615");
    }

    #[test]
    fn terminal_editor_and_command() {
        let mut term = Terminal::new();
        let before = term.line_count();
        for ch in b"help" {
            assert!(term.type_char(*ch));
        }
        assert_eq!(term.input().as_str(), "help");
        let cmd = term.enter(1234);
        assert_eq!(cmd.as_str(), "help");
        assert_eq!(term.last_command().as_str(), "help");
        assert!(term.input().is_empty());
        assert!(term.line_count() > before + 1);
        assert!(term
            .line(term.line_count() - 1)
            .unwrap()
            .as_str()
            .contains("commands:"));
    }

    #[test]
    fn terminal_ticks_uses_clock() {
        let mut term = Terminal::new();
        for ch in b"ticks" {
            term.type_char(*ch);
        }
        term.enter(4242);
        let last = term.line(term.line_count() - 1).unwrap();
        assert_eq!(last.as_str(), "ticks: 4242 at 100 Hz");
    }

    #[test]
    fn terminal_echo_and_clear() {
        let mut term = Terminal::new();
        for ch in b"echo hi there" {
            term.type_char(*ch);
        }
        term.enter(0);
        assert_eq!(
            term.line(term.line_count() - 1).unwrap().as_str(),
            "hi there"
        );
        for ch in b"clear" {
            term.type_char(*ch);
        }
        term.enter(0);
        assert_eq!(term.line_count(), 0);
    }

    #[test]
    fn terminal_backspace_and_unknown_command() {
        let mut term = Terminal::new();
        term.type_char(b'x');
        term.type_char(b'y');
        assert!(term.backspace());
        assert_eq!(term.input().as_str(), "x");
        assert!(term.backspace());
        assert!(!term.backspace());
        for ch in b"nope" {
            term.type_char(*ch);
        }
        term.enter(0);
        assert!(term
            .line(term.line_count() - 1)
            .unwrap()
            .as_str()
            .starts_with("unknown command: nope"));
    }

    #[test]
    fn terminal_scrollback_is_bounded() {
        let mut term = Terminal::new();
        for i in 0..TERM_ROWS + 10 {
            let mut line = Line::new();
            line.push_str("line ");
            line.push_u64(i as u64);
            term.push(line.as_str());
        }
        assert_eq!(term.line_count(), TERM_ROWS);
        assert_eq!(term.line(0).unwrap().as_str(), "line 10");
        assert!(term.line(TERM_ROWS).is_none());
        // Oldest lines were dropped; the newest is still there.
        assert_eq!(
            term.line(TERM_ROWS - 1).unwrap().as_str(),
            format!("line {}", TERM_ROWS + 9)
        );
    }

    #[test]
    fn history_scroll_anchors_to_text_when_columns_change() {
        let mut terminal = Terminal::new();
        terminal.clear();
        for text in ["", "abcdefghijklmno", "1", "2", "3", "4"] {
            terminal.push(text);
        }
        // At five columns there are 8 rows including the leading blank.
        assert_eq!(
            terminal.viewport(5, 3),
            Viewport {
                total: 8,
                first: 5,
                visible: 3
            }
        );
        assert!(terminal.scroll(5, 3, 2));
        assert_eq!(terminal.viewport(5, 3).first, 3);
        // Anchor is the 'k' in the long line. Resizing to eight columns
        // moves it to the second row of that line.
        assert_eq!(terminal.viewport(8, 3).first, 2);
        assert_eq!(terminal.viewport(15, 3).first, 1);
        assert_eq!(terminal.viewport(15, 20).first, 0);
        assert_eq!(terminal.viewport(5, 3).first, 3);
        assert!(terminal.scroll(5, 3, isize::MAX));
        assert!(!terminal.scroll(5, 3, 1));
        assert_eq!(terminal.viewport(5, 3).first, 0);
        assert!(terminal.scroll(5, 3, isize::MIN));
        assert_eq!(terminal.viewport(5, 3).rows_below(), 0);
    }

    #[test]
    fn input_or_output_returns_to_the_latest_row() {
        let mut terminal = Terminal::new();
        for _ in 0..TERM_ROWS {
            terminal.push("output");
        }
        assert!(terminal.scroll(80, 12, 4));
        terminal.type_char(b'x');
        assert_eq!(terminal.viewport(80, 12).rows_below(), 0);
        assert!(terminal.scroll(80, 12, 5));
        terminal.set_input("new draft");
        assert_eq!(terminal.viewport(80, 12).rows_below(), 0);
        assert!(terminal.scroll(80, 12, 42));
        terminal.push("more output");
        assert_eq!(terminal.viewport(80, 12).rows_below(), 0);
        assert_eq!(
            terminal.line(TERM_ROWS - 1).unwrap().as_str(),
            "more output"
        );
        assert_eq!(terminal.input().as_str(), "new draft");
        terminal.clear();
        assert_eq!(terminal.viewport(80, 12).total, 0);
        assert!(!terminal.scroll(80, 12, 1));
    }

    #[test]
    fn file_manager_selection_wraps() {
        let mut fm = FileManager::new();
        assert_eq!(fm.selected().unwrap().name(), "..");
        assert!(fm.next(8));
        assert_eq!(fm.selected().unwrap().name(), "DEMO");
        assert!(fm.prev(8));
        assert_eq!(fm.selected_index(), 0);
        assert!(fm.prev(8));
        assert_eq!(fm.selected().unwrap().name(), "notes.md");
        assert!(!fm.select(7, 8));
        assert!(fm.select(4, 8));
        assert_eq!(fm.selected().unwrap().name(), "demo.exe");
        assert!(fm.select(usize::MAX, 8));
        assert_eq!(fm.selected().unwrap().name(), "notes.md");
    }

    #[test]
    fn file_manager_dynamic_listing_and_scroll() {
        let mut fm = FileManager::empty();
        fm.set_cwd("/EFI/RustOS");
        assert_eq!(fm.cwd(), "/EFI/RustOS");
        assert!(fm.is_empty());
        for i in 0..20u64 {
            let mut name = Line::new();
            name.push_str("file");
            name.push_u64(i);
            assert!(fm.push(name.as_str(), i * 10, i % 5 == 0));
        }
        assert_eq!(fm.len(), 20);
        assert!(fm.select(19, 5));
        assert_eq!(fm.top(), 15);
        assert_eq!(fm.selected().unwrap().name(), "file19");
        fm.clear();
        assert!(fm.is_empty());
        assert_eq!(fm.cwd(), "/");
    }
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for ch in s.chars() {
            if self.len + ch.len_utf8() > LINE_MAX {
                return Err(core::fmt::Error);
            }
            self.len += ch.encode_utf8(&mut self.buf[self.len..]).len();
        }
        Ok(())
    }
}

impl FileManager {
    pub(crate) fn set_size(&mut self, name: &str, size: u64) {
        if let Some(e) = self.entries[..self.total]
            .iter_mut()
            .flatten()
            .find(|e| e.name() == name)
        {
            e.size = size;
        }
    }
}
