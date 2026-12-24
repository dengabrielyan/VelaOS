//! Physical frame allocator.
//!
//! [`FrameAllocator`] manages 4 KiB physical frames with a compact bitmap:
//! two bits per frame encode `unusable`, `free`, `allocated` or `reserved`.
//! The bitmap is backed by caller-provided storage, so the allocator needs
//! neither an operating-system allocator nor any external crate.
//!
//! The allocator is built from a boot memory map ([`MemoryRegion`]s, a
//! no_std representation of firmware descriptors) plus an explicit list of
//! ranges that must never be handed out (kernel image, boot data, page
//! tables, MMIO, ...).

use crate::error::MmError;

/// Size of one physical frame managed by the allocator.
pub const PAGE_SIZE: u64 = 4096;

/// Frames encoded in one `u64` of bitmap storage (two bits per frame).
pub const FRAMES_PER_WORD: usize = 32;

/// One entry of a boot memory map.
///
/// `usable == true` marks RAM that the allocator may hand out; `usable ==
/// false` marks anything that must stay reserved (firmware, MMIO, ACPI,
/// boot data, ...).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryRegion {
    /// First physical byte of the region.
    pub base: u64,
    /// Length of the region in bytes.
    pub len: u64,
    /// Whether the region is ordinary RAM.
    pub usable: bool,
}

impl MemoryRegion {
    /// An empty (zero length) reserved region.
    pub const EMPTY: Self = Self {
        base: 0,
        len: 0,
        usable: false,
    };

    /// A region of usable RAM.
    pub const fn usable(base: u64, len: u64) -> Self {
        Self {
            base,
            len,
            usable: true,
        }
    }

    /// A region that must not be handed out.
    pub const fn reserved(base: u64, len: u64) -> Self {
        Self {
            base,
            len,
            usable: false,
        }
    }

    /// End of the region (exclusive), saturating on overflow.
    pub const fn end(&self) -> u64 {
        self.base.saturating_add(self.len)
    }
}

/// A half-open physical range `[base, base + len)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryRange {
    /// First physical byte of the range.
    pub base: u64,
    /// Length of the range in bytes.
    pub len: u64,
}

impl MemoryRange {
    /// Create a range.
    pub const fn new(base: u64, len: u64) -> Self {
        Self { base, len }
    }

    /// End of the range (exclusive), saturating on overflow.
    pub const fn end(&self) -> u64 {
        self.base.saturating_add(self.len)
    }
}

/// State of one physical frame in the allocator bitmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameState {
    /// Not usable RAM (or outside the memory map).
    Unusable,
    /// Usable and available.
    Free,
    /// Handed out by [`FrameAllocator::alloc_frame`].
    Allocated,
    /// Usable RAM that the caller reserved.
    Reserved,
}

/// Snapshot of the allocator counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Frames covered by usable RAM, reserved frames included.
    pub total_frames: u64,
    /// Frames that can still be handed out.
    pub free_frames: u64,
    /// Frames handed out and not yet freed.
    pub allocated_frames: u64,
    /// Frames reserved by the caller.
    pub reserved_frames: u64,
    /// Highest usable byte address (inclusive), or `0` when there is none.
    pub highest_usable_address: u64,
    /// Physical address of the first tracked frame.
    pub frame_base: u64,
}

// Two-bit states stored in the bitmap.
const ST_UNUSABLE: u64 = 0b00;
const ST_FREE: u64 = 0b01;
const ST_ALLOCATED: u64 = 0b10;
const ST_RESERVED: u64 = 0b11;

const SLOT_MASK: u64 = 0b11;
const EVEN_BITS: u64 = 0x5555_5555_5555_5555;

/// Number of `u64` bitmap words needed for `frames` frames.
pub const fn storage_words_for_frames(frames: u64) -> usize {
    // ceil(frames / 32), without overflowing for absurd inputs.
    frames.div_ceil(FRAMES_PER_WORD as u64) as usize
}

/// Round `value` up to a multiple of `align` (a power of two).
fn align_up(value: u64, align: u64) -> Result<u64, MmError> {
    let mask = align - 1;
    value
        .checked_add(mask)
        .map(|v| v & !mask)
        .ok_or(MmError::AddressOverflow)
}

/// Round `value` down to a multiple of `align` (a power of two).
fn align_down(value: u64, align: u64) -> u64 {
    value & !(align - 1)
}

/// Bitmap physical frame allocator.
///
/// # Example
///
/// `FrameAllocator` needs no heap: the caller supplies the bitmap storage.
///
/// ```
/// use rustos_mm::{FrameAllocator, MemoryRegion, MemoryRange};
///
/// let mut storage = [0u64; 4];
/// let map = [MemoryRegion::usable(0x1000, 0x9000)];
/// let reserved = [MemoryRange::new(0x4000, 0x1000)];
/// let mut allocator = FrameAllocator::new(&map, &reserved, &mut storage).unwrap();
///
/// assert_eq!(allocator.stats().total_frames, 9);
/// assert_eq!(allocator.stats().free_frames, 8);
/// let frame = allocator.alloc_frame().unwrap();
/// assert!(!(0x4000..0x5000).contains(&frame));
/// ```
pub struct FrameAllocator<'a> {
    words: &'a mut [u64],
    frame_base: u64,
    frame_count: u64,
    total_frames: u64,
    free_frames: u64,
    allocated_frames: u64,
    reserved_frames: u64,
    highest_usable_address: u64,
    hint: u64,
}

impl core::fmt::Debug for FrameAllocator<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FrameAllocator")
            .field("frame_base", &(self.frame_base * PAGE_SIZE))
            .field("frame_count", &self.frame_count)
            .field("total_frames", &self.total_frames)
            .field("free_frames", &self.free_frames)
            .field("allocated_frames", &self.allocated_frames)
            .field("reserved_frames", &self.reserved_frames)
            .finish_non_exhaustive()
    }
}

impl<'a> FrameAllocator<'a> {
    /// Build an allocator from a boot memory map.
    ///
    /// * `regions` — the boot memory map. Usable regions are rounded *inward*
    ///   to whole frames (a partially described page is never handed out);
    ///   non-usable regions are turned into reservations.
    /// * `reserved` — extra ranges that must never be handed out (kernel
    ///   image, boot data, page tables, MMIO, ...). Ranges are rounded
    ///   outward to whole frames.
    /// * `storage` — bitmap backing memory. Use
    ///   [`FrameAllocator::required_storage_words`] to size it.
    ///
    /// Overlapping usable regions are merged implicitly (a frame is usable
    /// if any region covers it). A page covered by two adjacent usable
    /// regions but by neither one alone is conservatively skipped.
    pub fn new(
        regions: &[MemoryRegion],
        reserved: &[MemoryRange],
        storage: &'a mut [u64],
    ) -> Result<Self, MmError> {
        // Pass 1: find the aligned span of usable RAM.
        let mut lowest = u64::MAX;
        let mut highest = 0u64;
        let mut any = false;
        for region in regions {
            if !region.usable || region.len == 0 {
                continue;
            }
            let end = region
                .base
                .checked_add(region.len)
                .ok_or(MmError::InvalidRegion)?;
            let start = align_up(region.base, PAGE_SIZE)?;
            let end = align_down(end, PAGE_SIZE);
            if start < end {
                lowest = lowest.min(start);
                highest = highest.max(end);
                any = true;
            }
        }
        if !any {
            return Err(MmError::NoUsableMemory);
        }
        let frame_base = lowest / PAGE_SIZE;
        let frame_end = highest / PAGE_SIZE;
        let frame_count = frame_end - frame_base;
        let required = storage_words_for_frames(frame_count);
        if storage.len() < required {
            return Err(MmError::StorageTooSmall);
        }
        let words = &mut storage[..required];
        words.fill(0);

        let mut allocator = Self {
            words,
            frame_base,
            frame_count,
            total_frames: 0,
            free_frames: 0,
            allocated_frames: 0,
            reserved_frames: 0,
            highest_usable_address: highest - 1,
            hint: 0,
        };

        // Pass 2: mark usable pages free.
        for region in regions {
            if region.usable && region.len != 0 {
                allocator.mark_free(region.base, region.len)?;
            }
        }
        // Pass 3: everything non-usable and every explicit reservation wins
        // over usable RAM.
        for region in regions {
            if !region.usable && region.len != 0 {
                allocator.mark_reserved(region.base, region.len)?;
            }
        }
        for range in reserved {
            allocator.mark_reserved(range.base, range.len)?;
        }
        Ok(allocator)
    }

    /// Bitmap words required for a given memory map.
    ///
    /// This depends only on the span of usable RAM; reservations never
    /// extend the bitmap.
    pub fn required_storage_words(regions: &[MemoryRegion]) -> Result<usize, MmError> {
        let mut lowest = u64::MAX;
        let mut highest = 0u64;
        let mut any = false;
        for region in regions {
            if !region.usable || region.len == 0 {
                continue;
            }
            let end = region
                .base
                .checked_add(region.len)
                .ok_or(MmError::InvalidRegion)?;
            let start = align_up(region.base, PAGE_SIZE)?;
            let end = align_down(end, PAGE_SIZE);
            if start < end {
                lowest = lowest.min(start);
                highest = highest.max(end);
                any = true;
            }
        }
        if !any {
            return Err(MmError::NoUsableMemory);
        }
        Ok(storage_words_for_frames((highest - lowest) / PAGE_SIZE))
    }

    /// Allocate one 4 KiB frame, returning its physical address.
    ///
    /// Returns `None` when all frames are allocated or reserved.
    pub fn alloc_frame(&mut self) -> Option<u64> {
        if self.free_frames == 0 {
            return None;
        }
        let word_count = self.words.len();
        let start_word = (self.hint as usize / FRAMES_PER_WORD) % word_count;
        for offset in 0..word_count {
            let word_index = (start_word + offset) % word_count;
            let word = self.words[word_index];
            // A slot is free (0b01) when its low bit is set and its high bit
            // is clear.
            let free_slots = (word & !(word >> 1)) & EVEN_BITS;
            if free_slots == 0 {
                continue;
            }
            let bit = free_slots.trailing_zeros() as usize;
            let index = word_index as u64 * FRAMES_PER_WORD as u64 + (bit / 2) as u64;
            if index >= self.frame_count {
                continue;
            }
            self.set_state(index, ST_ALLOCATED);
            self.free_frames -= 1;
            self.allocated_frames += 1;
            self.hint = index + 1;
            return Some((self.frame_base + index) * PAGE_SIZE);
        }
        None
    }

    /// Release a frame previously returned by [`FrameAllocator::alloc_frame`].
    ///
    /// # Errors
    ///
    /// * [`MmError::NotAligned`] if `addr` is not 4 KiB aligned,
    /// * [`MmError::OutOfRange`] if `addr` is outside the tracked span,
    /// * [`MmError::NotUsable`] if it falls in a hole of the memory map,
    /// * [`MmError::Reserved`] if the caller reserved it,
    /// * [`MmError::DoubleFree`] if it is not currently allocated.
    ///
    /// A failing call never changes allocator state.
    pub fn free_frame(&mut self, addr: u64) -> Result<(), MmError> {
        let index = self.index_of(addr)?;
        match self.state(index) {
            ST_ALLOCATED => {
                self.set_state(index, ST_FREE);
                self.allocated_frames -= 1;
                self.free_frames += 1;
                if index < self.hint {
                    self.hint = index;
                }
                Ok(())
            }
            ST_FREE => Err(MmError::DoubleFree),
            ST_RESERVED => Err(MmError::Reserved),
            _ => Err(MmError::NotUsable),
        }
    }

    /// Reserve a range that was not reserved at construction time.
    ///
    /// Ranges outside the tracked span are ignored (they cannot be handed
    /// out anyway). Reserving a frame that is already allocated fails with
    /// [`MmError::AlreadyAllocated`] and changes nothing.
    pub fn reserve(&mut self, range: MemoryRange) -> Result<(), MmError> {
        self.mark_reserved(range.base, range.len)
    }

    /// Current counters.
    pub fn stats(&self) -> FrameStats {
        FrameStats {
            total_frames: self.total_frames,
            free_frames: self.free_frames,
            allocated_frames: self.allocated_frames,
            reserved_frames: self.reserved_frames,
            highest_usable_address: self.highest_usable_address,
            frame_base: self.frame_base * PAGE_SIZE,
        }
    }

    /// State of the frame containing `addr`.
    pub fn frame_state(&self, addr: u64) -> Result<FrameState, MmError> {
        let index = self.index_of(addr)?;
        Ok(match self.state(index) {
            ST_FREE => FrameState::Free,
            ST_ALLOCATED => FrameState::Allocated,
            ST_RESERVED => FrameState::Reserved,
            _ => FrameState::Unusable,
        })
    }

    /// Physical address of the first tracked frame.
    pub fn frame_base(&self) -> u64 {
        self.frame_base * PAGE_SIZE
    }

    /// Number of frames in the tracked span (holes included).
    pub fn span_frames(&self) -> u64 {
        self.frame_count
    }

    /// Highest usable byte address (inclusive), or `0` when there is none.
    pub fn highest_usable_address(&self) -> u64 {
        self.highest_usable_address
    }

    // --- internals -----------------------------------------------------

    fn index_of(&self, addr: u64) -> Result<u64, MmError> {
        if addr % PAGE_SIZE != 0 {
            return Err(MmError::NotAligned);
        }
        let frame = addr / PAGE_SIZE;
        if frame < self.frame_base || frame >= self.frame_base + self.frame_count {
            return Err(MmError::OutOfRange);
        }
        Ok(frame - self.frame_base)
    }

    fn state(&self, index: u64) -> u64 {
        let word = self.words[index as usize / FRAMES_PER_WORD];
        let shift = (index as usize % FRAMES_PER_WORD) * 2;
        (word >> shift) & SLOT_MASK
    }

    fn set_state(&mut self, index: u64, state: u64) {
        let word = &mut self.words[index as usize / FRAMES_PER_WORD];
        let shift = (index as usize % FRAMES_PER_WORD) * 2;
        *word = (*word & !(SLOT_MASK << shift)) | (state << shift);
    }

    fn mark_free(&mut self, base: u64, len: u64) -> Result<(), MmError> {
        let end = base.checked_add(len).ok_or(MmError::InvalidRegion)?;
        let first = align_up(base, PAGE_SIZE)? / PAGE_SIZE;
        let last = align_down(end, PAGE_SIZE) / PAGE_SIZE;
        let span_end = self.frame_base + self.frame_count;
        let first = first.max(self.frame_base);
        let last = last.min(span_end);
        for frame in first..last {
            let index = frame - self.frame_base;
            if self.state(index) == ST_UNUSABLE {
                self.set_state(index, ST_FREE);
                self.total_frames += 1;
                self.free_frames += 1;
            }
        }
        Ok(())
    }

    fn mark_reserved(&mut self, base: u64, len: u64) -> Result<(), MmError> {
        if len == 0 {
            return Ok(());
        }
        let end = base.checked_add(len).ok_or(MmError::InvalidRegion)?;
        let first = align_down(base, PAGE_SIZE) / PAGE_SIZE;
        let last = align_up(end, PAGE_SIZE)? / PAGE_SIZE;
        let span_end = self.frame_base + self.frame_count;
        let first = first.max(self.frame_base);
        let last = last.min(span_end);
        // Check for conflicts first so a failing reservation is atomic.
        for frame in first..last {
            if self.state(frame - self.frame_base) == ST_ALLOCATED {
                return Err(MmError::AlreadyAllocated);
            }
        }
        for frame in first..last {
            let index = frame - self.frame_base;
            if self.state(index) == ST_FREE {
                self.set_state(index, ST_RESERVED);
                self.free_frames -= 1;
                self.reserved_frames += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allocator<'a>(
        regions: &[MemoryRegion],
        reserved: &[MemoryRange],
        storage: &'a mut [u64],
    ) -> FrameAllocator<'a> {
        FrameAllocator::new(regions, reserved, storage).unwrap()
    }

    fn drain(allocator: &mut FrameAllocator<'_>) -> std::vec::Vec<u64> {
        let mut frames = std::vec::Vec::new();
        while let Some(frame) = allocator.alloc_frame() {
            frames.push(frame);
        }
        frames
    }

    #[test]
    fn single_region() {
        let mut storage = [0u64; 8];
        let map = [MemoryRegion::usable(0x1000, 0x9000)];
        let mut allocator = allocator(&map, &[], &mut storage);
        let stats = allocator.stats();
        assert_eq!(stats.total_frames, 9);
        assert_eq!(stats.free_frames, 9);
        assert_eq!(stats.allocated_frames, 0);
        assert_eq!(stats.reserved_frames, 0);
        assert_eq!(stats.highest_usable_address, 0x9FFF);
        assert_eq!(stats.frame_base, 0x1000);

        let frames = drain(&mut allocator);
        assert_eq!(frames.len(), 9);
        for frame in &frames {
            assert!((0x1000..0xA000).contains(frame));
            assert_eq!(frame % PAGE_SIZE, 0);
        }
        assert_eq!(allocator.alloc_frame(), None);

        allocator.free_frame(frames[3]).unwrap();
        assert_eq!(allocator.stats().free_frames, 1);
        assert_eq!(allocator.alloc_frame(), Some(frames[3]));
    }

    #[test]
    fn reserved_range_is_never_allocated() {
        let mut storage = [0u64; 8];
        let map = [MemoryRegion::usable(0x1000, 0x10_000)];
        let reserved = [MemoryRange::new(0x5000, 0x2000)];
        let mut allocator = allocator(&map, &reserved, &mut storage);
        let stats = allocator.stats();
        assert_eq!(stats.total_frames, 16);
        assert_eq!(stats.reserved_frames, 2);
        assert_eq!(stats.free_frames, 14);

        let frames = drain(&mut allocator);
        assert_eq!(frames.len(), 14);
        for frame in frames {
            assert!(!(0x5000..0x7000).contains(&frame), "allocated reserved {frame:#x}");
        }
        assert_eq!(allocator.free_frame(0x5000), Err(MmError::Reserved));
        assert_eq!(allocator.frame_state(0x5000).unwrap(), FrameState::Reserved);
    }

    #[test]
    fn non_usable_region_reserves_hole() {
        let mut storage = [0u64; 8];
        let map = [
            MemoryRegion::usable(0x1000, 0x2000),
            MemoryRegion::reserved(0x3000, 0x2000),
            MemoryRegion::usable(0x5000, 0x3000),
        ];
        let mut allocator = allocator(&map, &[], &mut storage);
        let stats = allocator.stats();
        assert_eq!(stats.total_frames, 5);
        assert_eq!(stats.reserved_frames, 0);
        assert_eq!(stats.free_frames, 5);
        assert_eq!(stats.frame_base, 0x1000);
        assert_eq!(stats.highest_usable_address, 0x7FFF);

        let frames = drain(&mut allocator);
        assert_eq!(frames.len(), 5);
        for frame in frames {
            assert!(!(0x3000..0x5000).contains(&frame));
        }
        assert_eq!(allocator.free_frame(0x3000), Err(MmError::NotUsable));
        assert_eq!(
            allocator.frame_state(0x3000).unwrap(),
            FrameState::Unusable
        );
    }

    #[test]
    fn overlapping_usable_regions_merge() {
        let mut storage = [0u64; 8];
        let map = [
            MemoryRegion::usable(0x1000, 0x5000),
            MemoryRegion::usable(0x3000, 0x5000),
        ];
        let mut allocator = allocator(&map, &[], &mut storage);
        assert_eq!(allocator.stats().total_frames, 7);
        assert_eq!(allocator.stats().highest_usable_address, 0x7FFF);
        assert_eq!(drain(&mut allocator).len(), 7);
    }

    #[test]
    fn double_free_and_bad_addresses() {
        let mut storage = [0u64; 8];
        let map = [MemoryRegion::usable(0x1000, 0x3000)];
        let mut allocator = allocator(&map, &[], &mut storage);
        let frame = allocator.alloc_frame().unwrap();
        allocator.free_frame(frame).unwrap();
        assert_eq!(allocator.free_frame(frame), Err(MmError::DoubleFree));
        assert_eq!(allocator.free_frame(0x1001), Err(MmError::NotAligned));
        assert_eq!(allocator.free_frame(0), Err(MmError::OutOfRange));
        assert_eq!(allocator.free_frame(0x1000_0000), Err(MmError::OutOfRange));
        // A never-allocated but in-range frame is reported as a double free.
        assert_eq!(allocator.free_frame(0x2000), Err(MmError::DoubleFree));
    }

    #[test]
    fn reserve_after_construction() {
        let mut storage = [0u64; 8];
        let map = [MemoryRegion::usable(0x1000, 0x4000)];
        let mut allocator = allocator(&map, &[], &mut storage);
        allocator.reserve(MemoryRange::new(0x2000, 0x1000)).unwrap();
        let frames = drain(&mut allocator);
        assert_eq!(frames.len(), 3);
        assert!(!frames.contains(&0x2000));
        assert_eq!(allocator.stats().reserved_frames, 1);

        // Reserving an allocated frame fails atomically.
        assert_eq!(
            allocator.reserve(MemoryRange::new(frames[0], 0x1000)),
            Err(MmError::AlreadyAllocated)
        );
    }

    #[test]
    fn partial_pages_are_not_handed_out() {
        let mut storage = [0u64; 8];
        // 0x1800..0x3800 covers exactly one whole frame (0x2000..0x3000).
        let map = [MemoryRegion::usable(0x1800, 0x2000)];
        let mut allocator = allocator(&map, &[], &mut storage);
        assert_eq!(allocator.stats().total_frames, 1);
        assert_eq!(allocator.stats().frame_base, 0x2000);
        assert_eq!(allocator.alloc_frame(), Some(0x2000));
        assert_eq!(allocator.alloc_frame(), None);
    }

    #[test]
    fn sub_page_region_is_rejected() {
        let mut storage = [0u64; 8];
        let map = [MemoryRegion::usable(0x1800, 0x800)];
        assert_eq!(
            FrameAllocator::new(&map, &[], &mut storage).unwrap_err(),
            MmError::NoUsableMemory
        );
    }

    #[test]
    fn empty_map_and_tiny_storage() {
        let mut storage = [0u64; 8];
        assert_eq!(
            FrameAllocator::new(&[], &[], &mut storage).unwrap_err(),
            MmError::NoUsableMemory
        );
        let map = [MemoryRegion::usable(0x1000, 0x10_0000)];
        let mut small = [0u64; 1];
        assert_eq!(
            FrameAllocator::new(&map, &[], &mut small).unwrap_err(),
            MmError::StorageTooSmall
        );
        // 256 frames need 8 words.
        assert_eq!(FrameAllocator::required_storage_words(&map).unwrap(), 8);
    }

    #[test]
    fn high_memory() {
        let mut storage = [0u64; 8];
        let map = [MemoryRegion::usable(0x1_0000_0000, 0x2000)];
        let mut allocator = allocator(&map, &[], &mut storage);
        assert_eq!(allocator.stats().frame_base, 0x1_0000_0000);
        assert_eq!(allocator.alloc_frame(), Some(0x1_0000_0000));
        assert_eq!(allocator.alloc_frame(), Some(0x1_0000_1000));
        assert_eq!(allocator.alloc_frame(), None);
    }

    #[test]
    fn invalid_region_overflows() {
        let mut storage = [0u64; 8];
        let map = [MemoryRegion::usable(u64::MAX - 0x1000, 0x2000)];
        assert_eq!(
            FrameAllocator::new(&map, &[], &mut storage).unwrap_err(),
            MmError::InvalidRegion
        );
    }
}
