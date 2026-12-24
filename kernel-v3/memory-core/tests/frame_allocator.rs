//! Independent regression and stress tests for `rustos_memory_core::frame`.
//!
//! These tests use only the public allocator API. They deliberately include
//! odd frame counts, endpoint alignment, owned-vs-reserved separation,
//! fragmentation, error matrices, repeated fill/drain cycles, and a
//! deterministic model-based fuzz loop.

use rustos_memory_core::frame::{
    FRAME_SIZE, FrameAllocator, FrameStats, FreeError,
};

const PAGE: u64 = FRAME_SIZE as u64;

fn allocator(frames: usize) -> FrameAllocator<'static> {
    let bitmap = vec![0u8; FrameAllocator::bitmap_bytes(frames)].into_boxed_slice();
    FrameAllocator::new(Box::leak(bitmap), frames)
}

fn assert_stats(alloc: &FrameAllocator<'_>, frames: usize, free: usize, alloc_calls: u64, free_calls: u64) {
    let stats: FrameStats = alloc.stats();
    assert_eq!(stats.managed_frames, frames, "managed_frames");
    assert_eq!(stats.free_frames, free, "free_frames");
    assert_eq!(stats.allocated_frames, frames - free, "allocated_frames");
    assert_eq!(stats.alloc_calls, alloc_calls, "alloc_calls");
    assert_eq!(stats.free_calls, free_calls, "free_calls");
}

#[test]
fn bitmap_width_zero_frames_and_padding_boundaries() {
    for frames in [0usize, 1, 7, 8, 9, 15, 16, 17, 63, 64, 65] {
        let bytes = FrameAllocator::bitmap_bytes(frames);
        assert_eq!(bytes, 2 * frames.div_ceil(8), "two bitmaps for {frames}");
        assert_eq!(bytes % 2, 0);
        // Exact-size and oversized bitmaps must both be accepted.
        let mut exact = vec![0u8; bytes];
        let alloc = FrameAllocator::new(&mut exact, frames);
        assert_stats(&alloc, frames, 0, 0, 0);
        let mut extra = vec![0u8; bytes + 3];
        let alloc = FrameAllocator::new(&mut extra, frames);
        assert_stats(&alloc, frames, 0, 0, 0);
    }

    // Zero frames: every operation is a benign no-op / error, never a panic.
    let mut alloc = allocator(0);
    assert_stats(&alloc, 0, 0, 0, 0);
    alloc.mark_free(0, PAGE);
    alloc.mark_used(0, PAGE);
    alloc.mark_free(u64::MAX, u64::MAX);
    alloc.mark_used(u64::MAX, u64::MAX);
    assert_eq!(alloc.alloc(), None);
    assert_eq!(alloc.alloc_contiguous(0), None);
    assert_eq!(alloc.alloc_contiguous(1), None);
    assert_eq!(alloc.free(0), Err(FreeError::OutOfRange));
    assert_eq!(alloc.is_allocated(0), None);
    assert_stats(&alloc, 0, 0, 0, 0);

    // Odd counts: frames beyond the managed range never leak into allocation.
    for frames in [1usize, 7, 9, 17, 65] {
        let mut alloc = allocator(frames);
        alloc.mark_free(0, frames as u64 * PAGE + 5 * PAGE);
        assert_eq!(alloc.stats().free_frames, frames);
        let mut seen = Vec::new();
        for _ in 0..frames {
            let frame = alloc.alloc().expect("alloc within odd frame count");
            assert_eq!(frame % PAGE, 0);
            assert!(frame < frames as u64 * PAGE);
            assert!(!seen.contains(&frame));
            seen.push(frame);
        }
        assert_eq!(alloc.alloc(), None);
        assert_eq!(alloc.stats().free_frames, 0);
        // Out-of-range addresses around the padding frames are rejected.
        assert_eq!(alloc.is_allocated(frames as u64 * PAGE), None);
        assert_eq!(alloc.free(frames as u64 * PAGE), Err(FreeError::OutOfRange));
        for frame in seen {
            alloc.free(frame).unwrap();
        }
        assert_eq!(alloc.stats().free_frames, frames);
    }
}

#[test]
#[should_panic(expected = "bitmap too small")]
fn new_rejects_short_bitmap() {
    let frames = 9usize;
    let mut bitmap = vec![0u8; FrameAllocator::bitmap_bytes(frames) - 1];
    let _ = FrameAllocator::new(&mut bitmap, frames);
}

#[test]
fn mark_free_aligns_inwards_and_clips_to_managed_range() {
    let mut alloc = allocator(16);

    // No whole frame is fully contained in these ranges.
    alloc.mark_free(1, PAGE - 1);
    alloc.mark_free(1, 2 * PAGE - 2);
    alloc.mark_free(PAGE - 1, 2);
    assert_eq!(alloc.stats().free_frames, 0);

    // [1, 2P+1) fully contains only frame 1.
    alloc.mark_free(1, 2 * PAGE);
    assert_eq!(alloc.stats().free_frames, 1);
    assert_eq!(alloc.alloc(), Some(PAGE));
    assert_eq!(alloc.alloc(), None);
    alloc.free(PAGE).unwrap();

    // Unaligned range [4P+123, 6P+123) fully contains only frame 5.
    let mut alloc = allocator(16);
    alloc.mark_free(4 * PAGE + 123, 2 * PAGE);
    assert_eq!(alloc.stats().free_frames, 1);
    assert_eq!(alloc.alloc(), Some(5 * PAGE));
    assert_eq!(alloc.alloc(), None);

    // Clipping: range larger than the managed area frees every frame once.
    let mut alloc = allocator(16);
    alloc.mark_free(0, 100 * PAGE);
    assert_eq!(alloc.stats().free_frames, 16);
    alloc.mark_free(0, 100 * PAGE);
    assert_eq!(alloc.stats().free_frames, 16, "already free not counted twice");
    alloc.mark_free(16 * PAGE, 100 * PAGE);
    alloc.mark_free(17 * PAGE, 100 * PAGE);
    assert_eq!(alloc.stats().free_frames, 16);
    for _ in 0..16 {
        assert!(alloc.alloc().is_some());
    }
    assert_eq!(alloc.alloc(), None);
}

#[test]
fn mark_free_huge_len_clips_to_limit_instead_of_losing_the_range() {
    // `mark_free` is documented to clip `[addr, addr + len)` to the managed
    // range. As with `mark_used`, a length that overflows `addr + len` must be
    // treated as extending to the end of the address space, then clipped.
    let mut alloc = allocator(8);
    alloc.mark_free(0, u64::MAX);
    assert_eq!(
        alloc.stats().free_frames,
        8,
        "mark_free(0, u64::MAX) must clip to all managed frames"
    );

    let mut alloc = allocator(8);
    alloc.mark_free(3 * PAGE, u64::MAX - PAGE);
    assert_eq!(
        alloc.stats().free_frames,
        5,
        "mark_free(3 pages, overflowing len) must clip to frames 3..8"
    );
    assert_eq!(alloc.alloc(), Some(3 * PAGE));
}

#[test]
fn mark_used_touches_partial_endpoints_and_separates_owned_from_reserved() {
    let mut alloc = allocator(16);
    alloc.mark_free(0, 16 * PAGE);
    assert_eq!(alloc.stats().free_frames, 16);

    // A one-byte range at the end of frame 0 plus start of frame 1 touches
    // both frames; a zero-length range touches none.
    alloc.mark_used(0, 0);
    assert_eq!(alloc.stats().free_frames, 16);
    alloc.mark_used(PAGE - 1, 2);
    assert_eq!(alloc.stats().free_frames, 14);
    assert_eq!(alloc.free(0), Err(FreeError::NotAllocated));
    assert_eq!(alloc.free(PAGE), Err(FreeError::NotAllocated));
    assert_eq!(alloc.is_allocated(0), Some(true));
    assert_eq!(alloc.is_allocated(PAGE), Some(true));

    // Allocate a frame, then try to free it via mark_free/mark_used/free.
    let frame = alloc.alloc().expect("frame 2 is free");
    assert_eq!(frame, 2 * PAGE);
    alloc.mark_free(0, 16 * PAGE);
    // mark_free makes the two reserved frames 0 and 1 usable again, but the
    // owned frame 2 must remain busy.
    assert_eq!(alloc.stats().free_frames, 15);
    assert_eq!(alloc.is_allocated(frame), Some(true));
    // Overlapping mark_free of already-free frames is idempotent.
    alloc.mark_free(3 * PAGE, 5 * PAGE);
    assert_eq!(alloc.stats().free_frames, 15);

    // Reserved frames cannot be returned through free(); only owned ones can.
    assert_eq!(alloc.free(0), Err(FreeError::NotAllocated));
    assert_eq!(alloc.free(PAGE), Err(FreeError::NotAllocated));
    assert_eq!(alloc.free(frame), Ok(()));
    assert_eq!(alloc.free(frame), Err(FreeError::NotAllocated));
    assert_eq!(alloc.stats().free_frames, 16);

    // mark_used on an owned frame is a no-op and never changes ownership.
    let other = alloc.alloc().unwrap();
    assert_eq!(alloc.stats().free_frames, 15);
    alloc.mark_used(other, PAGE);
    assert_eq!(alloc.stats().free_frames, 15);
    assert_eq!(alloc.free(other), Ok(()));
    assert_eq!(alloc.stats().free_frames, 16);

    // Saturated end clips, and huge addr/len never underflow counters.
    let mut alloc = allocator(8);
    alloc.mark_free(0, 8 * PAGE);
    alloc.mark_used(0, u64::MAX);
    assert_eq!(alloc.stats().free_frames, 0);
    alloc.mark_used(0, u64::MAX);
    alloc.mark_used(u64::MAX, u64::MAX);
    assert_eq!(alloc.stats().free_frames, 0);
    assert_eq!(alloc.alloc(), None);
}

#[test]
fn alloc_wrap_hint_cycles_and_owned_reuse() {
    let frames = 37usize;
    let mut alloc = allocator(frames);
    alloc.mark_free(0, frames as u64 * PAGE);
    let mut baseline_alloc = 0u64;
    let mut baseline_free = 0u64;

    for cycle in 0..40u64 {
        let mut frames_this_cycle = Vec::with_capacity(frames);
        for _ in 0..frames {
            let frame = alloc.alloc().expect("full drain");
            assert_eq!(frame % PAGE, 0);
            assert!(frame < frames as u64 * PAGE);
            assert!(!frames_this_cycle.contains(&frame), "duplicate allocation");
            frames_this_cycle.push(frame);
        }
        assert_eq!(alloc.alloc(), None, "drained allocator must return None");
        baseline_alloc += frames as u64;
        assert_stats(
            &alloc,
            frames,
            0,
            baseline_alloc,
            baseline_free,
        );

        // Free in a rotated pattern so hint/min() and wrap-around are exercised.
        let start = (cycle as usize * 7) % frames;
        for step in 0..frames {
            let index = (start + step * 11) % frames;
            let frame = frames_this_cycle[index];
            alloc.free(frame).unwrap();
            baseline_free += 1;
            assert_eq!(alloc.free(frame), Err(FreeError::NotAllocated));
        }
        assert_eq!(alloc.stats().free_frames, frames);
        assert_stats(
            &alloc,
            frames,
            frames,
            baseline_alloc,
            baseline_free,
        );
    }

    // With hint == frames, freeing only the last frame must still be found.
    let mut alloc = allocator(4);
    alloc.mark_free(0, 4 * PAGE);
    for _ in 0..4 {
        alloc.alloc().unwrap();
    }
    alloc.free(3 * PAGE).unwrap();
    assert_eq!(alloc.alloc(), Some(3 * PAGE));
    assert_eq!(alloc.alloc(), None);
}

#[test]
fn alloc_contiguous_limits_fragmentation_and_accounting() {
    let mut alloc = allocator(65);
    alloc.mark_free(0, 65 * PAGE);
    assert_eq!(alloc.alloc_contiguous(0), None);
    assert_eq!(alloc.alloc_contiguous(66), None);
    assert_eq!(alloc.stats().free_frames, 65, "failed request unchanged");

    // Create holes: used frames at [0,3), [6,8), [10,12), [40,65).
    alloc.mark_used(0, 3 * PAGE);
    alloc.mark_used(6 * PAGE, 2 * PAGE);
    alloc.mark_used(10 * PAGE, 2 * PAGE);
    alloc.mark_used(40 * PAGE, 25 * PAGE);
    assert_eq!(alloc.stats().free_frames, 65 - 3 - 2 - 2 - 25);

    // No contiguous run of 30 exists even though ~33 frames are free.
    assert_eq!(alloc.alloc_contiguous(30), None);
    assert_eq!(alloc.stats().free_frames, 65 - 32);
    // Runs: [3,6) len3, [8,10) len2, [12,40) len28.
    assert_eq!(alloc.alloc_contiguous(28), Some(12 * PAGE));
    assert_eq!(alloc.alloc_contiguous(3), Some(3 * PAGE));
    assert_eq!(alloc.alloc_contiguous(2), Some(8 * PAGE));
    assert_eq!(alloc.stats().free_frames, 0);
    assert_eq!(alloc.alloc_contiguous(1), None);

    // Every frame of the contiguous runs is owned and individually freeable.
    for frame in (3..6).chain(8..10).chain(12..40) {
        let addr = frame as u64 * PAGE;
        assert_eq!(alloc.is_allocated(addr), Some(true));
        alloc.free(addr).unwrap();
        assert_eq!(alloc.free(addr), Err(FreeError::NotAllocated));
    }
    assert_eq!(alloc.stats().free_frames, 3 + 2 + 28);

    // mark_free on a contiguous run must not release its owned frames.
    let run = alloc.alloc_contiguous(5).expect("first five free frames");
    assert_eq!(run, 12 * PAGE);
    alloc.mark_free(run, 5 * PAGE);
    assert_eq!(alloc.stats().free_frames, 33 - 5);
    for frame in 12..17 {
        assert_eq!(alloc.is_allocated(frame as u64 * PAGE), Some(true));
        alloc.free(frame as u64 * PAGE).unwrap();
    }
    assert_eq!(alloc.stats().free_frames, 33);
}

#[test]
fn free_error_matrix_and_is_allocated_boundaries() {
    let mut alloc = allocator(9);
    alloc.mark_free(PAGE, 8 * PAGE);
    assert_eq!(alloc.stats().free_frames, 8);

    for bad in [1u64, PAGE - 1, PAGE + 1, 9 * PAGE - 1] {
        assert_eq!(alloc.free(bad), Err(FreeError::NotAligned), "free({bad:#x})");
        assert_eq!(alloc.is_allocated(bad), None, "is_allocated({bad:#x})");
    }
    for out in [9 * PAGE, 10 * PAGE, u64::MAX & !(PAGE - 1), u64::MAX - 1] {
        let expected = if out % PAGE == 0 {
            Err(FreeError::OutOfRange)
        } else {
            Err(FreeError::NotAligned)
        };
        assert_eq!(alloc.free(out), expected, "free({out:#x})");
    }
    assert_eq!(alloc.free(0), Err(FreeError::NotAllocated));
    assert_eq!(alloc.free(8 * PAGE), Err(FreeError::NotAllocated));
    assert_eq!(alloc.is_allocated(0), Some(true), "never-freed frame 0 stays busy");
    assert_eq!(alloc.is_allocated(PAGE), Some(false));
    assert_eq!(alloc.is_allocated(9 * PAGE), None);
    assert_eq!(alloc.is_allocated(u64::MAX), None);
    assert_eq!(alloc.stats().free_frames, 8);
    assert_eq!(alloc.stats().free_calls, 0);
}

#[derive(Default)]
struct Model {
    frames: usize,
    busy: Vec<bool>,
    owned: Vec<bool>,
    free: usize,
    hint: usize,
    alloc_calls: u64,
    free_calls: u64,
}

impl Model {
    fn new(frames: usize) -> Self {
        Self {
            frames,
            busy: vec![true; frames],
            owned: vec![false; frames],
            free: 0,
            hint: 0,
            alloc_calls: 0,
            free_calls: 0,
        }
    }

    fn mark_free(&mut self, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        let limit = self.frames as u64 * PAGE;
        let end_addr = addr.saturating_add(len);
        let start = addr.div_ceil(PAGE).saturating_mul(PAGE).min(limit);
        let end = (end_addr / PAGE).saturating_mul(PAGE).min(limit);
        if start >= end {
            return;
        }
        let first = (start / PAGE) as usize;
        let last = (end / PAGE) as usize;
        for frame in first..last {
            if self.busy[frame] && !self.owned[frame] {
                self.busy[frame] = false;
                self.free += 1;
            }
        }
        self.hint = self.hint.min(first);
    }

    fn mark_used(&mut self, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        let first = (addr / PAGE).min(self.frames as u64) as usize;
        let end = addr
            .saturating_add(len)
            .div_ceil(PAGE)
            .min(self.frames as u64) as usize;
        for frame in first..end {
            if !self.busy[frame] {
                self.busy[frame] = true;
                self.free -= 1;
            }
        }
    }

    fn alloc(&mut self) -> Option<u64> {
        if self.free == 0 {
            return None;
        }
        let mut frame = self.hint.min(self.frames.saturating_sub(1));
        for _ in 0..self.frames {
            if !self.busy[frame] {
                self.busy[frame] = true;
                self.owned[frame] = true;
                self.free -= 1;
                self.alloc_calls += 1;
                self.hint = frame + 1;
                return Some(frame as u64 * PAGE);
            }
            frame += 1;
            if frame == self.frames {
                frame = 0;
            }
        }
        self.free = 0;
        None
    }

    fn alloc_contiguous(&mut self, count: usize) -> Option<u64> {
        if count == 0 || count > self.free {
            return None;
        }
        let mut run_start = 0usize;
        let mut run_len = 0usize;
        for frame in 0..self.frames {
            if self.busy[frame] {
                run_len = 0;
                continue;
            }
            if run_len == 0 {
                run_start = frame;
            }
            run_len += 1;
            if run_len == count {
                for slot in &mut self.busy[run_start..run_start + count] {
                    *slot = true;
                }
                for slot in &mut self.owned[run_start..run_start + count] {
                    *slot = true;
                }
                self.free -= count;
                self.alloc_calls += 1;
                self.hint = run_start + count;
                return Some(run_start as u64 * PAGE);
            }
        }
        None
    }

    fn free(&mut self, addr: u64) -> Result<(), FreeError> {
        if addr % PAGE != 0 {
            return Err(FreeError::NotAligned);
        }
        let frame = (addr / PAGE) as usize;
        if frame >= self.frames {
            return Err(FreeError::OutOfRange);
        }
        if !self.owned[frame] {
            return Err(FreeError::NotAllocated);
        }
        self.owned[frame] = false;
        self.busy[frame] = false;
        self.free += 1;
        self.free_calls += 1;
        self.hint = self.hint.min(frame);
        Ok(())
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

#[test]
fn model_based_random_operations_match_contract() {
    let frames = 137usize;
    let mut alloc = allocator(frames);
    let mut model = Model::new(frames);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let span = frames as u64 * PAGE;

    for step in 0..8000 {
        match rng.next() % 9 {
            0 => {
                let addr = rng.next() % (span + 3 * PAGE);
                let len = rng.next() % (span + 2 * PAGE);
                alloc.mark_free(addr, len);
                model.mark_free(addr, len);
            }
            1 => {
                let addr = rng.next() % (span + 3 * PAGE);
                let len = rng.next() % (span + 2 * PAGE);
                alloc.mark_used(addr, len);
                model.mark_used(addr, len);
            }
            2..=4 => {
                let got = alloc.alloc();
                let expected = model.alloc();
                assert_eq!(got, expected, "alloc mismatch at step {step}");
                if let Some(frame) = got {
                    assert_eq!(alloc.is_allocated(frame), Some(true));
                }
            }
            5 | 6 => {
                let count = (rng.next() % 24) as usize;
                let got = alloc.alloc_contiguous(count);
                let expected = model.alloc_contiguous(count);
                assert_eq!(got, expected, "alloc_contiguous({count}) mismatch at step {step}");
            }
            _ => {
                let index = (rng.next() % (frames as u64 + 3)) as usize;
                let mut addr = index as u64 * PAGE;
                if rng.next() % 7 == 0 {
                    addr += 1; // exercise NotAligned
                } else if rng.next() % 11 == 0 {
                    addr = rng.next(); // arbitrary unaligned address
                }
                let got = alloc.free(addr);
                let expected = model.free(addr);
                assert_eq!(got, expected, "free({addr:#x}) mismatch at step {step}");
            }
        }

        let stats = alloc.stats();
        assert_eq!(stats.managed_frames, model.frames, "step {step}");
        assert_eq!(stats.free_frames, model.free, "step {step}");
        assert_eq!(stats.allocated_frames, model.frames - model.free, "step {step}");
        assert_eq!(stats.alloc_calls, model.alloc_calls, "step {step}");
        assert_eq!(stats.free_calls, model.free_calls, "step {step}");
    }

    // Drain everything that is free, then verify the model's final state.
    loop {
        let got = alloc.alloc();
        let expected = model.alloc();
        assert_eq!(got, expected);
        if got.is_none() {
            break;
        }
    }
    assert_eq!(alloc.stats().free_frames, 0);
    assert_eq!(alloc.alloc_contiguous(1), model.alloc_contiguous(1));
}
