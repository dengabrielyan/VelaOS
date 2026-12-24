//! Host benchmark: `draw_text_clipped` vs the old `draw_text` + Canvas clip
//! path for narrow dirty rectangles.
//!
//! Run with:
//!   cargo run --release --example bench_clipped
//!
//! The buffer is 1024x64 (a single UI text line) so the measurement focuses
//! on glyph lookup/mask decoding and blending, not framebuffer allocation.

use std::env;
use std::hint::black_box;
use std::time::Instant;

use rustos_type::*;

const W: i32 = 1024;
const H: i32 = 64;
const PEN_X: i32 = 16;
const PEN_Y: i32 = 14;
const BG: Rgb = Rgb::new(12, 18, 30);
const FG: Rgb = Rgb::new(238, 240, 246);

const TEXT: &str = "RustOS — Файл «Отчёт №1» 2026.txt · Ёжик и Ёлка · съешь ещё этих мягких булок · 1 250 ₽";
const PREFIX: &str = "RustOS — Файл «Отчёт №1» 2026.txt · ";

struct GatedCanvas<'a> {
    pixels: &'a mut [u8],
    width: i32,
    height: i32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl<'a> GatedCanvas<'a> {
    fn new(pixels: &'a mut [u8], clip: (i32, i32, i32, i32)) -> Self {
        let x0 = clip.0.max(0);
        let y0 = clip.1.max(0);
        let x1 = clip.0.saturating_add(clip.2).min(W);
        let y1 = clip.1.saturating_add(clip.3).min(H);
        Self {
            pixels,
            width: W,
            height: H,
            x0,
            y0,
            x1,
            y1,
        }
    }
}

impl Canvas for GatedCanvas<'_> {
    fn width(&self) -> i32 {
        self.width
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8) {
        if x < self.x0 || x >= self.x1 || y < self.y0 || y >= self.y1 {
            return;
        }
        let i = ((y as usize * self.width as usize) + x as usize) * 4;
        let dst = Rgb::new(self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]);
        let out = blend_over(dst, color, alpha);
        self.pixels[i] = out.r;
        self.pixels[i + 1] = out.g;
        self.pixels[i + 2] = out.b;
        self.pixels[i + 3] = 0xFF;
    }
}

fn background() -> Vec<u8> {
    let mut pixels = vec![0u8; (W * H * 4) as usize];
    for px in pixels.as_chunks_mut::<4>().0 {
        px[0] = BG.r;
        px[1] = BG.g;
        px[2] = BG.b;
        px[3] = 0xFF;
    }
    pixels
}

fn time_ns<F: FnMut() -> i32>(mut f: F, iters: usize, trials: usize) -> (f64, f64) {
    let mut samples = Vec::with_capacity(trials);
    for _ in 0..trials {
        let start = Instant::now();
        for _ in 0..iters {
            black_box(f());
        }
        let elapsed = start.elapsed().as_nanos() as f64;
        samples.push(elapsed / iters as f64);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (samples[samples.len() / 2], samples[0])
}

fn bench_clip(
    label: &str,
    clip: (i32, i32, i32, i32),
    iters: usize,
    trials: usize,
) {
    let face = &SANS_16;
    let mut buf_a = background();
    let mut buf_b = background();

    // Warm up caches and page mappings.
    for _ in 0..200 {
        let mut c = GatedCanvas::new(&mut buf_a, clip);
        black_box(draw_text(&mut c, face, PEN_X, PEN_Y, TEXT, FG, 255));
        let mut c = GatedCanvas::new(&mut buf_b, clip);
        black_box(draw_text_clipped(
            &mut c, face, PEN_X, PEN_Y, TEXT, FG, 255, clip,
        ));
    }

    // Correctness sanity check for this exact clip before timing.
    buf_a = background();
    buf_b = background();
    let end_a = {
        let mut c = GatedCanvas::new(&mut buf_a, clip);
        draw_text(&mut c, face, PEN_X, PEN_Y, TEXT, FG, 255)
    };
    let end_b = {
        let mut c = GatedCanvas::new(&mut buf_b, clip);
        draw_text_clipped(&mut c, face, PEN_X, PEN_Y, TEXT, FG, 255, clip)
    };
    assert_eq!(end_a, end_b);
    assert_eq!(buf_a, buf_b, "bench clip {clip:?} differs");

    let (old_med, old_min) = time_ns(
        || {
            let mut c = GatedCanvas::new(&mut buf_a, clip);
            draw_text(&mut c, face, PEN_X, PEN_Y, TEXT, FG, 255)
        },
        iters,
        trials,
    );
    let (new_med, new_min) = time_ns(
        || {
            let mut c = GatedCanvas::new(&mut buf_b, clip);
            draw_text_clipped(&mut c, face, PEN_X, PEN_Y, TEXT, FG, 255, clip)
        },
        iters,
        trials,
    );
    println!(
        "{label:<28} clip=({:>3},{:>2},{:>3},{:>2})  old={:>8.0} ns (min {:>8.0})  new={:>7.0} ns (min {:>7.0})  speedup={:>5.2}x",
        clip.0,
        clip.1,
        clip.2,
        clip.3,
        old_med,
        old_min,
        new_med,
        new_min,
        old_med / new_med
    );
}

fn main() {
    if cfg!(debug_assertions) {
        eprintln!("warning: build with --release for meaningful timings");
    }
    let text_w = measure_text(&SANS_16, TEXT);
    assert!(text_w < W - 64, "benchmark text too wide: {text_w}");
    let prefix_w = measure_text(&SANS_16, PREFIX);
    println!(
        "rustos-type draw_text_clipped benchmark: {}x{} line, SANS_16, {} chars, width {} px, pen ({},{})",
        W,
        H,
        TEXT.chars().count(),
        text_w,
        PEN_X,
        PEN_Y
    );
    println!("(old = draw_text into full canvas with Canvas-side clip; new = draw_text_clipped)");

    let iters = env::var("BENCH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000);
    let trials = 5;
    let mid_x = PEN_X + prefix_w;
    let tail_x = PEN_X + text_w - 48;
    bench_clip("full canvas", (0, 0, W, H), iters, trials);
    bench_clip("wide strip 200 px", (PEN_X, PEN_Y, 200, 24), iters, trials);
    bench_clip("narrow dirty 120 px", (mid_x, PEN_Y, 120, 24), iters, trials);
    bench_clip("dirty cell strip 64 px", (mid_x, PEN_Y, 64, 22), iters, trials);
    bench_clip("few glyphs 32 px", (mid_x, PEN_Y, 32, 20), iters, trials);
    bench_clip("one glyph 16 px", (mid_x, PEN_Y, 16, 20), iters, trials);
    bench_clip("tail 40 px", (tail_x, PEN_Y, 40, 22), iters, trials);
    bench_clip("empty off-canvas", (-200, -200, 50, 50), iters, trials);
}
