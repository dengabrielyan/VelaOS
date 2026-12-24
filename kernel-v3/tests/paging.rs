//! Host tests for the paging layer inherited from kernel-v2 / rustos-mm.
//!
//! On the host, "physical" addresses are ordinary process addresses, so the
//! identity-mapped `phys_offset = 0` model works exactly as in the kernel.

use rustos_kernel_v3::paging::{
    AddressSpace, FrameProvider, HUGE_2M, PAGE_SIZE, PageFlags, PageTable, PageTableEntry,
    PagingError, TABLE_BYTES, is_canonical,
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
        Self {
            pages: Vec::new(),
            freed: Vec::new(),
            capacity,
        }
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
        let address = page.0.as_ptr() as u64;
        self.pages.push(page);
        Some(address)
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
    space
        .identity_map_range(0, 4 * HUGE_2M, PageFlags::WRITABLE)
        .unwrap();
    for address in [0, 0xfff, 0x1000, 0x1f_ffff, HUGE_2M, 0x3f_f000] {
        assert_eq!(space.translate(address), Some(address), "{address:#x}");
    }
    assert!(space.translate(4 * HUGE_2M).is_none());
    // PML4 + one PDPT + one PD, no page tables.
    assert_eq!(space.frames().pages.len(), 3);
}

#[test]
fn identity_map_is_idempotent() {
    let mut space = new_space(64);
    space
        .identity_map_range(0, 3 * PAGE_SIZE, PageFlags::WRITABLE)
        .unwrap();
    space
        .identity_map_range(0x1000, 2 * PAGE_SIZE, PageFlags::WRITABLE)
        .unwrap();
    for address in [0, 0x1000, 0x2000] {
        assert_eq!(space.translate(address), Some(address));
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
    assert_eq!(core::mem::size_of::<PageTable>(), TABLE_BYTES);
    assert_eq!(core::mem::align_of::<PageTable>(), TABLE_BYTES);
    assert_eq!(core::mem::size_of::<PageTableEntry>(), 8);
}

#[test]
fn out_of_memory_never_leaves_an_incomplete_path() {
    for capacity in 1..4 {
        let mut space = new_space(capacity);
        assert_eq!(space.map_page(0x2000, 0x4000, PageFlags::USER), Err(PagingError::OutOfFrames));
        assert_eq!(space.frames().live(), 1);
        assert!(!space.pml4_entry(0).unwrap().is_present());
    }
}

#[test]
fn adding_user_sibling_promotes_parents_only_after_success() {
    let mut space = new_space(8);
    space.map_page(0x1000, 0x4000, PageFlags::WRITABLE).unwrap();
    assert_eq!(space.map_page(0x1000, 0x5000, PageFlags::USER), Err(PagingError::AlreadyMapped));
    assert!(!space.pml4_entry(0).unwrap().is_user());
    space.map_page(0x2000, 0x5000, PageFlags::USER).unwrap();
    let mut entry = space.pml4_entry(0).unwrap();
    for level in 0..3 {
        assert!(entry.is_user());
        // TestProvider owns all live, identity-mapped page tables.
        let table = unsafe { &*(entry.phys_addr() as *const PageTable) };
        if level == 2 {
            assert!(!table.entries[1].is_user());
            assert!(table.entries[2].is_user());
        }
        entry = table.entries[0];
    }
}

#[test]
fn remap_page_updates_existing_leaf_flags_and_reports_changes() {
    let mut space = new_space(16);
    space.map_page(0x1000, 0x2000, PageFlags::WRITABLE).unwrap();
    space.map_page(0x2000, 0x3000, PageFlags::WRITABLE).unwrap();

    let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
    assert_eq!(space.remap_page(0x1000, 0x2000, flags), Ok(true));
    let updated = space.translate_full(0x1000).unwrap();
    assert_eq!(updated.phys, 0x2000);
    assert!(updated.flags.contains(PageFlags::PRESENT));
    assert!(updated.flags.contains(flags));

    // The exact same remap is idempotent and must not request a TLB flush.
    assert_eq!(space.remap_page(0x1000, 0x2000, flags), Ok(false));

    // A sibling leaf in the same PT must keep its original attributes.
    let sibling = space.translate_full(0x2000).unwrap();
    assert_eq!(sibling.phys, 0x3000);
    assert!(sibling.flags.contains(PageFlags::WRITABLE));
    assert!(!sibling.flags.contains(PageFlags::CACHE_DISABLE));
    assert!(!sibling.flags.contains(PageFlags::NO_EXECUTE));
}

#[test]
fn remap_identity_range_maps_missing_pages_and_updates_existing() {
    let mut space = new_space(16);
    space
        .identity_map_range(0x3000, PAGE_SIZE, PageFlags::WRITABLE)
        .unwrap();

    let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
    // The legacy mapping helper intentionally keeps skipped mappings
    // unchanged; the new remap API is what updates their attributes.
    space.identity_map_range(0x3000, PAGE_SIZE, flags).unwrap();
    let legacy = space.translate_full(0x3000).unwrap();
    assert_eq!(legacy.phys, 0x3000);
    assert!(!legacy.flags.contains(PageFlags::CACHE_DISABLE));

    // 0x3000 exists and is re-protected; 0x2000 is absent and is mapped.
    assert_eq!(
        space.remap_identity_range(0x2000, 2 * PAGE_SIZE, flags),
        Ok(true)
    );
    for address in [0x2000, 0x3000] {
        let translation = space.translate_full(address).unwrap();
        assert_eq!(translation.phys, address);
        assert!(translation.flags.contains(flags), "{address:#x}");
        assert!(!translation.flags.contains(PageFlags::HUGE_PAGE));
    }

    // Mapping only absent pages reports no existing translation modified.
    assert_eq!(
        space.remap_identity_range(0x5000, 2 * PAGE_SIZE, flags),
        Ok(false)
    );
    for address in [0x5000, 0x6000] {
        assert_eq!(space.translate(address), Some(address));
    }
    assert_eq!(
        space.remap_identity_range(0x2000, 2 * PAGE_SIZE, flags),
        Ok(false)
    );
}

#[test]
fn remap_identity_range_splits_2m_huge_page_and_preserves_neighbours() {
    let mut space = new_space(32);
    space
        .identity_map_range(0, 2 * HUGE_2M, PageFlags::WRITABLE)
        .unwrap();
    let before = space.frames().pages.len();
    assert_eq!(before, 3);

    let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
    let target = HUGE_2M + 3 * PAGE_SIZE;
    assert_eq!(
        space.remap_identity_range(target, PAGE_SIZE, flags),
        Ok(true)
    );
    assert_eq!(space.frames().pages.len(), before + 1);

    let page = space.translate_full(target).unwrap();
    assert_eq!(page.phys, target);
    assert!(page.flags.contains(flags));
    assert!(!page.flags.contains(PageFlags::HUGE_PAGE));

    // Splitting the second huge page preserves every one of its 512
    // translations and the old write-back attributes of untouched pages.
    for index in 0..512usize {
        let address = HUGE_2M + index as u64 * PAGE_SIZE;
        let translation = space.translate_full(address).unwrap();
        assert_eq!(translation.phys, address, "page {index}");
        assert!(!translation.flags.contains(PageFlags::HUGE_PAGE));
        if address != target {
            assert!(translation.flags.contains(PageFlags::WRITABLE));
            assert!(!translation.flags.contains(PageFlags::CACHE_DISABLE));
            assert!(!translation.flags.contains(PageFlags::NO_EXECUTE));
        }
    }
    let last = 2 * HUGE_2M - 1;
    assert_eq!(space.translate(last), Some(last));

    // The first 2 MiB page remains a write-back huge mapping.
    let first = space.translate_full(PAGE_SIZE).unwrap();
    assert_eq!(first.phys, PAGE_SIZE);
    assert!(first.flags.contains(PageFlags::HUGE_PAGE));
    assert!(!first.flags.contains(PageFlags::CACHE_DISABLE));

    // A second remap inside the split range reuses its PT.
    let second_target = HUGE_2M + 4 * PAGE_SIZE;
    assert_eq!(
        space.remap_identity_range(second_target, PAGE_SIZE, flags),
        Ok(true)
    );
    assert_eq!(space.frames().pages.len(), before + 1);
    assert_eq!(
        space.remap_identity_range(target, PAGE_SIZE, flags),
        Ok(false)
    );
}
