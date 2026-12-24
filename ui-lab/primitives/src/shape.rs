//! Shared integer rounded-rectangle SDF and coverage helpers.

use crate::geom::{CornerRadii, Rect};

/// Shape coordinates are clamped to this many pixels on either side of the
/// origin. Real surfaces are far smaller; clamping keeps every squared term
/// comfortably inside 64-bit arithmetic even for caller-supplied extreme
/// rectangles.
pub(crate) const COORD_LIMIT_PX: i64 = 1_000_000;
const Q8_ONE: i64 = 256;

/// A rounded rectangle converted to Q8.8 pixel coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShapeQ8 {
    left: i64,
    top: i64,
    width: i64,
    height: i64,
    radii: [i64; 4],
}

impl ShapeQ8 {
    /// Build a clamped Q8 shape from an unsigned rectangle, optional signed
    /// offset, and corner radii. Returns `None` for an empty clamped shape.
    pub(crate) fn new(
        rect: Rect,
        offset_x: i64,
        offset_y: i64,
        radii: CornerRadii,
    ) -> Option<Self> {
        let left = clamp_coord(usize_to_i64_sat(rect.x).saturating_add(offset_x));
        let right =
            clamp_coord(usize_to_i64_sat(rect.x.saturating_add(rect.w)).saturating_add(offset_x));
        let top = clamp_coord(usize_to_i64_sat(rect.y).saturating_add(offset_y));
        let bottom =
            clamp_coord(usize_to_i64_sat(rect.y.saturating_add(rect.h)).saturating_add(offset_y));
        let width = right.saturating_sub(left);
        let height = bottom.saturating_sub(top);
        if width <= 0 || height <= 0 {
            return None;
        }

        let normalized = radii.normalized_for_u64_size(width as u64, height as u64);
        Some(Self {
            left: left * Q8_ONE,
            top: top * Q8_ONE,
            width: width * Q8_ONE,
            height: height * Q8_ONE,
            radii: [
                normalized.top_left as i64 * Q8_ONE,
                normalized.top_right as i64 * Q8_ONE,
                normalized.bottom_right as i64 * Q8_ONE,
                normalized.bottom_left as i64 * Q8_ONE,
            ],
        })
    }

    /// Signed distance to the rounded rectangle in Q8.8 pixels. Positive is
    /// inside the shape, negative is outside.
    pub(crate) fn signed_distance(&self, px: i64, py: i64) -> i64 {
        let left = self.left;
        let top = self.top;
        let right = left + self.width;
        let bottom = top + self.height;
        let [tl, tr, br, bl] = self.radii;

        // Corner quadrants: distance to the corner circle.
        if px < left + tl && py < top + tl {
            return tl - distance_q8(px - (left + tl), py - (top + tl));
        }
        if px > right - tr && py < top + tr {
            return tr - distance_q8(px - (right - tr), py - (top + tr));
        }
        if px > right - br && py > bottom - br {
            return br - distance_q8(px - (right - br), py - (bottom - br));
        }
        if px < left + bl && py > bottom - bl {
            return bl - distance_q8(px - (left + bl), py - (bottom - bl));
        }

        // Straight edges, including their continuation outside the shape.
        if px < left + tl && py >= top + tl && py <= bottom - bl {
            return px - left;
        }
        if px > right - tr && py >= top + tr && py <= bottom - br {
            return right - px;
        }
        if py < top + tl && px >= left + tl && px <= right - tr {
            return py - top;
        }
        if py > bottom - br && px >= left + bl && px <= right - br {
            return bottom - py;
        }

        // Central box: nearest straight edge.
        (px - left).min(right - px).min(py - top).min(bottom - py)
    }
}

pub(crate) fn clamp_coord(value: i64) -> i64 {
    value.clamp(-COORD_LIMIT_PX, COORD_LIMIT_PX)
}

pub(crate) fn usize_to_i64_sat(value: usize) -> i64 {
    if value > i64::MAX as usize {
        i64::MAX
    } else {
        value as i64
    }
}

/// Pixel coverage in 0..=256 for a signed distance in Q8.8 pixels.
///
/// The transition is one pixel wide and centred on the edge (`sd == 0` gives
/// half coverage). `256` means fully covered.
pub(crate) fn coverage_256(signed_distance_q8: i64) -> u16 {
    signed_distance_q8.saturating_add(128).clamp(0, 256) as u16
}

/// Convert a 0..=256 coverage to the 0..=255 alpha scale.
pub(crate) fn coverage_to_u8(coverage: u16) -> u8 {
    if coverage >= 256 { 255 } else { coverage as u8 }
}

/// Smooth 0..=1 curve in Q16 for `t` in 0..=65536: `3t^2 - 2t^3`.
pub(crate) fn smoothstep_q16(t: u64) -> u64 {
    let t = t.min(65536);
    let t2 = (t * t + 32768) >> 16;
    let three_minus_two_t = 196_608u64.saturating_sub(2 * t);
    ((t2 * three_minus_two_t + 32768) >> 16).min(65536)
}

/// Approximate blurred-shadow coverage in 0..=256.
///
/// With a non-zero blur the outline has half coverage, the shadow reaches
/// full strength half a blur inside and fades to zero half a blur outside.
/// A zero blur degrades to a one-pixel anti-aliased hard edge.
pub(crate) fn shadow_coverage_256(signed_distance_q8: i64, blur: u16) -> u16 {
    if blur == 0 {
        return coverage_256(signed_distance_q8);
    }
    let blur_q8 = blur as i64 * Q8_ONE;
    let u = signed_distance_q8
        .saturating_neg()
        .saturating_add(blur_q8 / 2);
    let t = if u <= 0 {
        0
    } else if u >= blur_q8 {
        65536
    } else {
        ((u as u64 * 65536 + (blur_q8 / 2) as u64) / blur_q8 as u64).min(65536)
    };
    let falloff = smoothstep_q16(t);
    let keep = 65536 - falloff;
    ((keep * 256 + 32768) >> 16) as u16
}

fn distance_q8(dx: i64, dy: i64) -> i64 {
    let ax = dx.unsigned_abs();
    let ay = dy.unsigned_abs();
    // Both components are bounded by roughly 2 * COORD_LIMIT_PX * 256.
    let squared = ax * ax + ay * ay;
    isqrt_u64(squared) as i64
}

/// Floor of the integer square root.
pub(crate) fn isqrt_u64(value: u64) -> u64 {
    if value < 2 {
        return value;
    }
    let bits = 64 - value.leading_zeros();
    let mut x = 1u64 << bits.div_ceil(2);
    loop {
        let next = (x + value / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_sqrt_is_exact_floor() {
        for value in [0u64, 1, 2, 3, 4, 8, 9, 15, 16, 17, 1_000_000, u64::MAX] {
            let root = isqrt_u64(value);
            assert!(root * root <= value, "{value}: {root}");
            assert!(
                (root + 1).checked_mul(root + 1).is_none_or(|sq| sq > value),
                "{value}: {root}"
            );
        }
    }

    #[test]
    fn coverage_endpoints_and_midpoint() {
        assert_eq!(coverage_256(-1000), 0);
        assert_eq!(coverage_256(-128), 0);
        assert_eq!(coverage_256(-127), 1);
        assert_eq!(coverage_256(0), 128);
        assert_eq!(coverage_256(128), 256);
        assert_eq!(coverage_256(1000), 256);
        assert_eq!(coverage_to_u8(256), 255);
        assert_eq!(coverage_to_u8(185), 185);
    }

    #[test]
    fn shadow_falloff_is_monotonic_and_bounded() {
        let blur = 12u16;
        assert_eq!(shadow_coverage_256(100 * 256, blur), 256);
        assert_eq!(shadow_coverage_256(6 * 256, blur), 256);
        assert_eq!(shadow_coverage_256(0, blur), 128);
        assert!(shadow_coverage_256(-256, blur) < 128);
        assert!(shadow_coverage_256(-512, blur) < shadow_coverage_256(-256, blur));
        assert_eq!(shadow_coverage_256(-6 * 256, blur), 0);
        assert_eq!(shadow_coverage_256(-100 * 256, blur), 0);
    }

    #[test]
    fn smoothstep_endpoints_and_midpoint() {
        assert_eq!(smoothstep_q16(0), 0);
        assert_eq!(smoothstep_q16(32768), 32768);
        assert_eq!(smoothstep_q16(65536), 65536);
        assert_eq!(smoothstep_q16(999_999), 65536);
    }
}
