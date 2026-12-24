//! Physically contiguous DMA regions and a 64-byte-aligned bump arena.

use crate::error::{Result, UsbError};

/// Size wired by the kernel adapter for one xHCI controller.
pub const DMA_REGION_SIZE: usize = 1024 * 1024;
/// Granularity required by xHCI contexts, rings, ERST and DCBAA.
pub const DMA_ALIGN: usize = 64;
/// Page size for MMIO/DMA identity mappings.
pub const DMA_PAGE_SIZE: usize = 4096;

/// A physically contiguous DMA window seen by CPU (`virt`) and controller (`phys`).
#[derive(Clone, Copy)]
pub struct DmaRegion {
    virt: *mut u8,
    phys: u64,
    len: usize,
}

impl DmaRegion {
    /// Construct a DMA region.
    ///
    /// # Safety
    ///
    /// `virt..virt+len` must stay mapped writable for the controller lifetime,
    /// `phys..phys+len` must be contiguous physical memory backing the same
    /// bytes, and the CPU/device must not alias Rust references while DMA is
    /// active.
    pub const unsafe fn new(virt: *mut u8, phys: u64, len: usize) -> Self {
        Self { virt, phys, len }
    }

    pub fn validate(&self) -> Result<()> {
        if self.virt.is_null()
            || self.len < DMA_REGION_SIZE
            || self.len % DMA_PAGE_SIZE != 0
            || (self.virt as usize) % DMA_PAGE_SIZE != 0
            || self.phys == 0
            || self.phys % DMA_PAGE_SIZE as u64 != 0
        {
            return Err(UsbError::InvalidDma);
        }
        if (self.virt as usize).checked_add(self.len).is_none()
            || self.phys.checked_add(self.len as u64).is_none()
        {
            return Err(UsbError::InvalidDma);
        }
        Ok(())
    }

    pub const fn virt(&self) -> *mut u8 {
        self.virt
    }

    pub const fn phys(&self) -> u64 {
        self.phys
    }

    pub const fn len(&self) -> usize {
        self.len
    }
}

/// One slice carved out of a [`DmaArena`].
#[derive(Clone, Copy, Debug)]
pub struct DmaBlock {
    virt: *mut u8,
    phys: u64,
    len: usize,
}

impl DmaBlock {
    pub const fn virt(&self) -> *mut u8 {
        self.virt
    }

    pub const fn phys(&self) -> u64 {
        self.phys
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    /// Zero the block with CPU stores. Caller must ensure the device is not
    /// concurrently reading or writing it.
    ///
    /// # Safety
    ///
    /// Device DMA must be quiescent for this block.
    pub unsafe fn zero(&self) {
        for offset in 0..self.len {
            // SAFETY: block lies inside validated writable DMA memory.
            unsafe { core::ptr::write_volatile(self.virt.add(offset), 0) };
        }
    }

    /// Read one little-endian dword via volatile pointer.
    ///
    /// # Safety
    ///
    /// `offset + 4` must be within the block.
    pub unsafe fn read32(&self, offset: usize) -> u32 {
        // SAFETY: caller validates offset; xHCI structures use little-endian.
        u32::from_le(unsafe {
            core::ptr::read_volatile(self.virt.add(offset) as *const u32)
        })
    }

    /// Write one little-endian dword.
    ///
    /// # Safety
    ///
    /// `offset + 4` must be within the block.
    pub unsafe fn write32(&self, offset: usize, value: u32) {
        // SAFETY: caller validates offset.
        unsafe {
            core::ptr::write_volatile(self.virt.add(offset) as *mut u32, value.to_le());
        }
    }

    /// Write one little-endian qword.
    ///
    /// # Safety
    ///
    /// `offset + 8` must be within the block.
    pub unsafe fn write64(&self, offset: usize, value: u64) {
        // SAFETY: caller validates offset.
        unsafe {
            core::ptr::write_volatile(self.virt.add(offset) as *mut u64, value.to_le());
        }
    }

    /// Read one byte.
    ///
    /// # Safety
    ///
    /// `offset` must be within the block.
    pub unsafe fn read8(&self, offset: usize) -> u8 {
        // SAFETY: caller validates offset.
        unsafe { core::ptr::read_volatile(self.virt.add(offset)) }
    }

    /// Write one byte.
    ///
    /// # Safety
    ///
    /// `offset` must be within the block.
    pub unsafe fn write8(&self, offset: usize, value: u8) {
        // SAFETY: caller validates offset.
        unsafe { core::ptr::write_volatile(self.virt.add(offset), value) };
    }

    /// Derive a sub-block at `offset..offset+len`.
    ///
    /// # Safety
    ///
    /// Range must stay inside this block.
    pub unsafe fn sub(&self, offset: usize, len: usize) -> DmaBlock {
        assert!(offset.checked_add(len).is_some_and(|end| end <= self.len));
        DmaBlock {
            // SAFETY: offset < len validated above.
            virt: unsafe { self.virt.add(offset) },
            phys: self.phys + offset as u64,
            len,
        }
    }
}

/// Monotonic, no-free DMA arena. Controller memory is allocated once and kept
/// for device lifetime; no allocation happens while DMA is in flight.
pub struct DmaArena {
    region: DmaRegion,
    used: usize,
}

impl DmaArena {
    pub fn new(region: DmaRegion) -> Result<Self> {
        region.validate()?;
        Ok(Self { region, used: 0 })
    }

    pub fn alloc(&mut self, size: usize, align: usize) -> Result<DmaBlock> {
        if size == 0 || align == 0 || !align.is_power_of_two() || align > DMA_PAGE_SIZE {
            return Err(UsbError::OutOfDma);
        }
        let start = self
            .used
            .checked_add(align - 1)
            .map(|v| v & !(align - 1))
            .ok_or(UsbError::OutOfDma)?;
        let end = start.checked_add(size).ok_or(UsbError::OutOfDma)?;
        if end > self.region.len {
            return Err(UsbError::OutOfDma);
        }
        self.used = end;
        Ok(DmaBlock {
            // SAFETY: start..end is inside validated DMA region.
            virt: unsafe { self.region.virt.add(start) },
            phys: self.region.phys + start as u64,
            len: size,
        })
    }

    pub fn used_bytes(&self) -> usize {
        self.used
    }

    pub fn remaining_bytes(&self) -> usize {
        self.region.len - self.used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_region() -> DmaRegion {
        let layout = std::alloc::Layout::from_size_align(DMA_REGION_SIZE, 4096).unwrap();
        // SAFETY: valid non-zero layout; leaked for the test duration.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        unsafe { DmaRegion::new(ptr, 0x200000, DMA_REGION_SIZE) }
    }

    #[test]
    fn validates_alignment_size_and_ranges() {
        let dma = fake_region();
        assert!(dma.validate().is_ok());
        let small = unsafe { DmaRegion::new(dma.virt(), 0x200000, 4096) };
        assert_eq!(small.validate().unwrap_err(), UsbError::InvalidDma);
        let misaligned = unsafe { DmaRegion::new(dma.virt().wrapping_add(1), 0x200000, DMA_REGION_SIZE) };
        assert_eq!(misaligned.validate().unwrap_err(), UsbError::InvalidDma);
    }

    #[test]
    fn arena_aligns_and_tracks_phys() {
        let dma = fake_region();
        let mut arena = DmaArena::new(dma).unwrap();
        let a = arena.alloc(16, 64).unwrap();
        assert_eq!((a.virt() as usize) % 64, 0);
        assert_eq!(a.phys(), 0x200000);
        let b = arena.alloc(64, 4096).unwrap();
        assert_eq!(b.phys() % 4096, 0);
        assert!(b.phys() > a.phys());
        assert!(arena.used_bytes() >= 4096 + 64);
    }

    #[test]
    fn volatile_helpers_roundtrip() {
        let dma = fake_region();
        let mut arena = DmaArena::new(dma).unwrap();
        let block = arena.alloc(64, 64).unwrap();
        unsafe {
            block.zero();
            block.write32(4, 0x1234_5678);
            block.write64(8, 0x1122_3344_5566_7788);
            block.write8(16, 0xaa);
            assert_eq!(block.read32(4), 0x1234_5678);
            assert_eq!(block.read8(16), 0xaa);
        }
    }
}
