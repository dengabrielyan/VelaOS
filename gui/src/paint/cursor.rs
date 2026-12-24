//! Bake a small anti-aliased pointer at compile time. Both paths and the
//! shadow are contained in the cursor damage rectangle, including the tip.
use super::{alpha_mul, theme, Color, Painter, Point, WHITE};
use theme::{CURSOR_H as H, CURSOR_W as W};

type Path = [(i32, i32); 7];
// Positions in sixteenths of a pixel, clockwise from the hotspot.
const OUTER: Path = [
    (2, 1),
    (186, 179),
    (113, 179),
    (149, 259),
    (91, 284),
    (55, 205),
    (2, 258),
];
const INNER: Path = [
    (21, 46),
    (139, 160),
    (84, 160),
    (124, 249),
    (100, 259),
    (61, 172),
    (21, 212),
];

const fn inside(path: &Path, x: i32, y: i32) -> bool {
    let mut hit = false;
    let (mut ax, mut ay) = path[path.len() - 1];
    let mut i = 0;
    while i < path.len() {
        let (bx, by) = path[i];
        if (ay > y) != (by > y) {
            let cross = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
            if (cross > 0) == (by > ay) {
                hit = !hit;
            }
        }
        ax = bx;
        ay = by;
        i += 1;
    }
    hit
}

// Coverage and the fraction of covered area that is white. Compositing the
// two together avoids a dark rim where the outline and fill meet.
const fn rasterize() -> [[(u8, u8); W]; H] {
    let mut result = [[(0, 0); W]; H];
    let mut i = 0;
    while i < W * H {
        let (mut total, mut white) = (0, 0);
        let mut s = 0;
        while s < 64 {
            let x = (i % W) as i32 * 16 + (s % 8) * 2 + 1;
            let y = (i / W) as i32 * 16 + (s / 8) * 2 + 1;
            if inside(&OUTER, x, y) {
                total += 1;
                white += inside(&INNER, x, y) as i32;
            }
            s += 1;
        }
        if total > 0 {
            result[i / W][i % W] = (
                ((total * 255 + 32) / 64) as u8,
                ((white * 255 + total / 2) / total) as u8,
            );
        }
        i += 1;
    }
    result
}

static ARROW: [[(u8, u8); W]; H] = rasterize();

pub(super) fn paint_cursor(p: &mut Painter, at: Point) {
    let rect = crate::geom::cursor_rect(at);
    if !rect.intersects(&p.clip()) {
        return;
    }
    let ink = Color::from_hex(0x131c31);
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, &(alpha, fill)) in row.iter().enumerate() {
            let (x, y) = (rect.x + dx, rect.y + dy);
            if dy > 0 && alpha < 255 {
                let above = &ARROW[dy - 1];
                let shadow = (above[dx].0 as u16 + above[dx.saturating_sub(1)].0 as u16) / 2;
                p.pixel_alpha(x, y, theme::SHADOW, alpha_mul(shadow as u8, 88));
            }
            if alpha != 0 {
                p.pixel_alpha(x, y, theme::lerp(ink, WHITE, fill as u32), alpha);
            }
        }
    }
}

#[test]
fn pointer_has_a_soft_edge_and_a_solid_core() {
    let pixels = ARROW.iter().flatten();
    assert!(pixels.clone().filter(|&&(a, _)| a > 0 && a < 255).count() > 24);
    assert!(pixels.clone().any(|&(a, w)| a == 255 && w == 255));
    assert!(pixels.clone().any(|&(a, w)| a == 255 && w > 0 && w < 255));
}
