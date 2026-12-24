//! A clipped, bounds-safe BGRX pixel surface and drawing primitives.

use crate::color::{Rgb, Rgba, lerp_rgba_q16, mul_u8_round};
use crate::geom::{CornerRadii, Rect};
use crate::mask::AlphaMask;
use crate::shape::{
    ShapeQ8, coverage_256, coverage_to_u8, isqrt_u64, shadow_coverage_256, usize_to_i64_sat,
};

/// A soft drop shadow description.
///
/// The shadow is the rounded rectangle translated by `(offset_x, offset_y)`
/// and faded with an analytic smoothstep distance approximation. With a
/// non-zero `blur_radius` the shadow has half strength on the translated
/// outline, full strength half a blur inside it and zero strength half a
/// blur outside it. A zero blur gives a crisp, anti-aliased edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shadow {
    /// Horizontal translation in pixels; negative moves left.
    pub offset_x: i32,
    /// Vertical translation in pixels; negative moves up.
    pub offset_y: i32,
    /// Width of the soft transition in pixels.
    pub blur_radius: u16,
    /// Shadow colour; its alpha scales the whole effect.
    pub color: Rgba,
}

impl Shadow {
    /// Build a shadow description.
    pub const fn new(offset_x: i32, offset_y: i32, blur_radius: u16, color: Rgba) -> Self {
        Self {
            offset_x,
            offset_y,
            blur_radius,
            color,
        }
    }

    /// Conservative pixel margin around the translated rectangle needed to
    /// cover the penumbra and anti-aliasing.
    pub const fn pad_px(&self) -> usize {
        let blur = self.blur_radius as usize;
        blur.div_ceil(2) + 1
    }

    /// Conservative damaged/drawing bounds for a shape at `rect`.
    ///
    /// The result is clamped to non-negative pixel coordinates, so parts of
    /// a shadow shifted off the top or left are clipped. This is suitable
    /// for coalescing dirty rectangles before calling
    /// [`Surface::fill_drop_shadow`].
    pub fn bounds(&self, rect: Rect) -> Rect {
        if rect.is_empty() {
            return Rect::new(0, 0, 0, 0);
        }
        let pad = self.pad_px() as i64;
        let ox = self.offset_x as i64;
        let oy = self.offset_y as i64;

        let left = usize_to_i64_sat(rect.x)
            .saturating_add(ox)
            .saturating_sub(pad);
        let right = usize_to_i64_sat(rect.x.saturating_add(rect.w))
            .saturating_add(ox)
            .saturating_add(pad);
        let top = usize_to_i64_sat(rect.y)
            .saturating_add(oy)
            .saturating_sub(pad);
        let bottom = usize_to_i64_sat(rect.y.saturating_add(rect.h))
            .saturating_add(oy)
            .saturating_add(pad);

        let left = left.clamp(0, i64::MAX) as usize;
        let right = right.clamp(0, i64::MAX) as usize;
        let top = top.clamp(0, i64::MAX) as usize;
        let bottom = bottom.clamp(0, i64::MAX) as usize;
        Rect::new(
            left,
            top,
            right.saturating_sub(left),
            bottom.saturating_sub(top),
        )
    }
}

/// A clipped BGRX drawing surface over caller-owned RAM.
///
/// Each `u32` word represents one pixel. On the little-endian RustOS target
/// its memory bytes are `[B, G, R, 0]`, i.e. numeric value `0x00RRGGBB`.
/// The top byte is always ignored on read and written as zero whenever a
/// pixel is replaced or blended.
pub struct Surface<'a> {
    pixels: &'a mut [u32],
    width: usize,
    height: usize,
    stride: usize,
    clip: Rect,
}

impl<'a> Surface<'a> {
    /// Wrap a word buffer with an explicit row stride in pixels.
    ///
    /// Returns `None` if `stride < width` or if `stride * height` pixels do
    /// not fit in `pixels`. A zero-width or zero-height surface is accepted
    /// and has an empty clip.
    pub fn new(pixels: &'a mut [u32], width: usize, height: usize, stride: usize) -> Option<Self> {
        if stride < width {
            return None;
        }
        let needed = stride.checked_mul(height)?;
        if needed > pixels.len() {
            return None;
        }
        let bounds = Rect::new(0, 0, width, height);
        Some(Self {
            pixels,
            width,
            height,
            stride,
            clip: bounds,
        })
    }

    /// Wrap a tightly packed word buffer (`stride == width`).
    pub fn from_buffer(pixels: &'a mut [u32], width: usize, height: usize) -> Option<Self> {
        let needed = width.checked_mul(height)?;
        if needed > pixels.len() {
            return None;
        }
        Self::new(pixels, width, height, width)
    }

    /// Surface width in pixels.
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Surface height in pixels.
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Row stride in pixels.
    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// Full surface bounds starting at `(0, 0)`.
    pub const fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    /// Active clip rectangle, already intersected with the surface bounds.
    pub const fn clip(&self) -> Rect {
        self.clip
    }

    /// Intersect the clip with `clip` (and the surface bounds).
    pub fn set_clip(&mut self, clip: Rect) {
        self.clip = clip.intersect(&self.bounds());
    }

    /// Restore the clip to the full surface.
    pub fn reset_clip(&mut self) {
        self.clip = self.bounds();
    }

    /// Read a pixel, ignoring the active clip. Returns `None` out of bounds.
    pub fn get_pixel(&self, x: usize, y: usize) -> Option<Rgba> {
        self.raw_word(x, y)
            .map(|word| Rgba::opaque(Rgb::from_bgrx_word(word)))
    }

    /// Read the underlying BGRX word, ignoring the active clip.
    pub fn raw_word(&self, x: usize, y: usize) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(self.pixels[y * self.stride + x])
    }

    /// Composite one pixel, respecting the active clip.
    ///
    /// Coordinates outside the surface or clip are ignored.
    pub fn put_pixel(&mut self, x: usize, y: usize, color: Rgba) {
        if !self.clip.contains(x, y) {
            return;
        }
        let index = y * self.stride + x;
        self.pixels[index] = blend_word(self.pixels[index], color, 255);
    }

    /// Composite `color` over every pixel in the surface, ignoring the clip.
    ///
    /// The active clip is preserved. Stride padding is untouched.
    pub fn clear(&mut self, color: Rgba) {
        if color.a == 0 {
            return;
        }
        let word = color.rgb().to_bgrx_word();
        for y in 0..self.height {
            let base = y * self.stride;
            let row = &mut self.pixels[base..base + self.width];
            if color.a == 255 {
                row.fill(word);
            } else {
                for pixel in row {
                    *pixel = blend_word(*pixel, color, 255);
                }
            }
        }
    }

    /// Fill a rectangle with alpha blending, clipped to the active clip.
    pub fn fill_rect(&mut self, rect: Rect, color: Rgba) {
        if color.a == 0 {
            return;
        }
        let area = rect.intersect(&self.clip);
        if area.is_empty() {
            return;
        }
        for y in area.y..area.bottom() {
            self.fill_span(y, area.x, area.right(), color);
        }
    }

    /// Vertical two-stop gradient: `top` on the first row, `bottom` on the
    /// last row, linearly interpolated in Q16 fixed point between them.
    ///
    /// The gradient is evaluated in the rectangle's coordinate system, so
    /// clipping does not change colours at the visible rows.
    pub fn fill_vertical_gradient(&mut self, rect: Rect, top: Rgba, bottom: Rgba) {
        let visible = rect.intersect(&self.clip);
        if visible.is_empty() {
            return;
        }
        let span = rect.h.saturating_sub(1) as u64;
        for y in visible.y..visible.bottom() {
            let dy = (y - rect.y) as u64;
            let t = dy
                .saturating_mul(65536)
                .saturating_add(span / 2)
                .checked_div(span)
                .unwrap_or(0)
                .min(65536);
            let color = lerp_rgba_q16(top, bottom, t);
            self.fill_span(y, visible.x, visible.right(), color);
        }
    }

    /// Horizontal two-stop gradient: `left` on the first column, `right` on
    /// the last column, linearly interpolated in Q16 fixed point.
    pub fn fill_horizontal_gradient(&mut self, rect: Rect, left: Rgba, right: Rgba) {
        let visible = rect.intersect(&self.clip);
        if visible.is_empty() {
            return;
        }
        let span = rect.w.saturating_sub(1) as u64;
        for y in visible.y..visible.bottom() {
            let base = y * self.stride;
            for x in visible.x..visible.right() {
                let dx = (x - rect.x) as u64;
                let t = dx
                    .saturating_mul(65536)
                    .saturating_add(span / 2)
                    .checked_div(span)
                    .unwrap_or(0)
                    .min(65536);
                let color = lerp_rgba_q16(left, right, t);
                self.pixels[base + x] = blend_word(self.pixels[base + x], color, 255);
            }
        }
    }

    /// Arbitrary two-stop linear gradient inside `rect`.
    ///
    /// `start` and `end` are signed gradient endpoints in pixel coordinates;
    /// pixel centres are projected onto the segment. Projections at or before
    /// `start` take `from`, and projections at or after `end` take `to`.
    /// The direction is quantised to Q16 and blended with Q16 colour
    /// interpolation, using integer arithmetic throughout.
    pub fn fill_linear_gradient(
        &mut self,
        rect: Rect,
        start: (i32, i32),
        end: (i32, i32),
        from: Rgba,
        to: Rgba,
    ) {
        let visible = rect.intersect(&self.clip);
        if visible.is_empty() {
            return;
        }
        let x0 = start.0 as i64;
        let y0 = start.1 as i64;
        let dx = end.0 as i64 - x0;
        let dy = end.1 as i64 - y0;
        if dx == 0 && dy == 0 {
            self.fill_rect(rect, from);
            return;
        }

        // Scale the direction by max(|dx|, |dy|) before converting to Q16.
        // This supports the full i32 coordinate range without overflow and
        // keeps per-pixel work in 64-bit integers.
        let dmax = dx.abs().max(dy.abs());
        let ux = (dx * 65536) / dmax;
        let uy = (dy * 65536) / dmax;
        let norm = isqrt_u64((ux * ux + uy * uy) as u64) as i64;
        let line_len_q8 = (dmax * norm + 128) >> 8;
        if norm <= 0 || line_len_q8 <= 0 {
            self.fill_rect(rect, from);
            return;
        }

        for y in visible.y..visible.bottom() {
            let py_q8 = (y as i64) * 256 + 128 - y0 * 256;
            let row_dot = py_q8 * uy;
            let base = y * self.stride;
            for x in visible.x..visible.right() {
                let px_q8 = (x as i64) * 256 + 128 - x0 * 256;
                let projection_q8 = (px_q8 * ux + row_dot) / norm;
                let t_q16 = if projection_q8 <= 0 {
                    0
                } else if projection_q8 >= line_len_q8 {
                    65536
                } else {
                    ((projection_q8 * 65536 + line_len_q8 / 2) / line_len_q8).min(65536)
                };
                let color = lerp_rgba_q16(from, to, t_q16 as u64);
                self.pixels[base + x] = blend_word(self.pixels[base + x], color, 255);
            }
        }
    }

    /// Fill an anti-aliased rounded rectangle with optional per-corner radii.
    ///
    /// Corner coverage is computed analytically from a Q8 signed-distance
    /// field and quantised to 0..=255. Radii are normalised so adjacent arcs
    /// never overlap.
    pub fn fill_rounded_rect(&mut self, rect: Rect, radii: CornerRadii, color: Rgba) {
        let visible = rect.intersect(&self.clip);
        if visible.is_empty() || color.a == 0 {
            return;
        }
        let Some(shape) = ShapeQ8::new(rect, 0, 0, radii) else {
            return;
        };
        for y in visible.y..visible.bottom() {
            let py = (y as i64) * 256 + 128;
            let base = y * self.stride;
            for x in visible.x..visible.right() {
                let px = (x as i64) * 256 + 128;
                let coverage = coverage_256(shape.signed_distance(px, py));
                if coverage > 0 {
                    self.composite_index(base + x, color, coverage);
                }
            }
        }
    }

    /// Fill a rounded rectangle and draw an inside border/stroke over its
    /// outer edge.
    ///
    /// `border_width` is in pixels (`1` gives a crisp anti-aliased 1px
    /// border). Pass `0` (or a transparent border colour) for fill only.
    /// The border is composited first, then the fill over the remaining
    /// interior, so partially covered inner-edge pixels blend both.
    pub fn fill_rounded_rect_bordered(
        &mut self,
        rect: Rect,
        radii: CornerRadii,
        fill: Rgba,
        border_width: u16,
        border: Rgba,
    ) {
        let visible = rect.intersect(&self.clip);
        if visible.is_empty() {
            return;
        }
        let draw_border = border_width > 0 && border.a > 0;
        if fill.a == 0 && !draw_border {
            return;
        }
        let Some(shape) = ShapeQ8::new(rect, 0, 0, radii) else {
            return;
        };
        let border_q8 = border_width as i64 * 256;
        for y in visible.y..visible.bottom() {
            let py = (y as i64) * 256 + 128;
            let base = y * self.stride;
            for x in visible.x..visible.right() {
                let px = (x as i64) * 256 + 128;
                let distance = shape.signed_distance(px, py);
                let outer = coverage_256(distance);
                if outer == 0 {
                    continue;
                }
                let inner = if border_width == 0 {
                    outer
                } else {
                    coverage_256(distance - border_q8)
                };
                let index = base + x;
                if draw_border {
                    let edge = outer.saturating_sub(inner);
                    if edge > 0 {
                        self.composite_index(index, border, edge);
                    }
                }
                if fill.a > 0 && inner > 0 {
                    self.composite_index(index, fill, inner);
                }
            }
        }
    }

    /// Draw only an inside border/stroke around a rounded rectangle.
    pub fn stroke_rounded_rect(&mut self, rect: Rect, radii: CornerRadii, width: u16, color: Rgba) {
        self.fill_rounded_rect_bordered(rect, radii, Rgba::TRANSPARENT, width, color);
    }

    /// Composite an 8-bit alpha mask at `(origin_x, origin_y)` with `color`.
    ///
    /// Each mask byte multiplies `color.a`; zero bytes leave pixels untouched.
    /// The operation is clipped to the active clip and bounds-safe for any
    /// origin, including origins past the right or bottom edge.
    pub fn draw_mask(
        &mut self,
        origin_x: usize,
        origin_y: usize,
        mask: &AlphaMask<'_>,
        color: Rgba,
    ) {
        let clip = self.clip;
        if color.a == 0 || mask.is_empty() || clip.is_empty() {
            return;
        }
        let end_x = origin_x.saturating_add(mask.width());
        let end_y = origin_y.saturating_add(mask.height());
        let x0 = clip.x.max(origin_x);
        let y0 = clip.y.max(origin_y);
        let x1 = clip.right().min(end_x);
        let y1 = clip.bottom().min(end_y);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        for y in y0..y1 {
            let mask_row = mask.row(y - origin_y);
            let base = y * self.stride;
            for x in x0..x1 {
                let coverage = mask_row[x - origin_x];
                if coverage != 0 {
                    let index = base + x;
                    self.pixels[index] = blend_word(self.pixels[index], color, coverage);
                }
            }
        }
    }

    /// Composite a raw row-major 8-bit alpha mask into `target`.
    ///
    /// `target` gives the destination position and mask dimensions;
    /// `mask_stride` is the number of bytes between mask rows. Returns
    /// `false` without drawing if the dimensions do not fit the slice. Extra
    /// bytes after the last required row are allowed.
    pub fn fill_mask(
        &mut self,
        target: Rect,
        mask: &[u8],
        mask_stride: usize,
        color: Rgba,
    ) -> bool {
        if mask_stride < target.w {
            return false;
        }
        if target.w == 0 || target.h == 0 {
            return true;
        }
        let Some(last_row) = target
            .h
            .checked_sub(1)
            .and_then(|rows| rows.checked_mul(mask_stride))
        else {
            return false;
        };
        let Some(needed) = last_row.checked_add(target.w) else {
            return false;
        };
        if needed > mask.len() {
            return false;
        }
        if color.a == 0 {
            return true;
        }

        let visible = target.intersect(&self.clip);
        if visible.is_empty() {
            return true;
        }
        for y in visible.y..visible.bottom() {
            let mask_base = (y - target.y) * mask_stride;
            let row_base = y * self.stride;
            for x in visible.x..visible.right() {
                let coverage = mask[mask_base + (x - target.x)];
                if coverage != 0 {
                    let index = row_base + x;
                    self.pixels[index] = blend_word(self.pixels[index], color, coverage);
                }
            }
        }
        true
    }

    /// Draw a soft drop shadow offset from `rect`.
    ///
    /// Draw this before the shape itself. The shadow is clipped to the
    /// active clip and never touches pixels outside the surface.
    pub fn fill_drop_shadow(&mut self, rect: Rect, radii: CornerRadii, shadow: Shadow) {
        if rect.is_empty() || shadow.color.a == 0 {
            return;
        }
        let Some(shape) = ShapeQ8::new(rect, shadow.offset_x as i64, shadow.offset_y as i64, radii)
        else {
            return;
        };
        let visible = shadow.bounds(rect).intersect(&self.clip);
        if visible.is_empty() {
            return;
        }

        for y in visible.y..visible.bottom() {
            let py = (y as i64) * 256 + 128;
            let base = y * self.stride;
            for x in visible.x..visible.right() {
                let px = (x as i64) * 256 + 128;
                let distance = shape.signed_distance(px, py);
                let coverage = shadow_coverage_256(distance, shadow.blur_radius);
                if coverage > 0 {
                    self.composite_index(base + x, shadow.color, coverage);
                }
            }
        }
    }

    fn fill_span(&mut self, y: usize, x0: usize, x1: usize, color: Rgba) {
        if color.a == 0 || x0 >= x1 {
            return;
        }
        let base = y * self.stride;
        if color.a == 255 {
            let word = color.rgb().to_bgrx_word();
            self.pixels[base + x0..base + x1].fill(word);
        } else {
            for x in x0..x1 {
                let index = base + x;
                self.pixels[index] = blend_word(self.pixels[index], color, 255);
            }
        }
    }

    fn composite_index(&mut self, index: usize, color: Rgba, coverage_256: u16) {
        if coverage_256 == 0 || color.a == 0 {
            return;
        }
        let coverage = coverage_to_u8(coverage_256);
        self.pixels[index] = blend_word(self.pixels[index], color, coverage);
    }
}

/// Composite `src` with an extra 8-bit coverage multiplier over a BGRX word.
fn blend_word(dst: u32, src: Rgba, coverage: u8) -> u32 {
    let alpha = mul_u8_round(src.a, coverage) as u32;
    if alpha == 0 {
        return dst;
    }
    if alpha == 255 {
        return src.rgb().to_bgrx_word();
    }
    let inv = 255 - alpha;
    let blend = |s: u32, d: u32| -> u32 { (s * alpha + d * inv + 127) / 255 };
    let r = blend(src.r as u32, (dst >> 16) & 0xff);
    let g = blend(src.g as u32, (dst >> 8) & 0xff);
    let b = blend(src.b as u32, dst & 0xff);
    (r << 16) | (g << 8) | b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask::AlphaMask;

    fn channel(rgba: Rgba, channel: usize) -> u8 {
        match channel {
            0 => rgba.r,
            1 => rgba.g,
            _ => rgba.b,
        }
    }

    #[test]
    fn constructors_reject_short_buffers_and_overflow() {
        let mut words = [0u32; 10];
        assert!(Surface::new(&mut words, 4, 2, 4).is_some()); // 8 words needed
        assert!(Surface::new(&mut words, 4, 2, 5).is_some()); // 10 words
        assert!(Surface::new(&mut words, 3, 2, 2).is_none()); // stride < width
        assert!(Surface::new(&mut words, usize::MAX, 2, usize::MAX).is_none());
        assert!(Surface::from_buffer(&mut words, 3, 4).is_none());
        let mut short = [0u32; 7];
        assert!(Surface::new(&mut short, 4, 2, 4).is_none());
        let empty = Surface::new(&mut [], 0, 0, 0).unwrap();
        assert!(empty.clip().is_empty());
    }

    #[test]
    fn clipping_stride_padding_and_bounds_safety() {
        let mut words = [0x1122_3344u32; 6 * 5];
        let mut surface = Surface::new(&mut words, 5, 4, 6).unwrap();
        surface.set_clip(Rect::new(1, 1, 2, 2));
        surface.fill_rect(Rect::new(0, 0, 100, 100), Rgba::from_rgb_hex(0xff0000, 255));

        // Inside the clip.
        assert_eq!(surface.raw_word(1, 1), Some(0x00ff_0000));
        assert_eq!(surface.raw_word(2, 2), Some(0x00ff_0000));
        // Outside the clip, including the very next pixels.
        assert_eq!(surface.raw_word(0, 0), Some(0x1122_3344));
        assert_eq!(surface.raw_word(3, 1), Some(0x1122_3344));
        assert_eq!(surface.raw_word(1, 3), Some(0x1122_3344));
        // Stride padding is never touched.
        for y in 0..4 {
            assert_eq!(surface.raw_word(5, y), None);
        }
        {
            let raw: &[u32] = surface.pixels;
            assert_eq!(raw[5], 0x1122_3344);
            assert_eq!(raw[11], 0x1122_3344);
            assert_eq!(raw[17], 0x1122_3344);
            assert_eq!(raw[23], 0x1122_3344);
            assert_eq!(raw[24], 0x1122_3344);
        }

        surface.put_pixel(3, 1, Rgba::WHITE);
        surface.put_pixel(usize::MAX, usize::MAX, Rgba::WHITE);
        surface.put_pixel(5, 1, Rgba::WHITE);
        assert_eq!(surface.raw_word(3, 1), Some(0x1122_3344));
        assert_eq!(surface.raw_word(5, 1), None);
        assert_eq!(surface.get_pixel(6, 0), None);
        assert_eq!(
            surface.get_pixel(4, 3),
            Some(Rgba::opaque(Rgb::from_hex(0x223344)))
        );
    }

    #[test]
    fn alpha_fill_and_pixel_blending_round_correctly() {
        let mut words = [0u32; 4];
        let mut surface = Surface::from_buffer(&mut words, 2, 2).unwrap();
        surface.clear(Rgba::BLACK);
        surface.fill_rect(Rect::new(0, 0, 2, 1), Rgba::WHITE.with_alpha(128));
        assert_eq!(surface.raw_word(0, 0), Some(0x0080_8080));
        assert_eq!(surface.raw_word(1, 0), Some(0x0080_8080));

        surface.put_pixel(0, 1, Rgba::new(200, 100, 50, 255));
        surface.put_pixel(0, 1, Rgba::new(200, 100, 50, 100));
        // 200 over 200 stays 200; 100 over 100 stays 100.
        assert_eq!(surface.get_pixel(0, 1), Some(Rgba::new(200, 100, 50, 255)));

        surface.put_pixel(1, 1, Rgba::new(50, 150, 250, 255));
        surface.put_pixel(1, 1, Rgba::new(200, 100, 50, 100));
        assert_eq!(surface.get_pixel(1, 1), Some(Rgba::new(109, 130, 172, 255)));

        surface.put_pixel(0, 0, Rgba::BLACK);
        surface.put_pixel(0, 0, Rgba::WHITE.with_alpha(127));
        assert_eq!(surface.raw_word(0, 0), Some(0x007f_7f7f));
    }

    #[test]
    fn clear_ignores_clip_but_preserves_it_and_padding() {
        let mut words = [7u32; 10];
        let mut surface = Surface::new(&mut words, 3, 2, 5).unwrap();
        surface.set_clip(Rect::new(1, 0, 1, 1));
        surface.clear(Rgba::from_rgb_hex(0x123456, 255));
        assert_eq!(surface.clip(), Rect::new(1, 0, 1, 1));
        for y in 0..2 {
            for x in 0..3 {
                assert_eq!(surface.raw_word(x, y), Some(0x0012_3456));
            }
        }
        assert_eq!(surface.pixels[3], 7);
        assert_eq!(surface.pixels[8], 7);
        assert_eq!(surface.pixels[9], 7);
    }

    #[test]
    fn huge_rectangles_and_uint_extremes_are_safe() {
        let mut words = [0u32; 4 * 4];
        let mut surface = Surface::from_buffer(&mut words, 4, 4).unwrap();
        surface.fill_rect(
            Rect::new(usize::MAX - 5, usize::MAX - 5, 100, 100),
            Rgba::WHITE,
        );
        surface.fill_rounded_rect(
            Rect::new(usize::MAX - 5, 0, usize::MAX, usize::MAX),
            CornerRadii::all(usize::MAX),
            Rgba::WHITE,
        );
        assert_eq!(surface.raw_word(0, 0), Some(0));

        surface.fill_rounded_rect(
            Rect::new(0, 0, usize::MAX, usize::MAX),
            CornerRadii::default(),
            Rgba::from_rgb_hex(0x336699, 255),
        );
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(surface.raw_word(x, y), Some(0x0033_6699));
            }
        }
    }

    #[test]
    fn vertical_and_horizontal_gradient_endpoints() {
        let mut words = [0u32; 8 * 8];
        let mut surface = Surface::from_buffer(&mut words, 8, 8).unwrap();
        surface.clear(Rgba::BLACK);
        let top = Rgba::from_rgb_hex(0xff0000, 255);
        let bottom = Rgba::from_rgb_hex(0x0000ff, 255);
        surface.fill_vertical_gradient(Rect::new(1, 1, 3, 5), top, bottom);

        assert_eq!(surface.get_pixel(1, 1), Some(Rgba::new(255, 0, 0, 255)));
        assert_eq!(surface.get_pixel(3, 5), Some(Rgba::new(0, 0, 255, 255)));
        let p1 = surface.get_pixel(2, 2).unwrap();
        let p2 = surface.get_pixel(2, 3).unwrap();
        let p3 = surface.get_pixel(2, 4).unwrap();
        assert!(p1.r > p2.r && p2.r > p3.r);
        assert!(p1.b < p2.b && p2.b < p3.b);
        // Rows outside the rect are untouched.
        assert_eq!(surface.raw_word(1, 0), Some(0));
        assert_eq!(surface.raw_word(4, 1), Some(0));

        surface.clear(Rgba::BLACK);
        let left = Rgba::from_rgb_hex(0x00ff00, 255);
        let right = Rgba::from_rgb_hex(0xffff00, 255);
        surface.fill_horizontal_gradient(Rect::new(2, 2, 4, 2), left, right);
        assert_eq!(surface.get_pixel(2, 2), Some(Rgba::new(0, 255, 0, 255)));
        assert_eq!(surface.get_pixel(5, 3), Some(Rgba::new(255, 255, 0, 255)));
        let mid = surface.get_pixel(4, 2).unwrap();
        assert!(mid.r > 80 && mid.r < 180);
        assert_eq!(surface.raw_word(1, 2), Some(0));
    }

    #[test]
    fn gradients_are_evaluated_before_clipping() {
        let mut full_words = [0u32; 5 * 4];
        let mut clipped_words = [0u32; 5 * 4];
        let mut full = Surface::from_buffer(&mut full_words, 5, 4).unwrap();
        let mut clipped = Surface::from_buffer(&mut clipped_words, 5, 4).unwrap();
        let a = Rgba::from_hex(0x102030ff);
        let b = Rgba::from_hex(0xf0e0d0ff);
        full.fill_vertical_gradient(Rect::new(0, 0, 5, 4), a, b);
        clipped.set_clip(Rect::new(1, 1, 2, 2));
        clipped.fill_vertical_gradient(Rect::new(0, 0, 5, 4), a, b);
        assert_eq!(
            clipped.get_pixel(1, 1),
            full.get_pixel(1, 1),
            "clipping must not restart a gradient"
        );
        assert_eq!(clipped.get_pixel(2, 2), full.get_pixel(2, 2));
        assert_eq!(clipped.raw_word(0, 0), Some(0));
        assert_eq!(clipped.raw_word(3, 2), Some(0));

        let mut words2 = [0u32; 5 * 4];
        let mut s2 = Surface::from_buffer(&mut words2, 5, 4).unwrap();
        s2.fill_horizontal_gradient(Rect::new(0, 0, 5, 4), a, b);
        let mut words3 = [0u32; 5 * 4];
        let mut s3 = Surface::from_buffer(&mut words3, 5, 4).unwrap();
        s3.set_clip(Rect::new(2, 0, 1, 4));
        s3.fill_horizontal_gradient(Rect::new(0, 0, 5, 4), a, b);
        assert_eq!(s3.get_pixel(2, 2), s2.get_pixel(2, 2));
        assert_eq!(s3.raw_word(1, 0), Some(0));
    }

    #[test]
    fn single_pixel_gradients_use_first_stop() {
        let mut words = [0u32; 4];
        let mut s = Surface::from_buffer(&mut words, 2, 2).unwrap();
        let a = Rgba::from_rgb_hex(0x112233, 255);
        let b = Rgba::from_rgb_hex(0xaabbcc, 255);
        s.fill_vertical_gradient(Rect::new(1, 1, 1, 1), a, b);
        assert_eq!(s.get_pixel(1, 1), Some(Rgba::new(0x11, 0x22, 0x33, 255)));
        s.fill_horizontal_gradient(Rect::new(0, 0, 1, 1), a, b);
        assert_eq!(s.get_pixel(0, 0), Some(Rgba::new(0x11, 0x22, 0x33, 255)));
        s.fill_linear_gradient(Rect::new(1, 0, 1, 1), (2, 2), (2, 2), a, b);
        assert_eq!(s.get_pixel(1, 0), Some(Rgba::new(0x11, 0x22, 0x33, 255)));
    }

    #[test]
    fn linear_gradient_clamps_endpoints_and_interpolates() {
        let mut words = [0u32; 16 * 4];
        let mut s = Surface::from_buffer(&mut words, 16, 4).unwrap();
        let from = Rgba::from_rgb_hex(0x00ff00, 255);
        let to = Rgba::from_rgb_hex(0xffff00, 255);
        s.fill_linear_gradient(Rect::new(0, 0, 16, 4), (4, 2), (12, 2), from, to);
        for x in 0..4 {
            assert_eq!(s.get_pixel(x, 1), Some(Rgba::new(0, 255, 0, 255)));
        }
        for x in 12..16 {
            assert_eq!(s.get_pixel(x, 1), Some(Rgba::new(255, 255, 0, 255)));
        }
        let mid0 = s.get_pixel(7, 1).unwrap().r;
        let mid1 = s.get_pixel(8, 1).unwrap().r;
        assert!(mid0 < mid1);
        assert!(mid0 > 80 && mid0 < 125);
        assert!(mid1 > 130 && mid1 < 180);
        assert_eq!(s.get_pixel(7, 0), s.get_pixel(7, 3));
    }

    #[test]
    fn rounded_rect_has_expected_integer_corner_coverage() {
        let mut words = [0u32; 40 * 40];
        let mut s = Surface::from_buffer(&mut words, 40, 40).unwrap();
        s.clear(Rgba::BLACK);
        let rect = Rect::new(2, 2, 32, 32);
        s.fill_rounded_rect(rect, CornerRadii::all(8), Rgba::WHITE);

        // Far corner is outside the arc.
        assert_eq!(s.get_pixel(2, 2), Some(Rgba::new(0, 0, 0, 255)));
        // Local pixel (2,2), centre (2.5,2.5): 8 - sqrt(5.5^2 + 5.5^2)
        // in Q8 is 57, so coverage is 128 + 57 = 185.
        assert_eq!(s.get_pixel(4, 4), Some(Rgba::new(185, 185, 185, 255)));
        // Straight interior and the centre are fully covered.
        assert_eq!(s.get_pixel(10, 10), Some(Rgba::new(255, 255, 255, 255)));
        assert_eq!(s.get_pixel(20, 20), Some(Rgba::new(255, 255, 255, 255)));
        // Just outside the rectangle is untouched.
        assert_eq!(s.get_pixel(1, 20), Some(Rgba::new(0, 0, 0, 255)));
    }

    #[test]
    fn per_corner_radii_are_independent_and_normalized() {
        let mut words = [0u32; 40 * 40];
        let mut s = Surface::from_buffer(&mut words, 40, 40).unwrap();
        s.clear(Rgba::BLACK);
        let rect = Rect::new(4, 4, 32, 32);
        s.fill_rounded_rect(rect, CornerRadii::new(0, 8, 0, 8), Rgba::WHITE);
        // TL and BR square; TR and BL rounded.
        assert_eq!(s.raw_word(4, 4), Some(0x00ff_ffff));
        assert_eq!(s.raw_word(35, 4), Some(0x0000_0000));
        assert_eq!(s.raw_word(4, 35), Some(0x0000_0000));
        assert_eq!(s.raw_word(35, 35), Some(0x00ff_ffff));
    }

    #[test]
    fn border_is_one_pixel_and_fill_stays_interior() {
        let mut words = [0u32; 40 * 40];
        let mut s = Surface::from_buffer(&mut words, 40, 40).unwrap();
        s.clear(Rgba::BLACK);
        let rect = Rect::new(4, 4, 24, 24);
        let fill = Rgba::from_rgb_hex(0x1144cc, 255);
        let border = Rgba::from_rgb_hex(0xffcc00, 255);
        s.fill_rounded_rect_bordered(rect, CornerRadii::all(6), fill, 1, border);
        assert_eq!(s.get_pixel(16, 4), Some(Rgba::new(255, 204, 0, 255)));
        assert_eq!(s.get_pixel(16, 5), Some(Rgba::new(0x11, 0x44, 0xcc, 255)));
        assert_eq!(s.get_pixel(16, 16), Some(Rgba::new(0x11, 0x44, 0xcc, 255)));
        assert_eq!(s.get_pixel(4, 4), Some(Rgba::new(0, 0, 0, 255)));

        // Stroke-only leaves the interior untouched.
        let mut words2 = [0u32; 40 * 40];
        let mut s2 = Surface::from_buffer(&mut words2, 40, 40).unwrap();
        s2.clear(Rgba::BLACK);
        s2.stroke_rounded_rect(rect, CornerRadii::all(6), 1, border);
        assert_eq!(s2.get_pixel(16, 4), Some(Rgba::new(255, 204, 0, 255)));
        assert_eq!(s2.get_pixel(16, 5), Some(Rgba::new(0, 0, 0, 255)));
        assert_eq!(s2.get_pixel(16, 16), Some(Rgba::new(0, 0, 0, 255)));
    }

    #[test]
    fn rounded_rect_clip_leaves_outside_untouched() {
        let mut words = [0x0000_0000u32; 32 * 32];
        let mut s = Surface::from_buffer(&mut words, 32, 32).unwrap();
        s.set_clip(Rect::new(8, 8, 8, 8));
        s.fill_rounded_rect_bordered(
            Rect::new(0, 0, 32, 32),
            CornerRadii::all(10),
            Rgba::WHITE,
            2,
            Rgba::from_rgb_hex(0xff0000, 255),
        );
        assert_eq!(s.raw_word(7, 8), Some(0));
        assert_eq!(s.raw_word(16, 7), Some(0));
        assert_eq!(s.raw_word(15, 15), Some(0x00ff_ffff));
    }

    #[test]
    fn raw_mask_compositing_clips_and_validates_layout() {
        let mut words = [0u32; 8 * 4];
        let mut s = Surface::from_buffer(&mut words, 8, 4).unwrap();
        s.clear(Rgba::BLACK);
        s.set_clip(Rect::new(1, 1, 2, 1));
        let mask = [16u8, 128, 255, 255, 9, 9, 9, 9];
        assert!(!s.fill_mask(Rect::new(0, 1, 4, 2), &mask[..7], 4, Rgba::WHITE));
        assert_eq!(s.raw_word(1, 1), Some(0));

        // Row 0 has height 2 with stride 4; row 1 is needed by target height 2.
        assert!(s.fill_mask(Rect::new(0, 1, 4, 1), &mask, 4, Rgba::WHITE));
        assert_eq!(s.raw_word(0, 1), Some(0), "outside clip");
        assert_eq!(s.get_pixel(1, 1), Some(Rgba::new(128, 128, 128, 255)));
        assert_eq!(s.get_pixel(2, 1), Some(Rgba::new(255, 255, 255, 255)));
        assert_eq!(s.raw_word(3, 1), Some(0), "outside clip");
        assert_eq!(s.raw_word(1, 2), Some(0));

        assert!(!s.fill_mask(Rect::new(0, 0, 4, 2), &mask, 3, Rgba::WHITE));
    }

    #[test]
    fn alpha_mask_type_composites_with_clip_and_origin_bounds() {
        let mut mask_bytes = [0u8; 6 * 3];
        {
            let mut mask = AlphaMask::new(&mut mask_bytes, 6, 3, 6).unwrap();
            mask.clear(0);
            mask.fill_rect(Rect::new(1, 1, 4, 1), 128);
            mask.set(2, 1, 255);
        }
        let mut words = [0u32; 12 * 6];
        let mut s = Surface::from_buffer(&mut words, 12, 6).unwrap();
        s.clear(Rgba::BLACK);
        let mask = AlphaMask::new(&mut mask_bytes, 6, 3, 6).unwrap();
        s.draw_mask(1, 1, &mask, Rgba::WHITE);
        assert_eq!(s.get_pixel(2, 2), Some(Rgba::new(128, 128, 128, 255)));
        assert_eq!(s.get_pixel(3, 2), Some(Rgba::new(255, 255, 255, 255)));
        assert_eq!(s.get_pixel(4, 2), Some(Rgba::new(128, 128, 128, 255)));
        assert_eq!(s.get_pixel(6, 2), Some(Rgba::new(0, 0, 0, 255)));
        assert_eq!(s.get_pixel(1, 1), Some(Rgba::new(0, 0, 0, 255)));

        // Origin past the buffer is a no-op; extreme origin does not wrap.
        s.draw_mask(usize::MAX - 2, usize::MAX - 2, &mask, Rgba::WHITE);
        s.clear(Rgba::BLACK);
        s.set_clip(Rect::new(0, 0, 3, 4));
        s.draw_mask(1, 1, &mask, Rgba::WHITE);
        assert_eq!(s.get_pixel(2, 2), Some(Rgba::new(128, 128, 128, 255)));
        assert_eq!(s.get_pixel(3, 2), Some(Rgba::new(0, 0, 0, 255)));
        assert_eq!(s.get_pixel(4, 2), Some(Rgba::new(0, 0, 0, 255)));
    }

    #[test]
    fn shadow_bounds_include_offset_blur_and_clamp_negative_edges() {
        let shadow = Shadow::new(5, -3, 10, Rgba::BLACK);
        assert_eq!(shadow.pad_px(), 6);
        let bounds = shadow.bounds(Rect::new(20, 20, 100, 50));
        assert_eq!(bounds, Rect::new(19, 11, 112, 62));

        let off_left = Shadow::new(-100, -100, 8, Rgba::BLACK).bounds(Rect::new(4, 4, 10, 10));
        assert!(off_left.is_empty());
        let huge = Shadow::new(i32::MAX, i32::MIN, u16::MAX, Rgba::BLACK).bounds(Rect::new(
            usize::MAX - 2,
            usize::MAX - 2,
            100,
            100,
        ));
        assert!(huge.x > (i64::MAX as usize) / 2);
    }

    #[test]
    fn drop_shadow_falloff_and_opaque_interior() {
        let mut words = [0u32; 96 * 80];
        let mut s = Surface::from_buffer(&mut words, 96, 80).unwrap();
        s.clear(Rgba::WHITE);
        let shadow = Shadow::new(8, 8, 8, Rgba::BLACK);
        s.fill_drop_shadow(Rect::new(24, 24, 20, 16), CornerRadii::all(0), shadow);

        // Shifted shape spans x=32..52, y=32..48.
        let inside = s.get_pixel(40, 40).unwrap();
        assert_eq!(inside, Rgba::new(0, 0, 0, 255));

        // Pixels beyond the blur reach stay background.
        assert_eq!(s.get_pixel(60, 40), Some(Rgba::new(255, 255, 255, 255)));
        assert_eq!(s.get_pixel(20, 40), Some(Rgba::new(255, 255, 255, 255)));

        // At x=31 the pixel centre is 0.5px outside the shadow edge, so the
        // shadow is partially transparent and the background shows through.
        let edge = s.get_pixel(31, 40).unwrap();
        assert!(edge.r > 10 && edge.r < 250, "edge pixel was {edge:?}");
        let outside = s.get_pixel(32, 40).unwrap();
        assert!(outside.r < edge.r);
    }

    #[test]
    fn translucent_shadow_matches_alpha_formula() {
        let mut words = [0u32; 96 * 80];
        let mut s = Surface::from_buffer(&mut words, 96, 80).unwrap();
        s.clear(Rgba::WHITE);
        let shadow = Shadow::new(8, 8, 12, Rgba::new(0, 0, 0, 200));
        s.fill_drop_shadow(Rect::new(24, 24, 20, 16), CornerRadii::all(0), shadow);
        // Deep inside (more than blur/2 from an edge): full 200 alpha over
        // white => (255 * 55 + 127) / 255 = 55.
        assert_eq!(s.get_pixel(40, 40), Some(Rgba::new(55, 55, 55, 255)));
        // At the translated left outline (x=32), coverage is ~50%, so it is
        // lighter than the interior but darker than the far background.
        let edge = s.get_pixel(31, 40).unwrap().r;
        assert!(edge > 55 && edge < 255);
    }

    #[test]
    fn hard_shadow_is_crisp_and_rounded_shadow_draws_without_oob() {
        let mut words = [0u32; 64 * 64];
        let mut s = Surface::from_buffer(&mut words, 64, 64).unwrap();
        s.clear(Rgba::WHITE);
        s.fill_drop_shadow(
            Rect::new(16, 16, 20, 16),
            CornerRadii::all(4),
            Shadow::new(8, 8, 0, Rgba::BLACK),
        );
        assert_eq!(s.get_pixel(43, 30), Some(Rgba::new(0, 0, 0, 255)));
        assert_eq!(s.get_pixel(44, 30), Some(Rgba::new(255, 255, 255, 255)));
        assert_eq!(s.get_pixel(64, 30), None);
        assert_eq!(s.get_pixel(63, 30), Some(Rgba::new(255, 255, 255, 255)));

        // Negative offsets, huge rectangles, and extreme blur stay bounded.
        s.fill_drop_shadow(
            Rect::new(usize::MAX - 3, usize::MAX - 3, 100, 100),
            CornerRadii::all(usize::MAX),
            Shadow::new(i32::MIN, i32::MAX, u16::MAX, Rgba::new(0, 0, 0, 255)),
        );
        s.fill_drop_shadow(
            Rect::new(0, 0, 5, 5),
            CornerRadii::all(2),
            Shadow::new(-1000, -1000, 10, Rgba::BLACK),
        );
        s.fill_drop_shadow(
            Rect::new(50, 50, 40, 40),
            CornerRadii::all(8),
            Shadow::new(-20, -20, 16, Rgba::new(0, 0, 0, 160)),
        );
    }

    #[test]
    fn shadow_respects_clip() {
        let mut words = [0u32; 64 * 64];
        let mut s = Surface::from_buffer(&mut words, 64, 64).unwrap();
        s.clear(Rgba::WHITE);
        s.set_clip(Rect::new(10, 10, 20, 20));
        s.fill_drop_shadow(
            Rect::new(12, 12, 24, 24),
            CornerRadii::all(6),
            Shadow::new(4, 4, 8, Rgba::BLACK),
        );
        assert_eq!(s.raw_word(24, 9), Some(0x00ff_ffff));
        assert_eq!(s.raw_word(9, 24), Some(0x00ff_ffff));
        assert_eq!(s.raw_word(24, 24), Some(0x0000_0000));
        assert_eq!(s.raw_word(29, 24), Some(0x0000_0000));
        assert_eq!(s.raw_word(24, 29), Some(0x0000_0000));
        assert_eq!(s.raw_word(30, 24), Some(0x00ff_ffff));
        assert_eq!(s.raw_word(24, 30), Some(0x00ff_ffff));
    }

    #[test]
    fn channel_helper_is_sane() {
        let c = Rgba::new(1, 2, 3, 4);
        assert_eq!([channel(c, 0), channel(c, 1), channel(c, 2)], [1, 2, 3]);
    }
}
