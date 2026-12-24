//! Reproducible host scenario with real project files and rendered PNGs.
//!
//! Run from `viewer/`:
//!   cargo run --release --example host_scenario
//!
//! It uses the real project `../README.md` and `../fixtures/demo.exe`, feeds a
//! key/wheel sequence through the public API, verifies dirty-clip isolation,
//! and writes screenshots plus `summary.txt` to `viewer/artifacts/`.

use std::fs;
use std::path::Path;

use rustos_console::gop::PixelLayout;
use rustos_console::surface::Surface;
use rustos_console::text::Color;
use rustos_console::Rect;
use rustos_viewer::{
    Viewer, ViewerKey, ViewerMode, MAX_FILE_BYTES,
};

const SCREEN_W: usize = 840;
const SCREEN_H: usize = 620;
const VIEW: Rect = Rect::new(20, 20, 800, 580);
const BG: Color = Color::from_hex(0xe6efff);
const SENTINEL: Color = Color::from_hex(0x223344);
const ACTIVE_MATCH: u32 = 0xffd166;

fn main() {
    if let Err(error) = run() {
        eprintln!("host scenario failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let artifacts = manifest.join("artifacts");
    fs::create_dir_all(&artifacts).map_err(|e| format!("create artifacts: {e}"))?;

    let readme_path = manifest.join("../README.md");
    let binary_path = manifest.join("../fixtures/demo.exe");
    let readme = fs::read(&readme_path)
        .map_err(|e| format!("read {}: {e}", readme_path.display()))?;
    let binary = fs::read(&binary_path)
        .map_err(|e| format!("read {}: {e}", binary_path.display()))?;

    let mut viewer = Viewer::new();
    viewer.reset(&readme);
    if viewer.mode() != ViewerMode::Text {
        return Err(format!("README should be text, got {:?}", viewer.mode()));
    }
    let wide_rows = viewer.viewport(VIEW).total_rows;
    let mut memory = vec![0u8; SCREEN_W * SCREEN_H * 4];
    // SAFETY: memory is exactly stride * height bytes for Bgrx32.
    let mut surface = unsafe {
        Surface::new(
            &mut memory,
            SCREEN_W,
            SCREEN_H,
            SCREEN_W * 4,
            PixelLayout::Bgrx32,
        )
    };

    surface.fill(BG);
    viewer.paint(&mut surface, VIEW, VIEW);
    let initial = snapshot(&surface, SCREEN_W, SCREEN_H);
    assert_outside_bounds(&initial, BG.to_u32());
    write_png(&surface, &artifacts.join("01-initial.png"))?;

    // Key sequence: page down, two line steps, and one wheel notch down.
    let mut scroll_changes = 0usize;
    for key in [
        ViewerKey::PageDown,
        ViewerKey::Down,
        ViewerKey::Down,
    ] {
        if viewer.handle_key(key, VIEW) {
            scroll_changes += 1;
        }
    }
    if viewer.handle_wheel(-1, VIEW) {
        scroll_changes += 1;
    }
    if scroll_changes < 3 {
        return Err(format!("expected scroll changes, got {scroll_changes}"));
    }
    let scrolled_view = viewer.viewport(VIEW);
    if scrolled_view.top_row == 0 {
        return Err("scroll did not move the viewport".into());
    }
    viewer.paint(&mut surface, VIEW, VIEW);
    let scrolled = snapshot(&surface, SCREEN_W, SCREEN_H);
    assert_outside_bounds(&scrolled, BG.to_u32());
    let scroll_diff = diff_count(&initial, &scrolled);
    if scroll_diff < 10_000 {
        return Err(format!("scroll diff too small: {scroll_diff}"));
    }
    write_png(&surface, &artifacts.join("02-scrolled.png"))?;

    // Search sequence: Ctrl+F (Find), then type a repeated ASCII word from
    // the real project file (the README text is maintained by the project).
    let query = repeated_ascii_word(viewer.normalized_text());
    if !viewer.handle_key(ViewerKey::Find, VIEW) {
        return Err("Ctrl+F did not focus the find field".into());
    }
    for byte in query.bytes() {
        if !viewer.handle_key(ViewerKey::Char(byte), VIEW) {
            return Err(format!("typing {} did not change viewer", byte as char));
        }
    }
    let matches = viewer.match_count();
    if matches < 2 || viewer.query() != query {
        return Err(format!(
            "unexpected search result query={:?} matches={matches}",
            viewer.query()
        ));
    }
    let first_match = viewer.current_match_offset();
    viewer.paint(&mut surface, VIEW, VIEW);
    let searched = snapshot(&surface, SCREEN_W, SCREEN_H);
    assert_outside_bounds(&searched, BG.to_u32());
    let search_diff = diff_count(&scrolled, &searched);
    let active_pixels = count_color(&surface, VIEW, ACTIVE_MATCH);
    if search_diff < 100 || active_pixels < 20 {
        return Err(format!(
            "search highlight missing: diff={search_diff} active_pixels={active_pixels}"
        ));
    }
    write_png(&surface, &artifacts.join("03-search.png"))?;

    // Next result via Enter.
    if !viewer.handle_key(ViewerKey::Enter, VIEW) {
        return Err("Enter did not select the next match".into());
    }
    if viewer.current_match_offset() == first_match {
        return Err("next match kept the same offset".into());
    }
    viewer.paint(&mut surface, VIEW, VIEW);
    let searched_next = snapshot(&surface, SCREEN_W, SCREEN_H);
    assert_outside_bounds(&searched_next, BG.to_u32());
    let next_diff = diff_count(&searched, &searched_next);
    if next_diff == 0 {
        return Err("next match did not change rendered pixels".into());
    }
    write_png(&surface, &artifacts.join("04-search-next.png"))?;

    // Dirty clip verification against the current rendered state.
    let dirty = Rect::new(130, 150, 270, 150);
    let mut partial_mem = vec![0u8; SCREEN_W * SCREEN_H * 4];
    // SAFETY: same dimensions and stride as `surface`.
    let mut partial = unsafe {
        Surface::new(
            &mut partial_mem,
            SCREEN_W,
            SCREEN_H,
            SCREEN_W * 4,
            PixelLayout::Bgrx32,
        )
    };
    partial.fill(SENTINEL);
    viewer.paint(&mut partial, VIEW, dirty);
    let mut inside_checked = 0usize;
    let mut outside_checked = 0usize;
    for y in 0..SCREEN_H {
        for x in 0..SCREEN_W {
            let got = partial.read_color(x, y).unwrap().to_u32();
            let inside = x >= dirty.x
                && x < dirty.right()
                && y >= dirty.y
                && y < dirty.bottom();
            if inside {
                if got != searched_next[y * SCREEN_W + x] {
                    return Err(format!("dirty clip mismatch at {x},{y}"));
                }
                inside_checked += 1;
            } else {
                if got != SENTINEL.to_u32() {
                    return Err(format!("dirty clip leaked outside at {x},{y}"));
                }
                outside_checked += 1;
            }
        }
    }

    // A second clip test where the dirty rectangle covers the whole screen:
    // only VIEW bounds may be touched.
    partial.fill(SENTINEL);
    viewer.paint(&mut partial, VIEW, Rect::new(0, 0, SCREEN_W, SCREEN_H));
    let mut bounds_inside = 0usize;
    let mut bounds_outside = 0usize;
    for y in 0..SCREEN_H {
        for x in 0..SCREEN_W {
            let got = partial.read_color(x, y).unwrap().to_u32();
            let inside = x >= VIEW.x
                && x < VIEW.right()
                && y >= VIEW.y
                && y < VIEW.bottom();
            if inside {
                if got != searched_next[y * SCREEN_W + x] {
                    return Err(format!("bounds mismatch at {x},{y}"));
                }
                bounds_inside += 1;
            } else {
                if got != SENTINEL.to_u32() {
                    return Err(format!("paint escaped bounds at {x},{y}"));
                }
                bounds_outside += 1;
            }
        }
    }

    // Narrow layout: confirms soft wraps and scrollbar at a different width.
    let mut narrow_memory = vec![0u8; 420 * 500 * 4];
    // SAFETY: memory matches 420x500 Bgrx32.
    let mut narrow_surface = unsafe {
        Surface::new(&mut narrow_memory, 420, 500, 420 * 4, PixelLayout::Bgrx32)
    };
    narrow_surface.fill(BG);
    let narrow_bounds = Rect::new(16, 16, 388, 468);
    viewer.reset(&readme);
    viewer.handle_key(ViewerKey::PageDown, narrow_bounds);
    let narrow_rows = viewer.viewport(narrow_bounds).total_rows;
    if narrow_rows <= wide_rows {
        return Err(format!(
            "narrow layout should wrap more: narrow={narrow_rows} wide={wide_rows}"
        ));
    }
    viewer.paint(&mut narrow_surface, narrow_bounds, narrow_bounds);
    write_png(&narrow_surface, &artifacts.join("05-narrow-wrap.png"))?;

    // Real binary fixture: offset + hex + ASCII, then search ASCII "DOS mode".
    viewer.reset(&binary);
    if viewer.mode() != ViewerMode::Binary {
        return Err(format!("demo.exe should be binary, got {:?}", viewer.mode()));
    }
    surface.fill(BG);
    viewer.paint(&mut surface, VIEW, VIEW);
    write_png(&surface, &artifacts.join("06-binary-hex.png"))?;
    viewer.handle_key(ViewerKey::Find, VIEW);
    for byte in b"DOS mode" {
        viewer.handle_key(ViewerKey::Char(*byte), VIEW);
    }
    if viewer.match_count() == 0 {
        return Err("DOS mode string was not found in demo.exe".into());
    }
    let binary_matches = viewer.match_count();
    viewer.paint(&mut surface, VIEW, VIEW);
    write_png(&surface, &artifacts.join("07-binary-search.png"))?;

    // Explicit empty and limit states.
    viewer.reset(&[]);
    if viewer.mode() != ViewerMode::Empty {
        return Err("empty reset did not enter Empty".into());
    }
    surface.fill(BG);
    viewer.paint(&mut surface, VIEW, VIEW);
    write_png(&surface, &artifacts.join("08-empty.png"))?;

    viewer.reset_limit(MAX_FILE_BYTES + 16 * 1024);
    if viewer.mode() != ViewerMode::Limit {
        return Err("reset_limit did not enter Limit".into());
    }
    surface.fill(BG);
    viewer.paint(&mut surface, VIEW, VIEW);
    write_png(&surface, &artifacts.join("09-limit.png"))?;

    let summary = format!(
        "RustOS viewer host scenario\n\
         real text file: {}\n\
         real binary file: {}\n\
         screen: {SCREEN_W}x{SCREEN_H}, viewer bounds: {}x{}+{},{} (dirty={}x{}+{},{})\n\
         README bytes={} lines={} wide_rows={} narrow_rows={} scrolled_top={}\n\
         query={:?} matches={} current_match={:?} active_highlight_pixels={}\n\
         pixel diffs: initial->scrolled={} scrolled->search={} search->next={}\n\
         clip check 1: inside={} exact, outside={} untouched (dirty {}x{}+{},{})\n\
         clip check 2: inside={} exact, outside={} untouched (dirty=full screen)\n\
         binary bytes={} rows_wide={} binary_search_matches={}\n\
         images: 01-initial.png, 02-scrolled.png, 03-search.png, 04-search-next.png, \
         05-narrow-wrap.png, 06-binary-hex.png, 07-binary-search.png, 08-empty.png, 09-limit.png\n",
        readme_path.display(),
        binary_path.display(),
        VIEW.w,
        VIEW.h,
        VIEW.x,
        VIEW.y,
        dirty.w,
        dirty.h,
        dirty.x,
        dirty.y,
        readme.len(),
        viewer_line_count_for_report(&readme),
        wide_rows,
        narrow_rows,
        scrolled_view.top_row,
        query.as_str(),
        matches,
        first_match,
        active_pixels,
        scroll_diff,
        search_diff,
        next_diff,
        inside_checked,
        outside_checked,
        dirty.w,
        dirty.h,
        dirty.x,
        dirty.y,
        bounds_inside,
        bounds_outside,
        binary.len(),
        (binary.len() + 15) / 16,
        binary_matches,
    );
    fs::write(artifacts.join("summary.txt"), &summary)
        .map_err(|e| format!("write summary: {e}"))?;
    print!("{summary}");
    Ok(())
}

fn viewer_line_count_for_report(bytes: &[u8]) -> usize {
    let mut viewer = Viewer::new();
    viewer.reset(bytes);
    viewer.line_count()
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
    if best.is_empty() {
        // Any non-empty ASCII text has a repeated character; this is only a
        // defensive fallback for an unexpectedly exotic project README.
        best.push('e');
    }
    best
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

fn diff_count(a: &[u32], b: &[u32]) -> usize {
    a.iter().zip(b).filter(|(x, y)| x != y).count()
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

fn assert_outside_bounds(pixels: &[u32], bg: u32) {
    for y in 0..SCREEN_H {
        for x in 0..SCREEN_W {
            let inside = x >= VIEW.x
                && x < VIEW.right()
                && y >= VIEW.y
                && y < VIEW.bottom();
            if !inside && pixels[y * SCREEN_W + x] != bg {
                panic!("viewer painted outside its bounds at {x},{y}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Dependency-free PNG writer: RGB8, filter 0, fixed-Huffman DEFLATE with
// distance-1 runs (solid UI backgrounds compress well, no external crates).
// ---------------------------------------------------------------------------

fn write_png(surface: &Surface<'_>, path: &Path) -> Result<(), String> {
    let w = surface.width();
    let h = surface.height();
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0); // PNG filter: None
        for x in 0..w {
            let color = surface
                .read_color(x, y)
                .ok_or_else(|| format!("pixel out of surface at {x},{y}"))?;
            raw.push(color.r);
            raw.push(color.g);
            raw.push(color.b);
        }
    }
    let zlib = deflate_fixed_rle(&raw);
    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    write_chunk(&mut png, b"IHDR", &ihdr);
    write_chunk(&mut png, b"IDAT", &zlib);
    write_chunk(&mut png, b"IEND", &[]);
    fs::write(path, png).map_err(|e| format!("write {}: {e}", path.display()))
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

struct BitWriter {
    out: Vec<u8>,
    bits: u64,
    count: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            bits: 0,
            count: 0,
        }
    }

    fn write_bits(&mut self, value: u32, n: u8) {
        self.bits |= (value as u64) << self.count;
        self.count += n;
        while self.count >= 8 {
            self.out.push(self.bits as u8);
            self.bits >>= 8;
            self.count -= 8;
        }
    }

    fn write_huffman(&mut self, code: u32, n: u8) {
        for i in (0..n).rev() {
            self.write_bits((code >> i) & 1, 1);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.out.push(self.bits as u8);
        }
        self.out
    }
}

fn deflate_fixed_rle(raw: &[u8]) -> Vec<u8> {
    let mut bits = BitWriter::new();
    bits.write_bits(1, 1); // BFINAL
    bits.write_bits(1, 2); // BTYPE = fixed Huffman
    let mut i = 0usize;
    while i < raw.len() {
        let byte = raw[i];
        let mut run = 1usize;
        while i + run < raw.len() && raw[i + run] == byte && run < 258 {
            run += 1;
        }
        if run >= 3 {
            let take = run.min(10);
            let len_code = 257 + (take - 3);
            bits.write_huffman((len_code - 256) as u32, 7);
            bits.write_huffman(0, 5); // distance code 0 => distance 1
            i += take;
        } else {
            write_fixed_literal(&mut bits, byte);
            i += 1;
        }
    }
    bits.write_huffman(0, 7); // end-of-block symbol 256
    let compressed = bits.finish();
    let mut zlib = Vec::with_capacity(compressed.len() + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    zlib.extend_from_slice(&compressed);
    zlib.extend_from_slice(&adler32(raw).to_be_bytes());
    zlib
}

fn write_fixed_literal(bits: &mut BitWriter, byte: u8) {
    if byte <= 143 {
        bits.write_huffman(0x30 + byte as u32, 8);
    } else {
        bits.write_huffman(0x190 + (byte as u32 - 144), 9);
    }
}
