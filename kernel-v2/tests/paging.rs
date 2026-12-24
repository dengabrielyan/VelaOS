//! Host tests for the paging layer ported from `outputs/rustos/mm`.
//!
//! On the host, "physical" addresses are ordinary process addresses, so the
//! identity-mapped `phys_offset = 0` model works exactly as in the kernel.
//! The frame provider hands out 4 KiB-aligned boxes and keeps them alive.

use rustos_kernel_v2::paging::{
    AddressSpace, FrameProvider, HUGE_2M, PAGE_SIZE, PageFlags, PagingError, TABLE_BYTES,
    is_canonical,
};

#[repr(align(4096))]
struct AlignedPage([u8; TABLE_BYTES]);

struct TestProvider {
    pages: Vec<Box<AlignedPage>>,
    freed: Vec<u64>,
    capacity: usize,
}

impl TestProvider {
    fn new(capacity: usize) -> Self {
        Self { pages: Vec::new(), freed: Vec::new(), capacity }
    }

    fn live(&self) -> usize {
        self.pages.len() - self.freed.len()
    }
}

impl FrameProvider for TestProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        if self.pages.len() >= self.capacity {
            return None;
        }
        let page = Box::new(AlignedPage([0; TABLE_BYTES]));
        let addr = page.0.as_ptr() as u64;
        self.pages.push(page);
        Some(addr)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        if !self.pages.iter().any(|page| page.0.as_ptr() as u64 == frame) {
            return Err(PagingError::OutOfRange);
        }
        if self.freed.contains(&frame) {
            return Err(PagingError::DoubleFree);
        }
        self.freed.push(frame);
        Ok(())
    }
}

fn new_space(capacity: usize) -> AddressSpace<TestProvider> {
    AddressSpace::new(TestProvider::new(capacity)).unwrap()
}

#[test]
fn canonical_address_rules() {
    assert!(is_canonical(0));
    assert!(is_canonical(0x0000_7FFF_FFFF_FFFF));
    assert!(is_canonical(0xFFFF_8000_0000_0000));
    assert!(is_canonical(0xFFFF_FFFF_FFFF_FFFF));
    assert!(!is_canonical(0x0000_8000_0000_0000));
    assert!(!is_canonical(0xFFFF_7FFF_FFFF_FFFF));
}

#[test]
fn map_translate_unmap() {
    let mut space = new_space(16);
    space
        .map_page(0x1000, 0x2000, PageFlags::WRITABLE | PageFlags::NO_EXECUTE)
        .unwrap();
    let translation = space.translate_full(0x1000).unwrap();
    assert_eq!(translation.phys, 0x2000);
    assert!(translation.flags.contains(PageFlags::PRESENT));
    assert!(translation.flags.contains(PageFlags::WRITABLE));
    assert!(translation.flags.contains(PageFlags::NO_EXECUTE));
    assert_eq!(space.translate(0x1234), Some(0x2234));

    assert_eq!(space.unmap_page(0x1000).unwrap(), 0x2000);
    assert!(space.translate(0x1000).is_none());
    assert_eq!(space.unmap_page(0x1000), Err(PagingError::NotMapped));
}

#[test]
fn duplicate_and_bad_mappings_are_rejected() {
    let mut space = new_space(16);
    space.map_page(0x1000, 0x2000, PageFlags::WRITABLE).unwrap();
    assert_eq!(
        space.map_page(0x1000, 0x3000, PageFlags::WRITABLE),
        Err(PagingError::AlreadyMapped)
    );
    assert_eq!(
        space.map_page(0x1001, 0x4000, PageFlags::WRITABLE),
        Err(PagingError::NotAligned)
    );
    assert_eq!(
        space.map_page(0x2000, 0x4001, PageFlags::WRITABLE),
        Err(PagingError::NotAligned)
    );
    assert_eq!(
        space.map_page(0x0000_8000_0000_0000, 0x4000, PageFlags::WRITABLE),
        Err(PagingError::NonCanonical)
    );
    assert!(space.translate(0x0000_8000_0000_0000).is_none());
}

#[test]
fn identity_map_uses_huge_pages() {
    let mut space = new_space(16);
    space.identity_map_range(0, 4 * HUGE_2M, PageFlags::WRITABLE).unwrap();
    for addr in [0, 0xfff, 0x1000, 0x1f_ffff, HUGE_2M, 0x3f_f000] {
        assert_eq!(space.translate(addr), Some(addr), "{addr:#x}");
    }
    assert!(space.translate(4 * HUGE_2M).is_none());
    // PML4 + one PDPT + one PD, no page tables.
    assert_eq!(space.frames().pages.len(), 3);
}

#[test]
fn identity_map_is_idempotent() {
    let mut space = new_space(64);
    space.identity_map_range(0, 3 * PAGE_SIZE, PageFlags::WRITABLE).unwrap();
    space.identity_map_range(0x1000, 2 * PAGE_SIZE, PageFlags::WRITABLE).unwrap();
    for addr in [0, 0x1000, 0x2000] {
        assert_eq!(space.translate(addr), Some(addr));
    }
}

#[test]
fn unmap_reclaims_empty_tables() {
    let mut space = new_space(16);
    let virt = 0xFFFF_8000_0000_1000;
    space.map_page(virt, 0x5000, PageFlags::WRITABLE).unwrap();
    assert_eq!(space.frames().live(), 4); // PML4 + PDPT + PD + PT
    space.unmap_page(virt).unwrap();
    assert_eq!(space.frames().live(), 1); // only the PML4 remains
    assert!(space.translate(virt).is_none());
}

#[test]
fn out_of_frames() {
    assert!(matches!(
        AddressSpace::new(TestProvider::new(0)),
        Err(PagingError::OutOfFrames)
    ));
}

#[test]
fn table_geometry() {
    assert_eq!(core::mem::size_of::<rustos_kernel_v2::paging::PageTable>(), TABLE_BYTES);
    assert_eq!(
        core::mem::align_of::<rustos_kernel_v2::paging::PageTable>(),
        TABLE_BYTES
    );
    assert_eq!(
        core::mem::size_of::<rustos_kernel_v2::paging::PageTableEntry>(),
        8
    );
}
