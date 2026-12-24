//! Prove the hot text APIs never allocate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rustos_type::*;

struct CountingAlloc;

static TRACK: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn note_alloc() {
    if TRACK.load(Ordering::Relaxed) {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_alloc();
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_alloc();
        System.alloc_zeroed(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_alloc();
        System.realloc(ptr, layout, new_size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

#[test]
fn text_lookup_measure_and_draw_do_not_allocate() {
    // Allocate all buffers and strings before enabling the tracker.
    let mut buf = vec![0u8; 640 * 56 * 4].into_boxed_slice();
    let sample = String::from(
        "RustOS — Файл «Отчёт №1» 2026.txt (ЁЖЗИЙ, ёжик) → ✓ Ёлка 100 ₽",
    );
    let alphabet = String::from(CYRILLIC_LETTERS);

    ALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);

    let width = measure_text(&SANS_16, &sample);
    let (end, alpha_end, clipped_end, char_adv) = {
        let mut canvas = RgbaCanvas::from_packed(&mut buf, 640, 56);
        canvas.fill(Rgb::BLACK);
        let end = draw_text(&mut canvas, &SANS_16, 6, 8, &sample, Rgb::WHITE, 255);
        let alpha_end = draw_text(&mut canvas, &SANS_16, 6, 8, &alphabet, Rgb::WHITE, 0);
        let clipped_end = draw_text_clipped(
            &mut canvas,
            &SANS_16,
            6,
            8,
            &sample,
            Rgb::WHITE,
            255,
            (24, 8, 48, 22),
        );
        let char_adv = draw_char(&mut canvas, &MONO_13, 'Ё', 4, 4, Rgb::WHITE, 255);
        for _ in 0..8 {
            for ch in alphabet.chars() {
                let _ = draw_char(&mut canvas, &MONO_13, ch, 4, 4, Rgb::WHITE, 128);
            }
        }
        (end, alpha_end, clipped_end, char_adv)
    };
    let lookup = MONO_13.glyph_index('ё');
    let glyph = MONO_13.glyph('Ж').unwrap();
    let coverage = glyph_coverage(&MONO_13, glyph, 1, 1);
    let measured_mono = measure_text(&MONO_13, &alphabet);
    let _ = draw_text(
        &mut RgbaCanvas::from_packed(&mut buf, 640, 56),
        &MONO_13,
        0,
        0,
        &sample,
        Rgb::WHITE,
        255,
    );

    TRACK.store(false, Ordering::SeqCst);
    let allocs = ALLOC_COUNT.load(Ordering::SeqCst);

    assert_eq!(allocs, 0, "text APIs allocated {allocs} times");
    assert!(width > 0);
    assert_eq!(end, 6 + width);
    assert_eq!(alpha_end, 6 + measure_text(&SANS_16, &alphabet));
    assert_eq!(clipped_end, end);
    assert_eq!(char_adv, 8);
    assert_eq!(measured_mono, 8 * 66);
    assert_eq!(lookup, MONO_13.glyph_index('ё'));
    assert!(lookup.unwrap() >= ASCII_COUNT);
    assert!(coverage.is_multiple_of(17));
}
