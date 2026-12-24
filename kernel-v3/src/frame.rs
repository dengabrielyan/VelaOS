//! Bitmap physical-frame allocator.
//!
//! The kernel hands it a bitmap sized for the highest usable physical address
//! and frees only ranges that came from `EfiConventionalMemory` descriptors.
//! Kernel image, boot data, firmware page tables and MMIO never appear as
//! conventional memory, so they are never handed out; the boot stack and the
//! low 1 MiB are explicitly reserved on top of that.
//!
//! The allocator is a plain data structure over a borrowed bitmap, which lets
//! the host tests exercise exactly the same code the kernel runs.

/// Size of one physical frame.
pub const FRAME_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeError {
    /// Address is not 4 KiB aligned.
    NotAligned,
    /// Address is outside the bitmap's range.
    OutOfRange,
    /// The frame is not currently allocated.
    NotAllocated,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    pub managed_frames: usize,
    pub free_frames: usize,
    pub allocated_frames: usize,
    pub alloc_calls: u64,
    pub free_calls: u64,
}

pub struct FrameAllocator<'a> {
    bitmap: &'a mut [u8],
    owned: &'a mut [u8],
    frames: usize,
    hint: usize,
    free_frames: usize,
    alloc_calls: u64,
    free_calls: u64,
}

impl<'a> FrameAllocator<'a> {
    /// Busy and allocated-by-us are independent bits. Firmware holes and
    /// reserved memory must never become allocatable via an erroneous free.
    pub const fn bitmap_bytes(frames: usize) -> usize {
        2 * frames.div_ceil(8)
    }

    /// Create an allocator managing `frames` frames. Every frame starts used;
    /// call [`Self::mark_free`] for usable ranges.
    ///
    /// Bits past `frames` stay set forever, so lookups never leave the range.
    pub fn new(bitmap: &'a mut [u8], frames: usize) -> Self {
        assert!(
            bitmap.len() >= Self::bitmap_bytes(frames),
            "bitmap too small for frame count"
        );
        let (bitmap, owned) = bitmap.split_at_mut(frames.div_ceil(8));
        owned.fill(0);
        bitmap.fill(0xff);
        Self {
            bitmap,
            owned,
            frames,
            hint: 0,
            free_frames: 0,
            alloc_calls: 0,
            free_calls: 0,
        }
    }

    /// Mark `[addr, addr + len)` as usable, clipping to the managed range and
    /// aligning inwards to whole frames. Already-free frames are not counted
    /// twice.
    pub fn mark_free(&mut self, addr: u64, len: u64) {
        let (first, end) = match self.clip(addr, len) {
            Some(range) => range,
            None => return,
        };
        for frame in first..end {
            if self.test(frame) && !self.is_owned(frame) {
                self.set(frame, false);
                self.free_frames += 1;
            }
        }
        self.hint = self.hint.min(first);
    }

    /// Reserve every frame touched, including partially covered endpoints.
    pub fn mark_used(&mut self, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        let first = (addr / FRAME_SIZE as u64).min(self.frames as u64) as usize;
        let end = addr
            .saturating_add(len)
            .div_ceil(FRAME_SIZE as u64)
            .min(self.frames as u64) as usize;
        for frame in first..end {
            if !self.test(frame) {
                self.set(frame, true);
                self.free_frames -= 1;
            }
        }
    }

    fn clip(&self, addr: u64, len: u64) -> Option<(usize, usize)> {
        if len == 0 {
            return None;
        }
        let limit = self.frames as u64 * FRAME_SIZE as u64;
        let start = addr.checked_add(FRAME_SIZE as u64 - 1)? & !(FRAME_SIZE as u64 - 1);
        let end = addr.saturating_add(len) & !(FRAME_SIZE as u64 - 1);
        let start = start.min(limit);
        let end = end.min(limit);
        if start >= end {
            return None;
        }
        Some((
            (start / FRAME_SIZE as u64) as usize,
            (end / FRAME_SIZE as u64) as usize,
        ))
    }

    fn is_owned(&self, frame: usize) -> bool {
        self.owned[frame / 8] & (1 << (frame % 8)) != 0
    }

    fn claim(&mut self, frame: usize) {
        self.set(frame, true);
        self.owned[frame / 8] |= 1 << (frame % 8);
    }

    fn test(&self, frame: usize) -> bool {
        self.bitmap[frame / 8] & (1 << (frame % 8)) != 0
    }

    fn set(&mut self, frame: usize, used: bool) {
        let mask = 1u8 << (frame % 8);
        if used {
            self.bitmap[frame / 8] |= mask;
        } else {
            self.bitmap[frame / 8] &= !mask;
        }
    }

    /// Allocate one frame, returning its physical base address.
    pub fn alloc(&mut self) -> Option<u64> {
        if self.free_frames == 0 {
            return None;
        }
        let mut frame = self.hint.min(self.frames.saturating_sub(1));
        for _ in 0..self.frames {
            if !self.test(frame) {
                self.claim(frame);
                self.free_frames -= 1;
                self.alloc_calls += 1;
                self.hint = frame + 1;
                return Some(frame as u64 * FRAME_SIZE as u64);
            }
            frame += 1;
            if frame == self.frames {
                frame = 0;
            }
        }
        // Bitmap and counter disagreed; keep the counter honest.
        self.free_frames = 0;
        None
    }

    /// Allocate `count` physically contiguous frames, returning the base
    /// address of the run.
    pub fn alloc_contiguous(&mut self, count: usize) -> Option<u64> {
        if count == 0 || count > self.free_frames {
            return None;
        }
        let mut run_start = 0usize;
        let mut run_len = 0usize;
        for frame in 0..self.frames {
            if self.test(frame) {
                run_len = 0;
                continue;
            }
            if run_len == 0 {
                run_start = frame;
            }
            run_len += 1;
            if run_len == count {
                for f in run_start..run_start + count {
                    self.claim(f);
                }
                self.free_frames -= count;
                self.alloc_calls += 1;
                self.hint = run_start + count;
                return Some(run_start as u64 * FRAME_SIZE as u64);
            }
        }
        None
    }

    /// Return a frame to the allocator.
    pub fn free(&mut self, addr: u64) -> Result<(), FreeError> {
        if addr % FRAME_SIZE as u64 != 0 {
            return Err(FreeError::NotAligned);
        }
        let frame = (addr / FRAME_SIZE as u64) as usize;
        if frame >= self.frames {
            return Err(FreeError::OutOfRange);
        }
        if !self.is_owned(frame) {
            return Err(FreeError::NotAllocated);
        }
        self.owned[frame / 8] &= !(1 << (frame % 8));
        self.set(frame, false);
        self.free_frames += 1;
        self.free_calls += 1;
        self.hint = self.hint.min(frame);
        Ok(())
    }

    /// `Some(true)` allocated, `Some(false)` free, `None` outside the managed range.
    pub fn is_allocated(&self, addr: u64) -> Option<bool> {
        if addr % FRAME_SIZE as u64 != 0 {
            return None;
        }
        let frame = (addr / FRAME_SIZE as u64) as usize;
        if frame >= self.frames {
            return None;
        }
        Some(self.test(frame))
    }

    pub fn stats(&self) -> FrameStats {
        FrameStats {
            managed_frames: self.frames,
            free_frames: self.free_frames,
            allocated_frames: self.frames - self.free_frames,
            alloc_calls: self.alloc_calls,
            free_calls: self.free_calls,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each test leaks its own bitmap so the allocator can borrow it for the
    /// duration of the test; tests stay independent and can run in parallel.
    fn allocator(frames: usize) -> FrameAllocator<'static> {
        let bitmap = vec![0u8; FrameAllocator::bitmap_bytes(frames)].into_boxed_slice();
        FrameAllocator::new(Box::leak(bitmap), frames)
    }

    #[test]
    fn starts_fully_used() {
        let alloc = allocator(16);
        assert_eq!(alloc.stats().free_frames, 0);
        assert_eq!(alloc.is_allocated(0), Some(true));
    }

    #[test]
    fn allocates_and_frees() {
        let mut alloc = allocator(16);
        alloc.mark_free(0, 16 * FRAME_SIZE as u64);
        assert_eq!(alloc.stats().free_frames, 16);

        let first = alloc.alloc().unwrap();
        let second = alloc.alloc().unwrap();
        assert_ne!(first, second);
        assert_eq!(alloc.is_allocated(first), Some(true));

        alloc.free(first).unwrap();
        assert_eq!(alloc.is_allocated(first), Some(false));
        assert_eq!(alloc.free(first), Err(FreeError::NotAllocated));
        assert_eq!(alloc.free(12345), Err(FreeError::NotAligned));
        assert_eq!(alloc.free(1 << 40), Err(FreeError::OutOfRange));
    }

    #[test]
    fn allocation_reuses_freed_frame() {
        let mut alloc = allocator(8);
        alloc.mark_free(0, 8 * FRAME_SIZE as u64);
        let frame = alloc.alloc().unwrap();
        alloc.free(frame).unwrap();
        assert_eq!(alloc.alloc(), Some(frame));
    }

    #[test]
    fn reserve_ranges_are_excluded() {
        let mut alloc = allocator(32);
        alloc.mark_free(0, 32 * FRAME_SIZE as u64);
        alloc.mark_used(0, 3 * FRAME_SIZE as u64);
        alloc.mark_used(0x5000, FRAME_SIZE as u64);
        assert_eq!(alloc.stats().free_frames, 28);
        for _ in 0..28 {
            let frame = alloc.alloc().unwrap();
            assert!(!(0..0x3000).contains(&frame));
            assert_ne!(frame, 0x5000);
        }
        assert_eq!(alloc.alloc(), None);
    }

    #[test]
    fn cannot_free_firmware_or_partial_reservations() {
        let mut alloc = allocator(9);
        let page = FRAME_SIZE as u64;
        alloc.mark_free(page, 8 * page);
        alloc.mark_used(2 * page - 1, 2);
        alloc.mark_used(8 * page + 1, u64::MAX);
        for index in [0, 1, 2, 8] {
            assert_eq!(alloc.free(index * page), Err(FreeError::NotAllocated));
        }
        let run = alloc.alloc_contiguous(5).unwrap();
        assert_eq!(run, 3 * page);
        alloc.mark_free(run, page);
        assert_eq!(alloc.alloc(), None);
        for i in 0..5 {
            alloc.free(run + i * page).unwrap();
        }
        assert_eq!(alloc.stats().free_frames, 5);
    }

    #[test]
    fn clips_unusable_ranges() {
        let mut alloc = allocator(4);
        alloc.mark_free(0, 100 * FRAME_SIZE as u64);
        assert_eq!(alloc.stats().free_frames, 4);
        alloc.mark_used(0, 100 * FRAME_SIZE as u64);
        assert_eq!(alloc.stats().free_frames, 0);
    }

    #[test]
    fn contiguous_allocation_skips_holes() {
        let mut alloc = allocator(32);
        alloc.mark_free(0, 32 * FRAME_SIZE as u64);
        alloc.mark_used(4 * FRAME_SIZE as u64, FRAME_SIZE as u64);
        let run = alloc.alloc_contiguous(8).unwrap();
        // Frames 0-3 are too short a run, so the first 8-frame run starts at 5.
        assert_eq!(run, 5 * FRAME_SIZE as u64);
        let second = alloc.alloc_contiguous(8).unwrap();
        assert_eq!(second, 13 * FRAME_SIZE as u64);
        assert_eq!(alloc.alloc_contiguous(32), None);
    }
}
