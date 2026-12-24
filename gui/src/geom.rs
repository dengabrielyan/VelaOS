//! Signed points and small geometry helpers.
//!
//! Pixel rectangles come from [`rustos_console::Rect`] (unsigned, clipped to
//! the screen); mouse deltas and drag offsets are signed, so those use
//! [`Point`].

use rustos_console::Rect;

use crate::theme;

/// A signed position or delta in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    /// Build a point.
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// Component-wise addition, saturating instead of wrapping.
    pub fn saturating_add(self, other: Point) -> Point {
        Point::new(
            self.x.saturating_add(other.x),
            self.y.saturating_add(other.y),
        )
    }

    /// Clamp into `[0, max_x] x [0, max_y]` (used for the mouse cursor).
    pub fn clamp(self, max_x: i32, max_y: i32) -> Point {
        Point::new(
            self.x.max(0).min(max_x.max(0)),
            self.y.max(0).min(max_y.max(0)),
        )
    }

    /// Clamp the point itself into a rectangle.
    pub fn clamp_to_rect(self, rect: Rect) -> Point {
        Point::new(
            self.x.max(rect.x as i32).min(rect.right() as i32 - 1),
            self.y.max(rect.y as i32).min(rect.bottom() as i32 - 1),
        )
    }
}

/// An unsigned size in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub w: usize,
    pub h: usize,
}

impl Size {
    /// Build a size.
    pub const fn new(w: usize, h: usize) -> Self {
        Self { w, h }
    }
}

/// The rectangle covered by the mouse arrow when its hotspot is at `p`.
pub fn cursor_rect(p: Point) -> Rect {
    Rect::new(
        p.x.max(0) as usize,
        p.y.max(0) as usize,
        theme::CURSOR_W,
        theme::CURSOR_H,
    )
}

/// Rectangle covering both `rect` and the soft drop shadow painted around it.
/// Damage bookkeeping must use this larger rectangle: repainting only `rect`
/// leaves stale shadow pixels in VRAM after a move, raise, close or menu
/// close.
pub fn shadow_outer(rect: Rect) -> Rect {
    let extent = theme::SHADOW_EXTENT;
    Rect::new(
        rect.x.saturating_sub(extent),
        rect.y.saturating_sub(extent),
        rect.w.saturating_add(extent.saturating_mul(2)),
        rect.h.saturating_add(extent.saturating_mul(2)),
    )
}

/// True when `point` lies inside `rect`.
pub fn contains(rect: Rect, point: Point) -> bool {
    point.x >= rect.x as i32
        && point.y >= rect.y as i32
        && point.x < rect.right() as i32
        && point.y < rect.bottom() as i32
}

/// Shrink a rectangle by `amount` on every side (never below empty).
pub fn inset(rect: Rect, amount: usize) -> Rect {
    let amount = amount.min(rect.w / 2).min(rect.h / 2);
    Rect::new(
        rect.x + amount,
        rect.y + amount,
        rect.w.saturating_sub(amount * 2),
        rect.h.saturating_sub(amount * 2),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_clamps_into_screen() {
        assert_eq!(Point::new(-5, 900).clamp(1279, 799), Point::new(0, 799));
        assert_eq!(Point::new(10, 20).clamp(1279, 799), Point::new(10, 20));
        // A screen smaller than the cursor still yields a valid (zero) point.
        assert_eq!(Point::new(10, 20).clamp(0, 0), Point::new(0, 0));
    }

    #[test]
    fn saturating_add_does_not_wrap() {
        let p = Point::new(i32::MAX, 0).saturating_add(Point::new(10, 0));
        assert_eq!(p.x, i32::MAX);
    }

    #[test]
    fn contains_uses_half_open_bounds() {
        let r = Rect::new(10, 20, 30, 40);
        assert!(contains(r, Point::new(10, 20)));
        assert!(contains(r, Point::new(39, 59)));
        assert!(!contains(r, Point::new(40, 59)));
        assert!(!contains(r, Point::new(39, 60)));
        assert!(!contains(r, Point::new(9, 20)));
    }

    #[test]
    fn inset_never_underflows() {
        assert_eq!(inset(Rect::new(0, 0, 10, 10), 2), Rect::new(2, 2, 6, 6));
        assert_eq!(inset(Rect::new(0, 0, 4, 4), 9), Rect::new(2, 2, 0, 0));
    }

    #[test]
    fn cursor_rect_has_theme_size() {
        let r = cursor_rect(Point::new(5, 7));
        assert_eq!((r.x, r.y, r.w, r.h), (5, 7, theme::CURSOR_W, theme::CURSOR_H));
    }
}
