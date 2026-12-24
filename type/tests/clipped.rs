//! Byte-for-byte checks for `draw_text_clipped` on every baked face.
//!
//! A clipped render is compared against the full `draw_text` render masked
//! to the clip rectangle: pixels inside the clip must match exactly and
//! everything outside must remain the background. This covers Cyrillic,
//! Latin, symbols, fallback `?`, controls, alpha scaling, negative pens,
//! canvas edges, degenerate clips and pen advancement.

use rustos_type::*;

const BG: Rgb = Rgb::new(12, 18, 30);
const FG: Rgb = Rgb::new(238, 140, 78);
const MIXED: &str = "RustOS — Файл «Отчёт №1» 2026.txt (ЁЖЗИЙ, ёжик) → ✓";

fn bg_buf(width: usize, height: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(width * height * 4);
    for _ in 0..width * height {
        buf.extend_from_slice(&[BG.r, BG.g, BG.b, 255]);
    }
    buf
}

fn full_masked_to_clip(
    full: &[u8],
    bg: &[u8],
    width: usize,
    height: usize,
    clip: (i32, i32, i32, i32),
) -> Vec<u8> {
    let mut expected = bg.to_vec();
    if clip.2 <= 0 || clip.3 <= 0 {
        return expected;
    }
    let x0 = (clip.0 as i64).clamp(0, width as i64) as usize;
    let y0 = (clip.1 as i64).clamp(0, height as i64) as usize;
    let x1 = (clip.0 as i64 + clip.2 as i64).clamp(0, width as i64) as usize;
    let y1 = (clip.1 as i64 + clip.3 as i64).clamp(0, height as i64) as usize;
    if x0 >= x1 || y0 >= y1 {
        return expected;
    }
    for y in y0..y1 {
        let a = (y * width + x0) * 4;
        let b = (y * width + x1) * 4;
        expected[a..b].copy_from_slice(&full[a..b]);
    }
    expected
}

#[allow(clippy::too_many_arguments)]
fn assert_clip_matches(
    face: &Face,
    text: &str,
    width: usize,
    height: usize,
    pen_x: i32,
    pen_y: i32,
    alpha: u8,
    clips: &[(i32, i32, i32, i32)],
) {
    let bg = bg_buf(width, height);
    let mut full = bg.clone();
    let full_end = {
        let mut canvas = RgbaCanvas::from_packed(&mut full, width as i32, height as i32);
        draw_text(&mut canvas, face, pen_x, pen_y, text, FG, alpha)
    };
    for &clip in clips {
        let mut actual = bg.clone();
        let clipped_end = {
            let mut canvas = RgbaCanvas::from_packed(&mut actual, width as i32, height as i32);
            draw_text_clipped(&mut canvas, face, pen_x, pen_y, text, FG, alpha, clip)
        };
        assert_eq!(
            clipped_end, full_end,
            "{} pen mismatch for clip {clip:?} alpha {alpha} text {text:?}",
            face.name
        );
        let expected = full_masked_to_clip(&full, &bg, width, height, clip);
        assert_eq!(
            actual, expected,
            "{} pixel mismatch for clip {clip:?} alpha {alpha} text {text:?}",
            face.name
        );
    }
}

#[test]
fn clipped_matches_full_render_on_every_face_including_cyrillic() {
    assert_eq!(FACES.len(), 12);
    for face in FACES {
        let mixed_w = measure_text(face, MIXED);
        let alphabet_w = measure_text(face, CYRILLIC_LETTERS);
        let width = mixed_w.max(alphabet_w) as usize + 80;
        let height = face.line_height as usize + 36;
        let w_i = width as i32;
        let h_i = height as i32;
        let pen_x = 20;
        let pen_y = 12;
        let mid = pen_x + mixed_w / 2;
        let right = pen_x + mixed_w - 10;
        let line_bottom = pen_y + face.line_height as i32;

        let rich_clips = [
            (0, 0, 0, 0),
            (pen_x, pen_y, 0, 20),
            (pen_x, pen_y, 20, 0),
            (pen_x, pen_y, -5, 20),
            (pen_x, pen_y, 20, -5),
            (0, 0, w_i, h_i),
            (-50, -50, w_i + 100, h_i + 100),
            (0, 0, w_i, pen_y - 1),
            (0, 0, w_i, pen_y + 3),
            (pen_x, pen_y, 1, 1),
            (pen_x + 10, pen_y, 24, 20),
            (mid, pen_y + 4, 32, h_i - pen_y - 8),
            (right, 0, 40, h_i),
            (pen_x - 12, pen_y, 14, h_i - pen_y),
            (0, pen_y, w_i, line_bottom - pen_y - 4),
            (0, line_bottom, w_i, h_i),
            (w_i + 10, pen_y, 16, 20),
            (pen_x, h_i + 10, 20, 20),
            (i32::MAX, i32::MAX, 10, 10),
            (i32::MIN, i32::MIN, 10, 10),
            (pen_x + 5, pen_y + 2, i32::MAX, i32::MAX),
        ];
        assert_clip_matches(
            face, MIXED, width, height, pen_x, pen_y, 255, &rich_clips,
        );

        // Alpha scaling and partial coverage must clip identically too.
        let alpha_clips = [
            (pen_x, pen_y, 30, 22),
            (mid, pen_y, 40, 24),
            (0, 0, w_i, h_i),
            (-20, pen_y, w_i, 16),
        ];
        assert_clip_matches(
            face, MIXED, width, height, pen_x, pen_y, 96, &alpha_clips,
        );

        // The complete Russian alphabet (uppercase, lowercase, Ё/ё) on every
        // face, including narrow windows through the middle of the line.
        let alphabet_clips = [
            (pen_x, pen_y, 1, 1),
            (pen_x + alphabet_w / 2, pen_y, 28, height as i32),
            (pen_x - 15, pen_y, 30, height as i32),
            (-40, -10, width as i32 + 80, height as i32 + 20),
        ];
        assert_clip_matches(
            face,
            CYRILLIC_LETTERS,
            width,
            height,
            pen_x,
            pen_y,
            255,
            &alphabet_clips,
        );
    }
}

#[test]
fn clipped_handles_negative_pen_and_canvas_edges_on_all_faces() {
    for face in FACES {
        let width = 420usize;
        let height = 48usize;
        let clips = [
            (0, 0, width as i32, height as i32),
            (0, 0, 37, 19),
            (40, 6, 64, 24),
            (-25, -15, 80, 50),
            (width as i32 - 20, 0, 40, height as i32),
            (width as i32 + 20, 0, 20, 20),
        ];
        assert_clip_matches(face, MIXED, width, height, -19, -7, 255, &clips);
    }
}

struct Probe {
    width: i32,
    height: i32,
    calls: usize,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
}

impl Probe {
    fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            calls: 0,
            min_x: i32::MAX,
            max_x: i32::MIN,
            min_y: i32::MAX,
            max_y: i32::MIN,
        }
    }
}

impl Canvas for Probe {
    fn width(&self) -> i32 {
        self.width
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn blend_pixel(&mut self, x: i32, y: i32, _color: Rgb, _alpha: u8) {
        self.calls += 1;
        self.min_x = self.min_x.min(x);
        self.max_x = self.max_x.max(x);
        self.min_y = self.min_y.min(y);
        self.max_y = self.max_y.max(y);
    }
}

#[test]
fn clipped_pen_alpha_empty_clip_and_blend_culling_contract() {
    for face in FACES {
        let text = "A\tБ\nЖ 😀 Ёжик";
        let probe_w = 700;
        let probe_h = 64;
        let pen_x = 17;
        let pen_y = 9;
        let expected_advance = measure_text(face, text);

        // Degenerate and off-canvas clips draw nothing but return the full pen.
        let empty_clips = [
            (0, 0, 0, 10),
            (0, 0, 10, 0),
            (0, 0, -1, 10),
            (0, 0, 10, -1),
            (-200, -200, 50, 50),
            (probe_w + 10, 0, 20, 20),
            (0, probe_h + 10, 20, 20),
            (i32::MAX, i32::MAX, 20, 20),
            (i32::MIN, i32::MIN, 20, 20),
        ];
        for clip in empty_clips {
            let mut probe = Probe::new(probe_w, probe_h);
            let end = draw_text_clipped(
                &mut probe,
                face,
                pen_x,
                pen_y,
                text,
                FG,
                255,
                clip,
            );
            assert_eq!(end, pen_x + expected_advance, "{} clip {clip:?}", face.name);
            assert_eq!(probe.calls, 0, "{} clip {clip:?} touched pixels", face.name);
        }

        // alpha == 0 skips all pixel work but keeps the same return pen.
        let mut probe = Probe::new(probe_w, probe_h);
        let end = draw_text_clipped(
            &mut probe,
            face,
            pen_x,
            pen_y,
            text,
            FG,
            0,
            (0, 0, probe_w, probe_h),
        );
        assert_eq!(end, pen_x + expected_advance);
        assert_eq!(probe.calls, 0);

        // A small clip touches only pixels inside the clip and does strictly
        // less blending than the unclipped draw over the same canvas.
        let clip = (40, 10, 36, 18);
        let mut clipped = Probe::new(probe_w, probe_h);
        let clipped_end = draw_text_clipped(
            &mut clipped,
            face,
            pen_x,
            pen_y,
            text,
            FG,
            255,
            clip,
        );
        assert_eq!(clipped_end, pen_x + expected_advance);
        assert!(clipped.calls > 0, "{}: clip missed all glyphs", face.name);
        assert!(clipped.min_x >= clip.0 && clipped.max_x < clip.0 + clip.2);
        assert!(clipped.min_y >= clip.1 && clipped.max_y < clip.1 + clip.3);

        let mut full = Probe::new(probe_w, probe_h);
        let full_end = draw_text(&mut full, face, pen_x, pen_y, text, FG, 255);
        assert_eq!(full_end, clipped_end);
        assert!(
            clipped.calls < full.calls,
            "{}: clipped {} calls vs full {}",
            face.name,
            clipped.calls,
            full.calls
        );

        // `?Sized` Canvas compatibility: works through a trait object.
        let mut dynamic = Probe::new(probe_w, probe_h);
        let dynamic_end = draw_text_clipped(
            &mut dynamic as &mut dyn Canvas,
            face,
            pen_x,
            pen_y,
            text,
            FG,
            255,
            clip,
        );
        assert_eq!(dynamic_end, clipped_end);
        assert_eq!(dynamic.calls, clipped.calls);
    }
}
