//! Render the 1024x768 typography contact sheet through the real blitter.
//!
//! Usage: `cargo run --release --example preview -- out.rgba`
//! Convert the raw RGBA8888 file with `png_from_raw.py` (or `make_preview.sh`).

use std::fs::File;
use std::io::Write;

use rustos_type::*;

const W: i32 = 1024;
const H: i32 = 768;

const BG_TOP: Rgb = Rgb::from_hex(0x0B1222);
const BG_BOTTOM: Rgb = Rgb::from_hex(0x1D1A34);
const HEADER_BG: Rgb = Rgb::from_hex(0x0B1322);
const HEADER_LINE: Rgb = Rgb::from_hex(0x273553);
const CARD_BG: Rgb = Rgb::from_hex(0x141B2B);
const CARD_BORDER: Rgb = Rgb::from_hex(0x2A3650);
const TITLE_BG: Rgb = Rgb::from_hex(0x1C2639);
const SHADOW: Rgb = Rgb::from_hex(0x070B14);
const TEXT: Rgb = Rgb::from_hex(0xEEF2F9);
const TEXT_SOFT: Rgb = Rgb::from_hex(0xC7D0E0);
const DIM: Rgb = Rgb::from_hex(0x8E9BB5);
const FAINT: Rgb = Rgb::from_hex(0x66738F);
const ACCENT: Rgb = Rgb::from_hex(0xE05D2A);
const ACCENT_SOFT: Rgb = Rgb::from_hex(0xFF9A5C);
const ACCENT_PALE: Rgb = Rgb::from_hex(0xFFD9C6);
const BLUE: Rgb = Rgb::from_hex(0x7CC7FF);
const GREEN: Rgb = Rgb::from_hex(0x6EE7A8);
const YELLOW: Rgb = Rgb::from_hex(0xFFD166);
const RED: Rgb = Rgb::from_hex(0xFF7B72);
const CYAN: Rgb = Rgb::from_hex(0x5FD7FF);
const TERM_BG: Rgb = Rgb::from_hex(0x090D14);
const TERM_DIM: Rgb = Rgb::from_hex(0x8F9DB8);
const TERM_BORDER: Rgb = Rgb::from_hex(0x6478A0);
const CLOSE_BG: Rgb = Rgb::from_hex(0x9B2D2D);
const CLOSE_FG: Rgb = Rgb::from_hex(0xFFE3E3);
const BUTTON_BG: Rgb = Rgb::from_hex(0x24304A);
const BUTTON_TOP: Rgb = Rgb::from_hex(0x38496A);
const BUTTON_BOTTOM: Rgb = Rgb::from_hex(0x1A2337);
const FIELD_BG: Rgb = Rgb::from_hex(0x1D2A42);
const FIELD_BORDER: Rgb = Rgb::from_hex(0x3C5684);

fn put(c: &mut RgbaCanvas<'_>, face: &Face, x: i32, y: i32, text: &str, color: Rgb) -> i32 {
    draw_text(c, face, x, y, text, color, 255)
}

fn put_a(
    c: &mut RgbaCanvas<'_>,
    face: &Face,
    x: i32,
    y: i32,
    text: &str,
    color: Rgb,
    alpha: u8,
) -> i32 {
    draw_text(c, face, x, y, text, color, alpha)
}

fn put_right(
    c: &mut RgbaCanvas<'_>,
    face: &Face,
    right: i32,
    y: i32,
    text: &str,
    color: Rgb,
) -> i32 {
    let x = right - measure_text(face, text);
    put(c, face, x, y, text, color)
}

fn card(c: &mut RgbaCanvas<'_>, x: i32, y: i32, w: i32, h: i32, fill: Rgb) {
    c.fill_rect(x + 3, y + 4, w, h, SHADOW);
    c.fill_rect(x, y, w, h, CARD_BORDER);
    c.fill_rect(x + 1, y + 1, w - 2, h - 2, fill);
}

fn window(
    c: &mut RgbaCanvas<'_>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    title: &str,
    body_bg: Rgb,
) {
    card(c, x, y, w, h, body_bg);
    c.fill_rect(x + 1, y + 1, w - 2, 28, TITLE_BG);
    c.fill_rect(x + 1, y + 29, w - 2, 1, CARD_BORDER);
    put(c, &SANS_SEMIBOLD_12, x + 12, y + 6, title, TEXT);
    let bx = x + w - 12 - 16;
    let by = y + 6;
    c.fill_rect(bx, by, 16, 16, CLOSE_BG);
    let close_w = measure_text(&SANS_12, "×");
    put(c, &SANS_12, bx + (16 - close_w) / 2, by - 1, "×", CLOSE_FG);
}

fn section(c: &mut RgbaCanvas<'_>, x: i32, y: i32, w: i32, h: i32, title: &str) {
    card(c, x, y, w, h, CARD_BG);
    c.fill_rect(x + 16, y + 15, 3, 17, ACCENT);
    put(c, &SANS_SEMIBOLD_14, x + 26, y + 12, title, TEXT);
}

fn draw_background(c: &mut RgbaCanvas<'_>) {
    for y in 0..H {
        let t = ((y * 255) / (H - 1)) as u8;
        let color = blend_over(BG_TOP, BG_BOTTOM, t);
        c.fill_rect(0, y, W, 1, color);
    }
    c.fill_rect(0, 0, W, 80, HEADER_BG);
    c.fill_rect(0, 0, W, 2, ACCENT);
    c.fill_rect(0, 80, W, 1, HEADER_LINE);
}

fn draw_header(c: &mut RgbaCanvas<'_>) {
    c.fill_rect(24, 24, 32, 32, ACCENT);
    let rw = measure_text(&SANS_SEMIBOLD_20, "R");
    put(c, &SANS_SEMIBOLD_20, 24 + (32 - rw) / 2, 25, "R", Rgb::from_hex(0x1C1208));
    put(c, &SANS_SEMIBOLD_20, 68, 17, "RustOS Typography Lab", TEXT);
    put(
        c,
        &SANS_12,
        68,
        46,
        "IBM Plex Sans 12 / 14 / 16 / 20 · IBM Plex Mono 12 / 13 · Regular + SemiBold",
        DIM,
    );
    put_right(c, &MONO_13, 1000, 20, "1024 × 768 · 4-bit alpha", TEXT_SOFT);
    put_right(c, &SANS_12, 1000, 46, "integer-only no_std blitter", DIM);
}

fn draw_settings_card(c: &mut RgbaCanvas<'_>) {
    window(c, 24, 92, 600, 286, "Settings — Display", CARD_BG);
    let x = 40;
    let right = 608;

    put(c, &SANS_SEMIBOLD_20, x, 134, "Display & Appearance", TEXT);
    let label_end = put(c, &SANS_SEMIBOLD_16, x, 168, "Screen resolution", TEXT_SOFT);
    put(c, &SANS_16, label_end + 14, 168, "1024 × 768 · 60 Hz", BLUE);
    put(
        c,
        &SANS_16,
        x,
        199,
        "The quick brown fox jumps over the lazy dog.",
        TEXT_SOFT,
    );
    put(
        c,
        &SANS_14,
        x,
        227,
        "Crisp IBM Plex Sans text at 12, 14, 16 and 20 px with integer alpha blending.",
        DIM,
    );
    put(
        c,
        &SANS_12,
        x,
        252,
        "0123456789 · ABCDEFGHIJKLM · abcdefghijklm · 1024×768 — captions & panel labels",
        DIM,
    );

    // Buttons, checkbox and a right-aligned arrow action.
    let by = 316;
    let bh = 30;
    c.fill_rect(x, by, 82, bh, ACCENT);
    let aw = measure_text(&SANS_SEMIBOLD_14, "Apply");
    put(c, &SANS_SEMIBOLD_14, x + (82 - aw) / 2, by + (bh - 19) / 2, "Apply", Rgb::from_hex(0x1A0D06));

    let cx = x + 92;
    c.fill_rect(cx, by, 92, bh, BUTTON_BG);
    c.fill_rect(cx, by, 92, 1, BUTTON_TOP);
    c.fill_rect(cx, by + bh - 1, 92, 1, BUTTON_BOTTOM);
    let cw = measure_text(&SANS_14, "Cancel");
    put(c, &SANS_14, cx + (92 - cw) / 2, by + (bh - 19) / 2, "Cancel", TEXT_SOFT);

    let bx = cx + 92 + 16;
    let box_y = by + (bh - 20) / 2;
    c.fill_rect(bx, box_y, 20, 20, FIELD_BG);
    c.fill_rect(bx, box_y, 20, 1, FIELD_BORDER);
    c.fill_rect(bx, box_y + 19, 20, 1, FIELD_BORDER);
    c.fill_rect(bx, box_y, 1, 20, FIELD_BORDER);
    c.fill_rect(bx + 19, box_y, 1, 20, FIELD_BORDER);
    let check_w = measure_text(&SANS_14, "✓");
    put(c, &SANS_14, bx + (20 - check_w) / 2, box_y - 1, "✓", GREEN);
    put(c, &SANS_14, bx + 28, by + (bh - 19) / 2, "Auto-apply", TEXT_SOFT);

    put_right(c, &SANS_SEMIBOLD_14, right, by + (bh - 19) / 2, "Network →", BLUE);
}

fn draw_weights_card(c: &mut RgbaCanvas<'_>) {
    section(c, 24, 392, 600, 190, "Weights & symbols");
    let label_x = 40;
    let sample_x = 126;

    put(c, &MONO_12, label_x, 438, "SANS 20", DIM);
    put(c, &SANS_20, sample_x, 432, "RustOS Desktop", TEXT);
    put(c, &SANS_SEMIBOLD_20, 300, 432, "RustOS Desktop", ACCENT_PALE);

    put(c, &MONO_12, label_x, 467, "SANS 16", DIM);
    put(
        c,
        &SANS_16,
        sample_x,
        464,
        "The quick brown fox jumps over the lazy dog.",
        TEXT_SOFT,
    );

    put(c, &MONO_12, label_x, 493, "SANS 14", DIM);
    let p = put(c, &SANS_14, sample_x, 492, "Body Regular · ", TEXT_SOFT);
    let p = put(c, &SANS_SEMIBOLD_14, p, 492, "Label SemiBold", ACCENT_SOFT);
    put(c, &SANS_14, p, 492, " · 0123456789", DIM);

    put(c, &MONO_12, label_x, 521, "SANS 12", DIM);
    put(
        c,
        &SANS_12,
        sample_x,
        520,
        "· — – × … → ← ↑ ↓ ❯ • ° ✓  Symbols at 12 px with crisp grayscale edges",
        TEXT_SOFT,
    );

    put(c, &MONO_12, label_x, 547, "COLOR", DIM);
    let mut p = sample_x;
    let y = 546;
    p = put(c, &SANS_SEMIBOLD_14, p, y, "✓ Saved", GREEN) + 18;
    p = put(c, &SANS_SEMIBOLD_14, p, y, "→ Next", BLUE) + 18;
    p = put(c, &SANS_SEMIBOLD_14, p, y, "• Info", YELLOW) + 18;
    p = put(c, &SANS_SEMIBOLD_14, p, y, "× Error", RED) + 18;
    put(c, &SANS_SEMIBOLD_14, p, y, "— Dim", DIM);
}

fn draw_alpha_card(c: &mut RgbaCanvas<'_>) {
    section(c, 24, 596, 600, 142, "Tint & alpha blending");
    put(c, &SANS_16, 40, 636, "Opaque 255", TEXT);
    put_a(c, &SANS_16, 230, 636, "Alpha 160", TEXT_SOFT, 160);
    put(c, &SANS_16, 410, 636, "Accent tint", ACCENT_SOFT);
    put(
        c,
        &SANS_14,
        40,
        668,
        "One 4-bit coverage mask, tinted to any RGB colour and scaled by alpha with integer math.",
        DIM,
    );
    put(
        c,
        &MONO_12,
        40,
        696,
        "blend = (dst×(255-a) + src×a + 127) / 255 · cover = nibble×17",
        FAINT,
    );
}

fn draw_terminal_card(c: &mut RgbaCanvas<'_>) {
    window(c, 640, 92, 360, 358, "Terminal — rustos@plex", TERM_BG);
    let x0 = 656;
    let y0 = 130;
    let cell = 8;
    let row = 18;

    let outer = 38usize;
    let top = format!("╔{}╗", "═".repeat(outer));
    let mid = format!("╠{}╣", "═".repeat(outer));
    let bottom = format!("╚{}╝", "═".repeat(outer));

    let row_y = |i: i32| y0 + i * row;
    put(c, &MONO_13, x0, row_y(0), &top, TERM_BORDER);

    // Row 1: prompt and command.
    let y = row_y(1);
    put(c, &MONO_13, x0, y, "║", TERM_BORDER);
    put(c, &MONO_13, x0 + 39 * cell, y, "║", TERM_BORDER);
    let p = put(c, &MONO_SEMIBOLD_13, x0 + 2 * cell, y, "rustos> ", CYAN);
    put(c, &MONO_13, p, y, "uname -a", TEXT);

    // Row 2: OS banner.
    let y = row_y(2);
    put(c, &MONO_13, x0, y, "║", TERM_BORDER);
    put(c, &MONO_13, x0 + 39 * cell, y, "║", TERM_BORDER);
    let p = put(c, &MONO_SEMIBOLD_13, x0 + 2 * cell, y, "RustOS 0.1", GREEN);
    put(c, &MONO_13, p, y, " · x86_64 · 1024×768", TEXT_SOFT);

    put(c, &MONO_13, x0, row_y(3), &mid, TERM_BORDER);

    // Row 4: system info heading with the synthesized prompt chevron.
    let y = row_y(4);
    put(c, &MONO_13, x0, y, "║", TERM_BORDER);
    put(c, &MONO_13, x0 + 39 * cell, y, "║", TERM_BORDER);
    let p = put(c, &MONO_SEMIBOLD_13, x0 + 2 * cell, y, "❯ ", ACCENT_SOFT);
    put(c, &MONO_SEMIBOLD_13, p, y, "system_info", TEXT);

    let fields = [
        ("kernel    ", "rustos-0.1"),
        ("display   ", "1024×768 × 24-bit"),
        ("fonts     ", "IBM Plex Sans / Mono"),
    ];
    for (i, (label, value)) in fields.iter().enumerate() {
        let y = row_y(5 + i as i32);
        put(c, &MONO_13, x0, y, "║", TERM_BORDER);
        put(c, &MONO_13, x0 + 39 * cell, y, "║", TERM_BORDER);
        let p = put(c, &MONO_13, x0 + 2 * cell, y, label, TERM_DIM);
        put(c, &MONO_13, p, y, value, TEXT_SOFT);
    }
    put(c, &MONO_13, x0, row_y(8), &bottom, TERM_BORDER);

    // Mono 12 px sample.
    put(c, &SANS_12, x0, 300, "Mono 12 px · 7×17 cell · terminal session", DIM);
    let m12 = 656;
    let y = 324;
    let p = put(c, &MONO_SEMIBOLD_12, m12, y, "rustos> ", CYAN);
    put(c, &MONO_12, p, y, "ls -la", TEXT);
    put(c, &MONO_12, m12, y + 17, "drwxr-xr-x  ui-lab/typography", BLUE);
    put(c, &MONO_12, m12, y + 34, "-rw-r--r--  preview.png  1024×768", DIM);
    put(c, &MONO_12, m12, y + 51, "✓ all faces baked · 4-bit alpha", GREEN);

    c.fill_rect(x0, 404, 320, 1, HEADER_LINE);
    put(
        c,
        &MONO_SEMIBOLD_13,
        m12,
        414,
        "✓ 12 faces · 1384 glyphs · 65.9 kB",
        YELLOW,
    );
}

fn draw_faces_card(c: &mut RgbaCanvas<'_>) {
    section(c, 640, 464, 360, 274, "Faces & metrics");
    let x0 = 656;
    let header = format!(
        "{:<16} {:>3} {:>4} {:>4}  {:>5}",
        "face", "asc", "desc", "line", "grid"
    );
    put(c, &MONO_12, x0, 500, &header, DIM);
    c.fill_rect(x0, 519, 320, 1, HEADER_LINE);

    let rows: [(&str, &Face, &str); 12] = [
        ("SANS_12", &SANS_12, "prop"),
        ("SANS_14", &SANS_14, "prop"),
        ("SANS_16", &SANS_16, "prop"),
        ("SANS_20", &SANS_20, "prop"),
        ("SANS_SEMIBOLD_12", &SANS_SEMIBOLD_12, "prop"),
        ("SANS_SEMIBOLD_14", &SANS_SEMIBOLD_14, "prop"),
        ("SANS_SEMIBOLD_16", &SANS_SEMIBOLD_16, "prop"),
        ("SANS_SEMIBOLD_20", &SANS_SEMIBOLD_20, "prop"),
        ("MONO_12", &MONO_12, "7×17"),
        ("MONO_13", &MONO_13, "8×18"),
        ("MONO_SEMIBOLD_12", &MONO_SEMIBOLD_12, "7×17"),
        ("MONO_SEMIBOLD_13", &MONO_SEMIBOLD_13, "8×18"),
    ];
    for (i, (label, face, grid)) in rows.iter().enumerate() {
        let line = format!(
            "{:<16} {:>3} {:>4} {:>4}  {:>5}",
            label, face.ascent, face.descent, face.line_height, grid
        );
        let color = if label.starts_with("MONO") {
            GREEN
        } else {
            TEXT_SOFT
        };
        put(c, &MONO_12, x0, 524 + i as i32 * 17, &line, color);
    }
}

fn draw_footer(c: &mut RgbaCanvas<'_>) {
    put(
        c,
        &SANS_12,
        24,
        744,
        "IBM Plex · SIL OFL 1.1 · 8-bit source atlases baked to 4-bit packed tables",
        DIM,
    );
    put_right(
        c,
        &SANS_12,
        1000,
        744,
        "rendered by rustos-type · no_std integer blitter",
        FAINT,
    );
}

fn render(c: &mut RgbaCanvas<'_>) {
    draw_background(c);
    draw_header(c);
    draw_settings_card(c);
    draw_weights_card(c);
    draw_alpha_card(c);
    draw_terminal_card(c);
    draw_faces_card(c);
    draw_footer(c);
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/tmp/rustos-type-preview.rgba".to_string());
    let mut buf = vec![0u8; (W * H * 4) as usize];
    {
        let mut canvas = RgbaCanvas::from_packed(&mut buf, W, H);
        render(&mut canvas);
    }
    let mut file = File::create(&out).expect("create raw preview file");
    file.write_all(&buf).expect("write raw preview");
    println!("wrote {out} ({W}x{H} RGBA, {} bytes)", buf.len());
}
