//! Rectangles and rounded-corner radii.

/// An axis-aligned rectangle using half-open pixel extents
/// (`x..x+w`, `y..y+h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge.
    pub x: usize,
    /// Top edge.
    pub y: usize,
    /// Width in pixels.
    pub w: usize,
    /// Height in pixels.
    pub h: usize,
}

impl Rect {
    /// Build a rectangle.
    pub const fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }

    /// A rectangle with zero width or height.
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Exclusive right edge, saturating instead of overflowing.
    pub const fn right(&self) -> usize {
        self.x.saturating_add(self.w)
    }

    /// Exclusive bottom edge, saturating instead of overflowing.
    pub const fn bottom(&self) -> usize {
        self.y.saturating_add(self.h)
    }

    /// Area in pixels, saturating instead of overflowing.
    pub const fn area(&self) -> usize {
        self.w.saturating_mul(self.h)
    }

    /// True when `(x, y)` lies inside the half-open rectangle.
    pub const fn contains(&self, x: usize, y: usize) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    /// Overlap of two rectangles. Disjoint or empty rectangles yield an
    /// empty rectangle.
    pub fn intersect(&self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::new(0, 0, 0, 0);
        }
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            Self::new(0, 0, 0, 0)
        } else {
            Self::new(x, y, right - x, bottom - y)
        }
    }

    /// Smallest rectangle containing both inputs.
    pub fn union(&self, other: &Self) -> Self {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(
            x,
            y,
            self.right().max(other.right()).saturating_sub(x),
            self.bottom().max(other.bottom()).saturating_sub(y),
        )
    }

    /// Shrink all four sides by up to `amount`, never past empty.
    pub fn inset(&self, amount: usize) -> Self {
        let dx = amount.min(self.w / 2);
        let dy = amount.min(self.h / 2);
        Self::new(
            self.x.saturating_add(dx),
            self.y.saturating_add(dy),
            self.w.saturating_sub(dx * 2),
            self.h.saturating_sub(dy * 2),
        )
    }
}

/// Per-corner radii: top-left, top-right, bottom-right, bottom-left.
///
/// Values are normalised against the target rectangle before drawing so
/// adjacent corner arcs never overlap: every adjacent pair is scaled down
/// uniformly when its sum exceeds the corresponding edge. Pathological
/// radii are capped to `2^30` pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CornerRadii {
    /// Top-left radius in pixels.
    pub top_left: usize,
    /// Top-right radius in pixels.
    pub top_right: usize,
    /// Bottom-right radius in pixels.
    pub bottom_right: usize,
    /// Bottom-left radius in pixels.
    pub bottom_left: usize,
}

impl CornerRadii {
    const MAX_RADIUS: u128 = 1 << 30;

    /// One radius for all four corners.
    pub const fn all(radius: usize) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    /// Four independent corner radii in CSS order: TL, TR, BR, BL.
    pub const fn new(
        top_left: usize,
        top_right: usize,
        bottom_right: usize,
        bottom_left: usize,
    ) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    /// Scale all radii down together if adjacent arcs would overlap `rect`.
    pub fn normalized(self, rect: Rect) -> Self {
        self.normalized_for_size(rect.w, rect.h)
    }

    pub(crate) fn normalized_for_size(self, width: usize, height: usize) -> Self {
        normalize_radii(self, width as u128, height as u128)
    }

    pub(crate) fn normalized_for_u64_size(self, width: u64, height: u64) -> Self {
        normalize_radii(self, width as u128, height as u128)
    }
}

fn normalize_radii(radii: CornerRadii, width: u128, height: u128) -> CornerRadii {
    if width == 0 || height == 0 {
        return CornerRadii::default();
    }
    let cap = width.min(height).min(CornerRadii::MAX_RADIUS);
    let mut r = [
        (radii.top_left as u128).min(cap),
        (radii.top_right as u128).min(cap),
        (radii.bottom_right as u128).min(cap),
        (radii.bottom_left as u128).min(cap),
    ];

    // CSS-style uniform scale: find the smallest ratio edge / adjacent sum.
    // With each radius <= 2^30 and edge <= 2^64, every cross product below
    // fits comfortably in u128.
    let mut num: u128 = 1;
    let mut den: u128 = 1;
    let pairs = [
        (r[0] + r[1], width),
        (r[2] + r[3], width),
        (r[0] + r[3], height),
        (r[1] + r[2], height),
    ];
    for (sum, edge) in pairs {
        if sum > edge && edge * den < num * sum {
            num = edge;
            den = sum;
        }
    }
    if num < den {
        for value in &mut r {
            *value = (*value * num) / den;
        }
    }
    CornerRadii::new(r[0] as usize, r[1] as usize, r[2] as usize, r[3] as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_geometry_and_intersection() {
        let a = Rect::new(2, 3, 10, 8);
        assert_eq!((a.right(), a.bottom(), a.area()), (12, 11, 80));
        assert!(a.contains(2, 3));
        assert!(a.contains(11, 10));
        assert!(!a.contains(12, 10));
        assert!(!a.contains(2, 11));

        let b = Rect::new(8, 7, 10, 10);
        assert_eq!(a.intersect(&b), Rect::new(8, 7, 4, 4));
        assert_eq!(a.union(&b), Rect::new(2, 3, 16, 14));
        assert!(a.intersect(&Rect::new(20, 20, 5, 5)).is_empty());
        assert_eq!(a.inset(2), Rect::new(4, 5, 6, 4));
        assert_eq!(a.inset(100), Rect::new(7, 7, 0, 0));
    }

    #[test]
    fn rect_saturates_on_huge_coordinates() {
        let huge = Rect::new(usize::MAX - 3, usize::MAX - 4, 100, 200);
        assert_eq!(huge.right(), usize::MAX);
        assert_eq!(huge.bottom(), usize::MAX);
        assert!(huge.intersect(&Rect::new(0, 0, 16, 16)).is_empty());
        assert_eq!(Rect::new(10, 10, 0, 0).area(), 0);
    }

    #[test]
    fn corner_radii_normalize_uniformly() {
        let rect = Rect::new(0, 0, 20, 12);
        // Uniform scale is min(20/200, 12/200) = 3/50, so 100 -> 6.
        assert_eq!(CornerRadii::all(100).normalized(rect), CornerRadii::all(6));
        assert_eq!(
            CornerRadii::new(20, 20, 20, 0).normalized(rect),
            CornerRadii::new(6, 6, 6, 0)
        );
        assert_eq!(
            CornerRadii::all(usize::MAX).normalized(Rect::new(0, 0, 0, 0)),
            CornerRadii::default()
        );
    }

    #[test]
    fn normalized_adjacent_sums_never_exceed_edges() {
        let rect = Rect::new(0, 0, 37, 19);
        let r = CornerRadii::new(55, 40, 31, 27).normalized(rect);
        assert!(r.top_left + r.top_right <= 37);
        assert!(r.bottom_right + r.bottom_left <= 37);
        assert!(r.top_left + r.bottom_left <= 19);
        assert!(r.top_right + r.bottom_right <= 19);
    }
}
