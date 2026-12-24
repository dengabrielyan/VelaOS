//! Integration tests that use `rustos-mm` exactly like an external kernel
//! would: only through its public API.

use rustos_mm::{
    AddressSpace, FrameAllocator, FrameProvider, MemoryRange, MemoryRegion, MmError, PageFlags,
};

#[repr(align(4096))]
struct AlignedPage([u8; 4096]);

/// Host stand-in for a physical frame provider: heap pages whose addresses
/// play the role of physical addresses (identity mapped).
struct TestFrames {
    pages: Vec<Box<AlignedPage>>,
    freed: Vec<u64>,
    capacity: usize,
}

impl TestFrames {
    fn new(capacity: usize) -> Self {
        Self {
            pages: Vec::new(),
            freed: Vec::new(),
            capacity,
        }
    }
}

impl FrameProvider for TestFrames {
    fn alloc_frame(&mut self) -> Option<u64> {
        if self.pages.len() >= self.capacity {
            return None;
        }
        let page = Box::new(AlignedPage([0; 4096]));
        let address = page.0.as_ptr() as u64;
        self.pages.push(page);
        Some(address)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), MmError> {
        if !self.pages.iter().any(|page| page.0.as_ptr() as u64 == frame) {
            return Err(MmError::OutOfRange);
        }
        if self.freed.contains(&frame) {
            return Err(MmError::DoubleFree);
        }
        self.freed.push(frame);
        Ok(())
    }
}

#[test]
fn frame_allocator_public_api() {
    let mut storage = [0u64; 8];
    let map = [
        MemoryRegion::usable(0x1000, 0x8000),
        MemoryRegion::reserved(0x5000, 0x1000),
    ];
    let reserved = [MemoryRange::new(0x8000, 0x1000)];
    let mut allocator = FrameAllocator::new(&map, &reserved, &mut storage).unwrap();

    let stats = allocator.stats();
    assert_eq!(stats.total_frames, 8);
    assert_eq!(stats.free_frames, 6);
    assert_eq!(stats.reserved_frames, 2);

    let mut frames = Vec::new();
    while let Some(frame) = allocator.alloc_frame() {
        frames.push(frame);
    }
    assert_eq!(frames.len(), 6);
    for frame in &frames {
        assert!(!(0x5000..0x6000).contains(frame), "{frame:#x} is reserved");
        assert!(!(0x8000..0x9000).contains(frame), "{frame:#x} is reserved");
    }
    allocator.free_frame(frames[0]).unwrap();
    assert_eq!(allocator.free_frame(frames[0]), Err(MmError::DoubleFree));
}

#[test]
fn paging_public_api() {
    let mut space = AddressSpace::new(TestFrames::new(16)).unwrap();
    let virt = 0xFFFF_8000_1234_5000;
    space
        .map_page(virt, 0x9000, PageFlags::WRITABLE | PageFlags::USER)
        .unwrap();

    let translation = space.translate_full(virt).unwrap();
    assert_eq!(translation.phys, 0x9000);
    assert!(translation.flags.contains(PageFlags::PRESENT));
    assert!(translation.flags.contains(PageFlags::WRITABLE));
    assert!(translation.flags.contains(PageFlags::USER));
    assert_eq!(space.translate(virt + 0x123), Some(0x9123));

    assert_eq!(space.unmap_page(virt).unwrap(), 0x9000);
    assert!(space.translate(virt).is_none());
    assert_eq!(space.unmap_page(virt), Err(MmError::NotMapped));
}

#[test]
fn identity_mapping_public_api() {
    let mut space = AddressSpace::new(TestFrames::new(16)).unwrap();
    space
        .identity_map_range(0x10_0000, 0x20_0000, PageFlags::WRITABLE)
        .unwrap();
    assert_eq!(space.translate(0x10_0000), Some(0x10_0000));
    assert_eq!(space.translate(0x2F_FFFF), Some(0x2F_FFFF));
    assert!(space.translate(0x30_0000).is_none());
}
