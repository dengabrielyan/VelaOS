//! Text rendering into a cached RAM backbuffer, presented to the GOP.
//!
//! Drawing (glyphs, scrolling, the cursor) happens in ordinary cached RAM via
//! [`Surface`]. Only damaged rectangles are copied to the GOP framebuffer by
//! [`FrameBuffer::present`], so slow MMIO reads never sit in the drawing path.
//! The backbuffer plus [`DirtyRegion`] model is deliberately independent of
//! text cells and can be reused by a future GUI.

use core::fmt;

use crate::font::{FONT_HEIGHT, FONT_WIDTH};
use crate::gop::{GopInfo, PixelLayout};
use crate::surface::{DirtyRegion, Rect, Surface};
use crate::text::{Console, Style, TextSink, WHITE};

/// Number of pixels under the cursor (8 wide, 2 tall).
const CURSOR_PIXELS: usize = FONT_WIDTH * 2;

struct Cursor {
    col: usize,
    row: usize,
    saved: [u32; CURSOR_PIXELS],
}

/// Why a console could not be created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleError {
    /// The RAM backbuffer is smaller than `stride * height`.
    BackBufferTooSmall { have: usize, need: usize },
}

impl fmt::Display for ConsoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConsoleError::BackBufferTooSmall { have, need } => {
                write!(f, "backbuffer too small: {} bytes, need {}", have, need)
            }
        }
    }
}

/// A text-mode-like console backed by RAM, presented to a linear framebuffer.
///
/// The `'a` lifetime is the RAM backbuffer; it must outlive the console (a
/// static array, a leaked UEFI pool allocation or kernel memory).
pub struct FrameBuffer<'a> {
    vram: *mut u8,
    vram_stride: usize,
    layout: PixelLayout,
    surface: Surface<'a>,
    cols: usize,
    rows: usize,
    dirty: DirtyRegion,
    cursor: Option<Cursor>,
}

impl<'a> FrameBuffer<'a> {
    /// Create a framebuffer console drawing into `backbuffer`.
    ///
    /// The GOP memory described by `info` is only written by
    /// [`FrameBuffer::present`].
    pub fn new(info: GopInfo, backbuffer: &'a mut [u8]) -> Result<Self, ConsoleError> {
        let stride = info.stride_bytes();
        let need = stride * info.height as usize;
        if backbuffer.len() < need {
            return Err(ConsoleError::BackBufferTooSmall {
                have: backbuffer.len(),
                need,
            });
        }
        // SAFETY: the slice is at least `stride * height` bytes and `stride`
        // covers `width` pixels.
        let surface = unsafe {
            Surface::new(
                &mut backbuffer[..need],
                info.width as usize,
                info.height as usize,
                stride,
                info.layout,
            )
        };
        Ok(Self {
            vram: info.base,
            vram_stride: stride,
            layout: info.layout,
            surface,
            cols: (info.width as usize / FONT_WIDTH).max(1),
            rows: (info.height as usize / FONT_HEIGHT).max(1),
            dirty: DirtyRegion::new(),
            cursor: None,
        })
    }

    /// Blit every damaged rectangle from the RAM backbuffer to GOP memory.
    ///
    /// This is the only place that touches VRAM; callers that draw many things
    /// can batch them and present once.
    pub fn present(&mut self) {
        while let Some(rect) = self.dirty.take() {
            // SAFETY: `rect` is clipped to the surface, and the GOP mapping
            // covers `vram_stride * height` bytes (validated at capture).
            unsafe {
                self.surface.blit_to(self.vram, self.vram_stride, rect);
            }
        }
    }

    /// The RAM backbuffer (useful for tests and for reading pixels back).
    pub fn surface(&self) -> &Surface<'a> {
        &self.surface
    }

    /// Framebuffer width in pixels.
    pub fn width(&self) -> usize {
        self.surface.width()
    }

    /// Framebuffer height in pixels.
    pub fn height(&self) -> usize {
        self.surface.height()
    }

    /// Pixels per scan line.
    pub fn pitch(&self) -> usize {
        self.vram_stride / self.layout.bytes_per_pixel()
    }

    /// Bytes per scan line.
    pub fn stride_bytes(&self) -> usize {
        self.vram_stride
    }

    /// Pixel storage layout.
    pub fn layout(&self) -> PixelLayout {
        self.layout
    }

    /// GOP framebuffer physical address.
    pub fn base_address(&self) -> usize {
        self.vram as usize
    }

    /// Fill the backbuffer with one colour and mark the whole screen dirty.
    pub fn fill(&mut self, color: crate::text::Color) {
        self.surface.fill(color);
        self.dirty.clear();
        self.dirty.add(Rect::new(0, 0, self.width(), self.height()));
    }

    fn erase_cursor(&mut self) {
        if let Some(cursor) = self.cursor.take() {
            let x0 = cursor.col * FONT_WIDTH;
            let y0 = cursor.row * FONT_HEIGHT + FONT_HEIGHT - 2;
            for i in 0..CURSOR_PIXELS {
                let x = x0 + i % FONT_WIDTH;
                let y = y0 + i / FONT_WIDTH;
                self.surface.write_word(x, y, cursor.saved[i]);
            }
            self.dirty.add(Rect::new(x0, y0, FONT_WIDTH, 2));
        }
    }
}

impl TextSink for FrameBuffer<'_> {
    fn cols(&self) -> usize {
        self.cols
    }

    fn rows(&self) -> usize {
        self.rows
    }

    fn clear(&mut self, style: Style) {
        self.cursor = None;
        self.surface.fill(style.bg);
        self.dirty.clear();
        self.dirty.add(Rect::new(0, 0, self.width(), self.height()));
    }

    fn draw_cell(&mut self, col: usize, row: usize, ch: u8, style: Style) {
        if col < self.cols && row < self.rows {
            let x = col * FONT_WIDTH;
            let y = row * FONT_HEIGHT;
            self.surface.draw_glyph(x, y, ch, style.fg, style.bg);
            self.dirty.add(Rect::new(x, y, FONT_WIDTH, FONT_HEIGHT));
        }
    }

    fn scroll_up(&mut self, style: Style) {
        self.cursor = None;
        self.surface.scroll_up(FONT_HEIGHT, style.bg);
        self.dirty.clear();
        self.dirty.add(Rect::new(0, 0, self.width(), self.rows * FONT_HEIGHT));
    }

    fn set_cursor(&mut self, col: usize, row: usize, visible: bool) {
        self.erase_cursor();
        if !visible || col >= self.cols || row >= self.rows {
            return;
        }
        let x0 = col * FONT_WIDTH;
        let y0 = row * FONT_HEIGHT + FONT_HEIGHT - 2;
        let mut saved = [0u32; CURSOR_PIXELS];
        for i in 0..CURSOR_PIXELS {
            let x = x0 + i % FONT_WIDTH;
            let y = y0 + i / FONT_WIDTH;
            saved[i] = self.surface.read_word(x, y);
        }
        for i in 0..CURSOR_PIXELS {
            let x = x0 + i % FONT_WIDTH;
            let y = y0 + i / FONT_WIDTH;
            self.surface.put_pixel(x, y, WHITE);
        }
        self.dirty.add(Rect::new(x0, y0, FONT_WIDTH, 2));
        self.cursor = Some(Cursor { col, row, saved });
    }

    fn present(&mut self) {
        FrameBuffer::present(self);
    }
}

/// A [`Console`] drawing into a RAM backbuffer and presenting to GOP memory.
pub type FramebufferConsole<'a> = Console<FrameBuffer<'a>>;

impl<'a> Console<FrameBuffer<'a>> {
    /// Build a console for a captured GOP mode using `backbuffer` as RAM.
    pub fn from_gop(info: GopInfo, backbuffer: &'a mut [u8]) -> Result<Self, ConsoleError> {
        Ok(Console::new(FrameBuffer::new(info, backbuffer)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{Color, TextSink};
    use std::vec;
    use std::vec::Vec;

    const W: usize = 64;
    const H: usize = 48;

    /// Returns the VRAM buffer plus a console whose backbuffer is leaked for
    /// the duration of the test.
    fn test_buffer(layout: PixelLayout) -> (Vec<u8>, FrameBuffer<'static>) {
        let bpp = layout.bytes_per_pixel();
        let mut vram = vec![0u8; W * H * bpp];
        let back: &'static mut [u8] = Box::leak(vec![0u8; W * H * bpp].into_boxed_slice());
        let info = GopInfo {
            width: W as u32,
            height: H as u32,
            pitch: W as u32,
            base: vram.as_mut_ptr(),
            size: vram.len(),
            layout,
        };
        let fb = FrameBuffer::new(info, back).expect("backbuffer fits");
        (vram, fb)
    }

    #[test]
    fn grid_is_eight_by_sixteen() {
        let (_vram, fb) = test_buffer(PixelLayout::Bgrx32);
        assert_eq!(fb.cols(), W / 8);
        assert_eq!(fb.rows(), H / 16);
    }

    #[test]
    fn drawing_stays_in_ram_until_present() {
        let (vram, mut fb) = test_buffer(PixelLayout::Bgrx32);
        let style = Style::new(WHITE, crate::text::BLACK);
        fb.draw_cell(1, 1, b'A', style);
        assert!(vram.iter().all(|&b| b == 0), "VRAM must stay untouched");
        let lit = (0..16).any(|y| (0..8).any(|x| fb.surface().read_word(8 + x, 16 + y) != 0));
        assert!(lit, "glyph must be in the RAM backbuffer");
        fb.present();
        assert!(vram.iter().any(|&b| b != 0), "present must copy to VRAM");
    }

    #[test]
    fn present_only_copies_the_dirty_rect() {
        let (vram, mut fb) = test_buffer(PixelLayout::Bgrx32);
        let style = Style::new(WHITE, crate::text::BLACK);
        fb.draw_cell(1, 1, b'A', style);
        fb.present();
        let bpp = 4;
        // Cell (1,1) covers x 8..16, y 16..32; nothing else may change.
        for y in 0..H {
            for x in 0..W {
                let off = (y * W + x) * bpp;
                let inside = (8..16).contains(&x) && (16..32).contains(&y);
                if !inside {
                    assert_eq!(&vram[off..off + bpp], &[0, 0, 0, 0], "pixel {},{}", x, y);
                }
            }
        }
    }

    #[test]
    fn fill_writes_every_pixel() {
        let (_vram, mut fb) = test_buffer(PixelLayout::Bgrx32);
        fb.fill(Color::new(0x11, 0x22, 0x33));
        for y in 0..H {
            for x in 0..W {
                assert_eq!(fb.surface().read_word(x, y), 0x0011_2233);
            }
        }
    }

    #[test]
    fn glyph_draws_foreground_pixels() {
        let (_vram, mut fb) = test_buffer(PixelLayout::Bgrx32);
        let style = Style::new(WHITE, crate::text::BLACK);
        fb.clear(style);
        fb.draw_cell(0, 0, b'A', style);
        let any_white = (0..16).any(|y| (0..8).any(|x| fb.surface().read_word(x, y) != 0));
        assert!(any_white, "glyph 'A' produced no foreground pixels");
    }

    #[test]
    fn scroll_moves_text_up_and_blanks_bottom() {
        let (_vram, mut fb) = test_buffer(PixelLayout::Bgrx32);
        let style = Style::new(WHITE, crate::text::BLACK);
        fb.clear(style);
        let last = fb.rows() - 1;
        fb.draw_cell(0, 1, b'A', style);
        let row1_lit = (0..16).any(|y| (0..8).any(|x| fb.surface().read_word(x, 16 + y) != 0));
        assert!(row1_lit);
        fb.scroll_up(style);
        // Text row 1 moved to text row 0.
        let row0_lit = (0..16).any(|y| (0..8).any(|x| fb.surface().read_word(x, y) != 0));
        assert!(row0_lit, "text row 1 should have scrolled into row 0");
        let bottom_lit =
            (0..16).any(|y| (0..W).any(|x| fb.surface().read_word(x, last * 16 + y) != 0));
        assert!(!bottom_lit, "bottom text row must be blanked");
    }

    #[test]
    fn cursor_restores_pixels() {
        let (_vram, mut fb) = test_buffer(PixelLayout::Bgrx32);
        let style = Style::new(WHITE, crate::text::BLACK);
        fb.clear(style);
        fb.draw_cell(2, 1, b'Z', style);
        let before: Vec<u32> = (0..16)
            .flat_map(|y| (0..8).map(move |x| (x, y)))
            .map(|(x, y)| fb.surface().read_word(2 * 8 + x, 16 + y))
            .collect();
        fb.set_cursor(2, 1, true);
        let during: Vec<u32> = (0..16)
            .flat_map(|y| (0..8).map(move |x| (x, y)))
            .map(|(x, y)| fb.surface().read_word(2 * 8 + x, 16 + y))
            .collect();
        assert_ne!(before, during, "cursor should change pixels");
        fb.set_cursor(2, 1, false);
        let after: Vec<u32> = (0..16)
            .flat_map(|y| (0..8).map(move |x| (x, y)))
            .map(|(x, y)| fb.surface().read_word(2 * 8 + x, 16 + y))
            .collect();
        assert_eq!(before, after, "erasing the cursor must restore the pixels");
    }

    #[test]
    fn console_writes_text_on_screen() {
        let (_vram, fb) = test_buffer(PixelLayout::Bgrx32);
        let mut console = Console::new(fb);
        console.write_str("Hi");
        let lit = (0..16).any(|y| (0..8).any(|x| console.sink().surface().read_word(x, y) != 0));
        assert!(lit);
        // write_str presents once at the end.
        assert_eq!(console.sink().dirty.len(), 0);
    }

    #[test]
    fn works_with_24_bit_layout() {
        let (_vram, mut fb) = test_buffer(PixelLayout::Bgr24);
        fb.fill(Color::new(0x11, 0x22, 0x33));
        assert_eq!(fb.surface().read_word(5, 5), 0x0011_2233);
    }

    #[test]
    fn rejects_small_backbuffer() {
        let mut vram = vec![0u8; W * H * 4];
        let mut back = vec![0u8; 16];
        let info = GopInfo {
            width: W as u32,
            height: H as u32,
            pitch: W as u32,
            base: vram.as_mut_ptr(),
            size: vram.len(),
            layout: PixelLayout::Bgrx32,
        };
        assert_eq!(
            FrameBuffer::new(info, &mut back).err(),
            Some(ConsoleError::BackBufferTooSmall {
                have: 16,
                need: W * H * 4
            })
        );
    }
}
