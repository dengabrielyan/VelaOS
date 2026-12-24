//! Character-level text console, independent of any display.
//!
//! [`Console`] owns a [`TextSink`] (the framebuffer, or a recording mock in
//! tests) and implements the terminal semantics: `\n`, `\r`, backspace, tab,
//! wrapping, scrolling at the bottom row, printable ASCII and UTF-8 input
//! (non-ASCII characters render as `?` because the font is ASCII-only).

use core::fmt;

/// A 24-bit RGB colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    /// Build a colour from its components.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Build a colour from `0xRRGGBB`.
    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: (hex >> 16) as u8,
            g: (hex >> 8) as u8,
            b: hex as u8,
        }
    }

    /// Pack into `0x00RRGGBB`.
    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }
}

/// Classic console palette.
pub const BLACK: Color = Color::new(0x00, 0x00, 0x00);
/// VGA light gray.
pub const LIGHT_GRAY: Color = Color::new(0xaa, 0xaa, 0xaa);
/// VGA dark gray.
pub const DARK_GRAY: Color = Color::new(0x55, 0x55, 0x55);
/// The classic VGA text background.
pub const DARK_BLUE: Color = Color::new(0x00, 0x00, 0xaa);
/// VGA red.
pub const RED: Color = Color::new(0xaa, 0x00, 0x00);
/// Bright red.
pub const BRIGHT_RED: Color = Color::new(0xff, 0x55, 0x55);
/// VGA green.
pub const GREEN: Color = Color::new(0x00, 0xaa, 0x00);
/// Bright green.
pub const BRIGHT_GREEN: Color = Color::new(0x55, 0xff, 0x55);
/// VGA yellow / brown.
pub const YELLOW: Color = Color::new(0xaa, 0x55, 0x00);
/// Bright yellow.
pub const BRIGHT_YELLOW: Color = Color::new(0xff, 0xff, 0x55);
/// VGA cyan.
pub const CYAN: Color = Color::new(0x00, 0xaa, 0xaa);
/// Bright cyan.
pub const BRIGHT_CYAN: Color = Color::new(0x55, 0xff, 0xff);
/// VGA magenta.
pub const MAGENTA: Color = Color::new(0xaa, 0x00, 0xaa);
/// Bright magenta.
pub const BRIGHT_MAGENTA: Color = Color::new(0xff, 0x55, 0xff);
/// White.
pub const WHITE: Color = Color::new(0xff, 0xff, 0xff);

/// Foreground and background colour of a text cell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
}

impl Style {
    /// Build a style.
    pub const fn new(fg: Color, bg: Color) -> Self {
        Self { fg, bg }
    }

    /// Light gray on the classic dark blue background.
    pub const DEFAULT: Style = Style::new(LIGHT_GRAY, DARK_BLUE);
}

impl Default for Style {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The drawing primitives a [`Console`] needs.
///
/// Implemented by [`crate::framebuffer::FrameBuffer`] for real output and by a
/// recording mock in the unit tests, so the character semantics can be tested
/// on the host without a display.
pub trait TextSink {
    /// Width in character cells.
    fn cols(&self) -> usize;
    /// Height in character cells.
    fn rows(&self) -> usize;
    /// Fill the whole screen with `style`.
    fn clear(&mut self, style: Style);
    /// Draw one character cell.
    fn draw_cell(&mut self, col: usize, row: usize, ch: u8, style: Style);
    /// Scroll the screen up one text row and blank the bottom row.
    fn scroll_up(&mut self, style: Style);
    /// Draw or erase the cursor at `(col, row)`.
    fn set_cursor(&mut self, col: usize, row: usize, visible: bool);
    /// Push pending drawing to the display. Called once per public console
    /// operation; sinks that draw directly can leave the default no-op.
    fn present(&mut self) {}
}

/// A text console over any [`TextSink`].
///
/// # Example
///
/// ```ignore
/// let mut console = FramebufferConsole::from_gop(gop);
/// console.set_mirror(Some(serial::console_mirror));
/// console.write_str("hello\r\n");
/// ```
pub struct Console<S: TextSink> {
    sink: S,
    col: usize,
    row: usize,
    style: Style,
    tab_width: usize,
    mirror: Option<fn(u8)>,
}

impl<S: TextSink> Console<S> {
    /// Wrap a sink. The cursor starts at the top-left cell.
    pub fn new(sink: S) -> Self {
        let mut console = Self {
            sink,
            col: 0,
            row: 0,
            style: Style::DEFAULT,
            tab_width: 8,
            mirror: None,
        };
        console.sink.set_cursor(0, 0, true);
        console
    }

    /// Number of columns.
    pub fn cols(&self) -> usize {
        self.sink.cols()
    }

    /// Number of rows.
    pub fn rows(&self) -> usize {
        self.sink.rows()
    }

    /// Current cursor cell.
    pub fn cursor(&self) -> (usize, usize) {
        (self.col, self.row)
    }

    /// Move the cursor to a cell (clamped to the screen).
    pub fn move_to(&mut self, col: usize, row: usize) {
        self.col = col.min(self.cols().saturating_sub(1));
        self.row = row.min(self.rows().saturating_sub(1));
        self.update_cursor();
        self.sink.present();
    }

    /// The current drawing style.
    pub fn style(&self) -> Style {
        self.style
    }

    /// Change the drawing style.
    pub fn set_style(&mut self, style: Style) {
        self.style = style;
    }

    /// Access the underlying sink.
    pub fn sink(&self) -> &S {
        &self.sink
    }

    /// Access the underlying sink mutably.
    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    /// Also send every displayed byte to `mirror` (e.g. COM1).
    pub fn set_mirror(&mut self, mirror: Option<fn(u8)>) {
        self.mirror = mirror;
    }

    /// Tab stop width in cells (default 8).
    pub fn set_tab_width(&mut self, width: usize) {
        self.tab_width = width.max(1);
    }

    /// Clear the screen and home the cursor.
    pub fn clear(&mut self) {
        self.sink.clear(self.style);
        self.col = 0;
        self.row = 0;
        self.update_cursor();
        self.sink.present();
    }

    /// Print a UTF-8 string.
    pub fn write_str(&mut self, text: &str) {
        for ch in text.chars() {
            self.put_char_inner(ch);
        }
        self.sink.present();
    }

    /// Print one UTF-8 character. Non-ASCII characters render as `?`.
    pub fn put_char(&mut self, ch: char) {
        self.put_char_inner(ch);
        self.sink.present();
    }

    fn put_char_inner(&mut self, ch: char) {
        let byte = if ch.is_ascii() { ch as u8 } else { b'?' };
        self.put_byte_inner(byte);
    }

    /// Print one byte. Control bytes are interpreted (`\n`, `\r`, backspace,
    /// tab); printable ASCII is drawn; anything else renders as `?`.
    pub fn put_byte(&mut self, byte: u8) {
        self.put_byte_inner(byte);
        self.sink.present();
    }

    fn put_byte_inner(&mut self, byte: u8) {
        let shown = match byte {
            b'\n' | b'\r' | 0x08 | b'\t' => byte,
            0x20..=0x7e => byte,
            _ => b'?',
        };
        if let Some(mirror) = self.mirror {
            mirror(shown);
        }
        match shown {
            b'\n' => self.newline(),
            b'\r' => {
                self.col = 0;
                self.update_cursor();
            }
            0x08 => self.backspace(),
            b'\t' => self.tab(),
            other => self.draw(other),
        }
    }

    fn draw(&mut self, ch: u8) {
        // Hide the cursor first: the cell is about to be overwritten, and the
        // sink may restore the pixels it saved under the cursor.
        self.sink.set_cursor(self.col, self.row, false);
        self.sink.draw_cell(self.col, self.row, ch, self.style);
        self.col += 1;
        if self.col >= self.cols() {
            self.newline();
        } else {
            self.update_cursor();
        }
    }

    fn newline(&mut self) {
        self.sink.set_cursor(self.col, self.row, false);
        self.col = 0;
        self.row += 1;
        if self.row >= self.rows() {
            self.sink.scroll_up(self.style);
            self.row = self.rows().saturating_sub(1);
        }
        self.update_cursor();
    }

    fn backspace(&mut self) {
        self.sink.set_cursor(self.col, self.row, false);
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.cols().saturating_sub(1);
        }
        self.sink.draw_cell(self.col, self.row, b' ', self.style);
        self.update_cursor();
    }

    fn tab(&mut self) {
        let spaces = self.tab_width - (self.col % self.tab_width);
        for _ in 0..spaces {
            self.draw(b' ');
        }
    }

    fn update_cursor(&mut self) {
        self.sink.set_cursor(self.col, self.row, true);
    }
}

impl<S: TextSink> fmt::Write for Console<S> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        Console::write_str(self, text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[derive(Default)]
    struct MockSink {
        cols: usize,
        rows: usize,
        cells: Vec<(usize, usize, u8, Style)>,
        clears: usize,
        scrolls: usize,
        presents: usize,
        cursor: (usize, usize, bool),
    }

    impl MockSink {
        fn new(cols: usize, rows: usize) -> Self {
            Self {
                cols,
                rows,
                ..Default::default()
            }
        }

        fn text(&self) -> Vec<u8> {
            self.cells.iter().map(|c| c.2).collect()
        }
    }

    impl TextSink for MockSink {
        fn cols(&self) -> usize {
            self.cols
        }
        fn rows(&self) -> usize {
            self.rows
        }
        fn clear(&mut self, _style: Style) {
            self.clears += 1;
            self.cells.clear();
        }
        fn draw_cell(&mut self, col: usize, row: usize, ch: u8, style: Style) {
            self.cells.push((col, row, ch, style));
        }
        fn scroll_up(&mut self, _style: Style) {
            self.scrolls += 1;
        }
        fn set_cursor(&mut self, col: usize, row: usize, visible: bool) {
            self.cursor = (col, row, visible);
        }
        fn present(&mut self) {
            self.presents += 1;
        }
    }

    fn console(cols: usize, rows: usize) -> Console<MockSink> {
        Console::new(MockSink::new(cols, rows))
    }

    #[test]
    fn printable_advances() {
        let mut c = console(10, 3);
        c.write_str("AB");
        assert_eq!(c.sink().text(), b"AB");
        assert_eq!(c.cursor(), (2, 0));
        assert_eq!(c.sink().cells[1], (1, 0, b'B', Style::DEFAULT));
        // One present for the whole string, not one per character.
        assert_eq!(c.sink().presents, 1);
    }

    #[test]
    fn put_byte_presents_each_call() {
        let mut c = console(10, 3);
        c.put_byte(b'A');
        c.put_byte(b'B');
        assert_eq!(c.sink().presents, 2);
    }

    #[test]
    fn newline_and_carriage_return() {
        let mut c = console(10, 3);
        c.write_str("A\nB");
        assert_eq!(c.sink().cells[1], (0, 1, b'B', Style::DEFAULT));
        c.write_str("\rC");
        assert_eq!(c.sink().cells[2], (0, 1, b'C', Style::DEFAULT));
    }

    #[test]
    fn wraps_at_right_edge() {
        let mut c = console(4, 3);
        c.write_str("abcde");
        assert_eq!(c.sink().cells[4], (0, 1, b'e', Style::DEFAULT));
        assert_eq!(c.cursor(), (1, 1));
    }

    #[test]
    fn scrolls_at_bottom() {
        let mut c = console(4, 2);
        c.write_str("a\nb\nc");
        assert_eq!(c.sink().scrolls, 1);
        assert_eq!(c.cursor(), (1, 1));
    }

    #[test]
    fn backspace_erases_and_moves() {
        let mut c = console(10, 2);
        c.write_str("AB\x08C");
        let cells = &c.sink().cells;
        assert_eq!(cells[cells.len() - 2], (1, 0, b' ', Style::DEFAULT));
        assert_eq!(cells[cells.len() - 1], (1, 0, b'C', Style::DEFAULT));
        assert_eq!(c.cursor(), (2, 0));
    }

    #[test]
    fn backspace_at_line_start_wraps_back() {
        let mut c = console(4, 2);
        c.write_str("abcd\r\x08");
        assert_eq!(c.cursor(), (3, 0));
    }

    #[test]
    fn tab_reaches_next_stop() {
        let mut c = console(20, 2);
        c.write_str("A\tB");
        assert_eq!(c.sink().cells.last().unwrap().0, 8);
    }

    #[test]
    fn utf8_non_ascii_is_one_question_mark_per_char() {
        let mut c = console(10, 2);
        c.write_str("é→x");
        assert_eq!(c.sink().text(), b"??x");
    }

    #[test]
    fn all_ascii_printable_roundtrip() {
        let mut c = console(100, 2);
        let s: std::string::String = (0x20u8..=0x7e).map(|b| b as char).collect();
        c.write_str(&s);
        assert_eq!(c.sink().text(), s.as_bytes());
    }

    static MIRRORED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn mirror(_byte: u8) {
        MIRRORED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn mirror_sees_displayed_bytes() {
        MIRRORED.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut c = console(10, 2);
        c.set_mirror(Some(mirror));
        c.write_str("Aé\n");
        assert_eq!(MIRRORED.load(std::sync::atomic::Ordering::Relaxed), 3);
    }

    #[test]
    fn clear_homes_cursor() {
        let mut c = console(10, 2);
        c.write_str("xyz");
        c.clear();
        assert_eq!(c.cursor(), (0, 0));
        assert_eq!(c.sink().clears, 1);
    }

    #[test]
    fn move_to_is_clamped() {
        let mut c = console(10, 3);
        c.move_to(99, 99);
        assert_eq!(c.cursor(), (9, 2));
    }

    #[test]
    fn colors_are_passed_through() {
        let mut c = console(10, 2);
        let style = Style::new(BRIGHT_GREEN, BLACK);
        c.set_style(style);
        c.write_str("G");
        assert_eq!(c.sink().cells[0].3, style);
    }

    #[test]
    fn color_hex_conversion() {
        assert_eq!(Color::from_hex(0x00aa_ff).to_u32(), 0x00aa_ff);
    }
}
