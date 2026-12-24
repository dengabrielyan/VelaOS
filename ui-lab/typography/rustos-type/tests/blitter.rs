//! Host-side checks for the generated `rustos-type` tables and blitter.
//!
//! These tests deliberately live outside the `no_std` library crate; they
//! exercise measurement, 4-bit mask order, clipping, and integer blending.

use std::mem::size_of;

use rustos_type::*;

const ALL_SYMBOLS: &str = "·—–×…→←↑↓❯•°✓";
const BOX_SINGLE: &str = "─│┌┐└┘├┤┬┴┼";
const BOX_DOUBLE: &str = "═║╔╗╚╝╠╣╦╩╬";

const BG: Rgb = Rgb::new(20, 30, 40);
const FG: Rgb = Rgb::new(230, 120, 60);

fn pixel(buf: &[u8], stride_px: usize, x: usize, y: usize) -> Rgb {
    let i = (y * stride_px + x) * 4;
    Rgb::new(buf[i], buf[i + 1], buf[i + 2])
}

#[test]
fn face_metrics_and_order() {
    let expected = [
        ("IBM Plex Sans Regular 12", 12, 13, 4, 17, 108),
        ("IBM Plex Sans Regular 14", 14, 15, 4, 19, 108),
        ("IBM Plex Sans Regular 16", 16, 17, 5, 22, 108),
        ("IBM Plex Sans Regular 20", 20, 21, 6, 27, 108),
        ("IBM Plex Sans SemiBold 12", 12, 13, 4, 17, 108),
        ("IBM Plex Sans SemiBold 14", 14, 15, 4, 19, 108),
        ("IBM Plex Sans SemiBold 16", 16, 17, 5, 22, 108),
        ("IBM Plex Sans SemiBold 20", 20, 21, 6, 27, 108),
        ("IBM Plex Mono Regular 12", 12, 13, 4, 17, 130),
        ("IBM Plex Mono Regular 13", 13, 14, 4, 18, 130),
        ("IBM Plex Mono SemiBold 12", 12, 13, 4, 17, 130),
        ("IBM Plex Mono SemiBold 13", 13, 14, 4, 18, 130),
    ];
    assert_eq!(FACES.len(), expected.len());
    for (face, &(name, px, asc, desc, line, glyphs)) in FACES.iter().zip(expected.iter()) {
        assert_eq!(face.name, name);
        assert_eq!(face.px as i32, px);
        assert_eq!(face.ascent as i32, asc);
        assert_eq!(face.descent as i32, desc);
        assert_eq!(face.line_height as i32, line);
        assert_eq!(face.line_height as i32, face.ascent as i32 + face.descent as i32);
        assert_eq!(face.glyphs.len(), glyphs);
        assert_eq!(face.glyphs.len(), ASCII_COUNT + face.extras.len());
    }
    assert!(std::ptr::eq(FACES[0], &SANS_12));
    assert!(std::ptr::eq(FACES[11], &MONO_SEMIBOLD_13));
}

#[test]
fn embedded_table_memory_matches_report() {
    assert_eq!(size_of::<Glyph>(), 8);
    assert_eq!(size_of::<Face>(), 72);
    let data: usize = FACES.iter().map(|f| f.data.len()).sum();
    let metrics: usize = FACES.iter().map(|f| f.glyphs.len() * size_of::<Glyph>()).sum();
    let extras: usize = FACES.iter().map(|f| f.extras.len() * size_of::<u32>()).sum();
    let glyphs: usize = FACES.iter().map(|f| f.glyphs.len()).sum();
    let face_tables = FACES.len() * size_of::<Face>() + FACES.len() * size_of::<&Face>();
    assert_eq!(glyphs, 1384);
    assert_eq!(data, 52_903);
    assert_eq!(metrics, 11_072);
    assert_eq!(extras, 976);
    assert_eq!(face_tables, 960);
    assert_eq!(data + metrics + extras + face_tables, 65_911);
    // 8-bit source masks, if embedded without quantization, would take:
    let data8: usize = [
        (&SANS_12, 4699usize),
        (&SANS_14, 6486),
        (&SANS_16, 8074),
        (&SANS_20, 12507),
        (&SANS_SEMIBOLD_12, 5130),
        (&SANS_SEMIBOLD_14, 6869),
        (&SANS_SEMIBOLD_16, 8651),
        (&SANS_SEMIBOLD_20, 13588),
        (&MONO_12, 7441),
        (&MONO_13, 8886),
        (&MONO_SEMIBOLD_12, 7703),
        (&MONO_SEMIBOLD_13, 9262),
    ]
    .iter()
    .map(|(_, b)| *b)
    .sum();
    assert_eq!(data8, 99_296);
    assert_eq!(data8 + metrics + extras + face_tables, 112_304);
}

#[test]
fn measure_text_golden_values() {
    assert_eq!(measure_text(&SANS_12, "RustOS"), 41);
    assert_eq!(measure_text(&SANS_12, "RustOS Desktop"), 89);
    assert_eq!(measure_text(&SANS_14, "RustOS"), 47);
    assert_eq!(measure_text(&SANS_14, "RustOS Desktop"), 102);
    assert_eq!(measure_text(&SANS_16, "RustOS"), 53);
    assert_eq!(measure_text(&SANS_16, "RustOS Desktop"), 117);
    assert_eq!(measure_text(&SANS_20, "RustOS"), 67);
    assert_eq!(measure_text(&SANS_20, "RustOS Desktop"), 147);
    assert_eq!(measure_text(&SANS_SEMIBOLD_12, "RustOS Desktop"), 90);
    assert_eq!(measure_text(&SANS_SEMIBOLD_14, "RustOS Desktop"), 105);
    assert_eq!(measure_text(&SANS_SEMIBOLD_16, "RustOS Desktop"), 121);
    assert_eq!(measure_text(&SANS_SEMIBOLD_20, "RustOS Desktop"), 149);
    assert_eq!(measure_text(&MONO_12, "RustOS"), 42);
    assert_eq!(measure_text(&MONO_13, "RustOS Desktop"), 112);
    assert_eq!(measure_text(&SANS_12, ALL_SYMBOLS), 106);
    assert_eq!(measure_text(&SANS_16, ALL_SYMBOLS), 139);
    assert_eq!(measure_text(&SANS_SEMIBOLD_20, ALL_SYMBOLS), 184);
    assert_eq!(measure_text(&SANS_16, ""), 0);
}

#[test]
fn monospace_faces_are_uniform() {
    let cases = [
        (&MONO_12, 7, 17),
        (&MONO_13, 8, 18),
        (&MONO_SEMIBOLD_12, 7, 17),
        (&MONO_SEMIBOLD_13, 8, 18),
    ];
    for (face, cell, line) in cases {
        assert_eq!(face.line_height as i32, line);
        for g in face.glyphs {
            assert_eq!(g.advance as i32, cell, "{}", face.name);
        }
        assert_eq!(measure_text(face, "iiiiiiiiii"), cell * 10);
        assert_eq!(measure_text(face, "WWWWWWWWWW"), cell * 10);
        assert_eq!(measure_text(face, "0123456789"), cell * 10);
        assert_eq!(measure_text(face, ALL_SYMBOLS), cell * ALL_SYMBOLS.chars().count() as i32);
        assert_eq!(measure_text(face, BOX_SINGLE), cell * 11);
        assert_eq!(measure_text(face, BOX_DOUBLE), cell * 11);
        for ch in BOX_SINGLE.chars().chain(BOX_DOUBLE.chars()) {
            let g = face.glyph(ch).expect("box glyph");
            assert_eq!(g.width as i32, cell);
            assert_eq!(g.height as i32, line);
            assert_eq!(g.x_off, 0);
            assert_eq!(g.y_off, 0);
            assert_eq!(g.advance as i32, cell);
            for dy in 0..g.height {
                for dx in 0..g.width {
                    let c = glyph_coverage(face, g, dx, dy);
                    assert!(c == 0 || c == 255, "box glyph must be crisp");
                }
            }
        }
    }
}

#[test]
fn ascii_and_extra_lookup() {
    for face in FACES {
        for code in 0x20u8..=0x7E {
            let ch = code as char;
            assert_eq!(face.glyph_index(ch), Some((code - 0x20) as usize));
            let g = face.glyph(ch).expect("ascii glyph");
            assert!(g.advance > 0);
        }
        for pair in face.extras.windows(2) {
            assert!(pair[0] < pair[1], "{} extras not sorted", face.name);
        }
        for (i, &cp) in face.extras.iter().enumerate() {
            assert!(!(0x20..=0x7E).contains(&cp), "{} extra in ASCII", face.name);
            let ch = char::from_u32(cp).expect("valid scalar");
            assert_eq!(face.glyph_index(ch), Some(ASCII_COUNT + i));
            assert!(face.glyph(ch).is_some());
        }
        assert_eq!(face.glyph_index('\n'), None);
        assert_eq!(face.glyph_index('\u{7f}'), None);
        assert_eq!(face.glyph_index('\u{1F600}'), None);
        assert!(face.glyph('\u{1F600}').is_none());
        assert_eq!(FALLBACK_GLYPH, (b'?' - 0x20) as usize);
        assert_eq!(
            face.glyphs[FALLBACK_GLYPH].advance,
            face.glyph('?').unwrap().advance
        );
        for ch in ALL_SYMBOLS.chars() {
            assert!(face.glyph(ch).is_some(), "{} missing {ch:?}", face.name);
        }
    }
    for face in [&SANS_12, &SANS_20, &SANS_SEMIBOLD_16] {
        assert!(face.glyph('┼').is_none());
        assert_eq!(
            measure_text(face, "┼"),
            face.glyph('?').unwrap().advance as i32
        );
    }
}

#[test]
fn glyph_descriptors_and_packed_data_are_sane() {
    for face in FACES {
        for (i, g) in face.glyphs.iter().enumerate() {
            assert!(g.advance > 0, "{} glyph {i}", face.name);
            if g.width == 0 || g.height == 0 {
                assert_eq!((g.width, g.height), (0, 0));
                assert_eq!((g.x_off, g.y_off), (0, 0));
                assert!(g.offset as usize <= face.data.len());
                continue;
            }
            let row_bytes = g.row_bytes();
            assert_eq!(row_bytes, (g.width as usize + 1) / 2);
            let start = g.offset as usize;
            let end = start + row_bytes * g.height as usize;
            assert!(end <= face.data.len(), "{} glyph {i} overruns data", face.name);
            assert!(g.y_off >= 0);
            assert!(
                (g.y_off as i32) + (g.height as i32) <= face.line_height as i32,
                "{} glyph {i} leaves line box",
                face.name
            );
            let mut any = false;
            for dy in 0..g.height {
                for dx in 0..g.width {
                    let c = glyph_coverage(face, g, dx, dy);
                    assert!(c % 17 == 0);
                    any |= c != 0;
                }
                if g.width % 2 == 1 {
                    let last = face.data[start + dy as usize * row_bytes + (g.width as usize / 2)];
                    assert_eq!(last & 0x0F, 0, "{} glyph {i} pad nibble", face.name);
                }
            }
            assert!(any, "{} glyph {i} is blank", face.name);
            assert_eq!(glyph_coverage(face, g, g.width, 0), 0);
            assert_eq!(glyph_coverage(face, g, 0, g.height), 0);
        }
    }
}

#[test]
fn blend_over_is_exact_integer_math() {
    assert_eq!(blend_over(Rgb::new(10, 20, 30), Rgb::new(200, 100, 50), 0), Rgb::new(10, 20, 30));
    assert_eq!(blend_over(Rgb::new(10, 20, 30), Rgb::new(200, 100, 50), 255), Rgb::new(200, 100, 50));
    assert_eq!(blend_over(Rgb::BLACK, Rgb::WHITE, 128), Rgb::new(128, 128, 128));
    assert_eq!(blend_over(Rgb::WHITE, Rgb::BLACK, 128), Rgb::new(127, 127, 127));
    assert_eq!(blend_over(Rgb::new(10, 20, 30), Rgb::new(200, 100, 50), 128), Rgb::new(105, 60, 40));
    assert_eq!(blend_over(Rgb::new(10, 20, 30), Rgb::new(200, 100, 50), 64), Rgb::new(58, 40, 35));
    assert_eq!(blend_over(Rgb::new(13, 17, 19), Rgb::new(240, 90, 40), 25), Rgb::new(35, 24, 21));
    assert_eq!(blend_over(Rgb::BLACK, Rgb::new(255, 0, 0), 17), Rgb::new(17, 0, 0));
    assert_eq!(scale_alpha(255, 255), 255);
    assert_eq!(scale_alpha(255, 128), 128);
    assert_eq!(scale_alpha(255, 17), 17);
    assert_eq!(scale_alpha(17, 255), 17);
    assert_eq!(scale_alpha(136, 128), 68);
    assert_eq!(scale_alpha(15, 17), 1);
    assert_eq!(scale_alpha(0, 255), 0);
    assert_eq!(scale_alpha(255, 0), 0);
    assert_eq!(scale_alpha(34, 200), 27);
}

#[test]
fn rgb_helpers() {
    assert_eq!(Rgb::from_hex(0x11_22_33), Rgb::new(0x11, 0x22, 0x33));
    assert_eq!(Rgb::new(0x11, 0x22, 0x33).to_u32(), 0x0011_2233);
    assert_eq!(Rgb::BLACK.to_u32(), 0);
    assert_eq!(Rgb::WHITE.to_u32(), 0x00FF_FFFF);
}

#[test]
fn glyph_bitmap_matches_blitted_pixels() {
    // Compare every mask pixel against glyph_coverage, exercising the nibble
    // order and (x_off, y_off) placement for both font and synthesized glyphs.
    let cases: [(&Face, char); 6] = [
        (&SANS_12, 'A'),
        (&SANS_16, 'g'),
        (&SANS_SEMIBOLD_20, '❯'),
        (&MONO_12, '┼'),
        (&MONO_13, '╔'),
        (&MONO_SEMIBOLD_13, 'W'),
    ];
    for (face, ch) in cases {
        let g = face.glyph(ch).expect("glyph");
        let mut buf = vec![0u8; 120 * 80 * 4];
        let mut canvas = RgbaCanvas::from_packed(&mut buf, 120, 80);
        canvas.fill(BG);
        let pen_x = 20;
        let line_top = 15;
        draw_text(&mut canvas, face, pen_x, line_top, &ch.to_string(), FG, 255);
        let gx = pen_x + g.x_off as i32;
        let gy = line_top + g.y_off as i32;
        for dy in 0..g.height {
            for dx in 0..g.width {
                let cov = glyph_coverage(face, g, dx, dy);
                let expected = blend_over(BG, FG, cov);
                let got = canvas.get_pixel(gx + dx as i32, gy + dy as i32).unwrap();
                assert_eq!(got, expected, "{} {ch:?} at ({dx},{dy})", face.name);
            }
        }
        // A pixel outside the ink box is untouched.
        assert_eq!(canvas.get_pixel(gx - 1, gy - 1), Some(BG));
        assert_eq!(canvas.get_pixel(gx + g.width as i32, gy), Some(BG));
    }
}

#[test]
fn alpha_scaling_matches_expected_blend() {
    let g = SANS_14.glyph('A').expect("A");
    let mut buf = vec![0u8; 100 * 60 * 4];
    let mut canvas = RgbaCanvas::from_packed(&mut buf, 100, 60);
    canvas.fill(BG);
    let alpha = 96u8;
    draw_text(&mut canvas, &SANS_14, 10, 8, "A", FG, alpha);
    let gx = 10 + g.x_off as i32;
    let gy = 8 + g.y_off as i32;
    for dy in 0..g.height {
        for dx in 0..g.width {
            let cov = scale_alpha(glyph_coverage(&SANS_14, g, dx, dy), alpha);
            let expected = blend_over(BG, FG, cov);
            assert_eq!(canvas.get_pixel(gx + dx as i32, gy + dy as i32), Some(expected));
        }
    }
    // Alpha zero must not touch the canvas at all.
    let before = buf.clone();
    {
        let mut zero_canvas = RgbaCanvas::from_packed(&mut buf, 100, 60);
        draw_text(&mut zero_canvas, &SANS_14, 10, 8, "A", FG, 0);
    }
    assert_eq!(buf, before);
}

#[test]
fn tint_and_alpha_on_box_glyph() {
    let mut buf = vec![0u8; 32 * 32 * 4];
    let mut canvas = RgbaCanvas::from_packed(&mut buf, 32, 32);
    canvas.fill(Rgb::BLACK);
    let red = Rgb::new(255, 0, 0);
    // MONO_13 "─": 8 px wide, horizontal line on row hy = (18 - 1) / 2 = 8.
    draw_text(&mut canvas, &MONO_13, 0, 0, "─", red, 255);
    for x in 0..8 {
        assert_eq!(canvas.get_pixel(x, 8), Some(red));
    }
    assert_eq!(canvas.get_pixel(0, 7), Some(Rgb::BLACK));
    assert_eq!(canvas.get_pixel(0, 9), Some(Rgb::BLACK));
    assert_eq!(canvas.get_pixel(8, 8), Some(Rgb::BLACK));

    canvas.fill(Rgb::BLACK);
    draw_text(&mut canvas, &MONO_13, 0, 0, "─", red, 128);
    for x in 0..8 {
        assert_eq!(canvas.get_pixel(x, 8), Some(Rgb::new(128, 0, 0)));
    }

    canvas.fill(Rgb::WHITE);
    draw_text(&mut canvas, &MONO_13, 0, 0, "─", red, 128);
    for x in 0..8 {
        assert_eq!(canvas.get_pixel(x, 8), Some(Rgb::new(255, 127, 127)));
    }

    let tint = Rgb::from_hex(0x3366CC);
    canvas.fill(Rgb::BLACK);
    draw_text(&mut canvas, &MONO_13, 0, 0, "─", tint, 255);
    for x in 0..8 {
        assert_eq!(canvas.get_pixel(x, 8), Some(tint));
    }
}

#[test]
fn box_drawing_glyphs_tile_without_gaps() {
    // 13 px Mono cell is 8 x 18; single lines at x = 3, y = 8.
    let mut buf = vec![0u8; 64 * 64 * 4];
    let mut canvas = RgbaCanvas::from_packed(&mut buf, 64, 64);
    canvas.fill(Rgb::BLACK);
    draw_text(&mut canvas, &MONO_13, 0, 0, "┌─┐", FG, 255);
    draw_text(&mut canvas, &MONO_13, 0, 18, "└─┘", FG, 255);
    for x in 3..20 {
        assert_eq!(canvas.get_pixel(x, 8), Some(FG), "top rail x={x}");
    }
    assert_eq!(canvas.get_pixel(2, 8), Some(Rgb::BLACK));
    assert_eq!(canvas.get_pixel(20, 8), Some(Rgb::BLACK));
    for y in 8..27 {
        assert_eq!(canvas.get_pixel(3, y), Some(FG), "left rail y={y}");
        assert_eq!(canvas.get_pixel(19, y), Some(FG), "right rail y={y}");
    }
    assert_eq!(canvas.get_pixel(3, 27), Some(Rgb::BLACK));
    for x in 3..20 {
        assert_eq!(canvas.get_pixel(x, 26), Some(FG), "bottom rail x={x}");
    }

    // Double-line box: 8 x 18 cell, rows 7/10 and columns 2/5.
    canvas.fill(Rgb::BLACK);
    draw_text(&mut canvas, &MONO_13, 0, 0, "╔═╗", FG, 255);
    for x in 2..22 {
        assert_eq!(canvas.get_pixel(x, 7), Some(FG), "double top y=7 x={x}");
    }
    assert_eq!(canvas.get_pixel(0, 7), Some(Rgb::BLACK));
    assert_eq!(canvas.get_pixel(1, 7), Some(Rgb::BLACK));
    assert_eq!(canvas.get_pixel(22, 7), Some(Rgb::BLACK));
    for x in 5..19 {
        assert_eq!(canvas.get_pixel(x, 10), Some(FG), "double inner y=10 x={x}");
    }
    assert_eq!(canvas.get_pixel(4, 10), Some(Rgb::BLACK));
    assert_eq!(canvas.get_pixel(19, 10), Some(Rgb::BLACK));
    // Outer verticals begin at the top horizontal row (no stub above it).
    for y in 7..18 {
        assert_eq!(canvas.get_pixel(2, y), Some(FG), "outer left y={y}");
        assert_eq!(canvas.get_pixel(21, y), Some(FG), "outer right y={y}");
    }
    assert_eq!(canvas.get_pixel(2, 6), Some(Rgb::BLACK));
    assert_eq!(canvas.get_pixel(21, 6), Some(Rgb::BLACK));
    for y in 10..18 {
        assert_eq!(canvas.get_pixel(5, y), Some(FG), "inner left y={y}");
        assert_eq!(canvas.get_pixel(18, y), Some(FG), "inner right y={y}");
    }

    // 12 px Mono cell is 7 x 17; vertical bars must also meet across rows.
    let mut buf = vec![0u8; 32 * 48 * 4];
    let mut canvas = RgbaCanvas::from_packed(&mut buf, 32, 48);
    canvas.fill(Rgb::BLACK);
    draw_text(&mut canvas, &MONO_12, 0, 0, "│", FG, 255);
    draw_text(&mut canvas, &MONO_12, 0, 17, "│", FG, 255);
    for y in 0..34 {
        assert_eq!(canvas.get_pixel(3, y), Some(FG), "mono12 bar y={y}");
    }
    assert_eq!(canvas.get_pixel(3, 34), Some(Rgb::BLACK));
}

#[test]
fn double_box_tees_and_cross_keep_corridors_open() {
    // MONO_13 double-line cell: width 8, height 18, cols 2/5, rows 7/10.
    let draw = |ch: char| -> Vec<u8> {
        let mut buf = vec![0u8; 16 * 24 * 4];
        {
            let mut c = RgbaCanvas::from_packed(&mut buf, 16, 24);
            c.fill(Rgb::BLACK);
            draw_char(&mut c, &MONO_13, ch, 0, 0, FG, 255);
        }
        buf
    };
    let px = |buf: &[u8], x: usize, y: usize| pixel(buf, 16, x, y);
    let on = FG;
    let off = Rgb::BLACK;

    // ╠: outer left rail continuous; inner rail opens between the two arms.
    let g = draw('╠');
    for y in 0..18 {
        assert_eq!(px(&g, 2, y), on, "╠ outer rail y={y}");
    }
    for y in 0..=7 {
        assert_eq!(px(&g, 5, y), on, "╠ inner rail top y={y}");
    }
    for y in 8..=9 {
        assert_eq!(px(&g, 5, y), off, "╠ inner rail gap y={y}");
    }
    for y in 10..18 {
        assert_eq!(px(&g, 5, y), on, "╠ inner rail bottom y={y}");
    }
    for x in [2, 5, 6, 7] {
        assert_eq!(px(&g, x, 7), on);
        assert_eq!(px(&g, x, 10), on);
    }
    for x in 3..5 {
        assert_eq!(px(&g, x, 7), off);
        assert_eq!(px(&g, x, 10), off);
    }

    // ╣: mirror image of ╠.
    let g = draw('╣');
    for y in 0..18 {
        assert_eq!(px(&g, 5, y), on, "╣ outer rail y={y}");
    }
    for y in 8..=9 {
        assert_eq!(px(&g, 2, y), off, "╣ inner rail gap y={y}");
    }
    for x in [0, 1, 2, 5] {
        assert_eq!(px(&g, x, 7), on);
        assert_eq!(px(&g, x, 10), on);
    }
    for x in 3..5 {
        assert_eq!(px(&g, x, 7), off);
        assert_eq!(px(&g, x, 10), off);
    }

    // ╦: top rail closed; bottom rail opens into the vertical corridor.
    let g = draw('╦');
    for x in 0..8 {
        assert_eq!(px(&g, x, 7), on, "╦ closed top x={x}");
    }
    for x in [0, 1, 2, 5, 6, 7] {
        assert_eq!(px(&g, x, 10), on, "╦ split bottom x={x}");
    }
    for x in 3..5 {
        assert_eq!(px(&g, x, 10), off, "╦ open corridor x={x}");
        assert_eq!(px(&g, x, 11), off);
    }
    for y in 10..18 {
        assert_eq!(px(&g, 2, y), on);
        assert_eq!(px(&g, 5, y), on);
    }

    // ╩: mirror vertically; the top rail is split and the bottom is closed.
    let g = draw('╩');
    for x in [0, 1, 2, 5, 6, 7] {
        assert_eq!(px(&g, x, 7), on, "╩ split top x={x}");
    }
    for x in 3..5 {
        assert_eq!(px(&g, x, 7), off);
    }
    for x in 0..8 {
        assert_eq!(px(&g, x, 10), on, "╩ closed bottom x={x}");
    }
    for y in 0..=7 {
        assert_eq!(px(&g, 2, y), on);
        assert_eq!(px(&g, 5, y), on);
    }
    for y in 8..10 {
        assert_eq!(px(&g, 2, y), off);
        assert_eq!(px(&g, 5, y), off);
    }

    // ╬: both rails split around the open centre square; rails stay continuous.
    let g = draw('╬');
    for y in 0..18 {
        assert_eq!(px(&g, 2, y), on);
        assert_eq!(px(&g, 5, y), on);
    }
    for y in [7, 10] {
        for x in [0, 1, 2, 5, 6, 7] {
            assert_eq!(px(&g, x, y), on);
        }
        for x in 3..5 {
            assert_eq!(px(&g, x, y), off);
        }
    }
}

#[test]
fn draw_text_returns_pen_and_matches_measure() {
    let sample = "RustOS 1024×768 → ❯ ✓ · — … missing: \u{1F600}\t!";
    for face in FACES {
        let mut buf = vec![0u8; 900 * 80 * 4];
        let expected = measure_text(face, sample);
        let end = {
            let mut canvas = RgbaCanvas::from_packed(&mut buf, 900, 80);
            canvas.fill(BG);
            draw_text(&mut canvas, face, 10, 10, sample, Rgb::WHITE, 255)
        };
        assert_eq!(end, 10 + expected, "{}", face.name);
        // Drawing with alpha 0 returns the same pen and changes nothing.
        let before = buf.clone();
        {
            let mut canvas = RgbaCanvas::from_packed(&mut buf, 900, 80);
            assert_eq!(draw_text(&mut canvas, face, 10, 10, sample, Rgb::WHITE, 0), end);
        }
        assert_eq!(buf, before);
        // Some pixels were actually written.
        assert!(buf.chunks_exact(4).any(|p| p != &[BG.r, BG.g, BG.b, 0xFF][..]));
    }
}

#[test]
fn draw_char_control_and_fallback() {
    let mut buf = vec![0u8; 80 * 48 * 4];
    let mut canvas = RgbaCanvas::from_packed(&mut buf, 80, 48);
    canvas.fill(BG);
    let g = SANS_16.glyph('A').unwrap();
    let end = draw_char(&mut canvas, &SANS_16, 'A', 5, 5, FG, 255);
    assert_eq!(end, g.advance as i32);
    assert_eq!(draw_char(&mut canvas, &SANS_16, '\n', 5, 5, FG, 255), 0);
    assert_eq!(draw_char(&mut canvas, &SANS_16, '\t', 5, 5, FG, 255), 0);
    let fallback = SANS_16.glyph('?').unwrap().advance as i32;
    assert_eq!(draw_char(&mut canvas, &SANS_16, '\u{1F600}', 5, 5, FG, 255), fallback);
    assert_eq!(measure_text(&SANS_16, "A\tB\nC"), measure_text(&SANS_16, "ABC"));
    assert_eq!(measure_text(&SANS_16, "A\u{1F600}B"), measure_text(&SANS_16, "A?B"));
}

#[test]
fn clipping_matches_reference_canvas() {
    let text = "RustOS → 1024×768 ✓";
    let face = &SANS_16;

    // Reference: full canvas, pen at (0, 10).
    let mut wide = vec![0u8; 200 * 60 * 4];
    {
        let mut c = RgbaCanvas::from_packed(&mut wide, 200, 60);
        c.fill(BG);
        draw_text(&mut c, face, 0, 10, text, FG, 255);
    }

    // Right clipping.
    let mut right = vec![0u8; 30 * 60 * 4];
    {
        let mut c = RgbaCanvas::from_packed(&mut right, 30, 60);
        c.fill(BG);
        draw_text(&mut c, face, 0, 10, text, FG, 255);
    }
    for y in 0..60 {
        for x in 0..30 {
            assert_eq!(pixel(&right, 30, x, y), pixel(&wide, 200, x, y));
        }
    }

    // Left clipping: pen at x = -30 shows text columns 30..60 in x = 0..30.
    let mut left = vec![0u8; 30 * 60 * 4];
    {
        let mut c = RgbaCanvas::from_packed(&mut left, 30, 60);
        c.fill(BG);
        draw_text(&mut c, face, -30, 10, text, FG, 255);
    }
    for y in 0..60 {
        for x in 0..30 {
            assert_eq!(pixel(&left, 30, x, y), pixel(&wide, 200, x + 30, y));
        }
    }

    // Top clipping: pen y = -10 shows text rows 10..30 of the line box,
    // which appear at y = 20..40 in the reference drawn at pen y = 10.
    let mut top = vec![0u8; 200 * 20 * 4];
    {
        let mut c = RgbaCanvas::from_packed(&mut top, 200, 20);
        c.fill(BG);
        draw_text(&mut c, face, 0, -10, text, FG, 255);
    }
    for y in 0..20 {
        for x in 0..200 {
            assert_eq!(pixel(&top, 200, x, y), pixel(&wide, 200, x, y + 20));
        }
    }

    // Completely off-canvas draws must leave the buffer untouched.
    let mut off = vec![0u8; 40 * 40 * 4];
    let mut reference = vec![0u8; 40 * 40 * 4];
    {
        let mut c = RgbaCanvas::from_packed(&mut off, 40, 40);
        c.fill(BG);
        let mut r = RgbaCanvas::from_packed(&mut reference, 40, 40);
        r.fill(BG);
        assert_eq!(draw_text(&mut c, face, -1000, -1000, text, FG, 255), -1000 + measure_text(face, text));
        assert_eq!(draw_text(&mut c, face, 1000, 1000, text, FG, 255), 1000 + measure_text(face, text));
        draw_text(&mut c, face, -1000, 0, text, FG, 255);
        draw_text(&mut c, face, 0, 1000, text, FG, 255);
    }
    assert_eq!(off, reference);

    // Zero-sized canvas accepts draws without panicking.
    let mut empty: [u8; 0] = [];
    let mut c = RgbaCanvas::from_packed(&mut empty, 0, 0);
    assert_eq!(draw_text(&mut c, face, 0, 0, text, FG, 255), measure_text(face, text));
}

#[test]
fn rgba_canvas_stride_and_rects() {
    // 10 px wide rows with an 8-byte sentinel tail after each row.
    let mut buf = vec![0xAAu8; 48 * 6];
    {
        let mut c = RgbaCanvas::new(&mut buf, 10, 6, 48);
        c.fill(Rgb::new(1, 2, 3));
        // Out-of-bounds writes are ignored.
        c.put_pixel(-1, 0, Rgb::WHITE);
        c.put_pixel(10, 0, Rgb::WHITE);
        c.put_pixel(0, 6, Rgb::WHITE);
        assert_eq!(c.get_pixel(-1, 0), None);
        assert_eq!(c.get_pixel(0, 6), None);
        assert_eq!(c.get_pixel(0, 0), Some(Rgb::new(1, 2, 3)));
        assert_eq!(c.stride(), 48);
        c.fill_rect(-3, -2, 8, 5, Rgb::new(9, 8, 7));
        assert_eq!(c.get_pixel(4, 2), Some(Rgb::new(9, 8, 7)));
        assert_eq!(c.get_pixel(5, 2), Some(Rgb::new(1, 2, 3)));
        c.blend_rect(0, 0, 2, 2, Rgb::WHITE, 128);
        let expected = blend_over(Rgb::new(9, 8, 7), Rgb::WHITE, 128);
        assert_eq!(c.get_pixel(0, 0), Some(expected));
    }
    for y in 0..6 {
        for x in 40..48 {
            assert_eq!(buf[y * 48 + x], 0xAA, "stride padding overwritten at row {y} byte {x}");
        }
    }
}

#[test]
fn synthesized_symbols_are_present_and_sized() {
    for face in FACES {
        let chevron = face.glyph('❯').expect("chevron");
        assert!(chevron.width >= 4 && chevron.height >= 7);
        assert!(chevron.advance >= chevron.width);
        assert!(chevron.x_off >= 0);
        let mut covered = 0;
        for dy in 0..chevron.height {
            for dx in 0..chevron.width {
                if glyph_coverage(face, chevron, dx, dy) != 0 {
                    covered += 1;
                }
            }
        }
        assert!(covered > 0);
        if face.px == 20 {
            // 20 px chevron is ~9 x 14 and anti-aliased (not just 0/255).
            let mut partial = 0;
            for dy in 0..chevron.height {
                for dx in 0..chevron.width {
                    let c = glyph_coverage(face, chevron, dx, dy);
                    if c != 0 && c != 255 {
                        partial += 1;
                    }
                }
            }
            assert!(partial > 0, "{} chevron lacks anti-aliased edge", face.name);
        }
        if face.name.contains("Mono") {
            assert_eq!(chevron.advance, face.glyph('A').unwrap().advance);
            assert!((chevron.x_off as i32) + (chevron.width as i32) <= chevron.advance as i32);
        }
    }
}
