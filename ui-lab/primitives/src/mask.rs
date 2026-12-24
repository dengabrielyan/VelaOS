//! An 8-bit coverage mask with rounded fills and an exact separable box blur.

use crate::geom::{CornerRadii, Rect};
use crate::shape::{ShapeQ8, coverage_256, coverage_to_u8};

/// A caller-owned 8-bit alpha/coverage mask.
///
/// The mask has no clip rectangle of its own; [`crate::Surface::draw_mask`]
/// applies the destination surface clip when compositing. Row padding bytes
/// (when `stride > width`) are never modified.
pub struct AlphaMask<'a> {
    data: &'a mut [u8],
    width: usize,
    height: usize,
    stride: usize,
}

impl<'a> AlphaMask<'a> {
    /// Wrap a byte buffer with an explicit row stride in bytes.
    ///
    /// Returns `None` if `stride < width` or the last visible row does not
    /// fit in `data`.
    pub fn new(data: &'a mut [u8], width: usize, height: usize, stride: usize) -> Option<Self> {
        if stride < width {
            return None;
        }
        if width > 0 && height > 0 {
            let last_row = (height - 1).checked_mul(stride)?;
            let needed = last_row.checked_add(width)?;
            if needed > data.len() {
                return None;
            }
        }
        Some(Self {
            data,
            width,
            height,
            stride,
        })
    }

    /// Wrap a tightly packed mask (`stride == width`).
    pub fn from_buffer(data: &'a mut [u8], width: usize, height: usize) -> Option<Self> {
        let needed = width.checked_mul(height)?;
        if needed > data.len() {
            return None;
        }
        Self::new(data, width, height, width)
    }

    /// Mask width in pixels.
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Mask height in pixels.
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Row stride in bytes.
    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// True when the mask has no pixels.
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// The underlying bytes, including any stride padding.
    pub fn as_slice(&self) -> &[u8] {
        self.data
    }

    /// Read one coverage value, or `None` out of bounds.
    pub fn get(&self, x: usize, y: usize) -> Option<u8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(self.data[y * self.stride + x])
    }

    /// Write one coverage value. Out-of-bounds writes are ignored.
    pub fn set(&mut self, x: usize, y: usize, value: u8) {
        if x < self.width && y < self.height {
            self.data[y * self.stride + x] = value;
        }
    }

    /// Set every visible mask byte to `value`, preserving stride padding.
    pub fn clear(&mut self, value: u8) {
        if self.width == 0 {
            return;
        }
        for y in 0..self.height {
            let base = y * self.stride;
            self.data[base..base + self.width].fill(value);
        }
    }

    /// Overwrite a rectangular region with one coverage value.
    pub fn fill_rect(&mut self, rect: Rect, value: u8) {
        let visible = rect.intersect(&Rect::new(0, 0, self.width, self.height));
        if visible.is_empty() {
            return;
        }
        for y in visible.y..visible.bottom() {
            let base = y * self.stride;
            self.data[base + visible.x..base + visible.right()].fill(value);
        }
    }

    /// Overwrite a rounded rectangle with anti-aliased coverage scaled by
    /// `value`, using the same integer SDF coverage as the surface primitive.
    pub fn fill_rounded_rect(&mut self, rect: Rect, radii: CornerRadii, value: u8) {
        let visible = rect.intersect(&Rect::new(0, 0, self.width, self.height));
        if visible.is_empty() {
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
                let coverage = coverage_to_u8(coverage_256(shape.signed_distance(px, py)));
                self.data[base + x] = (((coverage as u16) * (value as u16) + 127) / 255) as u8;
            }
        }
    }

    /// Exact separable box blur in place with zero padding outside the mask.
    ///
    /// `radius` is the window half-width in pixels; the kernel is
    /// `(2 * radius + 1)` samples wide in each dimension. `scratch` must hold
    /// at least `width * height` bytes and is used for the intermediate
    /// horizontal pass. Returns `false` without modifying the mask when
    /// `scratch` is too small. A zero radius is a successful no-op.
    ///
    /// Horizontal and vertical passes use running sums and rounded integer
    /// division. Only visible mask bytes are written; stride padding is
    /// preserved.
    pub fn blur_box(&mut self, radius: usize, scratch: &mut [u8]) -> bool {
        let width = self.width;
        let height = self.height;
        let stride = self.stride;
        if width == 0 || height == 0 || radius == 0 {
            return true;
        }
        let Some(total) = width.checked_mul(height) else {
            return false;
        };
        if scratch.len() < total {
            return false;
        }

        let data = &mut *self.data;

        // Horizontal pass: mask -> compact scratch.
        let rx = radius.min(width);
        let count_x = (rx as u64) * 2 + 1;
        let half_x = count_x / 2;
        for y in 0..height {
            let src = &data[y * stride..y * stride + width];
            let dst = &mut scratch[y * width..(y + 1) * width];
            let mut sum = 0u64;
            for &value in &src[..=rx.min(width - 1)] {
                sum += value as u64;
            }
            for x in 0..width {
                if x > 0 {
                    let add = x.saturating_add(rx);
                    if add < width {
                        sum += src[add] as u64;
                    }
                    if x > rx {
                        sum -= src[x - rx - 1] as u64;
                    }
                }
                dst[x] = ((sum + half_x) / count_x) as u8;
            }
        }

        // Vertical pass: scratch -> mask.
        let ry = radius.min(height);
        let count_y = (ry as u64) * 2 + 1;
        let half_y = count_y / 2;
        for x in 0..width {
            let mut sum = 0u64;
            for y in 0..=ry.min(height - 1) {
                sum += scratch[y * width + x] as u64;
            }
            for y in 0..height {
                if y > 0 {
                    let add = y.saturating_add(ry);
                    if add < height {
                        sum += scratch[add * width + x] as u64;
                    }
                    if y > ry {
                        sum -= scratch[(y - ry - 1) * width + x] as u64;
                    }
                }
                data[y * stride + x] = ((sum + half_y) / count_y) as u8;
            }
        }

        true
    }

    pub(crate) fn row(&self, y: usize) -> &[u8] {
        let base = y * self.stride;
        &self.data[base..base + self.width]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_and_bounds() {
        let mut bytes = [9u8; 20];
        assert!(AlphaMask::new(&mut bytes, 4, 3, 4).is_some());
        // 4x3 stride 7 needs 2*7 + 4 = 18 bytes; 20 is enough, while height 4
        // needs 3*7+4 = 25 and must fail.
        assert!(AlphaMask::new(&mut bytes, 4, 3, 7).is_some());
        assert!(AlphaMask::new(&mut bytes, 4, 4, 7).is_none());
        assert!(AlphaMask::new(&mut bytes, 4, 3, 3).is_none());
        assert!(AlphaMask::from_buffer(&mut bytes, 5, 4).is_some());
        assert!(AlphaMask::from_buffer(&mut bytes, 5, 5).is_none());
        let mut empty_data = [];
        let mut empty = AlphaMask::new(&mut empty_data, 0, 3, 64).unwrap();
        empty.clear(255);
        assert!(empty.is_empty());

        let mut mask = AlphaMask::new(&mut bytes, 4, 2, 7).unwrap();
        assert_eq!((mask.width(), mask.height(), mask.stride()), (4, 2, 7));
        mask.clear(0);
        mask.set(3, 1, 200);
        mask.set(4, 1, 255);
        mask.set(0, 2, 255);
        assert_eq!(mask.get(3, 1), Some(200));
        assert_eq!(mask.get(4, 1), None);
        assert_eq!(mask.get(0, 2), None);
        // Padding bytes in each row survive clear/set.
        assert_eq!(mask.as_slice()[4], 9);
        assert_eq!(mask.as_slice()[11], 9);
    }

    #[test]
    fn fill_rect_and_rounded_rect_stay_clipped() {
        let mut bytes = [0u8; 40 * 40];
        let mut mask = AlphaMask::from_buffer(&mut bytes, 40, 40).unwrap();
        mask.fill_rect(Rect::new(usize::MAX - 2, 4, 10, 10), 255);
        for &b in mask.as_slice() {
            assert_eq!(b, 0);
        }
        mask.fill_rounded_rect(Rect::new(2, 2, 32, 32), CornerRadii::all(8), 255);
        assert_eq!(mask.get(2, 2), Some(0));
        assert_eq!(mask.get(4, 4), Some(185));
        assert_eq!(mask.get(20, 20), Some(255));
        assert_eq!(mask.get(1, 20), Some(0));
    }

    #[test]
    fn blur_box_is_exact_with_zero_padding() {
        // Three identical rows: horizontal [0,255,0] becomes [85,85,85].
        // The zero-padded vertical pass then gives 85 in the middle row and
        // (0 + 85 + 85) / 3 = 57 on the top and bottom rows.
        let mut bytes = [0u8, 255, 0, 0, 255, 0, 0, 255, 0];
        let mut mask = AlphaMask::from_buffer(&mut bytes, 3, 3).unwrap();
        let mut scratch = [0u8; 9];
        assert!(mask.blur_box(1, &mut scratch));
        assert_eq!(mask.as_slice(), &[57, 57, 57, 85, 85, 85, 57, 57, 57]);

        let mut bytes2 = [0u8; 9];
        bytes2[4] = 255; // centre of 3x3
        let mut mask2 = AlphaMask::from_buffer(&mut bytes2, 3, 3).unwrap();
        let mut scratch2 = [0u8; 9];
        assert!(mask2.blur_box(1, &mut scratch2));
        // A single impulse spreads evenly across the 3x3 window: 255 / 9
        // rounds to 28 at every position.
        for y in 0..3 {
            for x in 0..3 {
                assert_eq!(mask2.get(x, y), Some(28));
            }
        }
        // Sum is within one rounding unit of the original total per pixel.
        let total: u32 = mask2.as_slice().iter().map(|&v| v as u32).sum();
        assert_eq!(total, 252);
    }

    #[test]
    fn blur_box_radius_bounds_scratch_and_padding() {
        let mut bytes = [1u8, 2, 99, 99, 3, 4, 99, 99];
        let mut mask = AlphaMask::new(&mut bytes, 2, 2, 4).unwrap();
        let original = [1u8, 2, 99, 99, 3, 4, 99, 99];

        let mut small = [0u8; 3];
        assert!(!mask.blur_box(1, &mut small));
        assert_eq!(mask.as_slice(), &original);

        let mut scratch = [0u8; 4];
        assert!(mask.blur_box(0, &mut scratch));
        assert_eq!(mask.as_slice(), &original);

        // Radius 1: horizontal rows become [1, 1] and [2, 2]; vertical
        // columns then become [1, 1] and [1, 1].
        assert!(mask.blur_box(1, &mut scratch));
        assert_eq!(mask.get(0, 0), Some(1));
        assert_eq!(mask.get(1, 0), Some(1));
        assert_eq!(mask.get(0, 1), Some(1));
        assert_eq!(mask.get(1, 1), Some(1));
        // Padding bytes were never changed.
        assert_eq!(mask.as_slice()[2], 99);
        assert_eq!(mask.as_slice()[3], 99);
        assert_eq!(mask.as_slice()[6], 99);
        assert_eq!(mask.as_slice()[7], 99);

        let mut bytes = [1u8, 2, 99, 99, 3, 4, 99, 99];
        let mut mask = AlphaMask::new(&mut bytes, 2, 2, 4).unwrap();
        // Radius >= both dimensions averages every pixel with zero padding.
        assert!(mask.blur_box(10, &mut scratch));
        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(mask.get(x, y), Some(0));
            }
        }
    }
}
