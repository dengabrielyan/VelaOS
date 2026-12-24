//! Split virtqueue memory layout for queue 0.
//!
//! # DMA model
//!
//! The device is programmed with the guest-physical address supplied in
//! [`DmaRegion`], while the CPU accesses the same physically contiguous memory
//! through `virt`.  The driver does not negotiate
//! `VIRTIO_F_ACCESS_PLATFORM`, so no IOMMU translation is requested: bus
//! addresses are guest-physical addresses.  All ring fields and event buffers
//! are accessed with volatile operations, and full fences order descriptor /
//! ring publication before MMIO notification and device completion before
//! buffer reads.

use crate::error::Error;
use crate::memory_fence;

/// Maximum split-ring queue size supported by this driver.
pub const MAX_QUEUE_SIZE: usize = 256;
/// Minimum DMA region size for the fixed four-page layout below.
pub const DMA_REGION_SIZE: usize = 16 * 1024;

/// Descriptor table starts at offset 0 (16-byte aligned).
pub const DESC_OFFSET: usize = 0;
/// Available ring starts at offset 4096 (2-byte aligned, page aligned).
pub const AVAIL_OFFSET: usize = 4096;
/// Used ring starts at offset 8192 (4-byte aligned, page aligned).
pub const USED_OFFSET: usize = 8192;
/// Per-descriptor 8-byte event buffers start at offset 12288.
pub const EVENT_OFFSET: usize = 12 * 1024;

/// `VRING_DESC_F_WRITE`: device writes into the descriptor buffer.
pub const VRING_DESC_F_WRITE: u16 = 0x0002;

const _: () = {
    assert!(DESC_OFFSET + MAX_QUEUE_SIZE * 16 <= AVAIL_OFFSET);
    assert!(AVAIL_OFFSET + 4 + MAX_QUEUE_SIZE * 2 <= USED_OFFSET);
    assert!(USED_OFFSET + 4 + MAX_QUEUE_SIZE * 8 <= EVENT_OFFSET);
    assert!(EVENT_OFFSET + MAX_QUEUE_SIZE * 8 <= DMA_REGION_SIZE);
    assert!(DMA_REGION_SIZE % 4096 == 0);
};

/// A physically contiguous DMA region, described in both address spaces.
///
/// The caller must guarantee that:
/// - `virt..virt+len` is writable, page-aligned, and remains mapped for the
///   lifetime of the device;
/// - the physical bytes starting at `phys` are contiguous and page-aligned;
/// - `virt` and `phys` refer to the same bytes (identity mapping or a direct
///   physical map);
/// - the CPU does not create aliasing Rust references while the device owns
///   descriptors in this region.
#[derive(Clone, Copy)]
pub struct DmaRegion {
    virt: *mut u8,
    phys: u64,
    len: usize,
}

impl DmaRegion {
    /// Construct a DMA region descriptor.
    ///
    /// # Safety
    ///
    /// The caller must uphold the contiguity, lifetime and aliasing contract
    /// described on [`DmaRegion`].
    pub const unsafe fn new(virt: *mut u8, phys: u64, len: usize) -> Self {
        Self { virt, phys, len }
    }

    /// Validate size/alignment and address-range overflow.
    pub fn validate(&self) -> Result<(), Error> {
        let v = self.virt as usize;
        if self.virt.is_null()
            || self.len < DMA_REGION_SIZE
            || v & 0xFFF != 0
            || self.phys == 0
            || self.phys & 0xFFF != 0
        {
            return Err(Error::InvalidDmaRegion);
        }
        if v.checked_add(self.len).is_none() || self.phys.checked_add(self.len as u64).is_none() {
            return Err(Error::InvalidDmaRegion);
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

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Valid virtqueue size: a power of two in `1..=256`.
pub fn validate_queue_size(queue_size: u16) -> Result<u16, Error> {
    let n = queue_size as usize;
    if n == 0 || n > MAX_QUEUE_SIZE || !n.is_power_of_two() {
        return Err(Error::InvalidQueueSize);
    }
    Ok(queue_size)
}

/// Split-ring accessor bound to a DMA region and negotiated queue size.
#[derive(Clone, Copy)]
pub struct SplitQueue {
    dma: DmaRegion,
    queue_size: u16,
}

impl SplitQueue {
    /// Bind a validated DMA region and queue size.
    ///
    /// # Safety
    ///
    /// The caller must uphold the [`DmaRegion`] contract and ensure the device
    /// is not concurrently using the region while it is initialised.
    pub unsafe fn new(dma: DmaRegion, queue_size: u16) -> Result<Self, Error> {
        dma.validate()?;
        let queue_size = validate_queue_size(queue_size)?;
        Ok(Self { dma, queue_size })
    }

    pub const fn queue_size(&self) -> u16 {
        self.queue_size
    }

    #[inline]
    unsafe fn write_u16(&self, offset: usize, value: u16) {
        // SAFETY: every offset is checked against the 16 KiB layout by the
        // constructors and caller-provided queue size.
        unsafe {
            core::ptr::write_volatile(self.dma.virt.add(offset) as *mut u16, value.to_le());
        }
    }

    #[inline]
    unsafe fn write_u32(&self, offset: usize, value: u32) {
        // SAFETY: same fixed layout guarantee as write_u16.
        unsafe {
            core::ptr::write_volatile(self.dma.virt.add(offset) as *mut u32, value.to_le());
        }
    }

    #[inline]
    unsafe fn write_u64(&self, offset: usize, value: u64) {
        // SAFETY: same fixed layout guarantee as write_u16.
        unsafe {
            core::ptr::write_volatile(self.dma.virt.add(offset) as *mut u64, value.to_le());
        }
    }

    #[inline]
    unsafe fn read_u16(&self, offset: usize) -> u16 {
        // SAFETY: same fixed layout guarantee as write_u16.
        u16::from_le(unsafe { core::ptr::read_volatile(self.dma.virt.add(offset) as *const u16) })
    }

    #[inline]
    unsafe fn read_u32(&self, offset: usize) -> u32 {
        // SAFETY: same fixed layout guarantee as write_u16.
        u32::from_le(unsafe { core::ptr::read_volatile(self.dma.virt.add(offset) as *const u32) })
    }

    /// Zero the entire 16 KiB region using volatile stores.
    ///
    /// # Safety
    ///
    /// Device DMA must be inactive.
    pub unsafe fn zero(&self) {
        for i in 0..DMA_REGION_SIZE {
            // SAFETY: validation guarantees DMA_REGION_SIZE writable bytes.
            unsafe {
                core::ptr::write_volatile(self.dma.virt.add(i), 0u8);
            }
        }
    }

    /// Populate all receive descriptors and place them in the available ring.
    ///
    /// Every descriptor owns one 8-byte write-only event buffer.  The queue
    /// starts with all descriptors available to the device.
    ///
    /// # Safety
    ///
    /// Device DMA must be inactive.
    pub unsafe fn initialize_rings(&self) {
        unsafe { self.zero() };
        let q = self.queue_size as usize;
        for i in 0..q {
            let desc = DESC_OFFSET + i * 16;
            let buf_phys = self.dma.phys + (EVENT_OFFSET + i * 8) as u64;
            unsafe {
                self.write_u64(desc, buf_phys);
                self.write_u32(desc + 8, 8);
                self.write_u16(desc + 12, VRING_DESC_F_WRITE);
                self.write_u16(desc + 14, 0);
                self.write_u16(AVAIL_OFFSET + 4 + i * 2, i as u16);
            }
        }
        unsafe {
            self.write_u16(AVAIL_OFFSET, 0); // avail.flags
            self.write_u16(AVAIL_OFFSET + 2, self.queue_size); // avail.idx
            self.write_u16(USED_OFFSET, 0); // used.flags
            self.write_u16(USED_OFFSET + 2, 0); // used.idx
        }
        memory_fence();
    }

    /// Insert a used descriptor id into `avail.ring[avail_idx % size]` and
    /// return the incremented available index.
    ///
    /// The caller must fence and write `avail.idx` before notifying.
    ///
    /// # Safety
    ///
    /// `descriptor_id` must be a valid id previously completed by the device.
    pub unsafe fn stage_available(&self, avail_idx: u16, descriptor_id: u16) -> u16 {
        let slot = (avail_idx as usize) % (self.queue_size as usize);
        unsafe {
            self.write_u16(AVAIL_OFFSET + 4 + slot * 2, descriptor_id);
        }
        avail_idx.wrapping_add(1)
    }

    /// Publish the available index with a release fence.
    ///
    /// # Safety
    ///
    /// `avail_idx` must match descriptors staged by `stage_available`.
    pub unsafe fn publish_avail_idx(&self, avail_idx: u16) {
        memory_fence();
        unsafe {
            self.write_u16(AVAIL_OFFSET + 2, avail_idx);
        }
        memory_fence();
    }

    /// Read the device's used-ring index with an acquire fence.
    ///
    /// # Safety
    ///
    /// The DMA region must be valid and mapped.
    pub unsafe fn read_used_idx(&self) -> u16 {
        let value = unsafe { self.read_u16(USED_OFFSET + 2) };
        memory_fence();
        value
    }

    /// Read one used-ring element at ring index `ring_index` (`0..queue_size`).
    /// Returns `(raw_descriptor_id, written_length)`.
    ///
    /// # Safety
    ///
    /// `ring_index` must be less than the queue size.
    pub unsafe fn read_used_entry(&self, ring_index: u16) -> (u32, u32) {
        let offset = USED_OFFSET + 4 + (ring_index as usize) * 8;
        let id = unsafe { self.read_u32(offset) };
        let len = unsafe { self.read_u32(offset + 4) };
        (id, len)
    }

    /// Read the 8-byte event buffer belonging to descriptor `descriptor_id`.
    ///
    /// # Safety
    ///
    /// `descriptor_id` must be less than the queue size and previously
    /// completed by the device.
    pub unsafe fn read_event_bytes(&self, descriptor_id: u16) -> [u8; 8] {
        let base = EVENT_OFFSET + (descriptor_id as usize) * 8;
        let mut bytes = [0u8; 8];
        let mut i = 0usize;
        while i < 8 {
            // SAFETY: descriptor ids are validated by the caller against the
            // queue size; each buffer is eight writable bytes in the region.
            bytes[i] = unsafe { core::ptr::read_volatile(self.dma.virt.add(base + i)) };
            i += 1;
        }
        bytes
    }

    /// Physical address of descriptor table (for the queue_desc register).
    pub const fn desc_phys(&self) -> u64 {
        self.dma.phys + DESC_OFFSET as u64
    }

    /// Physical address of available ring (for queue_driver).
    pub const fn avail_phys(&self) -> u64 {
        self.dma.phys + AVAIL_OFFSET as u64
    }

    /// Physical address of used ring (for queue_device).
    pub const fn used_phys(&self) -> u64 {
        self.dma.phys + USED_OFFSET as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(4096))]
    struct PageRegion([u8; DMA_REGION_SIZE]);

    #[test]
    fn layout_fits_and_alignments_hold() {
        assert_eq!(DESC_OFFSET % 16, 0);
        assert_eq!(AVAIL_OFFSET % 2, 0);
        assert_eq!(USED_OFFSET % 4, 0);
        assert!(EVENT_OFFSET + MAX_QUEUE_SIZE * 8 <= DMA_REGION_SIZE);
    }

    #[test]
    fn queue_size_validation() {
        assert!(validate_queue_size(1).is_ok());
        assert!(validate_queue_size(8).is_ok());
        assert!(validate_queue_size(256).is_ok());
        assert_eq!(validate_queue_size(0).unwrap_err(), Error::InvalidQueueSize);
        assert_eq!(validate_queue_size(3).unwrap_err(), Error::InvalidQueueSize);
        assert_eq!(validate_queue_size(512).unwrap_err(), Error::InvalidQueueSize);
    }

    #[test]
    fn dma_region_validation() {
        let mut storage = PageRegion([0; DMA_REGION_SIZE]);
        let ptr = storage.0.as_mut_ptr();
        let ok = unsafe { DmaRegion::new(ptr, ptr as u64, DMA_REGION_SIZE) };
        assert!(ok.validate().is_ok());

        let small = unsafe { DmaRegion::new(ptr, ptr as u64, 4096) };
        assert_eq!(small.validate().unwrap_err(), Error::InvalidDmaRegion);

        let misaligned = unsafe { DmaRegion::new(ptr.wrapping_add(1), ptr as u64, DMA_REGION_SIZE) };
        assert_eq!(misaligned.validate().unwrap_err(), Error::InvalidDmaRegion);

        let null = unsafe { DmaRegion::new(core::ptr::null_mut(), 4096, DMA_REGION_SIZE) };
        assert_eq!(null.validate().unwrap_err(), Error::InvalidDmaRegion);
    }

    #[test]
    fn ring_initialization_and_recycling_indices() {
        let mut storage = PageRegion([0; DMA_REGION_SIZE]);
        let ptr = storage.0.as_mut_ptr();
        let dma = unsafe { DmaRegion::new(ptr, 0x1000_0000, DMA_REGION_SIZE) };
        let q = unsafe { SplitQueue::new(dma, 8).unwrap() };
        unsafe { q.initialize_rings() };

        // Inspect the volatile-written ring through volatile reads.
        unsafe {
            let addr0 = core::ptr::read_volatile(ptr as *const u64);
            assert_eq!(addr0, 0x1000_0000 + EVENT_OFFSET as u64);
            let len0 = core::ptr::read_volatile(ptr.add(8) as *const u32);
            assert_eq!(len0, 8);
            let flags0 = core::ptr::read_volatile(ptr.add(12) as *const u16);
            assert_eq!(flags0, VRING_DESC_F_WRITE);
            let avail_idx = core::ptr::read_volatile(ptr.add(AVAIL_OFFSET + 2) as *const u16);
            assert_eq!(avail_idx, 8);
            let ring0 = core::ptr::read_volatile(ptr.add(AVAIL_OFFSET + 4) as *const u16);
            assert_eq!(ring0, 0);
            let ring7 = core::ptr::read_volatile(ptr.add(AVAIL_OFFSET + 4 + 14) as *const u16);
            assert_eq!(ring7, 7);
        }

        // Recycling follows u16 wrapping independent of queue size.
        let next = unsafe { q.stage_available(256, 3) };
        assert_eq!(next, 257);
        unsafe {
            let ring0 = core::ptr::read_volatile(ptr.add(AVAIL_OFFSET + 4) as *const u16);
            assert_eq!(ring0, 3);
            q.publish_avail_idx(next);
            let avail_idx = core::ptr::read_volatile(ptr.add(AVAIL_OFFSET + 2) as *const u16);
            assert_eq!(avail_idx, 257);
        }
    }
}
