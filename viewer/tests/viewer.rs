use rustos_console::gop::PixelLayout;
use rustos_console::surface::Surface;
use rustos_console::text::Color;
use rustos_console::Rect;
use rustos_viewer::{
    Viewer, ViewerKey, ViewerMode, FOOTER_H, MAX_FILE_BYTES, MAX_QUERY_BYTES, TOOLBAR_H,
    WHEEL_ROWS,
};

const VIEW: Rect = Rect::new(20, 20, 720, 480);
const SENTINEL: Color = Color::from_hex(0x223344);

fn diff_count(a: &[u32], b: &[u32]) -> usize {
    a.iter().zip(b).filter(|(x, y)| x != y).count()
}

fn snapshot(surface: &Surface<'_>, w: usize, h: usize) -> Vec<u32> {
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            pixels.push(surface.read_color(x, y).unwrap().to_u32());
        }
    }
    pixels
}

fn count_color(surface: &Surface<'_>, bounds: Rect, rgb: u32) -> usize {
    let mut count = 0;
    for y in bounds.y..bounds.bottom() {
        for x in bounds.x..bounds.right() {
            if surface.read_color(x, y).map(|c| c.to_u32()) == Some(rgb) {
                count += 1;
            }
        }
    }
    count
}

fn type_query(viewer: &mut Viewer, text: &str, bounds: Rect) {
    assert!(viewer.handle_key(ViewerKey::Find, bounds));
    for byte in text.bytes() {
        assert!(viewer.handle_key(ViewerKey::Char(byte), bounds));
    }
}

fn repeated_ascii_word(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut best = String::new();
    let mut best_count = 1usize;
    for word in text.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if word.len() < 2 || word.len() > 16 {
            continue;
        }
        let needle = word.to_ascii_lowercase();
        let count = lower.matches(&needle).count();
        if count > best_count {
            best_count = count;
            best.clear();
            best.push_str(word);
        }
    }
    if best.is_empty() {
        let mut counts = [0usize; 128];
        for byte in text.bytes() {
            let lower = byte.to_ascii_lowercase();
            if lower.is_ascii_alphanumeric() {
                counts[lower as usize] += 1;
            }
        }
        if let Some((byte, count)) = counts
            .iter()
            .enumerate()
            .max_by_key(|(_, count)| **count)
        {
            if *count >= 2 {
                best.push(byte as u8 as char);
            }
        }
    }
    assert!(!best.is_empty(), "real project file has no repeated ASCII token");
    best
}

fn color_y_span(surface: &Surface<'_>, bounds: Rect, rgb: u32) -> Option<(usize, usize)> {
    let mut min = usize::MAX;
    let mut max = 0usize;
    let mut found = false;
    for y in bounds.y..bounds.bottom() {
        for x in bounds.x..bounds.right() {
            if surface.read_color(x, y).map(|c| c.to_u32()) == Some(rgb) {
                found = true;
                min = min.min(y);
                max = max.max(y);
            }
        }
    }
    found.then_some((min, max))
}

fn assert_outside_sentinel(surface: &Surface<'_>, bounds: Rect) {
    for y in 0..surface.height() {
        for x in 0..surface.width() {
            let inside = x >= bounds.x
                && x < bounds.right()
                && y >= bounds.y
                && y < bounds.bottom();
            if !inside {
                assert_eq!(
                    surface.read_color(x, y).unwrap().to_u32(),
                    SENTINEL.to_u32(),
                    "pixel outside bounds was modified at {x},{y}"
                );
            }
        }
    }
}

fn assert_dirty_clip_matches(
    viewer: &Viewer,
    width: usize,
    height: usize,
    bounds: Rect,
    reference: &[u32],
    dirty: Rect,
) {
    let mut memory = vec![0u8; width * height * 4];
    let mut surface = unsafe {
        Surface::new(
            &mut memory,
            width,
            height,
            width * 4,
            PixelLayout::Bgrx32,
        )
    };
    surface.fill(SENTINEL);
    viewer.paint(&mut surface, bounds, dirty);
    let screen = Rect::new(0, 0, width, height);
    let clipped = bounds.intersect(&dirty).intersect(&screen);
    let mut inside_checked = 0usize;
    for y in 0..height {
        for x in 0..width {
            let got = surface.read_color(x, y).unwrap().to_u32();
            let inside = !clipped.is_empty()
                && x >= clipped.x
                && x < clipped.right()
                && y >= clipped.y
                && y < clipped.bottom();
            if inside {
                assert_eq!(
                    got,
                    reference[y * width + x],
                    "dirty mismatch at {x},{y} (dirty {:?})",
                    dirty
                );
                inside_checked += 1;
            } else {
                assert_eq!(
                    got,
                    SENTINEL.to_u32(),
                    "paint leaked outside dirty at {x},{y} (dirty {:?})",
                    dirty
                );
            }
        }
    }
    if !clipped.is_empty() {
        assert!(inside_checked > 0);
    }
}

#[test]
fn search_keys_cycle_wrap_backspace_and_escape() {
    let mut viewer = Viewer::new();
    let bounds = Rect::new(0, 0, 560, 300);
    viewer.reset(b"One needle two NEEDLE three needle.\nNo needle?");
    assert_eq!(viewer.mode(), ViewerMode::Text);
    type_query(&mut viewer, "needle", bounds);
    assert_eq!(viewer.query(), "needle");
    assert!(viewer.search_active());
    assert_eq!(viewer.match_count(), 4);
    assert_eq!(viewer.current_match_ordinal(), Some(1));
    let first = viewer.current_match_offset().unwrap();

    assert!(viewer.handle_key(ViewerKey::Enter, bounds));
    assert_eq!(viewer.current_match_ordinal(), Some(2));
    let second = viewer.current_match_offset().unwrap();
    assert_ne!(second, first);
    assert!(viewer.handle_key(ViewerKey::FindNext, bounds));
    assert_eq!(viewer.current_match_ordinal(), Some(3));
    assert!(viewer.handle_key(ViewerKey::FindNext, bounds));
    assert_eq!(viewer.current_match_ordinal(), Some(4));
    assert!(viewer.handle_key(ViewerKey::FindNext, bounds));
    assert_eq!(viewer.current_match_ordinal(), Some(1));
    assert!(viewer.handle_key(ViewerKey::FindPrev, bounds));
    assert_eq!(viewer.current_match_ordinal(), Some(4));

    assert!(viewer.handle_key(ViewerKey::Backspace, bounds));
    assert_eq!(viewer.query(), "needl");
    assert_eq!(viewer.match_count(), 4);
    assert!(viewer.handle_key(ViewerKey::Escape, bounds));
    assert!(!viewer.search_active());
    assert_eq!(viewer.query(), "");
    assert_eq!(viewer.match_count(), 0);
    assert_eq!(viewer.current_match_offset(), None);
    assert!(!viewer.handle_key(ViewerKey::Escape, bounds));
}

#[test]
fn missing_query_and_query_capacity_are_safe() {
    let mut viewer = Viewer::new();
    let bounds = Rect::new(0, 0, 520, 260);
    viewer.reset(b"alpha beta gamma");
    type_query(&mut viewer, "zzz", bounds);
    assert_eq!(viewer.match_count(), 0);
    assert_eq!(viewer.current_match_offset(), None);
    assert_eq!(viewer.current_match_ordinal(), None);
    assert!(!viewer.handle_key(ViewerKey::Enter, bounds));
    assert!(!viewer.handle_key(ViewerKey::FindPrev, bounds));

    viewer.reset(b"alpha beta gamma");
    viewer.handle_key(ViewerKey::Find, bounds);
    for _ in 0..MAX_QUERY_BYTES + 10 {
        viewer.handle_key(ViewerKey::Char(b'a'), bounds);
    }
    assert_eq!(viewer.query().len(), MAX_QUERY_BYTES);
    assert!(!viewer.handle_key(ViewerKey::Char(b'a'), bounds));
}

#[test]
fn search_highlights_are_painted_and_change_between_matches() {
    let mut memory = vec![0u8; 640 * 420 * 4];
    let mut surface = unsafe {
        Surface::new(&mut memory, 640, 420, 640 * 4, PixelLayout::Bgrx32)
    };
    let bounds = Rect::new(0, 0, 640, 420);
    let mut viewer = Viewer::new();
    viewer.reset(
        b"RustOS viewer demo\n\
          The Lumen palette is light.\n\
          Another Lumen match sits here.\n\
          A third Lumen line stays invisible until searched.\n",
    );
    viewer.paint(&mut surface, bounds, bounds);
    let before = snapshot(&surface, 640, 420);

    type_query(&mut viewer, "Lumen", bounds);
    assert!(viewer.match_count() >= 2);
    viewer.paint(&mut surface, bounds, bounds);
    let searched = snapshot(&surface, 640, 420);
    assert!(diff_count(&before, &searched) > 1000, "search must repaint rows and toolbar");
    let active = count_color(&surface, bounds, 0xffd166);
    assert!(active > 20, "active match highlight missing: {active}");

    let first = viewer.current_match_offset();
    assert!(viewer.handle_key(ViewerKey::Enter, bounds));
    viewer.paint(&mut surface, bounds, bounds);
    let next = snapshot(&surface, 640, 420);
    assert_ne!(viewer.current_match_offset(), first);
    assert!(diff_count(&searched, &next) > 0, "next match must move the active highlight");
    assert!(count_color(&surface, bounds, 0xffd166) > 20);
}

#[test]
fn wheel_pages_home_end_and_clamping() {
    let mut text = String::new();
    for i in 0..160 {
        text.push_str(&format!("line {i:03} with enough words for stable rows\n"));
    }
    let mut viewer = Viewer::new();
    let bounds = Rect::new(0, 0, 620, 360);
    viewer.reset(text.as_bytes());
    assert_eq!(viewer.viewport(bounds).top_row, 0);
    assert!(viewer.handle_wheel(-1, bounds));
    assert_eq!(viewer.viewport(bounds).top_row, WHEEL_ROWS);
    assert!(viewer.handle_wheel(1, bounds));
    assert_eq!(viewer.viewport(bounds).top_row, 0);
    assert!(!viewer.handle_wheel(1, bounds));
    assert!(!viewer.handle_wheel(0, bounds));

    let visible = viewer.viewport(bounds).visible_rows;
    assert!(visible >= 2);
    assert!(viewer.handle_key(ViewerKey::PageDown, bounds));
    let paged = viewer.viewport(bounds).top_row;
    assert_eq!(paged, (visible - 1).max(1));
    assert!(viewer.handle_key(ViewerKey::PageUp, bounds));
    assert_eq!(viewer.viewport(bounds).top_row, 0);
    assert!(viewer.handle_key(ViewerKey::End, bounds));
    let bottom = viewer.viewport(bounds);
    assert_eq!(bottom.rows_below(), 0);
    assert!(!viewer.handle_key(ViewerKey::End, bounds));
    assert!(!viewer.handle_wheel(-1, bounds));
    assert!(viewer.handle_key(ViewerKey::Home, bounds));
    assert_eq!(viewer.viewport(bounds).top_row, 0);
}

#[test]
fn narrow_resize_increases_wrapped_rows_and_anchor_survives() {
    let mut text = String::new();
    for _ in 0..3 {
        text.push_str(
            "The quick brown fox jumps over the lazy dog repeatedly to create soft wraps at narrow widths. \
             Supercalifragilisticexpialidocious_unbroken_identifier_stays_on_one_breakable_chunk.\n",
        );
    }
    let mut viewer = Viewer::new();
    viewer.reset(text.as_bytes());
    let wide = Rect::new(0, 0, 760, 320);
    let narrow = Rect::new(0, 0, 230, 320);
    let wide_rows = viewer.viewport(wide).total_rows;
    let narrow_rows = viewer.viewport(narrow).total_rows;
    assert!(narrow_rows > wide_rows);
    assert!(viewer.handle_key(ViewerKey::PageDown, narrow));
    let anchor = viewer.anchor_byte();
    assert!(anchor > 0);
    // Resize keeps the same anchor byte; viewport maps it into the wide wrap.
    assert_eq!(viewer.anchor_byte(), anchor);
    let wide_vp = viewer.viewport(wide);
    assert!(wide_vp.top_row <= viewer.viewport(narrow).top_row);
    // Painting at both widths stays inside the viewport bounds and never panics.
    let mut memory = vec![0u8; 820 * 380 * 4];
    let mut surface = unsafe {
        Surface::new(&mut memory, 820, 380, 820 * 4, PixelLayout::Bgrx32)
    };
    viewer.paint(&mut surface, Rect::new(10, 10, 760, 320), Rect::new(10, 10, 760, 320));
    viewer.paint(&mut surface, Rect::new(10, 10, 230, 320), Rect::new(10, 10, 230, 320));
}

#[test]
fn binary_view_paints_hex_ascii_and_searches() {
    let mut data = vec![0u8; 512];
    for (i, byte) in data.iter_mut().enumerate() {
        *byte = (i * 37 % 256) as u8;
    }
    data[..6].copy_from_slice(b"MZRust");
    data[300..306].copy_from_slice(b"RustOS");
    let mut viewer = Viewer::new();
    let bounds = Rect::new(0, 0, 720, 420);
    viewer.reset(&data);
    assert_eq!(viewer.mode(), ViewerMode::Binary);
    assert_eq!(viewer.total_bytes(), data.len());
    let wide_rows = viewer.viewport(bounds).total_rows;
    assert_eq!(wide_rows, (data.len() + 15) / 16);
    let narrow = Rect::new(0, 0, 360, 420);
    assert!(viewer.viewport(narrow).total_rows > wide_rows);

    let mut memory = vec![0u8; 720 * 420 * 4];
    let mut surface = unsafe {
        Surface::new(&mut memory, 720, 420, 720 * 4, PixelLayout::Bgrx32)
    };
    viewer.paint(&mut surface, bounds, bounds);
    let before = snapshot(&surface, 720, 420);
    type_query(&mut viewer, "Rust", bounds);
    assert!(viewer.match_count() >= 1);
    assert_eq!(viewer.current_match_offset(), Some(2));
    viewer.paint(&mut surface, bounds, bounds);
    let after = snapshot(&surface, 720, 420);
    assert!(diff_count(&before, &after) > 10);
    assert!(count_color(&surface, bounds, 0xffd166) > 4);
    // Scroll into the second half of the binary file.
    assert!(viewer.handle_key(ViewerKey::PageDown, bounds));
    assert!(viewer.viewport(bounds).top_row > 0);
}

#[test]
fn empty_limit_utf8_and_oversize_paint_without_panics() {
    let mut memory = vec![0u8; 520 * 360 * 4];
    let mut surface = unsafe {
        Surface::new(&mut memory, 520, 360, 520 * 4, PixelLayout::Bgrx32)
    };
    let bounds = Rect::new(0, 0, 520, 360);
    surface.fill(SENTINEL);

    let mut viewer = Viewer::new();
    viewer.paint(&mut surface, bounds, bounds);
    assert!(count_color(&surface, bounds, 0x223344) == 0);
    let empty_pixels = snapshot(&surface, 520, 360);
    assert!(empty_pixels.iter().any(|&p| p != 0xfcfdff));

    viewer.reset(&vec![b'x'; MAX_FILE_BYTES + 1]);
    assert_eq!(viewer.mode(), ViewerMode::Limit);
    surface.fill(SENTINEL);
    viewer.paint(&mut surface, bounds, bounds);
    let limit_pixels = snapshot(&surface, 520, 360);
    assert!(diff_count(&empty_pixels, &limit_pixels) > 100);

    viewer.reset("UI: Кафе · 日本語 · مرحبا\nsecond line".as_bytes());
    assert_eq!(viewer.mode(), ViewerMode::Text);
    let narrow = Rect::new(0, 0, 140, 260);
    let mut small_mem = vec![0u8; 160 * 280 * 4];
    let mut small = unsafe {
        Surface::new(&mut small_mem, 160, 280, 160 * 4, PixelLayout::Bgrx32)
    };
    viewer.paint(&mut small, narrow, narrow);
    assert!(viewer.viewport(narrow).total_rows >= 2);
}

#[test]
fn partial_dirty_redraw_matches_full_redraw_and_respects_clip() {
    let mut viewer = Viewer::new();
    viewer.reset(
        b"RustOS light viewer clip test\n\
          A second line with words that wrap at narrow widths.\n\
          Search target: Lumen highlight and Lumen again.\n",
    );
    type_query(&mut viewer, "Lumen", VIEW);

    const W: usize = 760;
    const H: usize = 520;
    let mut full_mem = vec![0u8; W * H * 4];
    let mut full = unsafe {
        Surface::new(&mut full_mem, W, H, W * 4, PixelLayout::Bgrx32)
    };
    full.fill(SENTINEL);
    viewer.paint(&mut full, VIEW, VIEW);
    let reference = snapshot(&full, W, H);

    // A dirty sub-rectangle inside bounds: inside must match exactly, outside
    // must remain the sentinel.
    let dirty = Rect::new(90, 128, 230, 140);
    let mut partial_mem = vec![0u8; W * H * 4];
    let mut partial = unsafe {
        Surface::new(&mut partial_mem, W, H, W * 4, PixelLayout::Bgrx32)
    };
    partial.fill(SENTINEL);
    viewer.paint(&mut partial, VIEW, dirty);
    for y in 0..H {
        for x in 0..W {
            let index = y * W + x;
            let inside = x >= dirty.x
                && x < dirty.right()
                && y >= dirty.y
                && y < dirty.bottom();
            if inside {
                assert_eq!(
                    partial.read_color(x, y).unwrap().to_u32(),
                    reference[index],
                    "inside dirty mismatch at {x},{y}"
                );
            } else {
                assert_eq!(
                    partial.read_color(x, y).unwrap().to_u32(),
                    SENTINEL.to_u32(),
                    "pixel outside dirty was modified at {x},{y}"
                );
            }
        }
    }

    // A dirty rectangle larger than bounds: viewer must still touch only its
    // own bounds.
    partial.fill(SENTINEL);
    viewer.paint(&mut partial, VIEW, Rect::new(0, 0, W, H));
    for y in 0..H {
        for x in 0..W {
            let inside_bounds = x >= VIEW.x
                && x < VIEW.right()
                && y >= VIEW.y
                && y < VIEW.bottom();
            let got = partial.read_color(x, y).unwrap().to_u32();
            if inside_bounds {
                assert_eq!(got, reference[y * W + x], "bounds mismatch at {x},{y}");
            } else {
                assert_eq!(got, SENTINEL.to_u32(), "outside bounds changed at {x},{y}");
            }
        }
    }

    // Empty dirty rectangle is a no-op.
    partial.fill(SENTINEL);
    viewer.paint(&mut partial, VIEW, Rect::default());
    for y in 0..H {
        for x in 0..W {
            assert_eq!(partial.read_color(x, y).unwrap().to_u32(), SENTINEL.to_u32());
        }
    }
}

#[test]
fn real_project_readme_renders_and_scrolls_in_text_mode() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md");
    let bytes = std::fs::read(path).expect("project README");
    let mut viewer = Viewer::new();
    viewer.reset(&bytes);
    assert_eq!(viewer.mode(), ViewerMode::Text);
    assert_eq!(viewer.total_bytes(), bytes.len());

    let mut memory = vec![0u8; VIEW.w * VIEW.h * 4];
    let mut surface = unsafe {
        Surface::new(
            &mut memory,
            VIEW.w,
            VIEW.h,
            VIEW.w * 4,
            PixelLayout::Bgrx32,
        )
    };
    viewer.paint(&mut surface, VIEW, VIEW);
    let first = snapshot(&surface, VIEW.w, VIEW.h);
    assert!(viewer.handle_key(ViewerKey::PageDown, VIEW));
    viewer.paint(&mut surface, VIEW, VIEW);
    let second = snapshot(&surface, VIEW.w, VIEW.h);
    assert!(diff_count(&first, &second) > 1000);
    let query = repeated_ascii_word(viewer.normalized_text());
    type_query(&mut viewer, &query, VIEW);
    assert!(
        viewer.match_count() >= 2,
        "expected at least two matches for {query:?}, got {}",
        viewer.match_count()
    );
    viewer.paint(&mut surface, VIEW, VIEW);
    let third = snapshot(&surface, VIEW.w, VIEW.h);
    assert!(diff_count(&second, &third) > 100);
}

#[test]
fn russian_text_wraps_searches_paints_and_navigates() {
    let text = "Привет, RustOS!\n\
                Ёжик и ёлка — это «тест» №1 за 100\u{00A0}₽.\n\
                Вторая строка: TODO и rustos снова.\n\
                Последняя строка с кириллицей: съешь ещё этих мягких булок.\n";
    let mut viewer = Viewer::new();
    viewer.reset(text.as_bytes());
    assert_eq!(viewer.mode(), ViewerMode::Text);
    assert_eq!(viewer.normalized_text(), text);
    assert_eq!(viewer.line_count(), 4);
    assert_eq!(viewer.total_bytes(), text.len());
    assert_eq!(viewer.stored_bytes(), text.len());

    let wide = Rect::new(0, 0, 620, 340);
    let narrow = Rect::new(0, 0, 190, 140);
    let wide_rows = viewer.viewport(wide).total_rows;
    let narrow_rows = viewer.viewport(narrow).total_rows;
    assert!(
        narrow_rows >= wide_rows + 2,
        "Russian text should soft-wrap in a narrow window: wide={wide_rows} narrow={narrow_rows}"
    );
    assert!(!viewer.search_rect(wide).is_empty());
    assert!(!viewer.search_rect(narrow).is_empty());

    // Paint real Cyrillic glyphs and verify strict bounds clipping.
    let mut memory = vec![0u8; 210 * 160 * 4];
    let mut surface = unsafe {
        Surface::new(&mut memory, 210, 160, 210 * 4, PixelLayout::Bgrx32)
    };
    surface.fill(SENTINEL);
    viewer.paint(&mut surface, narrow, narrow);
    assert_outside_sentinel(&surface, narrow);
    assert!(
        count_color(&surface, narrow, 0x1a2438) > 40,
        "Cyrillic text pixels were not painted"
    );

    // Scrolling and clamping over wrapped Russian rows.
    assert!(viewer.handle_key(ViewerKey::PageDown, narrow));
    assert!(viewer.viewport(narrow).top_row > 0);
    assert!(viewer.anchor_byte() > 0);
    assert!(viewer.handle_key(ViewerKey::End, narrow));
    let bottom = viewer.viewport(narrow);
    assert_eq!(bottom.rows_below(), 0);
    assert!(!viewer.handle_key(ViewerKey::End, narrow));
    assert!(viewer.handle_key(ViewerKey::Home, narrow));
    assert_eq!(viewer.viewport(narrow).top_row, 0);

    // ASCII substring search is case-insensitive inside UTF-8 Russian text.
    type_query(&mut viewer, "rustos", wide);
    assert_eq!(viewer.query(), "rustos");
    assert_eq!(viewer.match_count(), 2);
    assert_eq!(viewer.current_match_ordinal(), Some(1));
    let first = viewer.current_match_offset().expect("first match");
    assert_eq!(text.get(first..first + 6), Some("RustOS"));

    let mut wide_memory = vec![0u8; 640 * 360 * 4];
    let mut wide_surface = unsafe {
        Surface::new(&mut wide_memory, 640, 360, 640 * 4, PixelLayout::Bgrx32)
    };
    wide_surface.fill(SENTINEL);
    viewer.paint(&mut wide_surface, wide, wide);
    assert_outside_sentinel(&wide_surface, wide);
    assert!(
        count_color(&wide_surface, wide, 0xffd166) > 20,
        "active highlight missing on Russian line"
    );

    assert!(viewer.handle_key(ViewerKey::Enter, wide));
    assert_eq!(viewer.current_match_ordinal(), Some(2));
    let second = viewer.current_match_offset().expect("second match");
    assert_ne!(second, first);
    assert_eq!(text.get(second..second + 6), Some("rustos"));
    wide_surface.fill(SENTINEL);
    viewer.paint(&mut wide_surface, wide, wide);
    assert!(count_color(&wide_surface, wide, 0xffd166) > 20);

    assert!(viewer.handle_key(ViewerKey::Escape, wide));
    assert!(!viewer.search_active());
    assert_eq!(viewer.query(), "");
    assert_eq!(viewer.match_count(), 0);
    assert_eq!(viewer.current_match_offset(), None);
    assert_eq!(viewer.current_match_ordinal(), None);
}

#[test]
fn binary_spans_rows_nul_high_bytes_search_and_narrow_clipping() {
    let mut data = vec![0u8; 128];
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = (index * 53 % 256) as u8;
    }
    data[0] = 0x00;
    data[1] = 0xff;
    data[2] = 0x07;
    // Place the ASCII search token over the 16-byte row boundary.
    data[13..19].copy_from_slice(b"RustOS");
    data[40..46].copy_from_slice(b"rustos");
    data[70..82].copy_from_slice("Привет".as_bytes());

    let mut viewer = Viewer::new();
    viewer.reset(&data);
    assert_eq!(viewer.mode(), ViewerMode::Binary);
    assert_eq!(viewer.total_bytes(), data.len());
    assert_eq!(viewer.stored_bytes(), data.len());
    assert_eq!(viewer.normalized_text(), "");
    assert_eq!(viewer.line_count(), 0);

    let wide = Rect::new(0, 0, 660, 360);
    let viewport = viewer.viewport(wide);
    assert_eq!(viewport.total_rows, data.len().div_ceil(16));
    assert!(viewport.visible_rows > 0);

    let mut memory = vec![0u8; 680 * 380 * 4];
    let mut surface = unsafe {
        Surface::new(&mut memory, 680, 380, 680 * 4, PixelLayout::Bgrx32)
    };
    surface.fill(SENTINEL);
    viewer.paint(&mut surface, wide, wide);
    assert_outside_sentinel(&surface, wide);
    assert!(count_color(&surface, wide, 0x1a2438) > 40, "hex text missing");
    assert!(count_color(&surface, wide, 0x55729a) > 20, "ASCII column missing");

    type_query(&mut viewer, "rustos", wide);
    assert_eq!(viewer.match_count(), 2);
    assert_eq!(viewer.current_match_offset(), Some(13));
    assert_eq!(viewer.current_match_ordinal(), Some(1));
    surface.fill(SENTINEL);
    viewer.paint(&mut surface, wide, wide);
    let active = count_color(&surface, wide, 0xffd166);
    assert!(active > 8, "binary active highlight missing: {active}");
    let (min_y, max_y) =
        color_y_span(&surface, wide, 0xffd166).expect("active highlight pixels");
    assert!(
        max_y.saturating_sub(min_y) >= 12,
        "highlight should span both hex rows: {min_y}..={max_y}"
    );

    assert!(viewer.handle_key(ViewerKey::Enter, wide));
    assert_eq!(viewer.current_match_offset(), Some(40));
    assert_eq!(viewer.current_match_ordinal(), Some(2));
    surface.fill(SENTINEL);
    viewer.paint(&mut surface, wide, wide);
    assert_outside_sentinel(&surface, wide);
    let reference = snapshot(&surface, 680, 380);
    assert_dirty_clip_matches(
        &viewer,
        680,
        380,
        wide,
        &reference,
        Rect::new(120, 130, 170, 120),
    );
    assert_dirty_clip_matches(
        &viewer,
        680,
        380,
        wide,
        &reference,
        Rect::new(300, 60, 2, 260),
    );

    // Very narrow binary window: one byte per row, hex/ASCII can overflow the
    // logical column but must still stay inside the widget bounds and clip.
    let narrow = Rect::new(0, 0, 110, 260);
    assert_eq!(viewer.search_rect(narrow), Rect::default());
    let narrow_vp = viewer.viewport(narrow);
    assert_eq!(narrow_vp.total_rows, data.len());
    let mut narrow_memory = vec![0u8; 130 * 280 * 4];
    let mut narrow_surface = unsafe {
        Surface::new(&mut narrow_memory, 130, 280, 130 * 4, PixelLayout::Bgrx32)
    };
    narrow_surface.fill(SENTINEL);
    viewer.paint(&mut narrow_surface, narrow, narrow);
    assert_outside_sentinel(&narrow_surface, narrow);
    assert!(
        count_color(&narrow_surface, narrow, 0x1a2438) > 20,
        "narrow hex content missing"
    );
}

#[test]
fn search_edge_cases_origin_wrapping_and_wrapped_highlight() {
    let bounds = Rect::new(0, 0, 560, 220);

    // Empty and Limit modes are not searchable and hide the search field.
    let mut viewer = Viewer::new();
    viewer.reset(&[]);
    assert_eq!(viewer.mode(), ViewerMode::Empty);
    assert_eq!(viewer.search_rect(VIEW), Rect::default());
    assert!(!viewer.handle_key(ViewerKey::Find, bounds));
    assert!(!viewer.handle_key(ViewerKey::Char(b'a'), bounds));
    assert!(!viewer.handle_key(ViewerKey::Enter, bounds));
    assert!(!viewer.handle_key(ViewerKey::FindPrev, bounds));
    assert!(!viewer.handle_key(ViewerKey::Escape, bounds));

    viewer.reset_limit(MAX_FILE_BYTES + 10);
    assert_eq!(viewer.mode(), ViewerMode::Limit);
    assert_eq!(viewer.search_rect(VIEW), Rect::default());
    assert!(!viewer.handle_key(ViewerKey::Find, bounds));
    assert!(!viewer.handle_key(ViewerKey::Char(b'a'), bounds));
    assert!(!viewer.handle_key(ViewerKey::Enter, bounds));
    assert!(!viewer.handle_key(ViewerKey::FindPrev, bounds));

    // Search origin after scrolling to the bottom picks the later match.
    let mut lines = String::new();
    for index in 0..80usize {
        if index == 0 || index == 78 {
            lines.push_str(&format!("line {index:02} target here\n"));
        } else {
            lines.push_str(&format!("line {index:02} filler text\n"));
        }
    }
    let first_offset = lines.find("target").unwrap();
    let second_offset = lines[first_offset + 1..].find("target").unwrap() + first_offset + 1;
    viewer.reset(lines.as_bytes());
    assert!(viewer.handle_key(ViewerKey::End, bounds));
    let top_before_find = viewer.viewport(bounds).top_row;
    assert!(top_before_find > 0);
    assert!(viewer.handle_key(ViewerKey::Find, bounds));
    for byte in b"target" {
        assert!(viewer.handle_key(ViewerKey::Char(*byte), bounds));
    }
    assert_eq!(viewer.match_count(), 2);
    assert_eq!(viewer.current_match_offset(), Some(second_offset));
    assert_eq!(viewer.current_match_ordinal(), Some(2));
    assert!(viewer.current_match_offset() != Some(first_offset));
    assert!(viewer.handle_key(ViewerKey::Enter, bounds));
    assert_eq!(viewer.current_match_offset(), Some(first_offset));
    assert_eq!(viewer.current_match_ordinal(), Some(1));
    assert!(viewer.handle_key(ViewerKey::Backspace, bounds));
    assert_eq!(viewer.query(), "targe");
    assert_eq!(viewer.match_count(), 2);
    assert!(viewer.handle_key(ViewerKey::Escape, bounds));
    assert_eq!(viewer.current_match_ordinal(), None);

    // A match split across two soft-wrapped rows highlights both row bands.
    viewer.reset(b"xxneedlexx\n");
    let narrow = Rect::new(0, 0, 60, 240);
    assert_eq!(viewer.search_rect(narrow), Rect::default());
    assert!(viewer.viewport(narrow).total_rows >= 3);
    assert!(viewer.handle_key(ViewerKey::Find, narrow));
    for byte in b"needle" {
        assert!(viewer.handle_key(ViewerKey::Char(*byte), narrow));
    }
    assert_eq!(viewer.match_count(), 1);
    assert_eq!(viewer.current_match_offset(), Some(2));
    assert_eq!(viewer.current_match_ordinal(), Some(1));

    let mut memory = vec![0u8; 80 * 260 * 4];
    let mut surface = unsafe {
        Surface::new(&mut memory, 80, 260, 80 * 4, PixelLayout::Bgrx32)
    };
    surface.fill(SENTINEL);
    viewer.paint(&mut surface, narrow, narrow);
    assert_outside_sentinel(&surface, narrow);
    let active = count_color(&surface, narrow, 0xffd166);
    assert!(active > 4, "wrapped active highlight missing: {active}");
    let (min_y, max_y) =
        color_y_span(&surface, narrow, 0xffd166).expect("wrapped active highlight");
    assert!(
        max_y.saturating_sub(min_y) >= 12,
        "wrapped match should highlight both rows: {min_y}..={max_y}"
    );
}

#[test]
fn dirty_clipping_edges_tiny_caret_and_small_surface() {
    let mut text = String::new();
    for index in 0..40usize {
        text.push_str(&format!(
            "Строка {index:02}: clip Lumen test with enough words to wrap at small widths.\n"
        ));
    }
    let width = 540usize;
    let height = 380usize;
    let view = Rect::new(15, 15, 500, 340);
    let mut viewer = Viewer::new();
    viewer.reset(text.as_bytes());
    type_query(&mut viewer, "lumen", view);
    assert!(viewer.handle_key(ViewerKey::PageDown, view));

    let mut ref_memory = vec![0u8; width * height * 4];
    let mut reference_surface = unsafe {
        Surface::new(
            &mut ref_memory,
            width,
            height,
            width * 4,
            PixelLayout::Bgrx32,
        )
    };
    reference_surface.fill(SENTINEL);
    viewer.paint(&mut reference_surface, view, view);
    let reference = snapshot(&reference_surface, width, height);

    let search = viewer.search_rect(view);
    assert!(!search.is_empty());
    let dirty_cases = [
        Rect::default(),
        // Entirely outside the widget bounds.
        Rect::new(0, 0, 5, 5),
        // Tiny dirty rectangle over the search caret/toolbar.
        Rect::new(search.x + search.w / 2, search.y + 6, 3, 16),
        // Single pixel inside the content area.
        Rect::new(view.x + 120, view.y + TOOLBAR_H + 40, 1, 1),
        // One horizontal text-row strip.
        Rect::new(view.x, view.y + TOOLBAR_H + 40, view.w, 18),
        // Toolbar title strip.
        Rect::new(view.x + 4, view.y + 5, 130, 26),
        // Scrollbar column segment.
        Rect::new(view.right().saturating_sub(16), view.y + TOOLBAR_H + 20, 12, 90),
        // Footer strip.
        Rect::new(
            view.x + 4,
            view.bottom().saturating_sub(FOOTER_H + 2),
            view.w.saturating_sub(8),
            FOOTER_H + 2,
        ),
        // Rect spanning toolbar, body, scrollbar and footer.
        Rect::new(view.x + 20, view.y + 8, view.w - 40, view.h - 16),
    ];
    for dirty in dirty_cases {
        assert_dirty_clip_matches(&viewer, width, height, view, &reference, dirty);
    }

    // The surface can be smaller than the widget rectangle: the viewer must
    // clip to bounds ∩ dirty ∩ surface and never write outside bounds.
    let small_w = 120usize;
    let small_h = 100usize;
    let large_bounds = Rect::new(10, 10, 300, 250);
    let mut small_memory = vec![0u8; small_w * small_h * 4];
    let mut small = unsafe {
        Surface::new(
            &mut small_memory,
            small_w,
            small_h,
            small_w * 4,
            PixelLayout::Bgrx32,
        )
    };
    small.fill(SENTINEL);
    viewer.paint(&mut small, large_bounds, Rect::new(0, 0, small_w, small_h));
    let mut outside = 0usize;
    let mut painted = 0usize;
    for y in 0..small_h {
        for x in 0..small_w {
            let inside = x >= large_bounds.x
                && x < large_bounds.right()
                && y >= large_bounds.y
                && y < large_bounds.bottom();
            let pixel = small.read_color(x, y).unwrap().to_u32();
            if inside {
                if pixel != SENTINEL.to_u32() {
                    painted += 1;
                }
            } else {
                assert_eq!(pixel, SENTINEL.to_u32(), "escaped large bounds at {x},{y}");
                outside += 1;
            }
        }
    }
    assert!(painted > 100);
    assert!(outside > 0);
}

#[test]
fn narrow_window_geometry_modes_and_search_rect_are_stable() {
    let mut viewer = Viewer::new();
    viewer.reset(
        "Узкое окно: длинная строка с кириллицей, латиницей and spaces for wrapping.\n\
         Вторая строка: Проверка переноса слов и отсечения.\n"
            .as_bytes(),
    );

    // Fixed geometry contract (including the search_rect user customization:
    // non-searchable modes return an empty rectangle).
    let wide = Rect::new(20, 20, 800, 580);
    assert_eq!(viewer.search_rect(wide), Rect::new(586, 24, 224, 28));
    assert_eq!(viewer.search_rect(Rect::new(0, 0, 132, 300)), Rect::new(10, 4, 112, 28));
    assert_eq!(viewer.search_rect(Rect::new(0, 0, 131, 300)), Rect::default());
    assert_eq!(viewer.search_rect(Rect::new(0, 0, 200, 27)), Rect::default());
    assert_eq!(viewer.search_rect(Rect::new(0, 0, 200, 28)), Rect::new(78, 4, 112, 24));

    viewer.reset(&[]);
    assert_eq!(viewer.search_rect(wide), Rect::default());
    viewer.reset_limit(MAX_FILE_BYTES + 1);
    assert_eq!(viewer.search_rect(wide), Rect::default());
    viewer.reset(&[0u8, 1, 2, 3, 0xff]);
    assert_eq!(viewer.mode(), ViewerMode::Binary);
    assert_eq!(viewer.search_rect(wide), Rect::new(586, 24, 224, 28));

    let dims = [
        (1usize, 1usize),
        (24, 20),
        (90, 60),
        (131, 120),
        (132, 80),
        (200, 40),
        (259, 200),
        (260, 200),
    ];
    let russian = "Узкое окно: строка с кириллицей и латиницей для переноса.\nВторая строка.".as_bytes();
    let binary = [0u8, 1, 2, 3, 0x7f, 0x80, 0xff, b'A'];
    for mode in [
        ViewerMode::Text,
        ViewerMode::Binary,
        ViewerMode::Empty,
        ViewerMode::Limit,
    ] {
        match mode {
            ViewerMode::Text => viewer.reset(russian),
            ViewerMode::Binary => viewer.reset(&binary),
            ViewerMode::Empty => viewer.reset(&[]),
            ViewerMode::Limit => viewer.reset_limit(MAX_FILE_BYTES + 100),
        }
        assert_eq!(viewer.mode(), mode);
        for (w, h) in dims {
            let bounds = Rect::new(3, 4, w, h);
            let sw = w + 6;
            let sh = h + 8;
            let mut memory = vec![0u8; sw * sh * 4];
            let mut surface = unsafe {
                Surface::new(&mut memory, sw, sh, sw * 4, PixelLayout::Bgrx32)
            };
            surface.fill(SENTINEL);
            viewer.paint(&mut surface, bounds, bounds);
            assert_outside_sentinel(&surface, bounds);
            let search = viewer.search_rect(bounds);
            if !matches!(mode, ViewerMode::Text | ViewerMode::Binary) || w < 132 || h < 28 {
                assert_eq!(search, Rect::default(), "mode {mode:?} at {w}x{h}");
            } else {
                assert!(!search.is_empty(), "mode {mode:?} at {w}x{h}");
                let toolbar = Rect::new(bounds.x, bounds.y, bounds.w, TOOLBAR_H.min(bounds.h));
                assert_eq!(
                    search.intersect(&toolbar),
                    search,
                    "search field escaped toolbar at {w}x{h}"
                );
            }
        }
    }

    // Narrow text window wraps more, preserves the scroll anchor and clips.
    viewer.reset(russian);
    let narrow = Rect::new(0, 0, 160, 160);
    let wide_text = Rect::new(0, 0, 700, 160);
    assert!(viewer.viewport(narrow).total_rows > viewer.viewport(wide_text).total_rows);
    assert!(viewer.handle_key(ViewerKey::PageDown, narrow));
    let anchor = viewer.anchor_byte();
    assert!(anchor > 0);
    let mut narrow_memory = vec![0u8; 180 * 180 * 4];
    let mut narrow_surface = unsafe {
        Surface::new(
            &mut narrow_memory,
            180,
            180,
            180 * 4,
            PixelLayout::Bgrx32,
        )
    };
    narrow_surface.fill(SENTINEL);
    viewer.paint(&mut narrow_surface, narrow, narrow);
    assert_outside_sentinel(&narrow_surface, narrow);
    assert_eq!(viewer.anchor_byte(), anchor);
    viewer.handle_key(ViewerKey::End, narrow);
    assert_eq!(viewer.viewport(narrow).rows_below(), 0);
}
