#![no_std]
//! `rustos-type`: compact IBM Plex bitmap typography and an integer-only
//! alpha blitter for RustOS.
//!
//! The crate embeds pre-baked, anti-aliased glyph masks for IBM Plex Sans
//! (12, 14, 16, 20 px Regular and SemiBold) and IBM Plex Mono (12, 13 px
//! Regular and SemiBold). Each face covers printable ASCII plus a set of UI
//! symbols; the Mono faces add pixel-exact box-drawing glyphs.
//!
//! * No external crates, no allocator, no operating-system services.
//! * All colours, coverage and blending are integer arithmetic.
//! * Glyph bitmaps are cropped to their ink boxes and packed as 4-bit alpha
//!   (expanded as `n * 17`), with 8-bit source masks in `atlases/*.png`.
//!
//! Typical use:
//!
//! ```ignore
//! use rustos_type::{draw_text, measure_text, RgbaCanvas, Rgb, SANS_14};
//!
//! let width = measure_text(&SANS_14, "RustOS");
//! draw_text(&mut canvas, &SANS_14, 8, 8, "RustOS", Rgb::WHITE, 255);
//! ```

mod font_data;

pub use font_data::*;

/// First printable ASCII code point covered by every face.
pub const ASCII_FIRST: u8 = 0x20;
/// Last printable ASCII code point covered by every face.
pub const ASCII_LAST: u8 = 0x7E;
/// Number of glyphs at the head of every face table (ASCII 0x20..=0x7E).
pub const ASCII_COUNT: usize = 95;
/// Glyph index of `?`, used as the fallback for unsupported characters.
pub const FALLBACK_GLYPH: usize = (b'?' - ASCII_FIRST) as usize;

/// A 24-bit RGB colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self::new(0, 0, 0);
    pub const WHITE: Self = Self::new(0xFF, 0xFF, 0xFF);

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

/// One glyph: a cropped 4-bit alpha mask plus layout metrics.
///
/// `x_off`/`y_off` place the mask relative to the pen position and the top
/// of the line box. `offset` indexes the owning [`Face::data`] byte array.
/// Rows are padded to whole bytes, high nibble first.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Glyph {
    pub x_off: i8,
    pub y_off: i8,
    pub width: u8,
    pub height: u8,
    pub advance: u8,
    pub offset: u16,
}

impl Glyph {
    pub const fn new(
        x_off: i8,
        y_off: i8,
        width: u8,
        height: u8,
        advance: u8,
        offset: u16,
    ) -> Self {
        Self {
            x_off,
            y_off,
            width,
            height,
            advance,
            offset,
        }
    }

    /// Bytes occupied by one packed 4-bit row of this glyph.
    pub const fn row_bytes(&self) -> usize {
        (self.width as usize + 1) / 2
    }
}

/// A baked font face: line metrics, lookup tables and packed glyph masks.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Face {
    /// Human-readable face name, e.g. `"IBM Plex Sans Regular 14"`.
    pub name: &'static str,
    /// Em size in pixels.
    pub px: u8,
    /// Distance from the line-box top to the baseline, in pixels.
    pub ascent: u8,
    /// Distance from the baseline to the bottom of the line box.
    pub descent: u8,
    /// Recommended line advance: `ascent + descent`.
    pub line_height: u8,
    /// ASCII 0x20..=0x7E first, then one glyph for each entry in `extras`.
    pub glyphs: &'static [Glyph],
    /// Sorted non-ASCII code points matching `glyphs[ASCII_COUNT..]`.
    pub extras: &'static [u32],
    /// Face-local packed 4-bit glyph masks referenced by [`Glyph::offset`].
    pub data: &'static [u8],
}

impl Face {
    /// Glyph index for `ch`, or `None` when the face has no such glyph.
    pub fn glyph_index(&self, ch: char) -> Option<usize> {
        let cp = ch as u32;
        let first = ASCII_FIRST as u32;
        let last = ASCII_LAST as u32;
        if cp >= first && cp <= last {
            return Some((cp - first) as usize);
        }
        self.extras
            .binary_search(&cp)
            .ok()
            .map(|i| ASCII_COUNT + i)
    }

    /// Glyph descriptor for `ch`, if supported (control characters never are).
    pub fn glyph(&self, ch: char) -> Option<&Glyph> {
        self.glyph_index(ch).and_then(|i| self.glyphs.get(i))
    }
}

/// Integer alpha blend of `src` over `dst` (`alpha` 0..=255).
///
/// Each channel is `(dst * (255 - a) + src * a + 127) / 255`, which is exact
/// for `a = 0` and `a = 255` and rounded to nearest otherwise.
pub const fn blend_over(dst: Rgb, src: Rgb, alpha: u8) -> Rgb {
    if alpha == 0 {
        return dst;
    }
    if alpha == 255 {
        return src;
    }
    let a = alpha as u32;
    let inv = 255 - a;
    Rgb {
        r: ((dst.r as u32 * inv + src.r as u32 * a + 127) / 255) as u8,
        g: ((dst.g as u32 * inv + src.g as u32 * a + 127) / 255) as u8,
        b: ((dst.b as u32 * inv + src.b as u32 * a + 127) / 255) as u8,
    }
}

/// Multiply two 0..=255 alpha/coverage values with integer rounding.
pub const fn scale_alpha(coverage: u8, alpha: u8) -> u8 {
    ((coverage as u16 * alpha as u16 + 127) / 255) as u8
}

/// Destination for rasterised glyphs.
///
/// Implementations clip to their own bounds (and any widget clip rectangle)
/// and alpha-blend `color` over the existing pixel with `alpha`, using
/// [`blend_over`] or equivalent integer math.
pub trait Canvas {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8);
}

/// Expand the 4-bit coverage of one glyph pixel to 0..=255 (`nibble * 17`).
///
/// Returns 0 for coordinates outside the glyph box or truncated data.
pub fn glyph_coverage(face: &Face, glyph: &Glyph, dx: u8, dy: u8) -> u8 {
    if dx >= glyph.width || dy >= glyph.height {
        return 0;
    }
    let row_bytes = glyph.row_bytes();
    let index = glyph.offset as usize + dy as usize * row_bytes + (dx as usize >> 1);
    let byte = match face.data.get(index) {
        Some(b) => *b,
        None => return 0,
    };
    let nibble = if dx & 1 == 0 { byte >> 4 } else { byte & 0x0F };
    nibble * 17
}

/// Resolve a character to a drawable glyph: control characters are skipped
/// (`None`); unsupported printable characters fall back to `?`.
#[inline]
fn resolve_glyph(face: &Face, ch: char) -> Option<&Glyph> {
    let cp = ch as u32;
    if cp < 0x20 || cp == 0x7F {
        return None;
    }
    let index = face.glyph_index(ch).unwrap_or(FALLBACK_GLYPH);
    face.glyphs
        .get(index)
        .or_else(|| face.glyphs.get(FALLBACK_GLYPH))
}

/// Blit one glyph with its mask placed at `(pen_x, line_top)`.
///
/// `alpha` scales the text coverage (`255` = opaque). Pixels outside the
/// canvas bounds are skipped; the canvas handles any additional clipping.
pub fn blit_glyph<C: Canvas + ?Sized>(
    canvas: &mut C,
    face: &Face,
    glyph: &Glyph,
    pen_x: i32,
    line_top: i32,
    color: Rgb,
    alpha: u8,
) {
    if glyph.width == 0 || glyph.height == 0 || alpha == 0 {
        return;
    }
    let gx = pen_x + glyph.x_off as i32;
    let gy = line_top + glyph.y_off as i32;
    let width = glyph.width as i32;
    let height = glyph.height as i32;
    let canvas_w = canvas.width();
    let canvas_h = canvas.height();
    if gx >= canvas_w
        || gy >= canvas_h
        || gx.saturating_add(width) <= 0
        || gy.saturating_add(height) <= 0
    {
        return;
    }
    let row_bytes = glyph.row_bytes();
    let base = glyph.offset as usize;
    for dy in 0..glyph.height {
        let y = gy + dy as i32;
        if y < 0 || y >= canvas_h {
            continue;
        }
        let row_start = base + dy as usize * row_bytes;
        for dx in 0..glyph.width {
            let x = gx + dx as i32;
            if x < 0 || x >= canvas_w {
                continue;
            }
            let byte = match face.data.get(row_start + (dx as usize >> 1)) {
                Some(b) => *b,
                None => continue,
            };
            let nibble = if dx & 1 == 0 { byte >> 4 } else { byte & 0x0F };
            if nibble == 0 {
                continue;
            }
            let coverage = nibble * 17;
            let effective = scale_alpha(coverage, alpha);
            if effective != 0 {
                canvas.blend_pixel(x, y, color, effective);
            }
        }
    }
}

/// Width in pixels of one line of `text` in `face`.
///
/// Sums integer glyph advances (no kerning). Control characters contribute
/// nothing; unsupported characters use the `?` fallback advance.
pub fn measure_text(face: &Face, text: &str) -> i32 {
    let mut width = 0i32;
    for ch in text.chars() {
        if let Some(glyph) = resolve_glyph(face, ch) {
            width += glyph.advance as i32;
        }
    }
    width
}

/// Draw one line of `text` starting at `(x, y)` where `y` is the top of the
/// line box. Returns the x coordinate just past the last glyph.
///
/// `alpha` scales the text coverage (0 skips all pixel work, 255 is opaque).
pub fn draw_text<C: Canvas + ?Sized>(
    canvas: &mut C,
    face: &Face,
    x: i32,
    y: i32,
    text: &str,
    color: Rgb,
    alpha: u8,
) -> i32 {
    if alpha == 0 {
        return x + measure_text(face, text);
    }
    let mut pen = x;
    for ch in text.chars() {
        if let Some(glyph) = resolve_glyph(face, ch) {
            blit_glyph(canvas, face, glyph, pen, y, color, alpha);
            pen += glyph.advance as i32;
        }
    }
    pen
}

/// Draw one character at the pen position. Returns its advance (0 for
/// control characters).
pub fn draw_char<C: Canvas + ?Sized>(
    canvas: &mut C,
    face: &Face,
    ch: char,
    x: i32,
    y: i32,
    color: Rgb,
    alpha: u8,
) -> i32 {
    match resolve_glyph(face, ch) {
        Some(glyph) => {
            if alpha != 0 {
                blit_glyph(canvas, face, glyph, x, y, color, alpha);
            }
            glyph.advance as i32
        }
        None => 0,
    }
}

/// A simple RGBA8888 (`[r, g, b, 255]` bytes, row-major) canvas for host
/// tests, previews and as a reference implementation of [`Canvas`].
pub struct RgbaCanvas<'a> {
    pixels: &'a mut [u8],
    width: i32,
    height: i32,
    stride: usize,
}

impl<'a> RgbaCanvas<'a> {
    /// Wrap a byte buffer. `stride` is the byte distance between rows and
    /// must be at least `width * 4`.
    pub fn new(pixels: &'a mut [u8], width: i32, height: i32, stride: usize) -> Self {
        assert!(width >= 0 && height >= 0, "negative canvas size");
        assert!(stride >= width as usize * 4, "stride smaller than a row");
        assert!(
            pixels.len() >= stride * height as usize,
            "pixel buffer too small for stride * height"
        );
        Self {
            pixels,
            width,
            height,
            stride,
        }
    }

    /// Wrap a tightly packed RGBA8888 buffer (`stride == width * 4`).
    pub fn from_packed(pixels: &'a mut [u8], width: i32, height: i32) -> Self {
        let stride = width.max(0) as usize * 4;
        Self::new(pixels, width, height, stride)
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    #[inline]
    fn offset(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        Some(y as usize * self.stride + x as usize * 4)
    }

    /// Write an opaque pixel, ignoring out-of-bounds coordinates.
    pub fn put_pixel(&mut self, x: i32, y: i32, color: Rgb) {
        if let Some(i) = self.offset(x, y) {
            self.pixels[i] = color.r;
            self.pixels[i + 1] = color.g;
            self.pixels[i + 2] = color.b;
            self.pixels[i + 3] = 0xFF;
        }
    }

    /// Read a pixel, or `None` when out of bounds.
    pub fn get_pixel(&self, x: i32, y: i32) -> Option<Rgb> {
        let i = self.offset(x, y)?;
        Some(Rgb::new(self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]))
    }

    /// Alpha-blend `color` over a pixel, ignoring out-of-bounds coordinates.
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8) {
        if let Some(i) = self.offset(x, y) {
            let dst = Rgb::new(self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]);
            let out = blend_over(dst, color, alpha);
            self.pixels[i] = out.r;
            self.pixels[i + 1] = out.g;
            self.pixels[i + 2] = out.b;
            self.pixels[i + 3] = 0xFF;
        }
    }

    /// Fill the whole canvas with an opaque colour.
    pub fn fill(&mut self, color: Rgb) {
        let (w, h) = (self.width, self.height);
        self.fill_rect(0, 0, w, h, color);
    }

    /// Fill an opaque rectangle, clipped to the canvas.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.put_pixel(xx, yy, color);
            }
        }
    }

    /// Blend a rectangle with uniform alpha, clipped to the canvas.
    pub fn blend_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb, alpha: u8) {
        if w <= 0 || h <= 0 || alpha == 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.blend_pixel(xx, yy, color, alpha);
            }
        }
    }
}

impl Canvas for RgbaCanvas<'_> {
    fn width(&self) -> i32 {
        self.width
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8) {
        RgbaCanvas::blend_pixel(self, x, y, color, alpha);
    }
}
