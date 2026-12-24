//! Host-side contract tests for `rustos-type` with Russian Cyrillic.
//!
//! Covers alphabet completeness, absence of `?` substitution, lookup and
//! monospace metrics, measurement/pen agreement, clipping, mixed text,
//! fallback, blending, and byte-exact preservation of the legacy
//! ASCII/UI-symbol tables.

use std::mem::size_of;

use rustos_type::*;

const BG: Rgb = Rgb::new(16, 24, 36);
const FG: Rgb = Rgb::new(232, 122, 64);

const BOX_CHARS: &str = "─│┌┐└┘├┤┬┴┼═║╔╗╚╝╠╣╦╩╬";
// Old extras in the old generator's sorted order (code-point order).
const LEGACY_SANS_EXTRAS: &str = "°·×–—•…←↑→↓✓❯";
const MIXED: &str = "RustOS — Файл «Отчёт №1» 2026.txt (ЁЖЗИЙ, ёжик) → ✓";
const FAT32_NAMES: &[&str] = &[
    "ДАННЫЕ",
    "Отчёт за 2026 №1.txt",
    "Папка «Документы»",
    "ёжик_и_Ёлка.ру",
];

fn fnv64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn fnv_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn pixel(buf: &[u8], stride_px: usize, x: usize, y: usize) -> Rgb {
    let i = (y * stride_px + x) * 4;
    Rgb::new(buf[i], buf[i + 1], buf[i + 2])
}

fn render_char(face: &Face, ch: char) -> (Vec<u8>, i32) {
    let mut buf = vec![0u8; 48 * 40 * 4];
    let advance = {
        let mut canvas = RgbaCanvas::from_packed(&mut buf, 48, 40);
        canvas.fill(BG);
        draw_char(&mut canvas, face, ch, 6, 4, FG, 255)
    };
    (buf, advance)
}

#[test]
fn russian_alphabet_constant_is_complete_and_ordered() {
    let upper: String = CYRILLIC_LETTERS
        .chars()
        .filter(|c| c.is_uppercase())
        .collect();
    let lower: String = CYRILLIC_LETTERS
        .chars()
        .filter(|c| c.is_lowercase())
        .collect();
    assert_eq!(CYRILLIC_LETTERS.chars().count(), 66);
    assert_eq!(upper.chars().count(), 33);
    assert_eq!(lower.chars().count(), 33);
    assert_eq!(upper, "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ");
    assert_eq!(lower, "абвгдеёжзийклмнопрстуфхцчшщъыьэюя");
    for required in "АЯЁаяёЪъЬьЫыЭэЮю".chars() {
        assert!(CYRILLIC_LETTERS.contains(required), "missing {required:?}");
    }
    assert!(CYRILLIC_PUNCTUATION.contains('№'));
    assert!(CYRILLIC_PUNCTUATION.contains('«'));
    assert!(CYRILLIC_PUNCTUATION.contains('»'));
    assert!(CYRILLIC_PUNCTUATION.contains('₽'));
}

#[test]
fn every_face_covers_cyrillic_without_question_mark_substitution() {
    let required: Vec<char> = CYRILLIC_LETTERS
        .chars()
        .chain(CYRILLIC_PUNCTUATION.chars())
        .collect();
    assert_eq!(required.len(), 70);
    assert_eq!(FACES.len(), 12);

    for face in FACES {
        let (q_buf, q_advance) = render_char(face, '?');
        assert!(q_buf.iter().any(|&b| b != 0));
        assert!(q_advance > 0);

        for &ch in &required {
            let index = face
                .glyph_index(ch)
                .unwrap_or_else(|| panic!("{}: no lookup for {ch:?} U+{:04X}", face.name, ch as u32));
            assert!(index >= ASCII_COUNT, "{}: {ch:?} mapped to ASCII", face.name);
            assert_ne!(index, FALLBACK_GLYPH, "{}: {ch:?} uses fallback index", face.name);
            let glyph = face.glyph(ch).expect("glyph descriptor");
            assert!(glyph.width > 0 && glyph.height > 0, "{}: blank {ch:?}", face.name);
            assert!(glyph.advance > 0, "{}: zero advance {ch:?}", face.name);

            let (buf, advance) = render_char(face, ch);
            assert_eq!(advance, glyph.advance as i32, "{} {ch:?}", face.name);
            assert_ne!(buf, q_buf, "{}: {ch:?} renders like '?'", face.name);
            let changed = buf
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3] != [BG.r, BG.g, BG.b])
                .count();
            assert!(changed > 0, "{}: {ch:?} drew no pixels", face.name);
        }

        // Unsupported non-Russian Cyrillic (e.g. Ukrainian Ї) must fall back
        // cleanly to '?' rather than claim a fake glyph or draw nothing.
        assert!(face.glyph('Ї').is_none());
        let (unknown_buf, unknown_advance) = render_char(face, 'Ї');
        assert_eq!(unknown_advance, q_advance);
        assert_eq!(unknown_buf, q_buf);

        // Every extras entry is sorted, non-ASCII, and maps to glyphs[95+i].
        for pair in face.extras.windows(2) {
            assert!(pair[0] < pair[1], "{} extras not sorted", face.name);
        }
        for (i, &cp) in face.extras.iter().enumerate() {
            assert!(!(0x20..=0x7E).contains(&cp));
            assert_eq!(face.glyph_index(char::from_u32(cp).unwrap()), Some(ASCII_COUNT + i));
        }
        let expected_extras = if face.name.contains("Mono") { 13 + 22 + 70 } else { 13 + 70 };
        assert_eq!(face.extras.len(), expected_extras, "{}", face.name);
        assert_eq!(face.glyphs.len(), ASCII_COUNT + expected_extras, "{}", face.name);
    }
}

#[test]
fn measure_pen_and_draw_char_agree_for_mixed_cyrillic_text() {
    let mut samples: Vec<String> = vec![
        String::new(),
        CYRILLIC_LETTERS.to_string(),
        MIXED.to_string(),
        "Привет, мир!".to_string(),
        "RustOS: файл → папка ← диск".to_string(),
        "Цена: 100 ₽ · №42 · «ОК»".to_string(),
        "Aа Бб Вв Гг Дд Ее Ёё Жж Зз Ии Йй Кк".to_string(),
    ];
    samples.extend(FAT32_NAMES.iter().map(|s| s.to_string()));

    for face in FACES {
        for sample in &samples {
            let mut expected = 0i32;
            for ch in sample.chars() {
                if ch.is_control() {
                    continue;
                }
                let glyph = face
                    .glyph(ch)
                    .or_else(|| face.glyph('?'))
                    .expect("fallback glyph");
                expected += glyph.advance as i32;
            }
            assert_eq!(measure_text(face, sample), expected, "{} {sample:?}", face.name);

            let mut wide = vec![0u8; 900 * 64 * 4];
            let end = {
                let mut canvas = RgbaCanvas::from_packed(&mut wide, 900, 64);
                canvas.fill(BG);
                draw_text(&mut canvas, face, 10, 10, sample, FG, 255)
            };
            assert_eq!(end, 10 + expected, "{} {sample:?}", face.name);

            // Alpha 0 returns the same pen and touches no pixel.
            let before = wide.clone();
            let zero_end = {
                let mut canvas = RgbaCanvas::from_packed(&mut wide, 900, 64);
                draw_text(&mut canvas, face, 10, 10, sample, FG, 0)
            };
            assert_eq!(zero_end, end, "{} {sample:?}", face.name);
            assert_eq!(wide, before, "{} {sample:?}: alpha=0 changed pixels", face.name);
        }

        // draw_char returns the exact advance for each character in the
        // alphabet; controls return zero without touching the canvas.
        let mut buf = vec![0u8; 64 * 48 * 4];
        {
            let mut canvas = RgbaCanvas::from_packed(&mut buf, 64, 48);
            canvas.fill(BG);
            for ch in CYRILLIC_LETTERS.chars().chain(CYRILLIC_PUNCTUATION.chars()) {
                let g = face.glyph(ch).unwrap();
                assert_eq!(draw_char(&mut canvas, face, ch, 8, 8, FG, 255), g.advance as i32);
            }
        }
        let filled = buf.clone();
        {
            let mut canvas = RgbaCanvas::from_packed(&mut buf, 64, 48);
            for control in ['\0', '\n', '\t', '\u{7f}', '\u{85}', '\u{9f}'] {
                assert_eq!(face.glyph_index(control), None);
                assert!(face.glyph(control).is_none());
                assert_eq!(measure_text(face, &control.to_string()), 0);
                assert_eq!(draw_char(&mut canvas, face, control, 8, 8, FG, 255), 0);
            }
        }
        assert_eq!(buf, filled, "{}: control chars modified canvas", face.name);
    }
}

#[test]
fn clipping_matches_full_canvas_for_cyrillic_mixed_text() {
    let face = &SANS_16;
    let text = MIXED;
    let ref_w = 900;
    let ref_h = 64;
    let ref_top = 10;
    let mut wide = vec![0u8; ref_w * ref_h * 4];
    {
        let mut canvas = RgbaCanvas::from_packed(&mut wide, ref_w as i32, ref_h as i32);
        canvas.fill(BG);
        draw_text(&mut canvas, face, 0, ref_top, text, FG, 255);
    }

    // Right clip.
    let cw = 44;
    let mut right = vec![0u8; cw * ref_h * 4];
    {
        let mut canvas = RgbaCanvas::from_packed(&mut right, cw as i32, ref_h as i32);
        canvas.fill(BG);
        draw_text(&mut canvas, face, 0, ref_top, text, FG, 255);
    }
    for y in 0..ref_h {
        for x in 0..cw {
            assert_eq!(pixel(&right, cw, x, y), pixel(&wide, ref_w, x, y));
        }
    }

    // Left clip: canvas x=0 corresponds to full-canvas x=cw.
    let mut left = vec![0u8; cw * ref_h * 4];
    {
        let mut canvas = RgbaCanvas::from_packed(&mut left, cw as i32, ref_h as i32);
        canvas.fill(BG);
        draw_text(&mut canvas, face, -(cw as i32), ref_top, text, FG, 255);
    }
    for y in 0..ref_h {
        for x in 0..cw {
            assert_eq!(pixel(&left, cw, x, y), pixel(&wide, ref_w, x + cw, y));
        }
    }

    // Top clip: line_top=-10 at canvas y=0 is line-box row 10; the
    // reference line_top=10 therefore lands those rows at y=20..44.
    let ch = 24;
    let mut top = vec![0u8; ref_w * ch * 4];
    {
        let mut canvas = RgbaCanvas::from_packed(&mut top, ref_w as i32, ch as i32);
        canvas.fill(BG);
        draw_text(&mut canvas, face, 0, -10, text, FG, 255);
    }
    for y in 0..ch {
        for x in 0..ref_w {
            assert_eq!(pixel(&top, ref_w, x, y), pixel(&wide, ref_w, x, y + 20));
        }
    }

    // Bottom clip: full-canvas rows 40..64 appear at canvas y=0..24.
    let mut bottom = vec![0u8; ref_w * ch * 4];
    {
        let mut canvas = RgbaCanvas::from_packed(&mut bottom, ref_w as i32, ch as i32);
        canvas.fill(BG);
        draw_text(&mut canvas, face, 0, ref_top - 40, text, FG, 255);
    }
    for y in 0..ch {
        for x in 0..ref_w {
            assert_eq!(pixel(&bottom, ref_w, x, y), pixel(&wide, ref_w, x, y + 40));
        }
    }

    // Fully off-canvas and extreme coordinates must be no-ops, not panics.
    for &(x, y) in &[
        (i32::MIN, i32::MIN),
        (i32::MIN, 0),
        (i32::MAX, 0),
        (0, i32::MAX),
        (1000, 0),
        (-2000, -2000),
    ] {
        let mut off = vec![0u8; 48 * 48 * 4];
        {
            let mut c1 = RgbaCanvas::from_packed(&mut off, 48, 48);
            c1.fill(BG);
            draw_text(&mut c1, face, x, y, "Ёжик №1", FG, 255);
        }
        let mut baseline = vec![0u8; 48 * 48 * 4];
        {
            let mut c0 = RgbaCanvas::from_packed(&mut baseline, 48, 48);
            c0.fill(BG);
        }
        assert_eq!(off, baseline, "off-canvas ({x},{y}) modified pixels");
    }
}

#[test]
fn legacy_ascii_and_ui_symbols_are_byte_preserved() {
    #[derive(Clone, Copy)]
    struct Golden {
        data_len: usize,
        data_fnv: u64,
        desc_fnv: u64,
        space_advance: u8,
        legacy_count: usize,
    }
    const GOLDEN: [Golden; 12] = [
        Golden { data_len: 2561, data_fnv: 0xc48a_0b27_6774_ad07, desc_fnv: 0xbf32_f706_43db_9dab, space_advance: 3, legacy_count: 108 },
        Golden { data_len: 3456, data_fnv: 0xf165_d0b1_9a74_6f28, desc_fnv: 0xaa97_3bbc_9db4_2dac, space_advance: 3, legacy_count: 108 },
        Golden { data_len: 4332, data_fnv: 0x7105_ac1e_3ef0_1ccf, desc_fnv: 0xf345_89df_04b4_fb38, space_advance: 4, legacy_count: 108 },
        Golden { data_len: 6523, data_fnv: 0x2e52_cf99_2b54_aa15, desc_fnv: 0xa7bc_dfb6_eee2_3ad4, space_advance: 5, legacy_count: 108 },
        Golden { data_len: 2804, data_fnv: 0x4f75_1379_250c_b132, desc_fnv: 0x3481_4abd_b1a8_bebe, space_advance: 3, legacy_count: 108 },
        Golden { data_len: 3643, data_fnv: 0x5d65_2d00_04b1_e85d, desc_fnv: 0xc7fd_992a_8769_2987, space_advance: 3, legacy_count: 108 },
        Golden { data_len: 4599, data_fnv: 0x761c_9659_2c18_8287, desc_fnv: 0x5afd_32ea_847b_42a4, space_advance: 4, legacy_count: 108 },
        Golden { data_len: 7098, data_fnv: 0xf1ff_5559_269e_5c96, desc_fnv: 0x7533_8acf_10ed_fe5e, space_advance: 5, legacy_count: 108 },
        Golden { data_len: 4158, data_fnv: 0x1b23_e6e1_4c2e_3089, desc_fnv: 0xdd95_ceb7_8be0_b55d, space_advance: 7, legacy_count: 130 },
        Golden { data_len: 4600, data_fnv: 0x2dc1_0985_fbd9_80ae, desc_fnv: 0x5a8f_c711_5f8f_01bb, space_advance: 8, legacy_count: 130 },
        Golden { data_len: 4354, data_fnv: 0xbf31_886a_d45c_eb0f, desc_fnv: 0x9e39_a446_9b38_39d4, space_advance: 7, legacy_count: 130 },
        Golden { data_len: 4775, data_fnv: 0x5b7c_b147_1da2_917d, desc_fnv: 0x324a_facb_9a3d_12a0, space_advance: 8, legacy_count: 130 },
    ];
    assert_eq!(FACES.len(), GOLDEN.len());
    for (face, golden) in FACES.iter().zip(GOLDEN.iter()) {
        assert_eq!(face.glyphs[0].advance, golden.space_advance, "{}", face.name);
        assert_eq!(face.glyphs[0].width, 0);
        assert_eq!(face.glyphs[0].height, 0);
        assert_eq!(
            fnv64(&face.data[..golden.data_len]),
            golden.data_fnv,
            "{}: legacy packed data changed",
            face.name
        );

        // Hash the exact old descriptors (metrics + offsets) in old table
        // order: ASCII, then legacy extras sorted by code point.
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0usize;
        let legacy_extras = if face.name.contains("Mono") {
            format!("{}{}✓❯", "°·×–—•…←↑→↓", BOX_CHARS)
        } else {
            LEGACY_SANS_EXTRAS.to_string()
        };
        let legacy_chars: String = (0x20u8..=0x7E)
            .map(char::from)
            .chain(legacy_extras.chars())
            .collect();
        for ch in legacy_chars.chars() {
            let g = face.glyph(ch).expect("legacy glyph");
            hash = fnv_update(hash, &(g.x_off as i32).to_le_bytes());
            hash = fnv_update(hash, &(g.y_off as i32).to_le_bytes());
            hash = fnv_update(hash, &(g.width as u32).to_le_bytes());
            hash = fnv_update(hash, &(g.height as u32).to_le_bytes());
            hash = fnv_update(hash, &(g.advance as u32).to_le_bytes());
            hash = fnv_update(hash, &(g.offset as u32).to_le_bytes());
            count += 1;
        }
        assert_eq!(count, golden.legacy_count, "{}", face.name);
        assert_eq!(hash, golden.desc_fnv, "{}: legacy glyph descriptors changed", face.name);
    }
}

#[test]
fn face_metrics_advances_and_totals_match_contract() {
    let expected = [
        ("IBM Plex Sans Regular 12", 12, 13, 4, 17, 178, 8),
        ("IBM Plex Sans Regular 14", 14, 15, 4, 19, 178, 9),
        ("IBM Plex Sans Regular 16", 16, 17, 5, 22, 178, 10),
        ("IBM Plex Sans Regular 20", 20, 21, 6, 27, 178, 13),
        ("IBM Plex Sans SemiBold 12", 12, 13, 4, 17, 178, 8),
        ("IBM Plex Sans SemiBold 14", 14, 15, 4, 19, 178, 9),
        ("IBM Plex Sans SemiBold 16", 16, 17, 5, 22, 178, 11),
        ("IBM Plex Sans SemiBold 20", 20, 21, 6, 27, 178, 13),
        ("IBM Plex Mono Regular 12", 12, 13, 4, 17, 200, 7),
        ("IBM Plex Mono Regular 13", 13, 14, 4, 18, 200, 8),
        ("IBM Plex Mono SemiBold 12", 12, 13, 4, 17, 200, 7),
        ("IBM Plex Mono SemiBold 13", 13, 14, 4, 18, 200, 8),
    ];
    assert_eq!(FACES.len(), expected.len());
    for (face, &(name, px, asc, desc, line, glyphs, adv_a)) in
        FACES.iter().zip(expected.iter())
    {
        assert_eq!(face.name, name);
        assert_eq!(face.px as i32, px);
        assert_eq!(face.ascent as i32, asc);
        assert_eq!(face.descent as i32, desc);
        assert_eq!(face.line_height as i32, line);
        assert_eq!(face.glyphs.len(), glyphs);
        assert_eq!(face.glyph('A').unwrap().advance as i32, adv_a);
        if face.name.contains("Mono") {
            let cell = if px == 12 { 7 } else { 8 };
            for g in face.glyphs {
                assert_eq!(g.advance as i32, cell, "{} not monospace", face.name);
            }
            assert_eq!(measure_text(face, "Привет"), cell * 6);
            assert_eq!(measure_text(face, "ДАННЫЕ"), cell * 6);
        }
        for g in face.glyphs {
            assert!(g.advance > 0);
            if g.width == 0 || g.height == 0 {
                assert_eq!((g.width, g.height), (0, 0));
                continue;
            }
            let row_bytes = g.row_bytes();
            let start = g.offset as usize;
            let end = start + row_bytes * g.height as usize;
            assert!(end <= face.data.len(), "{} glyph overruns data", face.name);
            assert!((g.y_off as i32) + (g.height as i32) <= face.line_height as i32);
            let mut any = false;
            for dy in 0..g.height {
                for dx in 0..g.width {
                    let cov = glyph_coverage(face, g, dx, dy);
                    assert_eq!(cov % 17, 0);
                    any |= cov != 0;
                }
                if g.width % 2 == 1 {
                    let last = face.data[start + dy as usize * row_bytes + g.width as usize / 2];
                    assert_eq!(last & 0x0F, 0, "{} odd-width pad nibble", face.name);
                }
            }
            assert!(any, "{} has blank glyph", face.name);
            assert_eq!(glyph_coverage(face, g, g.width, 0), 0);
            assert_eq!(glyph_coverage(face, g, 0, g.height), 0);
        }
    }

    assert_eq!(size_of::<Glyph>(), 8);
    assert_eq!(size_of::<Face>(), 72);
    let glyphs: usize = FACES.iter().map(|f| f.glyphs.len()).sum();
    let data: usize = FACES.iter().map(|f| f.data.len()).sum();
    let metrics: usize = glyphs * size_of::<Glyph>();
    let extras: usize = FACES.iter().map(|f| f.extras.len() * 4).sum();
    let face_tables = FACES.len() * size_of::<Face>() + FACES.len() * size_of::<&Face>();
    assert_eq!(glyphs, 2224);
    assert_eq!(data, 81_547);
    assert_eq!(metrics, 17_792);
    assert_eq!(extras, 4_336);
    assert_eq!(face_tables, 960);
    assert_eq!(data + metrics + extras + face_tables, 104_635);
}

#[test]
fn fallback_controls_and_mixed_text_are_consistent() {
    for face in FACES {
        let q = face.glyph('?').unwrap();
        for unsupported in ['\u{1F600}', '\u{0301}', 'Ї', 'Є', 'Ґ'] {
            assert!(face.glyph(unsupported).is_none());
            assert_eq!(
                measure_text(face, &unsupported.to_string()),
                q.advance as i32
            );
            let (buf, adv) = render_char(face, unsupported);
            assert_eq!(adv, q.advance as i32);
            let (qbuf, _) = render_char(face, '?');
            assert_eq!(buf, qbuf);
        }
        assert_eq!(measure_text(face, "A\tБ\nВ\rГ"), measure_text(face, "AБВГ"));
        assert_eq!(measure_text(face, "Ёжик №1"), {
            "Ёжик №1"
                .chars()
                .map(|c| face.glyph(c).unwrap().advance as i32)
                .sum::<i32>()
        });
    }
}

#[test]
fn blending_and_box_drawing_regressions() {
    assert_eq!(blend_over(Rgb::new(10, 20, 30), Rgb::new(200, 100, 50), 0), Rgb::new(10, 20, 30));
    assert_eq!(blend_over(Rgb::new(10, 20, 30), Rgb::new(200, 100, 50), 255), Rgb::new(200, 100, 50));
    assert_eq!(blend_over(Rgb::BLACK, Rgb::WHITE, 128), Rgb::new(128, 128, 128));
    assert_eq!(blend_over(Rgb::WHITE, Rgb::BLACK, 128), Rgb::new(127, 127, 127));
    assert_eq!(blend_over(Rgb::new(10, 20, 30), Rgb::new(200, 100, 50), 128), Rgb::new(105, 60, 40));
    assert_eq!(scale_alpha(255, 255), 255);
    assert_eq!(scale_alpha(255, 128), 128);
    assert_eq!(scale_alpha(136, 128), 68);
    assert_eq!(scale_alpha(15, 17), 1);
    assert_eq!(Rgb::from_hex(0x11_2233).to_u32(), 0x0011_2233);

    // Box drawing is still pixel-exact and tiles the Mono cell.
    for (face, cell, line) in [
        (&MONO_12, 7, 17),
        (&MONO_13, 8, 18),
        (&MONO_SEMIBOLD_12, 7, 17),
        (&MONO_SEMIBOLD_13, 8, 18),
    ] {
        for ch in BOX_CHARS.chars() {
            let g = face.glyph(ch).expect("box glyph");
            assert_eq!((g.width as i32, g.height as i32, g.advance as i32), (cell, line, cell));
            for dy in 0..g.height {
                for dx in 0..g.width {
                    let c = glyph_coverage(face, g, dx, dy);
                    assert!(c == 0 || c == 255);
                }
            }
        }
    }
    let mut buf = vec![0u8; 32 * 48 * 4];
    let mut canvas = RgbaCanvas::from_packed(&mut buf, 32, 48);
    canvas.fill(Rgb::BLACK);
    draw_text(&mut canvas, &MONO_12, 0, 0, "│", FG, 255);
    draw_text(&mut canvas, &MONO_12, 0, 17, "│", FG, 255);
    for y in 0..34 {
        assert_eq!(canvas.get_pixel(3, y), Some(FG), "vertical rail y={y}");
    }
    assert_eq!(canvas.get_pixel(3, 34), Some(Rgb::BLACK));
}
