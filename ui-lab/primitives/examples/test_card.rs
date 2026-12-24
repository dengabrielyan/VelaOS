//! Renders a visual test card for the RustOS UI primitives to a PPM image.
//!
//! Run with `cargo run --example test_card` from the crate directory. The
//! output is a binary P6 PPM using the surface's BGRX words converted to RGB.

use rustos_ui_primitives::{AlphaMask, CornerRadii, Rect, Rgb, Rgba, Shadow, Surface};

const WIDTH: usize = 960;
const HEIGHT: usize = 600;

const CARD_BG: u32 = 0x131d2e;
const CARD_BORDER: u32 = 0x2b3b56;
const TEXT_BRIGHT: u32 = 0xe8f0ff;
const TEXT_LABEL: u32 = 0xc9d9f3;
const TEXT_DIM: u32 = 0x8ea7cb;

fn opaque(hex: u32) -> Rgba {
    Rgba::from_rgb_hex(hex, 255)
}

fn alpha(hex: u32, a: u8) -> Rgba {
    Rgba::from_rgb_hex(hex, a)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "test-card.ppm".to_string());

    let mut words = vec![0u32; WIDTH * HEIGHT];
    {
        let mut surface = Surface::from_buffer(&mut words, WIDTH, HEIGHT)
            .expect("test-card buffer matches dimensions");
        draw_card(&mut surface);
    }
    write_ppm(&path, &words, WIDTH, HEIGHT)?;
    println!("wrote {path} ({WIDTH}x{HEIGHT}, P6)");
    Ok(())
}

fn draw_card(surface: &mut Surface<'_>) {
    draw_background(surface);
    draw_header(surface);
    draw_window(surface);
}

fn draw_background(surface: &mut Surface<'_>) {
    let full = Rect::new(0, 0, WIDTH, HEIGHT);
    surface.fill_vertical_gradient(full, opaque(0x070c17), opaque(0x17253d));
    // A translucent diagonal tint demonstrates linear gradients with alpha.
    surface.fill_linear_gradient(
        full,
        (0, 0),
        (WIDTH as i32, HEIGHT as i32),
        Rgba::new(52, 116, 255, 0),
        Rgba::new(176, 78, 238, 28),
    );
    // Soft ambient capsules in the margins.
    surface.fill_rounded_rect(
        Rect::new(708, 16, 220, 40),
        CornerRadii::all(20),
        Rgba::new(63, 111, 220, 18),
    );
    surface.fill_rounded_rect(
        Rect::new(24, 536, 176, 44),
        CornerRadii::all(22),
        Rgba::new(45, 178, 190, 14),
    );
}

fn draw_header(surface: &mut Surface<'_>) {
    draw_text(
        surface,
        "RUSTOS UI PRIMITIVES",
        64,
        24,
        2,
        opaque(TEXT_BRIGHT),
    );
    draw_text(
        surface,
        "FIXED POINT / BGRX / NO STD",
        66,
        47,
        1,
        opaque(TEXT_DIM),
    );

    let tag = Rect::new(792, 25, 104, 22);
    surface.fill_rounded_rect_bordered(
        tag,
        CornerRadii::all(11),
        Rgba::new(32, 51, 82, 230),
        1,
        Rgba::new(87, 120, 168, 220),
    );
    draw_text(surface, "960 X 600", 808, 33, 1, opaque(0xb9d0f3));
}

fn draw_window(surface: &mut Surface<'_>) {
    let window = Rect::new(64, 72, 832, 464);
    let radius = CornerRadii::all(22);

    surface.fill_drop_shadow(
        window,
        radius,
        Shadow::new(0, 12, 28, Rgba::new(0, 0, 0, 175)),
    );
    surface.fill_rounded_rect(window, radius, opaque(0x0e1625));

    let titlebar = Rect::new(64, 72, 832, 56);
    let title_radii = CornerRadii::new(22, 22, 0, 0);
    // The top 22px hold the rounded corners; below that the band is a
    // full-width rectangle, where a vertical gradient can run edge to edge.
    surface.fill_rounded_rect(titlebar, title_radii, opaque(0x22344f));
    surface.fill_vertical_gradient(
        Rect::new(64, 94, 832, 34),
        opaque(0x22344f),
        opaque(0x17243a),
    );

    surface.fill_rect(Rect::new(65, 127, 830, 1), opaque(0x2d3e5b));

    draw_text(
        surface,
        "COMPOSITOR TEST CARD",
        92,
        91,
        2,
        opaque(TEXT_BRIGHT),
    );
    draw_text(
        surface,
        "AA / SHADOWS / MASKS / GRADIENTS",
        94,
        112,
        1,
        opaque(TEXT_DIM),
    );

    let dots = [(830, 0xf87171), (852, 0xfbbf24), (874, 0x4ade80)];
    for (x, color) in dots {
        let dot = Rect::new(x, 92, 14, 14);
        surface.fill_rounded_rect(dot, CornerRadii::all(7), opaque(color));
        surface.stroke_rounded_rect(dot, CornerRadii::all(7), 1, Rgba::new(0, 0, 0, 70));
    }

    surface.stroke_rounded_rect(window, radius, 1, opaque(0x40557a));

    draw_gradients_card(surface);
    draw_rounded_card(surface);
    draw_shadow_card(surface);
    draw_palette_card(surface);
}

fn draw_gradients_card(surface: &mut Surface<'_>) {
    let card = Rect::new(92, 144, 238, 172);
    draw_panel(surface, card, "GRADIENTS");

    draw_gradient_chip(
        surface,
        Rect::new(108, 186, 206, 29),
        GradientKind::Horizontal,
        Rgba::from_rgb_hex(0x38bdf8, 255),
        Rgba::from_rgb_hex(0x8b5cf6, 255),
    );
    draw_gradient_chip(
        surface,
        Rect::new(108, 223, 206, 29),
        GradientKind::Vertical,
        Rgba::from_rgb_hex(0x34d399, 255),
        Rgba::from_rgb_hex(0x0ea5e9, 255),
    );
    draw_gradient_chip(
        surface,
        Rect::new(108, 260, 206, 29),
        GradientKind::Diagonal,
        Rgba::from_rgb_hex(0xfde047, 255),
        Rgba::from_rgb_hex(0xfb7185, 255),
    );
}

enum GradientKind {
    Horizontal,
    Vertical,
    Diagonal,
}

fn draw_gradient_chip(
    surface: &mut Surface<'_>,
    rect: Rect,
    kind: GradientKind,
    from: Rgba,
    to: Rgba,
) {
    surface.fill_rounded_rect(rect, CornerRadii::all(8), opaque(0x22324a));
    // Inset 3px fits inside the radius-8 corner arc, keeping the gradient's
    // rectangular clip visually inside the rounded frame.
    let inner = Rect::new(rect.x + 3, rect.y + 3, rect.w - 6, rect.h - 6);
    match kind {
        GradientKind::Horizontal => surface.fill_horizontal_gradient(inner, from, to),
        GradientKind::Vertical => surface.fill_vertical_gradient(inner, from, to),
        GradientKind::Diagonal => surface.fill_linear_gradient(
            inner,
            (inner.x as i32, (inner.y + inner.h) as i32),
            ((inner.x + inner.w) as i32, inner.y as i32),
            from,
            to,
        ),
    }
}

fn draw_rounded_card(surface: &mut Surface<'_>) {
    let card = Rect::new(346, 144, 270, 172);
    draw_panel(surface, card, "ROUNDED + BORDER");

    let tiles = [
        (
            Rect::new(362, 186, 46, 46),
            CornerRadii::default(),
            0x2dd4bf,
            0x99f6e4,
        ),
        (
            Rect::new(422, 186, 46, 46),
            CornerRadii::all(10),
            0x3b82f6,
            0xbfdbfe,
        ),
        (
            Rect::new(482, 186, 46, 46),
            CornerRadii::all(23),
            0xec4899,
            0xfbcfe8,
        ),
        (
            Rect::new(542, 186, 46, 46),
            CornerRadii::new(16, 0, 16, 0),
            0xf59e0b,
            0xfde68a,
        ),
    ];
    for (rect, radii, fill, border) in tiles {
        surface.fill_rounded_rect_bordered(rect, radii, opaque(fill), 1, opaque(border));
    }

    // Two overlapping translucent circles show per-pixel alpha-over.
    surface.fill_rounded_rect_bordered(
        Rect::new(382, 252, 42, 42),
        CornerRadii::all(21),
        alpha(0x22d3ee, 170),
        1,
        alpha(0xa5f3fc, 190),
    );
    surface.fill_rounded_rect_bordered(
        Rect::new(406, 252, 42, 42),
        CornerRadii::all(21),
        alpha(0xec4899, 170),
        1,
        alpha(0xfbcfe8, 190),
    );
    surface.fill_rounded_rect_bordered(
        Rect::new(464, 256, 118, 34),
        CornerRadii::all(17),
        alpha(0xf59e0b, 72),
        1,
        alpha(0xfbbf24, 220),
    );
    // A small opaque pill sits inside the translucent capsule.
    surface.fill_rounded_rect(
        Rect::new(478, 266, 58, 14),
        CornerRadii::all(7),
        opaque(0xfde68a),
    );
}

fn draw_shadow_card(surface: &mut Surface<'_>) {
    let card = Rect::new(628, 144, 238, 172);
    draw_panel(surface, card, "SHADOW + MASK");

    let stage = Rect::new(644, 184, 206, 72);
    surface.fill_rounded_rect(stage, CornerRadii::all(10), opaque(0x1c2b43));
    surface.stroke_rounded_rect(stage, CornerRadii::all(10), 1, opaque(0x304461));

    // Analytic soft shadows behind two bright tiles.
    let tile_a = Rect::new(660, 194, 86, 46);
    surface.fill_drop_shadow(
        tile_a,
        CornerRadii::all(12),
        Shadow::new(6, 8, 16, Rgba::new(0, 0, 0, 180)),
    );
    surface.fill_rounded_rect_bordered(
        tile_a,
        CornerRadii::all(12),
        opaque(0xf1f5ff),
        1,
        opaque(0xcbd7ef),
    );

    let tile_b = Rect::new(764, 204, 68, 36);
    surface.fill_drop_shadow(
        tile_b,
        CornerRadii::all(18),
        Shadow::new(4, 8, 12, Rgba::new(0, 0, 0, 155)),
    );
    surface.fill_rounded_rect_bordered(
        tile_b,
        CornerRadii::all(18),
        opaque(0xfbbf24),
        1,
        opaque(0xfde68a),
    );

    // AlphaMask rounded fill -> exact separable box blur -> mask composite.
    let mut mask_bytes = [0u8; 206 * 24];
    {
        let mut mask = AlphaMask::from_buffer(&mut mask_bytes, 206, 24).unwrap();
        mask.fill_rounded_rect(Rect::new(0, 0, 206, 24), CornerRadii::all(12), 255);
        let mut scratch = [0u8; 206 * 24];
        assert!(mask.blur_box(3, &mut scratch));
    }
    let mask = AlphaMask::from_buffer(&mut mask_bytes, 206, 24).unwrap();
    surface.draw_mask(644, 272, &mask, Rgba::new(56, 189, 248, 225));
}

fn draw_palette_card(surface: &mut Surface<'_>) {
    let card = Rect::new(92, 332, 774, 172);
    draw_panel(surface, card, "ALPHA OVER + PALETTE");
    draw_text(surface, "RGB / RGBA", 784, 351, 1, opaque(TEXT_DIM));

    let palette = [
        0xf8fafc, 0x94a3b8, 0xef4444, 0xf97316, 0xfacc15, 0x84cc16, 0x22c55e, 0x14b8a6, 0x38bdf8,
        0x3b82f6, 0x8b5cf6, 0xec4899,
    ];
    for (index, color) in palette.into_iter().enumerate() {
        let rect = Rect::new(108 + index * 62, 378, 50, 50);
        surface.fill_rounded_rect_bordered(
            rect,
            CornerRadii::all(12),
            opaque(color),
            1,
            Rgba::new(255, 255, 255, 64),
        );
    }

    // Overlapping translucent capsules over the card background.
    let capsules = [
        (108u32, 0xef4444u32),
        (188, 0xf59e0b),
        (268, 0x22d3ee),
        (348, 0x8b5cf6),
    ];
    for (x, color) in capsules {
        surface.fill_rounded_rect_bordered(
            Rect::new(x as usize, 446, 150, 40),
            CornerRadii::all(20),
            alpha(color, 142),
            1,
            alpha(0xffffff, 90),
        );
    }

    // Rounded frame around a horizontal gradient inset.
    let frame = Rect::new(520, 446, 330, 40);
    surface.fill_rounded_rect(frame, CornerRadii::all(16), opaque(0x22324a));
    surface.fill_horizontal_gradient(
        Rect::new(526, 452, 318, 28),
        opaque(0x34d399),
        opaque(0x60a5fa),
    );
}

fn draw_panel(surface: &mut Surface<'_>, rect: Rect, title: &str) {
    let radii = CornerRadii::all(16);
    surface.fill_rounded_rect(rect, radii, opaque(CARD_BG));
    surface.stroke_rounded_rect(rect, radii, 1, opaque(CARD_BORDER));
    draw_text(
        surface,
        title,
        rect.x + 16,
        rect.y + 14,
        2,
        opaque(TEXT_LABEL),
    );
}

// ---------------------------------------------------------------------------
// Minimal 5x7 bitmap font for headings (only glyphs used by the test card).
// ---------------------------------------------------------------------------

fn glyph(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'B' => [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
        'C' => [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
        'D' => [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e],
        'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
        'F' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10],
        'G' => [0x0e, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0f],
        'H' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'I' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x1f],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0c],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
        'M' => [0x11, 0x1b, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'P' => [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10],
        'Q' => [0x0e, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0d],
        'R' => [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11],
        'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        'T' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0a],
        'X' => [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0a, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1f],
        '0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
        '1' => [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
        '2' => [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
        '3' => [0x1e, 0x01, 0x01, 0x0e, 0x01, 0x01, 0x1e],
        '4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
        '5' => [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
        '6' => [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
        '7' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
        '9' => [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
        '+' => [0x00, 0x04, 0x04, 0x1f, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x0c],
        _ => [0x00; 7],
    }
}

fn draw_text(surface: &mut Surface<'_>, text: &str, x: usize, y: usize, scale: usize, color: Rgba) {
    let mut pen = x;
    for ch in text.chars() {
        let rows = glyph(ch);
        for (row_index, row) in rows.iter().enumerate() {
            for col in 0..5 {
                if row & (1 << (4 - col)) != 0 {
                    surface.fill_rect(
                        Rect::new(pen + col * scale, y + row_index * scale, scale, scale),
                        color,
                    );
                }
            }
        }
        pen += 6 * scale;
    }
}

fn write_ppm(path: &str, words: &[u32], width: usize, height: usize) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(width * height * 3 + 32);
    bytes.extend_from_slice(format!("P6\n{width} {height}\n255\n").as_bytes());
    for &word in words {
        let rgb = Rgb::from_bgrx_word(word);
        bytes.push(rgb.r);
        bytes.push(rgb.g);
        bytes.push(rgb.b);
    }
    std::fs::write(path, bytes)
}
