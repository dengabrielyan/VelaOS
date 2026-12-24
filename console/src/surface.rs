//! CPU-side pixel surface, rectangles and dirty-region tracking.
//!
//! Everything here works on ordinary cached RAM, never on GOP VRAM: drawing a
//! glyph or scrolling only touches the backbuffer. [`Surface::blit_to`] copies
//! the finished rectangles to the framebuffer once, which keeps slow MMIO
//! reads out of the drawing path and lets a future GUI reuse the same
//! backbuffer + dirty-rectangle presentation model.

use crate::gop::PixelLayout;
use crate::text::Color;

/// An axis-aligned rectangle in pixels.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    /// Build a rectangle.
    pub const fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }

    /// No width or no height.
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// `x + w`.
    pub const fn right(&self) -> usize {
        self.x + self.w
    }

    /// `y + h`.
    pub const fn bottom(&self) -> usize {
        self.y + self.h
    }

    /// Area in pixels.
    pub const fn area(&self) -> usize {
        self.w * self.h
    }

    /// True when the two rectangles share at least one pixel.
    pub fn intersects(&self, other: &Rect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }

    /// Overlap of the two rectangles (possibly empty).
    pub fn intersect(&self, other: &Rect) -> Rect {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            Rect::default()
        } else {
            Rect::new(x, y, right - x, bottom - y)
        }
    }
}

impl core::fmt::Debug for Rect {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}x{}+{},{}", self.w, self.h, self.x, self.y)
    }
}

/// Maximum number of separate damaged rectangles kept before they are merged
/// into one bounding box.
pub const MAX_DIRTY_RECTS: usize = 16;

/// A bounded set of damaged rectangles.
///
/// Adjacent/overlapping rectangles are merged, which is exactly what a text
/// console produces (consecutive cells in a row become one wide rectangle).
/// When the set is full the rectangles collapse into their bounding box -
/// still correct, just a larger blit. A GUI can use this unchanged.
pub struct DirtyRegion {
    rects: [Rect; MAX_DIRTY_RECTS],
    len: usize,
}

impl DirtyRegion {
    /// Empty region.
    pub const fn new() -> Self {
        Self {
            rects: [Rect::new(0, 0, 0, 0); MAX_DIRTY_RECTS],
            len: 0,
        }
    }

    /// Forget every rectangle.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// True when nothing is damaged.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of rectangles.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Current rectangles.
    pub fn rects(&self) -> &[Rect] {
        &self.rects[..self.len]
    }

    /// Remove and return the first rectangle (used while presenting).
    pub fn take(&mut self) -> Option<Rect> {
        if self.len == 0 {
            return None;
        }
        let first = self.rects[0];
        for i in 1..self.len {
            self.rects[i - 1] = self.rects[i];
        }
        self.len -= 1;
        Some(first)
    }

    /// Mark `rect` as damaged, merging it with existing entries where useful.
    pub fn add(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        // Try to merge into an existing rectangle (merging can make the union
        // touch a third one, so repeat until stable).
        let mut merged = true;
        let mut candidate = rect;
        while merged {
            merged = false;
            for i in 0..self.len {
                if should_merge(&self.rects[i], &candidate) {
                    candidate = self.rects[i].union(&candidate);
                    self.rects[i] = self.rects[self.len - 1];
                    self.len -= 1;
                    merged = true;
                    break;
                }
            }
        }
        if self.len == MAX_DIRTY_RECTS {
            // Collapse everything into one bounding box.
            let mut bounds = candidate;
            for i in 0..self.len {
                bounds = bounds.union(&self.rects[i]);
            }
            self.rects[0] = bounds;
            self.len = 1;
            return;
        }
        self.rects[self.len] = candidate;
        self.len += 1;
    }
}

impl Default for DirtyRegion {
    fn default() -> Self {
        Self::new()
    }
}

/// Merge rectangles that overlap or that are aligned and touching, so a run of
/// text cells becomes a single wide rectangle.
fn should_merge(a: &Rect, b: &Rect) -> bool {
    if a.intersects(b) {
        return true;
    }
    // Same row band, horizontally adjacent.
    let same_row = a.y == b.y && a.h == b.h;
    let horizontal_touch = a.x <= b.right() && b.x <= a.right();
    // Same column band, vertically adjacent.
    let same_col = a.x == b.x && a.w == b.w;
    let vertical_touch = a.y <= b.bottom() && b.y <= a.bottom();
    (same_row && horizontal_touch) || (same_col && vertical_touch)
}

/// A pixel buffer in ordinary RAM.
///
/// The surface borrows its memory, so the caller controls ownership (a static
/// array, a UEFI pool allocation, kernel memory, ...).
pub struct Surface<'a> {
    pixels: &'a mut [u8],
    width: usize,
    height: usize,
    stride: usize,
    layout: PixelLayout,
}

impl<'a> Surface<'a> {
    /// Wrap a byte buffer as a pixel surface.
    ///
    /// # Safety
    ///
    /// `pixels` must be at least `stride * height` bytes and `stride` must be
    /// at least `width * layout.bytes_per_pixel()`.
    pub unsafe fn new(
        pixels: &'a mut [u8],
        width: usize,
        height: usize,
        stride: usize,
        layout: PixelLayout,
    ) -> Self {
        Self {
            pixels,
            width,
            height,
            stride,
            layout,
        }
    }

    /// Width in pixels.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> usize {
        self.height
    }

    /// Bytes per scan line.
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// Pixel layout.
    pub fn layout(&self) -> PixelLayout {
        self.layout
    }

    /// Write one pixel into RAM.
    pub fn put_pixel(&mut self, x: usize, y: usize, color: Color) {
        if x >= self.width || y >= self.height {
            return;
        }
        let bpp = self.layout.bytes_per_pixel();
        let offset = y * self.stride + x * bpp;
        let bytes = self.layout.encode(color);
        self.pixels[offset..offset + bpp].copy_from_slice(&bytes[..bpp]);
    }

    /// Read the raw pixel word at `(x, y)`.
    pub fn read_word(&self, x: usize, y: usize) -> u32 {
        let bpp = self.layout.bytes_per_pixel();
        let offset = y * self.stride + x * bpp;
        let mut bytes = [0u8; 4];
        bytes[..bpp].copy_from_slice(&self.pixels[offset..offset + bpp]);
        self.layout.decode_word(bytes)
    }

    /// Read one pixel as an RGB colour, or `None` outside the surface.
    pub fn read_color(&self, x: usize, y: usize) -> Option<Color> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let word = self.read_word(x, y);
        Some(match self.layout {
            PixelLayout::Bgrx32 | PixelLayout::Bgr24 => Color::new(
                (word >> 16) as u8,
                (word >> 8) as u8,
                word as u8,
            ),
            PixelLayout::Rgbx32 | PixelLayout::Rgb24 => Color::new(
                word as u8,
                (word >> 8) as u8,
                (word >> 16) as u8,
            ),
            PixelLayout::Mask32 { red, green, blue } => {
                let extract = |mask: u32| -> u8 {
                    if mask == 0 {
                        return 0;
                    }
                    let shift = mask.trailing_zeros();
                    let bits = mask.count_ones().min(8);
                    let value = (word & mask) >> shift;
                    if bits >= 8 {
                        value as u8
                    } else {
                        ((value * 255) / ((1u32 << bits) - 1)) as u8
                    }
                };
                Color::new(extract(red), extract(green), extract(blue))
            }
        })
    }

    /// Alpha-blend `color` over the pixel at `(x, y)` (`alpha` 0..=255).
    pub fn blend_pixel(&mut self, x: usize, y: usize, color: Color, alpha: u8) {
        if alpha == 0 || x >= self.width || y >= self.height {
            return;
        }
        if alpha == 255 {
            self.put_pixel(x, y, color);
            return;
        }
        let a = alpha as u32;
        let inv = 255 - a;
        let mix = |d: u8, s: u8| -> u8 {
            ((d as u32 * inv + s as u32 * a + 127) / 255) as u8
        };
        let bpp = self.layout.bytes_per_pixel();
        let off = y * self.stride + x * bpp;
        match self.layout {
            PixelLayout::Bgrx32 => {
                let p = &mut self.pixels[off..off + 4];
                p[0] = mix(p[0], color.b);
                p[1] = mix(p[1], color.g);
                p[2] = mix(p[2], color.r);
                return;
            }
            PixelLayout::Rgbx32 => {
                let p = &mut self.pixels[off..off + 4];
                p[0] = mix(p[0], color.r);
                p[1] = mix(p[1], color.g);
                p[2] = mix(p[2], color.b);
                return;
            }
            PixelLayout::Bgr24 => {
                let p = &mut self.pixels[off..off + 3];
                p[0] = mix(p[0], color.b);
                p[1] = mix(p[1], color.g);
                p[2] = mix(p[2], color.r);
                return;
            }
            PixelLayout::Rgb24 => {
                let p = &mut self.pixels[off..off + 3];
                p[0] = mix(p[0], color.r);
                p[1] = mix(p[1], color.g);
                p[2] = mix(p[2], color.b);
                return;
            }
            PixelLayout::Mask32 { .. } => {}
        }
        let Some(dst) = self.read_color(x, y) else {
            return;
        };
        self.put_pixel(
            x,
            y,
            Color::new(mix(dst.r, color.r), mix(dst.g, color.g), mix(dst.b, color.b)),
        );
    }

    /// Blend a rectangle with uniform alpha, clipped to the surface.
    pub fn blend_rect(&mut self, rect: Rect, color: Color, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let bounds = Rect::new(0, 0, self.width, self.height);
        let rect = rect.intersect(&bounds);
        if alpha == 255 {
            self.fill_rect(rect, color);
            return;
        }
        let a = alpha as u32;
        let inv = 255 - a;
        let mix = |d: u8, s: u8| -> u8 {
            ((d as u32 * inv + s as u32 * a + 127) / 255) as u8
        };
        match self.layout {
            PixelLayout::Bgrx32 => {
                for y in rect.y..rect.bottom() {
                    let start = y * self.stride + rect.x * 4;
                    let end = start + rect.w * 4;
                    for p in self.pixels[start..end].chunks_exact_mut(4) {
                        p[0] = mix(p[0], color.b);
                        p[1] = mix(p[1], color.g);
                        p[2] = mix(p[2], color.r);
                    }
                }
            }
            PixelLayout::Rgbx32 => {
                for y in rect.y..rect.bottom() {
                    let start = y * self.stride + rect.x * 4;
                    let end = start + rect.w * 4;
                    for p in self.pixels[start..end].chunks_exact_mut(4) {
                        p[0] = mix(p[0], color.r);
                        p[1] = mix(p[1], color.g);
                        p[2] = mix(p[2], color.b);
                    }
                }
            }
            PixelLayout::Bgr24 => {
                for y in rect.y..rect.bottom() {
                    let start = y * self.stride + rect.x * 3;
                    let end = start + rect.w * 3;
                    for p in self.pixels[start..end].chunks_exact_mut(3) {
                        p[0] = mix(p[0], color.b);
                        p[1] = mix(p[1], color.g);
                        p[2] = mix(p[2], color.r);
                    }
                }
            }
            PixelLayout::Rgb24 => {
                for y in rect.y..rect.bottom() {
                    let start = y * self.stride + rect.x * 3;
                    let end = start + rect.w * 3;
                    for p in self.pixels[start..end].chunks_exact_mut(3) {
                        p[0] = mix(p[0], color.r);
                        p[1] = mix(p[1], color.g);
                        p[2] = mix(p[2], color.b);
                    }
                }
            }
            PixelLayout::Mask32 { .. } => {
                for y in rect.y..rect.bottom() {
                    for x in rect.x..rect.right() {
                        self.blend_pixel(x, y, color, alpha);
                    }
                }
            }
        }
    }

    /// Restore a raw pixel word at `(x, y)`.
    pub fn write_word(&mut self, x: usize, y: usize, word: u32) {
        let bpp = self.layout.bytes_per_pixel();
        let offset = y * self.stride + x * bpp;
        let bytes = word.to_le_bytes();
        self.pixels[offset..offset + bpp].copy_from_slice(&bytes[..bpp]);
    }

    /// Fill the whole surface.
    pub fn fill(&mut self, color: Color) {
        self.fill_rect(Rect::new(0, 0, self.width, self.height), color);
    }

    /// Fill a rectangle, clipped to the surface.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let rect = rect.intersect(&Rect::new(0, 0, self.width, self.height));
        if rect.is_empty() {
            return;
        }
        let bpp = self.layout.bytes_per_pixel();
        let bytes = self.layout.encode(color);
        let src = &bytes[..bpp];
        if bpp == 4 {
            for y in rect.y..rect.bottom() {
                let start = y * self.stride + rect.x * 4;
                let end = start + rect.w * 4;
                for p in self.pixels[start..end].chunks_exact_mut(4) {
                    p.copy_from_slice(src);
                }
            }
        } else {
            for y in rect.y..rect.bottom() {
                let start = y * self.stride + rect.x * 3;
                let end = start + rect.w * 3;
                for p in self.pixels[start..end].chunks_exact_mut(3) {
                    p.copy_from_slice(src);
                }
            }
        }
    }

    /// Draw one 8x16 glyph at pixel position `(x, y)`.
    pub fn draw_glyph(&mut self, x: usize, y: usize, ch: u8, fg: Color, bg: Color) {
        let bits = crate::font::glyph(ch);
        for (dy, &line) in bits.iter().enumerate() {
            for dx in 0..crate::font::FONT_WIDTH {
                let on = line & (0x80 >> dx) != 0;
                self.put_pixel(x + dx, y + dy, if on { fg } else { bg });
            }
        }
    }

    /// Move `lines_px` pixel rows up and blank the last `lines_px` rows.
    pub fn scroll_up(&mut self, lines_px: usize, bg: Color) {
        let lines_px = lines_px.min(self.height);
        let keep = self.height - lines_px;
        if keep > 0 {
            self.pixels.copy_within(
                lines_px * self.stride..(lines_px + keep) * self.stride,
                0,
            );
        }
        self.fill_rect(
            Rect::new(0, keep, self.width, lines_px),
            bg,
        );
    }

    /// Copy `rect` from this RAM surface into a destination buffer (typically
    /// GOP VRAM). One `memcpy` per row: reads come from cached RAM, writes go
    /// to MMIO.
    ///
    /// # Safety
    ///
    /// `dst` must be valid for `dst_stride * (rect.y + rect.h)` bytes and must
    /// not overlap this surface.
    pub unsafe fn blit_to(&self, dst: *mut u8, dst_stride: usize, rect: Rect) {
        let rect = rect.intersect(&Rect::new(0, 0, self.width, self.height));
        if rect.is_empty() || dst.is_null() {
            return;
        }
        let bpp = self.layout.bytes_per_pixel();
        let row_bytes = rect.w * bpp;
        for y in rect.y..rect.bottom() {
            let src = &self.pixels[y * self.stride + rect.x * bpp..][..row_bytes];
            // SAFETY: caller guarantees the destination covers this row.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    src.as_ptr(),
                    dst.add(y * dst_stride + rect.x * bpp),
                    row_bytes,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_basics() {
        let a = Rect::new(0, 0, 8, 16);
        let b = Rect::new(8, 0, 8, 16);
        assert!(!a.intersects(&b));
        assert_eq!(a.union(&b), Rect::new(0, 0, 16, 16));
        assert_eq!(a.intersect(&b), Rect::default());
        let c = Rect::new(4, 4, 8, 8);
        assert_eq!(a.intersect(&c), Rect::new(4, 4, 4, 8));
        assert_eq!(a.area(), 128);
    }

    #[test]
    fn dirty_merges_adjacent_cells_in_a_row() {
        let mut dirty = DirtyRegion::new();
        for col in 0..5 {
            dirty.add(Rect::new(col * 8, 32, 8, 16));
        }
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty.rects()[0], Rect::new(0, 32, 40, 16));
    }

    #[test]
    fn dirty_keeps_unrelated_rects_separate() {
        let mut dirty = DirtyRegion::new();
        dirty.add(Rect::new(0, 0, 8, 16));
        dirty.add(Rect::new(64, 16, 8, 16));
        assert_eq!(dirty.len(), 2);
    }

    #[test]
    fn dirty_merges_stacked_cells() {
        let mut dirty = DirtyRegion::new();
        dirty.add(Rect::new(0, 0, 8, 16));
        dirty.add(Rect::new(0, 16, 8, 16));
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty.rects()[0], Rect::new(0, 0, 8, 32));
    }

    #[test]
    fn dirty_merges_overlap() {
        let mut dirty = DirtyRegion::new();
        dirty.add(Rect::new(0, 0, 10, 10));
        dirty.add(Rect::new(5, 5, 10, 10));
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty.rects()[0], Rect::new(0, 0, 15, 15));
    }

    #[test]
    fn dirty_collapses_on_overflow() {
        let mut dirty = DirtyRegion::new();
        for row in 0..MAX_DIRTY_RECTS + 4 {
            dirty.add(Rect::new(0, row * 16, 8, 16));
        }
        assert_eq!(dirty.len(), 1);
        let bounds = dirty.rects()[0];
        assert_eq!(bounds.y, 0);
        assert_eq!(bounds.bottom(), (MAX_DIRTY_RECTS + 4) * 16);
    }

    #[test]
    fn dirty_take_drains() {
        let mut dirty = DirtyRegion::new();
        dirty.add(Rect::new(0, 0, 8, 16));
        dirty.add(Rect::new(0, 32, 8, 16));
        assert_eq!(dirty.take(), Some(Rect::new(0, 0, 8, 16)));
        assert_eq!(dirty.take(), Some(Rect::new(0, 32, 8, 16)));
        assert_eq!(dirty.take(), None);
        assert!(dirty.is_empty());
    }

    fn surface(memory: &mut [u8]) -> Surface<'_> {
        // SAFETY: 8 bytes per row covers 2 BGRX pixels.
        unsafe { Surface::new(memory, 2, 2, 8, PixelLayout::Bgrx32) }
    }

    #[test]
    fn surface_fill_and_read() {
        let mut memory = [0u8; 16];
        let mut s = surface(&mut memory);
        s.fill(Color::new(0x11, 0x22, 0x33));
        assert_eq!(s.read_word(0, 0), 0x0011_2233);
        assert_eq!(s.read_word(1, 1), 0x0011_2233);
    }

    #[test]
    fn surface_ignores_out_of_bounds() {
        let mut memory = [0u8; 16];
        let mut s = surface(&mut memory);
        s.put_pixel(2, 0, Color::new(255, 0, 0));
        s.put_pixel(0, 2, Color::new(255, 0, 0));
        assert_eq!(s.read_word(0, 0), 0);
    }

    #[test]
    fn surface_scroll_moves_rows() {
        let mut memory = [0u8; 16];
        let mut s = surface(&mut memory);
        s.put_pixel(0, 0, Color::new(0x11, 0x22, 0x33));
        s.put_pixel(0, 1, Color::new(0x44, 0x55, 0x66));
        s.scroll_up(1, Color::new(0, 0, 0));
        assert_eq!(s.read_word(0, 0), 0x0044_5566);
        assert_eq!(s.read_word(0, 1), 0);
    }

    #[test]
    fn blit_copies_only_the_rect() {
        let mut memory = [0u8; 16];
        let mut s = surface(&mut memory);
        s.fill(Color::new(0x11, 0x22, 0x33));
        let mut dst = [0u8; 16];
        // SAFETY: dst is 16 bytes with the same 8-byte stride.
        unsafe { s.blit_to(dst.as_mut_ptr(), 8, Rect::new(1, 1, 1, 1)) };
        assert_eq!(&dst[12..16], &[0x33, 0x22, 0x11, 0x00]);
        assert_eq!(&dst[0..12], &[0u8; 12]);
    }

    #[test]
    fn gui_style_dirty_rect_present() {
        // A GUI shape: draw two separated boxes into RAM, then present only
        // the damaged rectangles. This is the same path the text console uses.
        const W: usize = 16;
        const H: usize = 8;
        let mut memory = [0u8; W * H * 4];
        // SAFETY: stride is W * 4 bytes for W BGRX pixels.
        let mut surface = unsafe { Surface::new(&mut memory, W, H, W * 4, PixelLayout::Bgrx32) };
        let mut dirty = DirtyRegion::new();

        let box_a = Rect::new(1, 1, 4, 4);
        let box_b = Rect::new(10, 2, 4, 3);
        surface.fill_rect(box_a, Color::new(0xff, 0, 0));
        dirty.add(box_a);
        surface.fill_rect(box_b, Color::new(0, 0xff, 0));
        dirty.add(box_b);
        assert_eq!(dirty.len(), 2);

        let mut vram = [0u8; W * H * 4];
        while let Some(rect) = dirty.take() {
            // SAFETY: vram is the same size and stride as the surface.
            unsafe { surface.blit_to(vram.as_mut_ptr(), W * 4, rect) };
        }

        for y in 0..H {
            for x in 0..W {
                let off = (y * W + x) * 4;
                let inside_a = (1..5).contains(&x) && (1..5).contains(&y);
                let inside_b = (10..14).contains(&x) && (2..5).contains(&y);
                if inside_a {
                    assert_eq!(&vram[off..off + 4], &[0, 0, 0xff, 0], "box A at {},{}", x, y);
                } else if inside_b {
                    assert_eq!(&vram[off..off + 4], &[0, 0xff, 0, 0], "box B at {},{}", x, y);
                } else {
                    assert_eq!(&vram[off..off + 4], &[0, 0, 0, 0], "outside at {},{}", x, y);
                }
            }
        }
    }
}
