#![no_std]
//! `rustos-type`: compact IBM Plex bitmap typography and an integer-only
//! alpha blitter for RustOS.
//!
//! The crate embeds pre-baked, anti-aliased glyph masks for IBM Plex Sans
//! (12, 14, 16, 20 px Regular and SemiBold) and IBM Plex Mono (12, 13 px
//! Regular and SemiBold). Each face covers printable ASCII, Russian Cyrillic
//! (`А-Я`, `а-я`, `Ё`, `ё`), Russian punctuation (`№`, `«`, `»`, `₽`) and the
//! original UI symbol set; the Mono faces add pixel-exact box-drawing glyphs.
//!
//! * No external crates, no allocator, no operating-system services.
//! * All colours, coverage and blending are integer arithmetic.
//! * Glyph bitmaps are cropped to their ink boxes and packed as 4-bit alpha
//!   (expanded as `n * 17`), with 8-bit source masks in
//!   `artifacts/atlases/*.png`.
//! * Unsupported printable characters render as `?`; control characters are
//!   skipped and advance the pen by zero.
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
/// Russian Cyrillic letters covered by every baked face: `А-Я`, `а-я`, `Ё`, `ё`.
///
/// The string is ordered as 33 uppercase letters followed by 33 lowercase
/// letters, 66 characters in total.
pub const CYRILLIC_LETTERS: &str =
    "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдеёжзийклмнопрстуфхцчшщъыьэюя";
/// Russian UI/FAT32 punctuation baked alongside Cyrillic in every face.
pub const CYRILLIC_PUNCTUATION: &str = "№«»₽";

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
        (self.width as usize).div_ceil(2)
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
    #[inline]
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
    #[inline]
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
#[inline]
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
    if ch.is_control() {
        return None;
    }
    let index = match face.glyph_index(ch) {
        Some(i) if i < face.glyphs.len() => i,
        _ => FALLBACK_GLYPH,
    };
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
    let canvas_w = canvas.width();
    let canvas_h = canvas.height();
    if canvas_w <= 0 || canvas_h <= 0 {
        return;
    }
    let gx = pen_x.saturating_add(glyph.x_off as i32);
    let gy = line_top.saturating_add(glyph.y_off as i32);
    let width = glyph.width as i32;
    let height = glyph.height as i32;
    let gx_end = gx.saturating_add(width);
    let gy_end = gy.saturating_add(height);
    if gx >= canvas_w || gy >= canvas_h || gx_end <= 0 || gy_end <= 0 {
        return;
    }
    // Clip once to the canvas instead of branching for every glyph pixel.
    // Relative offsets use i64 so extreme off-canvas pens cannot overflow.
    let x_start = gx.max(0);
    let x_end = gx_end.min(canvas_w);
    let y_start = gy.max(0);
    let y_end = gy_end.min(canvas_h);
    if x_start >= x_end || y_start >= y_end {
        return;
    }
    let row_bytes = glyph.row_bytes();
    let base = glyph.offset as usize;
    let dx_first = (x_start as i64 - gx as i64) as usize;
    let dx_end = (x_end as i64 - gx as i64) as usize;
    let mut dy = (y_start as i64 - gy as i64) as usize;
    for y in y_start..y_end {
        let row_start = base + dy * row_bytes;
        for dx in dx_first..dx_end {
            let byte = match face.data.get(row_start + (dx >> 1)) {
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
                let x = (gx as i64 + dx as i64) as i32;
                canvas.blend_pixel(x, y, color, effective);
            }
        }
        dy += 1;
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
            width = width.saturating_add(glyph.advance as i32);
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
        return x.saturating_add(measure_text(face, text));
    }
    let mut pen = x;
    for ch in text.chars() {
        if let Some(glyph) = resolve_glyph(face, ch) {
            blit_glyph(canvas, face, glyph, pen, y, color, alpha);
            pen = pen.saturating_add(glyph.advance as i32);
        }
    }
    pen
}

/// Effective canvas intersection of a `(x, y, width, height)` clip rectangle.
#[derive(Clone, Copy)]
struct ClipRect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl ClipRect {
    #[inline]
    fn from_canvas_clip(
        canvas_w: i32,
        canvas_h: i32,
        clip: (i32, i32, i32, i32),
    ) -> Option<Self> {
        if canvas_w <= 0 || canvas_h <= 0 || clip.2 <= 0 || clip.3 <= 0 {
            return None;
        }
        let x0 = clip.0.max(0);
        let y0 = clip.1.max(0);
        let x1 = clip.0.saturating_add(clip.2).min(canvas_w);
        let y1 = clip.1.saturating_add(clip.3).min(canvas_h);
        (x0 < x1 && y0 < y1).then_some(Self { x0, y0, x1, y1 })
    }
}

/// Draw one line of `text` clipped to `clip = (x, y, width, height)`.
///
/// The contract matches [`draw_text`]: `y` is the top of the line box, the
/// returned coordinate is the pen after the whole string (even when glyphs are
/// clipped), `alpha` scales coverage, and `alpha == 0` performs no pixel work.
/// Only pixels inside both `clip` and the canvas are touched. A clip with
/// non-positive width/height, or entirely off-canvas, draws nothing but still
/// returns the full pen position. Control characters and unsupported-character
/// fallback behave exactly as in [`draw_text`].
///
/// Work is culled before glyph-mask decoding: a line whose line box does not
/// meet the clip is skipped, and each glyph's ink box is tested against the
/// clip before reading `face.data`. Glyphs that only affect the pen advance
/// (left/right of a narrow dirty rectangle) never decode their 4-bit mask.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_clipped<C: Canvas + ?Sized>(
    canvas: &mut C,
    face: &Face,
    x: i32,
    y: i32,
    text: &str,
    color: Rgb,
    alpha: u8,
    clip: (i32, i32, i32, i32),
) -> i32 {
    if alpha == 0 {
        return x.saturating_add(measure_text(face, text));
    }
    let canvas_w = canvas.width();
    let canvas_h = canvas.height();
    let rect = match ClipRect::from_canvas_clip(canvas_w, canvas_h, clip) {
        Some(rect) => rect,
        None => return x.saturating_add(measure_text(face, text)),
    };
    if rect.x0 == 0 && rect.y0 == 0 && rect.x1 == canvas_w && rect.y1 == canvas_h {
        return draw_text(canvas, face, x, y, text, color, alpha);
    }

    // Whole-line cull before touching glyph data. Baked faces keep every ink
    // box inside the line box [y, y + line_height).
    if y >= rect.y1 || y.saturating_add(face.line_height as i32) <= rect.y0 {
        return x.saturating_add(measure_text(face, text));
    }

    let mut pen = x;
    for ch in text.chars() {
        let glyph = match resolve_glyph(face, ch) {
            Some(glyph) => glyph,
            None => continue,
        };
        let advance = glyph.advance as i32;
        if glyph.width != 0 && glyph.height != 0 {
            let gx = pen.saturating_add(glyph.x_off as i32);
            let gy = y.saturating_add(glyph.y_off as i32);
            let gx_end = gx.saturating_add(glyph.width as i32);
            let gy_end = gy.saturating_add(glyph.height as i32);
            // Glyph-level cull: off-clip glyphs advance the pen only and never
            // read face.data or unpack a 4-bit nibble.
            if gx < rect.x1 && gx_end > rect.x0 && gy < rect.y1 && gy_end > rect.y0 {
                let x_start = gx.max(rect.x0);
                let x_end = gx_end.min(rect.x1);
                let y_start = gy.max(rect.y0);
                let y_end = gy_end.min(rect.y1);
                if x_start < x_end && y_start < y_end {
                    let row_bytes = glyph.row_bytes();
                    let base = glyph.offset as usize;
                    let dx_first = (x_start as i64 - gx as i64) as usize;
                    let dx_end = (x_end as i64 - gx as i64) as usize;
                    let mut dy = (y_start as i64 - gy as i64) as usize;
                    for py in y_start..y_end {
                        let row_start = base + dy * row_bytes;
                        for dx in dx_first..dx_end {
                            let byte = match face.data.get(row_start + (dx >> 1)) {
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
                                let px = (gx as i64 + dx as i64) as i32;
                                canvas.blend_pixel(px, py, color, effective);
                            }
                        }
                        dy += 1;
                    }
                }
            }
        }
        pen = pen.saturating_add(advance);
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
