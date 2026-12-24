//! Independent regression and stress tests for `rustos_memory_core::paging`.
//!
//! The tests use a 4 KiB-aligned host provider with strict allocation/free
//! accounting, allocation-failure injection and invalid-frame injection.
//! They cover limits, canonical boundaries, duplicate mappings, parent
//! table promotion, allocation rollback, huge-page fallback, table
//! reclamation at every level, full 512-entry PT cycles, repeated random
//! map/unmap stress, and integration with the real `FrameAllocator`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rustos_memory_core::frame::{FrameAllocator, FRAME_SIZE};
use rustos_memory_core::paging::{
    ENTRIES_PER_TABLE, HUGE_1G, HUGE_2M, PAGE_SIZE, PHYS_ADDR_MASK, PageFlags, PageTable,
    PageTableEntry, PagingError, Translation, AddressSpace, FrameProvider, TABLE_BYTES,
    indices, is_canonical,
};

const PAGE: u64 = PAGE_SIZE;
const PAGE_BYTES: usize = TABLE_BYTES;
const TWO_MIB: u64 = HUGE_2M;
const ONE_GIB: u64 = HUGE_1G;
const REGION_BASE: u64 = 0x0000_0000_0020_0000; // 2 MiB, PD index 1

#[repr(align(4096))]
#[allow(dead_code)]
struct AlignedPage([u8; PAGE_BYTES]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    Misaligned,
    HighBits,
}

#[derive(Default)]
struct PoolState {
    frames: Vec<u64>,
    allocated: Vec<bool>,
    alloc_attempts: usize,
    alloc_success: usize,
    free_success: usize,
    allow: Option<usize>,
    next_fault: Option<Fault>,
    free_log: Vec<u64>,
    invalid_frees: Vec<(u64, PagingError)>,
    double_frees: Vec<u64>,
}

impl PoolState {
    fn live(&self) -> usize {
        self.allocated.iter().filter(|value| **value).count()
    }

    fn allow(&mut self, count: usize) {
        self.allow = Some(count);
    }

    fn unlimited(&mut self) {
        self.allow = None;
    }
}

struct TestProvider {
    pages: Vec<Box<AlignedPage>>,
    state: Rc<RefCell<PoolState>>,
}

impl TestProvider {
    fn new(capacity: usize) -> Self {
        let mut pages = Vec::with_capacity(capacity);
        let mut frames = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            let page = Box::new(AlignedPage([0; PAGE_BYTES]));
            frames.push(page.0.as_ptr() as u64);
            pages.push(page);
        }
        Self {
            pages,
            state: Rc::new(RefCell::new(PoolState {
                allocated: vec![false; capacity],
                frames,
                ..PoolState::default()
            })),
        }
    }

    fn handle(&self) -> Rc<RefCell<PoolState>> {
        self.state.clone()
    }
}

enum AllocationDecision {
    None,
    Fault(u64),
    Normal(usize, u64),
}

impl FrameProvider for TestProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let decision = {
            let mut state = self.state.borrow_mut();
            state.alloc_attempts += 1;
            if let Some(fault) = state.next_fault.take() {
                if state.frames.is_empty() {
                    AllocationDecision::None
                } else {
                    let base = state.frames[0];
                    AllocationDecision::Fault(match fault {
                        Fault::Misaligned => base + 1,
                        Fault::HighBits => base | (1u64 << 52),
                    })
                }
            } else if state.allow == Some(0) {
                AllocationDecision::None
            } else {
                if let Some(remaining) = state.allow {
                    state.allow = Some(remaining - 1);
                }
                match state.allocated.iter().position(|value| !*value) {
                    Some(index) => {
                        state.allocated[index] = true;
                        state.alloc_success += 1;
                        AllocationDecision::Normal(index, state.frames[index])
                    }
                    None => AllocationDecision::None,
                }
            }
        };
        match decision {
            AllocationDecision::None => None,
            AllocationDecision::Fault(frame) => Some(frame),
            AllocationDecision::Normal(index, frame) => {
                // Dirty recycled table/data frame; AddressSpace must zero
                // table frames itself.
                self.pages[index].0.fill(0xA5);
                Some(frame)
            }
        }
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        let mut state = self.state.borrow_mut();
        state.free_log.push(frame);
        if frame % PAGE != 0 {
            state
                .invalid_frees
                .push((frame, PagingError::NotAligned));
            return Err(PagingError::NotAligned);
        }
        let Some(index) = state.frames.iter().position(|candidate| *candidate == frame) else {
            state
                .invalid_frees
                .push((frame, PagingError::OutOfRange));
            return Err(PagingError::OutOfRange);
        };
        if !state.allocated[index] {
            state.double_frees.push(frame);
            state
                .invalid_frees
                .push((frame, PagingError::DoubleFree));
            return Err(PagingError::DoubleFree);
        }
        state.allocated[index] = false;
        state.free_success += 1;
        Ok(())
    }
}

struct OffsetState {
    allocated: Vec<bool>,
    alloc_attempts: usize,
    alloc_success: usize,
    free_success: usize,
    free_attempts: Vec<u64>,
    invalid_frees: Vec<(u64, PagingError)>,
}

impl OffsetState {
    fn live(&self) -> usize {
        self.allocated.iter().filter(|value| **value).count()
    }
}

/// Provider exposing small physical offsets instead of host pointers, for
/// `new_with_phys_offset` and overflow-cleanup coverage.
struct OffsetProvider {
    pages: Vec<AlignedPage>,
    state: Rc<RefCell<OffsetState>>,
}

impl OffsetProvider {
    fn new(capacity: usize) -> Self {
        let mut pages = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            pages.push(AlignedPage([0; PAGE_BYTES]));
        }
        Self {
            pages,
            state: Rc::new(RefCell::new(OffsetState {
                allocated: vec![false; capacity],
                alloc_attempts: 0,
                alloc_success: 0,
                free_success: 0,
                free_attempts: Vec::new(),
                invalid_frees: Vec::new(),
            })),
        }
    }

    fn handle(&self) -> Rc<RefCell<OffsetState>> {
        self.state.clone()
    }

    fn virtual_base(&self) -> u64 {
        self.pages.as_ptr() as u64
    }
}

impl FrameProvider for OffsetProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let (index, phys) = {
            let mut state = self.state.borrow_mut();
            state.alloc_attempts += 1;
            let index = state.allocated.iter().position(|value| !*value)?;
            state.allocated[index] = true;
            state.alloc_success += 1;
            (index, (index as u64 + 1) * PAGE)
        };
        self.pages[index].0.fill(0xA5);
        Some(phys)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        let mut state = self.state.borrow_mut();
        state.free_attempts.push(frame);
        if frame % PAGE != 0 || frame == 0 {
            state
                .invalid_frees
                .push((frame, PagingError::OutOfRange));
            return Err(PagingError::OutOfRange);
        }
        let index = (frame / PAGE - 1) as usize;
        if index >= state.allocated.len() {
            state
                .invalid_frees
                .push((frame, PagingError::OutOfRange));
            return Err(PagingError::OutOfRange);
        }
        if !state.allocated[index] {
            state
                .invalid_frees
                .push((frame, PagingError::DoubleFree));
            return Err(PagingError::DoubleFree);
        }
        state.allocated[index] = false;
        state.free_success += 1;
        Ok(())
    }
}

fn frame_bytes(phys: u64) -> &'static [u8] {
    // SAFETY: phys is a live aligned frame owned by the test provider.
    unsafe { core::slice::from_raw_parts(phys as usize as *const u8, PAGE_BYTES) }
}

fn assert_zero_frame(phys: u64, context: &str) {
    let bytes = frame_bytes(phys);
    if let Some((offset, value)) = bytes.iter().enumerate().find(|(_, value)| **value != 0) {
        panic!("{context}: frame {phys:#x} not zero at offset {offset:#x}: {value:#x}");
    }
}

fn alloc_raw(space: &mut AddressSpace<TestProvider>) -> u64 {
    space
        .frames_mut()
        .alloc_frame()
        .expect("provider should have a data frame")
}

fn map_with_data(
    space: &mut AddressSpace<TestProvider>,
    held: &mut Vec<u64>,
    virt: u64,
    flags: PageFlags,
) -> u64 {
    let phys = alloc_raw(space);
    held.push(phys);
    space
        .map_page(virt, phys, flags)
        .unwrap_or_else(|err| panic!("map_page({virt:#x}) failed: {err}"));
    phys
}

fn unmap_and_free(
    space: &mut AddressSpace<TestProvider>,
    held: &mut Vec<u64>,
    virt: u64,
) -> u64 {
    let phys = space
        .unmap_page(virt)
        .unwrap_or_else(|err| panic!("unmap_page({virt:#x}) failed: {err}"));
    let position = held
        .iter()
        .position(|candidate| *candidate == phys)
        .unwrap_or_else(|| panic!("unmap returned unexpected frame {phys:#x}"));
    held.swap_remove(position);
    space
        .frames_mut()
        .free_frame(phys)
        .expect("return data frame to provider");
    phys
}

fn table_frames(handle: &Rc<RefCell<PoolState>>, held_data: usize) -> usize {
    let state = handle.borrow();
    let live = state.live();
    assert!(live >= held_data, "live={live} held_data={held_data}");
    live - held_data
}

fn assert_clean_provider(handle: &Rc<RefCell<PoolState>>, context: &str) {
    let state = handle.borrow();
    assert!(
        state.invalid_frees.is_empty(),
        "{context}: invalid/double frees: {:?}",
        state.invalid_frees
    );
    assert!(
        state.double_frees.is_empty(),
        "{context}: double frees: {:?}",
        state.double_frees
    );
}

fn free_pml4(space: &mut AddressSpace<TestProvider>, handle: &Rc<RefCell<PoolState>>) {
    let pml4 = space.pml4_phys();
    space
        .frames_mut()
        .free_frame(pml4)
        .expect("free PML4 frame");
    assert_eq!(handle.borrow().live(), 0);
    assert_clean_provider(handle, "after PML4 free");
}

fn walk_path_table(space: &AddressSpace<TestProvider>, virt: u64) -> Vec<PageTableEntry> {
    let idx = indices(virt);
    let mut entries = Vec::with_capacity(4);
    let pml4 = space.pml4_entry(idx[0]).expect("valid PML4 index");
    entries.push(pml4);
    if !pml4.is_present() {
        return entries;
    }
    // SAFETY: present table frames are owned by the test provider and
    // identity-addressable on the host.
    let pdpt = unsafe { &*(pml4.phys_addr() as *const PageTable) };
    let pdpte = pdpt.entries[idx[1]];
    entries.push(pdpte);
    if !pdpte.is_present() || pdpte.is_huge() {
        return entries;
    }
    let pd = unsafe { &*(pdpte.phys_addr() as *const PageTable) };
    let pde = pd.entries[idx[2]];
    entries.push(pde);
    if !pde.is_present() || pde.is_huge() {
        return entries;
    }
    let pt = unsafe { &*(pde.phys_addr() as *const PageTable) };
    entries.push(pt.entries[idx[3]]);
    entries
}

// ---------------------------------------------------------------------------
// Geometry, flags, canonicality
// ---------------------------------------------------------------------------

#[test]
fn geometry_flags_canonical_and_indices() {
    assert_eq!(PAGE_SIZE, FRAME_SIZE as u64);
    assert_eq!(PAGE_SIZE, 4096);
    assert_eq!(TABLE_BYTES, 4096);
    assert_eq!(ENTRIES_PER_TABLE, 512);
    assert_eq!(core::mem::size_of::<PageTable>(), TABLE_BYTES);
    assert_eq!(core::mem::align_of::<PageTable>(), TABLE_BYTES);
    assert_eq!(core::mem::size_of::<PageTableEntry>(), 8);
    assert_eq!(PHYS_ADDR_MASK, 0x000F_FFFF_FFFF_F000);
    assert_eq!(HUGE_2M, 2 * 1024 * 1024);
    assert_eq!(HUGE_1G, 1024 * 1024 * 1024);

    let table = PageTable::new();
    assert!(table.entries.iter().all(|entry| !entry.is_present()));
    assert_eq!(PageTableEntry::empty().bits(), 0);

    for addr in [
        0u64,
        1,
        PAGE - 1,
        PAGE,
        0x0000_7FFF_FFFF_FFFF,
        0x0000_8000_0000_0000,
        0xFFFF_7FFF_FFFF_FFFF,
        0xFFFF_8000_0000_0000,
        0xFFFF_FFFF_FFFF_FFFF,
    ] {
        let expected = addr < 0x0000_8000_0000_0000 || addr >= 0xFFFF_8000_0000_0000;
        assert_eq!(is_canonical(addr), expected, "canonical({addr:#x})");
    }
    assert_eq!(indices(0), [0, 0, 0, 0]);
    assert_eq!(indices(0x0000_0000_0020_0000), [0, 0, 1, 0]);
    assert_eq!(indices(0x0000_0000_4000_0000), [0, 1, 0, 0]);
    assert_eq!(indices(0x0000_0080_0000_0000), [1, 0, 0, 0]);
    assert_eq!(indices(0x0000_7FFF_FFFF_F000), [255, 511, 511, 511]);
    assert_eq!(indices(0x0000_8000_0000_0000), [256, 0, 0, 0]);
    assert_eq!(indices(0xFFFF_8000_0000_0000), [256, 0, 0, 0]);
    assert_eq!(indices(0xFFFF_FFFF_FFFF_F000), [511, 511, 511, 511]);

    let flags = PageFlags::WRITABLE
        | PageFlags::USER
        | PageFlags::NO_EXECUTE
        | PageFlags::ACCESSED;
    assert!(flags.contains(PageFlags::WRITABLE));
    assert!(flags.contains(PageFlags::USER));
    assert!(flags.contains(PageFlags::NO_EXECUTE));
    assert!(flags.contains(PageFlags::ACCESSED));
    assert!(!flags.contains(PageFlags::PRESENT));
    assert_eq!(
        PageFlags::from_bits(PHYS_ADDR_MASK | PageFlags::USER.bits()).bits(),
        PageFlags::USER.bits()
    );
    assert_eq!(
        PageFlags::from_bits(PageFlags::NO_EXECUTE.bits()),
        PageFlags::NO_EXECUTE
    );
    let _ = flags.writable().no_execute();

    let entry = PageTableEntry::new(
        0x1234_5678_9ABC_DFFF,
        PageFlags::PRESENT | PageFlags::USER | PageFlags::NO_EXECUTE,
    );
    assert!(entry.is_present());
    assert!(entry.is_user());
    assert!(entry.is_no_execute());
    assert!(!entry.is_writable());
    assert!(!entry.is_huge());
    assert_eq!(entry.phys_addr(), 0x1234_5678_9ABC_D000 & PHYS_ADDR_MASK);
    assert!(entry.flags().contains(PageFlags::PRESENT));
    assert!(entry.flags().contains(PageFlags::USER));
    assert!(entry.flags().contains(PageFlags::NO_EXECUTE));
}

// ---------------------------------------------------------------------------
// Provider contract, zeroed tables, phys_offset
// ---------------------------------------------------------------------------

#[test]
fn address_space_creation_errors_and_table_zeroing() {
    // Zero capacity: alloc returns None, no cleanup call.
    let provider = TestProvider::new(0);
    let handle = provider.handle();
    assert!(matches!(
        AddressSpace::new(provider),
        Err(PagingError::OutOfFrames)
    ));
    assert_eq!(handle.borrow().alloc_attempts, 1);
    assert_eq!(handle.borrow().free_log.len(), 0);
    assert_eq!(handle.borrow().live(), 0);

    // One frame: PML4 is allocated, zeroed despite provider poisoning, and
    // all entries start empty.
    let provider = TestProvider::new(1);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let pml4 = space.pml4_phys();
    assert_eq!(pml4, handle.borrow().frames[0]);
    assert_eq!(pml4 % PAGE, 0);
    assert_zero_frame(pml4, "PML4");
    assert_eq!(space.pml4_entry(0).unwrap().bits(), 0);
    assert_eq!(space.pml4_entry(511).unwrap().bits(), 0);
    assert!(space.pml4_entry(512).is_none());
    assert_eq!(space.translate(0), None);
    assert!(!space.is_mapped(0x1000));
    free_pml4(&mut space, &handle);
    assert_eq!(handle.borrow().alloc_success, 1);
    assert_eq!(handle.borrow().free_success, 1);

    // Invalid frame returned by the provider during PML4 allocation must be
    // returned to the provider before the error is propagated.
    let provider = TestProvider::new(1);
    let handle = provider.handle();
    let bad = handle.borrow().frames[0] + 1;
    handle.borrow_mut().next_fault = Some(Fault::Misaligned);
    assert!(matches!(
        AddressSpace::new(provider),
        Err(PagingError::NotAligned)
    ));
    assert_eq!(handle.borrow().free_log, vec![bad]);
    assert_eq!(handle.borrow().live(), 0);
    assert_eq!(handle.borrow().invalid_frees.len(), 1);

    let provider = TestProvider::new(1);
    let handle = provider.handle();
    let bad = handle.borrow().frames[0] | (1u64 << 52);
    handle.borrow_mut().next_fault = Some(Fault::HighBits);
    assert!(matches!(
        AddressSpace::new(provider),
        Err(PagingError::InvalidPhysAddr)
    ));
    assert_eq!(handle.borrow().free_log, vec![bad]);
    assert_eq!(handle.borrow().live(), 0);
    assert_eq!(handle.borrow().invalid_frees.len(), 1);

    // Explicit allocation limit of zero.
    let provider = TestProvider::new(1);
    let handle = provider.handle();
    handle.borrow_mut().allow(0);
    assert!(matches!(
        AddressSpace::new(provider),
        Err(PagingError::OutOfFrames)
    ));
    assert_eq!(handle.borrow().free_log.len(), 0);
    assert_eq!(handle.borrow().live(), 0);
}

#[test]
fn phys_offset_constructor_zeroes_tables_and_cleans_up_overflow() {
    // Overflow in phys_offset + frame: alloc_table must return the frame and
    // propagate AddressOverflow without dereferencing a bad address.
    let provider = OffsetProvider::new(1);
    let handle = provider.handle();
    let overflowing_offset = u64::MAX - PAGE / 2;
    // SAFETY: the overflow is detected before any table memory is accessed.
    let result = unsafe { AddressSpace::new_with_phys_offset(provider, overflowing_offset) };
    assert!(matches!(result, Err(PagingError::AddressOverflow)));
    assert_eq!(handle.borrow().free_attempts, vec![PAGE]);
    assert_eq!(handle.borrow().free_success, 1);
    assert_eq!(handle.borrow().live(), 0);
    assert!(handle.borrow().invalid_frees.is_empty());

    // Working offset: table frames are accessed at offset + phys, zeroed,
    // mapped, translated and reclaimed.
    let provider = OffsetProvider::new(16);
    let handle = provider.handle();
    let base_va = provider.virtual_base();
    let phys_offset = base_va - PAGE;
    // SAFETY: provider physical `(index+1)*PAGE` is writable at
    // `phys_offset + phys == base_va + index*PAGE`.
    let mut space =
        unsafe { AddressSpace::new_with_phys_offset(provider, phys_offset) }.unwrap();
    let pml4 = space.pml4_phys();
    assert_eq!(pml4, PAGE);
    assert_zero_frame(phys_offset + pml4, "offset PML4");
    let data = space.frames_mut().alloc_frame().unwrap();
    let virt = 0x0000_0000_1234_5000u64;
    let flags = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    space.map_page(virt, data, flags).unwrap();
    let translation = space.translate_full(virt + 0x123).unwrap();
    assert_eq!(translation.phys, data + 0x123);
    assert_eq!(
        translation.flags,
        flags | PageFlags::PRESENT
    );
    assert_eq!(space.unmap_page(virt).unwrap(), data);
    space.frames_mut().free_frame(data).unwrap();
    assert_eq!(handle.borrow().live(), 1);
    space.frames_mut().free_frame(pml4).unwrap();
    assert_eq!(handle.borrow().live(), 0);
    assert!(handle.borrow().invalid_frees.is_empty());
}

// ---------------------------------------------------------------------------
// Validation errors and canonical/physical boundaries
// ---------------------------------------------------------------------------

#[test]
fn map_validation_errors_are_side_effect_free() {
    let provider = TestProvider::new(32);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let data = alloc_raw(&mut space);
    let attempts_after_data = handle.borrow().alloc_attempts;

    for (virt, phys, expected) in [
        (1u64, data, PagingError::NotAligned),
        (PAGE - 1, data, PagingError::NotAligned),
        (PAGE, data + 1, PagingError::NotAligned),
        (PAGE, data | (1u64 << 52), PagingError::InvalidPhysAddr),
        (
            PAGE,
            (PHYS_ADDR_MASK + PAGE) & !(PAGE - 1),
            PagingError::InvalidPhysAddr,
        ),
        (
            0x0000_8000_0000_0000,
            data,
            PagingError::NonCanonical,
        ),
        (
            0xFFFF_7FFF_FFFF_F000,
            data,
            PagingError::NonCanonical,
        ),
    ] {
        assert_eq!(
            space.map_page(virt, phys, PageFlags::WRITABLE),
            Err(expected),
            "virt={virt:#x} phys={phys:#x}"
        );
    }
    assert_eq!(
        handle.borrow().alloc_attempts,
        attempts_after_data,
        "validation must happen before table allocations"
    );
    assert_eq!(handle.borrow().live(), 2, "PML4 + one data frame");
    assert_eq!(space.pml4_entry(0).unwrap().bits(), 0);

    // The validation probe frame was never mapped; return it before the valid
    // boundary-page section.
    space.frames_mut().free_frame(data).unwrap();

    // Valid boundary pages and physical addresses.
    let mut held = Vec::new();
    let cases: [(u64, PageFlags); 5] = [
        (0, PageFlags::WRITABLE),
        (0x0000_7FFF_FFFF_F000, PageFlags::WRITABLE | PageFlags::NO_EXECUTE),
        (0xFFFF_8000_0000_0000, PageFlags::USER | PageFlags::WRITABLE),
        (0xFFFF_FFFF_FFFF_F000, PageFlags::NO_EXECUTE),
        (0x0000_0080_0000_0000, PageFlags::USER | PageFlags::NO_EXECUTE),
    ];
    for (virt, flags) in cases {
        let phys = map_with_data(&mut space, &mut held, virt, flags);
        let translation = space.translate_full(virt).unwrap();
        assert_eq!(translation.phys, phys);
        assert_eq!(translation.flags, flags | PageFlags::PRESENT);
        assert_eq!(space.translate(virt + 0x321), Some(phys + 0x321));
    }
    // PHYS_ADDR_MASK itself is the highest legal 4 KiB-aligned physical base.
    let max_phys = PHYS_ADDR_MASK;
    let max_virt = 0x0000_0000_3000_0000u64;
    space
        .map_page(max_virt, max_phys, PageFlags::WRITABLE)
        .unwrap();
    assert_eq!(space.translate(max_virt), Some(max_phys));
    space.unmap_page(max_virt).unwrap();

    for (virt, _) in cases {
        unmap_and_free(&mut space, &mut held, virt);
    }
    assert!(held.is_empty());
    assert_eq!(table_frames(&handle, 0), 1, "all lower tables reclaimed");
    assert_clean_provider(&handle, "map validation boundary cleanup");
    free_pml4(&mut space, &handle);
}

// ---------------------------------------------------------------------------
// Duplicates, aliases, flags and parent USER promotion
// ---------------------------------------------------------------------------

#[test]
fn duplicate_map_aliases_flags_and_user_parent_promotion() {
    let provider = TestProvider::new(64);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let mut held = Vec::new();
    let supervisor_va = REGION_BASE;
    let supervisor_flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let supervisor_phys =
        map_with_data(&mut space, &mut held, supervisor_va, supervisor_flags);

    // Parent entries stay supervisor-only until a user leaf is added.
    let path = walk_path_table(&space, supervisor_va);
    assert_eq!(path.len(), 4);
    assert!(path.iter().all(|entry| entry.is_present()));
    assert!(path.iter().all(|entry| !entry.is_user()));
    assert_eq!(
        space.translate_full(supervisor_va).unwrap().flags,
        supervisor_flags | PageFlags::PRESENT
    );

    // Duplicate mapping is rejected without allocating/freeing frames or
    // changing the original PTE.
    let attempts = handle.borrow().alloc_attempts;
    assert_eq!(
        space.map_page(supervisor_va, supervisor_phys, PageFlags::USER | PageFlags::WRITABLE),
        Err(PagingError::AlreadyMapped)
    );
    assert_eq!(handle.borrow().alloc_attempts, attempts);
    assert_eq!(
        space.translate_full(supervisor_va).unwrap().flags,
        supervisor_flags | PageFlags::PRESENT
    );

    // A user sibling in the same PT promotes every shared parent, but must
    // not turn the pre-existing supervisor leaf into a user leaf.
    let user_va = REGION_BASE + PAGE;
    let user_flags = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let user_phys = map_with_data(&mut space, &mut held, user_va, user_flags);
    let path = walk_path_table(&space, user_va);
    assert_eq!(path.len(), 4);
    assert!(path.iter().all(|entry| entry.is_present()));
    assert!(path.iter().all(|entry| entry.is_user()));
    assert!(!space.translate_full(supervisor_va).unwrap().flags.contains(PageFlags::USER));
    assert_eq!(
        space.translate_full(user_va).unwrap().flags,
        user_flags | PageFlags::PRESENT
    );
    assert_eq!(space.translate(user_va), Some(user_phys));

    // Aliasing the same physical data frame at another VA is allowed; unmapping
    // one alias must leave the other intact and must not free the data frame.
    let alias_va = 0x0000_0000_0100_0000u64;
    let alias_flags = PageFlags::USER | PageFlags::NO_EXECUTE;
    space.map_page(alias_va, supervisor_phys, alias_flags).unwrap();
    assert_eq!(space.translate(alias_va), Some(supervisor_phys));
    assert_eq!(
        space.unmap_page(supervisor_va).unwrap(),
        supervisor_phys
    );
    assert_eq!(space.translate(supervisor_va), None);
    assert_eq!(space.translate(alias_va), Some(supervisor_phys));
    assert_eq!(space.unmap_page(alias_va).unwrap(), supervisor_phys);
    // Return the aliased frame once, after both aliases are gone.
    let index = held.iter().position(|f| *f == supervisor_phys).unwrap();
    held.swap_remove(index);
    space.frames_mut().free_frame(supervisor_phys).unwrap();
    assert_eq!(
        space.unmap_page(alias_va),
        Err(PagingError::NotMapped)
    );

    // Exact leaf flag round-trip for a variety of independent leaves.
    let flag_cases = [
        (PageFlags::NONE, 0x0000_0000_0040_0000u64),
        (PageFlags::NO_EXECUTE, 0x0000_0000_0040_1000),
        (PageFlags::USER | PageFlags::NO_EXECUTE, 0x0000_0000_0040_2000),
        (PageFlags::WRITABLE, 0x0000_0000_0040_3000),
        (PageFlags::USER | PageFlags::WRITABLE, 0x0000_0000_0040_4000),
        (
            PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
            0x0000_0000_0040_5000,
        ),
    ];
    for (flags, virt) in flag_cases {
        let phys = map_with_data(&mut space, &mut held, virt, flags);
        let translation = space.translate_full(virt).unwrap();
        assert_eq!(translation.flags, flags | PageFlags::PRESENT, "virt={virt:#x}");
        assert_eq!(translation.phys, phys);
    }

    unmap_and_free(&mut space, &mut held, user_va);
    for (_, virt) in flag_cases {
        unmap_and_free(&mut space, &mut held, virt);
    }
    assert!(held.is_empty());
    assert_eq!(table_frames(&handle, 0), 1);
    assert_clean_provider(&handle, "aliases and flags");
    free_pml4(&mut space, &handle);
}

// ---------------------------------------------------------------------------
// Allocation rollback in install_leaf at every missing-table count
// ---------------------------------------------------------------------------

fn rollback_case(existing_virt: u64, new_virt: u64, required_tables: usize) {
    let provider = TestProvider::new(64);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let mut held = Vec::new();
    let flags = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let existing_phys = map_with_data(&mut space, &mut held, existing_virt, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    let data = alloc_raw(&mut space);
    held.push(data);
    let baseline_tables = table_frames(&handle, held.len());
    let baseline_live = handle.borrow().live();

    // Mapping a sibling leaf in the same PT needs no table frames and must
    // succeed even with zero allocation budget.
    if new_virt / PAGE == existing_virt / PAGE {
        handle.borrow_mut().allow(0);
        space.map_page(new_virt, data, flags).unwrap();
        handle.borrow_mut().unlimited();
        let returned = space.unmap_page(new_virt).unwrap();
        assert_eq!(returned, data);
        assert_eq!(space.translate(existing_virt), Some(existing_phys));
        return_held_frame(&mut space, &mut held, data);
        unmap_and_free(&mut space, &mut held, existing_virt);
        assert_eq!(table_frames(&handle, 0), 1);
        assert_clean_provider(&handle, "zero-table sibling case");
        free_pml4(&mut space, &handle);
        return;
    }

    for allowed in 0..required_tables {
        let attempts_before = handle.borrow().alloc_attempts;
        let success_before = handle.borrow().alloc_success;
        let free_before = handle.borrow().free_success;
        handle.borrow_mut().allow(allowed);
        assert_eq!(
            space.map_page(new_virt, data, flags),
            Err(PagingError::OutOfFrames),
            "allowed={allowed} required={required_tables}"
        );
        handle.borrow_mut().unlimited();
        let state = handle.borrow();
        assert_eq!(
            state.alloc_attempts - attempts_before,
            allowed + 1,
            "one failed allocation after {allowed} successes"
        );
        assert_eq!(state.alloc_success - success_before, allowed);
        assert_eq!(
            state.free_success - free_before,
            allowed,
            "rollback frees all newly allocated tables"
        );
        drop(state);

        assert_eq!(handle.borrow().live(), baseline_live, "live after rollback");
        assert_eq!(table_frames(&handle, held.len()), baseline_tables);
        assert_eq!(space.translate(existing_virt), Some(existing_phys));
        assert_eq!(
            space.translate_full(existing_virt).unwrap().flags,
            flags | PageFlags::PRESENT
        );
        assert!(!space.is_mapped(new_virt), "failed path was published");
        assert_clean_provider(&handle, &format!("rollback allowed={allowed}"));
    }

    // With enough budget the exact same address maps cleanly using exactly
    // `required_tables` new table frames.
    let success_before = handle.borrow().alloc_success;
    handle.borrow_mut().allow(required_tables);
    space.map_page(new_virt, data, flags).unwrap();
    handle.borrow_mut().unlimited();
    assert_eq!(
        handle.borrow().alloc_success - success_before,
        required_tables,
        "successful map must allocate exactly the missing levels"
    );
    assert_eq!(space.translate(new_virt), Some(data));
    assert_eq!(
        table_frames(&handle, held.len()),
        baseline_tables + required_tables
    );

    unmap_and_free(&mut space, &mut held, new_virt);
    unmap_and_free(&mut space, &mut held, existing_virt);
    assert!(held.is_empty());
    assert_eq!(table_frames(&handle, 0), 1);
    assert_clean_provider(&handle, "rollback final cleanup");
    free_pml4(&mut space, &handle);
}

fn return_held_frame<F: FrameProvider>(
    space: &mut AddressSpace<F>,
    held: &mut Vec<u64>,
    phys: u64,
) {
    let position = held.iter().position(|frame| *frame == phys).unwrap();
    held.swap_remove(position);
    space.frames_mut().free_frame(phys).unwrap();
}

#[test]
fn allocation_rollback_preserves_existing_subtrees_and_exact_frames() {
    // Existing mapping lives at indices [0,0,1,0].
    // Same PT leaf: 0 table frames (tested by the early branch).
    rollback_case(REGION_BASE, REGION_BASE + PAGE, 0);
    // Next 2 MiB region in the same 1 GiB PDPT entry: one new PT.
    rollback_case(REGION_BASE, REGION_BASE + TWO_MIB, 1);
    // New 1 GiB PDPT entry under the existing PML4 entry: PD table + PT.
    rollback_case(REGION_BASE, 0x0000_0000_4000_0000, 2);
    // New 512 GiB PML4 entry: PDPT table + PD table + PT.
    rollback_case(REGION_BASE, 0x0000_0080_0000_0000, 3);
}

#[test]
fn invalid_frame_fault_during_table_allocation_is_rolled_back_and_unpublished() {
    let provider = TestProvider::new(16);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let mut held = Vec::new();
    let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let existing_va = REGION_BASE;
    let existing_phys = map_with_data(&mut space, &mut held, existing_va, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);

    // Need a new PT for a different 2 MiB region; inject a too-wide frame on
    // that allocation.
    let data = alloc_raw(&mut space);
    held.push(data);
    let live_before_map = handle.borrow().live();
    let new_va = REGION_BASE + TWO_MIB;
    let fault_frame = handle.borrow().frames[0] | (1u64 << 52);
    handle.borrow_mut().next_fault = Some(Fault::HighBits);
    assert_eq!(
        space.map_page(new_va, data, flags),
        Err(PagingError::InvalidPhysAddr)
    );
    assert_eq!(handle.borrow().free_log.last(), Some(&fault_frame));
    assert_eq!(
        handle.borrow().invalid_frees,
        vec![(fault_frame, PagingError::OutOfRange)],
        "exactly the one injected invalid frame is logged"
    );
    assert!(handle.borrow().double_frees.is_empty());
    // Consume the expected injected-fault record; any later invalid free is a
    // real regression caught by assert_clean_provider below.
    handle.borrow_mut().invalid_frees.clear();
    assert_eq!(
        handle.borrow().live(),
        live_before_map,
        "failed table allocation leaves no live change"
    );
    assert_eq!(space.translate(existing_va), Some(existing_phys));
    assert!(!space.is_mapped(new_va));
    assert_ne!(space.pml4_entry(0).unwrap().bits(), 0);

    // The path was not published: a normal retry succeeds without any leak.
    space.map_page(new_va, data, flags).unwrap();
    assert_eq!(space.translate(new_va), Some(data));
    assert_eq!(table_frames(&handle, held.len()), 5);
    unmap_and_free(&mut space, &mut held, new_va);
    unmap_and_free(&mut space, &mut held, existing_va);
    assert!(held.is_empty());
    assert_eq!(table_frames(&handle, 0), 1);
    assert_clean_provider(&handle, "fault retry cleanup");
    free_pml4(&mut space, &handle);
}

// ---------------------------------------------------------------------------
// Huge pages: translation, conflict errors, fallback
// ---------------------------------------------------------------------------

#[test]
fn huge_pages_translate_conflict_and_survive_retry() {
    let provider = TestProvider::new(16);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    space.identity_map_range(0, TWO_MIB, flags).unwrap();
    assert_eq!(table_frames(&handle, 0), 3, "PML4 + PDPT + PD, no PT");
    for offset in [0u64, 0x1234, 0x1F_FFFF] {
        let translation = space.translate_full(offset).unwrap();
        assert_eq!(translation.phys, offset);
        assert!(translation.flags.contains(PageFlags::PRESENT));
        assert!(translation.flags.contains(PageFlags::HUGE_PAGE));
        assert!(translation.flags.contains(PageFlags::WRITABLE));
        assert!(translation.flags.contains(PageFlags::NO_EXECUTE));
        assert!(!translation.flags.contains(PageFlags::USER));
    }
    assert_eq!(space.translate(TWO_MIB), None);

    // 4 KiB mapping and unmapping into a huge leaf must report conflict and
    // must not allocate or modify tables.
    let data = alloc_raw(&mut space);
    let attempts = handle.borrow().alloc_attempts;
    let live_before = handle.borrow().live();
    assert_eq!(
        space.map_page(0x1000, data, PageFlags::USER | PageFlags::WRITABLE),
        Err(PagingError::HugePageConflict)
    );
    assert_eq!(
        space.unmap_page(0x1000),
        Err(PagingError::HugePageConflict)
    );
    assert_eq!(
        space.unmap_page(TWO_MIB - PAGE),
        Err(PagingError::HugePageConflict)
    );
    assert_eq!(handle.borrow().alloc_attempts, attempts);
    assert_eq!(handle.borrow().live(), live_before);
    assert!(space.translate_full(0x1234).unwrap().flags.contains(PageFlags::HUGE_PAGE));

    // Repeating the identity map is idempotent and allocation-free.
    space.identity_map_range(0, TWO_MIB, flags).unwrap();
    assert_eq!(handle.borrow().alloc_attempts, attempts);
    assert_eq!(table_frames(&handle, 1), 3);
    assert_eq!(space.translate(0x1F_FFFF), Some(0x1F_FFFF));

    // The provider data frame used for the failed interior mapping is still
    // owned by the test; return it.
    space.frames_mut().free_frame(data).unwrap();
    assert_eq!(handle.borrow().live(), 3, "only huge-page tables remain");
    assert_clean_provider(&handle, "huge mapping");
}

#[test]
fn identity_map_falls_back_to_4k_only_in_conflicting_2m_region() {
    let provider = TestProvider::new(16);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let mut held = Vec::new();
    let existing_va = TWO_MIB; // PD index 1
    let existing_flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let existing_phys = map_with_data(&mut space, &mut held, existing_va, existing_flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    let attempts = handle.borrow().alloc_attempts;

    let identity_flags = PageFlags::WRITABLE;
    space
        .identity_map_range(0, 2 * TWO_MIB, identity_flags)
        .unwrap();
    assert_eq!(
        handle.borrow().alloc_attempts,
        attempts,
        "huge PD entry reuses existing PD/PT tables; fallback reuses PT"
    );
    assert_eq!(table_frames(&handle, held.len()), 4);

    // First 2 MiB: huge identity mapping.
    let low = space.translate_full(0).unwrap();
    assert_eq!(low.phys, 0);
    assert!(low.flags.contains(PageFlags::HUGE_PAGE));
    assert_eq!(space.translate(0x1F_FFFF), Some(0x1F_FFFF));
    // Existing 4 KiB mapping in the second 2 MiB keeps its phys and flags.
    let existing = space.translate_full(existing_va).unwrap();
    assert_eq!(existing.phys, existing_phys);
    assert_eq!(existing.flags, existing_flags | PageFlags::PRESENT);
    // The rest of the second 2 MiB is mapped 4 KiB identity with new flags.
    for offset in [0x1000u64, 0x1234, 0x1F_FFFF] {
        let virt = TWO_MIB + offset;
        let translation = space.translate_full(virt).unwrap();
        assert_eq!(translation.phys, virt, "virt={virt:#x}");
        assert_eq!(translation.flags, identity_flags | PageFlags::PRESENT);
        assert!(!translation.flags.contains(PageFlags::HUGE_PAGE));
    }

    // Remove all 4 KiB leaves in the second 2 MiB. The PT becomes empty but
    // the PD table stays because its huge entry for the first 2 MiB remains.
    let original = space.unmap_page(existing_va).unwrap();
    assert_eq!(original, existing_phys);
    return_held_frame(&mut space, &mut held, existing_phys);
    for page in 1..512u64 {
        let virt = TWO_MIB + page * PAGE;
        assert_eq!(space.unmap_page(virt).unwrap(), virt);
    }
    assert_eq!(table_frames(&handle, 0), 3, "PML4 + PDPT + PD remain");
    assert!(space.translate_full(0).unwrap().flags.contains(PageFlags::HUGE_PAGE));
    assert_clean_provider(&handle, "huge fallback");
}

// ---------------------------------------------------------------------------
// Table reclamation by hierarchy level, with siblings preserved
// ---------------------------------------------------------------------------

#[test]
fn unmap_reclaims_exactly_empty_tables_and_preserves_all_siblings() {
    let provider = TestProvider::new(64);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let mut held = Vec::new();
    let flags = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;

    // Same PT: two leaves keep the PT alive; removing both cascades to PML4.
    let a1 = REGION_BASE;
    let a2 = REGION_BASE + PAGE;
    let a3 = REGION_BASE + 2 * PAGE;
    let p1 = map_with_data(&mut space, &mut held, a1, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    let p2 = map_with_data(&mut space, &mut held, a2, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    let p3 = map_with_data(&mut space, &mut held, a3, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    assert_eq!(unmap_and_free(&mut space, &mut held, a1), p1);
    assert_eq!(table_frames(&handle, held.len()), 4, "PT retained by a2/a3");
    assert_eq!(space.translate(a2), Some(p2));
    assert_eq!(space.translate(a3), Some(p3));
    assert_eq!(unmap_and_free(&mut space, &mut held, a2), p2);
    assert_eq!(table_frames(&handle, held.len()), 4, "PT retained by a3");
    assert_eq!(unmap_and_free(&mut space, &mut held, a3), p3);
    assert_eq!(table_frames(&handle, 0), 1, "PT+PD+PDPT reclaimed");

    // Different 2 MiB regions in the same 1 GiB PDPT share the PD table.
    let b1 = REGION_BASE + TWO_MIB;
    let b2 = REGION_BASE + TWO_MIB + PAGE;
    let b3 = REGION_BASE + 2 * TWO_MIB;
    let pb1 = map_with_data(&mut space, &mut held, b1, flags);
    let pb2 = map_with_data(&mut space, &mut held, b2, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    let pb3 = map_with_data(&mut space, &mut held, b3, flags);
    assert_eq!(table_frames(&handle, held.len()), 5, "second PT, shared PD");
    assert_eq!(unmap_and_free(&mut space, &mut held, b1), pb1);
    assert_eq!(unmap_and_free(&mut space, &mut held, b2), pb2);
    assert_eq!(
        table_frames(&handle, held.len()),
        4,
        "first PT gone; second PT and PD/PDPT remain"
    );
    assert_eq!(space.translate(b3), Some(pb3));
    assert_eq!(unmap_and_free(&mut space, &mut held, b3), pb3);
    assert_eq!(table_frames(&handle, 0), 1);

    // Different 1 GiB PDPT entries share the PDPT table.
    let c1 = 0x0000_0000_4000_0000u64; // PDPT index 1
    let c2 = 0x0000_0000_8000_0000u64; // PDPT index 2
    let pc1 = map_with_data(&mut space, &mut held, c1, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    let pc2 = map_with_data(&mut space, &mut held, c2, flags);
    assert_eq!(table_frames(&handle, held.len()), 6, "new PD table + PT");
    assert_eq!(unmap_and_free(&mut space, &mut held, c1), pc1);
    assert_eq!(
        table_frames(&handle, held.len()),
        4,
        "PD table1 freed; PDPT kept for c2"
    );
    assert_eq!(space.translate(c2), Some(pc2));
    assert_eq!(unmap_and_free(&mut space, &mut held, c2), pc2);
    assert_eq!(table_frames(&handle, 0), 1);

    // Different 512 GiB PML4 entries have independent PDPT/PD/PT trees.
    let d1 = 0x0000_0080_0000_0000u64; // PML4 index 1
    let d2 = 0x0000_0100_0000_0000u64; // PML4 index 2
    let pd1 = map_with_data(&mut space, &mut held, d1, flags);
    assert_eq!(table_frames(&handle, held.len()), 4);
    let pd2 = map_with_data(&mut space, &mut held, d2, flags);
    assert_eq!(table_frames(&handle, held.len()), 7, "second complete tree");
    assert_eq!(unmap_and_free(&mut space, &mut held, d1), pd1);
    assert_eq!(
        table_frames(&handle, held.len()),
        4,
        "first PML4 subtree freed; second intact"
    );
    assert_eq!(space.translate(d2), Some(pd2));
    assert_eq!(unmap_and_free(&mut space, &mut held, d2), pd2);
    assert_eq!(table_frames(&handle, 0), 1);
    assert!(held.is_empty());
    for index in [0usize, 1, 2] {
        assert!(!space.pml4_entry(index).unwrap().is_present());
    }
    assert_eq!(
        space.unmap_page(REGION_BASE),
        Err(PagingError::NotMapped)
    );
    assert_eq!(
        space.map_page(1, p1, flags),
        Err(PagingError::NotAligned)
    );
    assert_clean_provider(&handle, "hierarchy reclamation");
    free_pml4(&mut space, &handle);
}

// ---------------------------------------------------------------------------
// Full 512-entry PT cycles and large deterministic random map/unmap stress
// ---------------------------------------------------------------------------

#[test]
fn full_512_leaf_pt_cycles_reclaim_all_frames() {
    let provider = TestProvider::new(600);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let base = 0x0000_0000_0040_0000u64; // one 2 MiB region, PT index 0..511
    let cycles = 5usize;

    for cycle in 0..cycles {
        let mut held = Vec::with_capacity(512);
        let mut mapped_phys = vec![0u64; 512];
        for page in 0..512u64 {
            let virt = base + page * PAGE;
            let flags = match (page as usize + cycle) % 3 {
                0 => PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
                1 => PageFlags::USER | PageFlags::NO_EXECUTE,
                _ => PageFlags::WRITABLE,
            };
            let phys = map_with_data(&mut space, &mut held, virt, flags);
            mapped_phys[page as usize] = phys;
            assert_eq!(
                space.translate_full(virt).unwrap(),
                Translation {
                    phys,
                    flags: flags | PageFlags::PRESENT
                },
                "cycle {cycle} page {page}"
            );
        }
        assert_eq!(
            table_frames(&handle, 512),
            4,
            "cycle {cycle}: one PT + PD + PDPT + PML4"
        );
        // Deterministic shuffled unmap across all 512 leaves.
        for step in 0..512u64 {
            let page = (step * 37) % 512;
            let virt = base + page * PAGE;
            let expected_phys = mapped_phys[page as usize];
            assert_eq!(space.translate(virt), Some(expected_phys));
            assert_eq!(unmap_and_free(&mut space, &mut held, virt), expected_phys);
            assert!(!space.is_mapped(virt));
        }
        assert!(held.is_empty());
        assert_eq!(table_frames(&handle, 0), 1, "cycle {cycle}: tables reclaimed");
        assert_clean_provider(&handle, &format!("full PT cycle {cycle}"));
    }

    let total_alloc = 1 + cycles * (512 + 3);
    assert_eq!(handle.borrow().alloc_success, total_alloc);
    assert_eq!(handle.borrow().free_success, total_alloc - 1);
    free_pml4(&mut space, &handle);
    assert_eq!(handle.borrow().free_success, total_alloc);
}

#[test]
fn deterministic_random_map_unmap_stress_matches_model() {
    let provider = TestProvider::new(1024);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let mut held: Vec<u64> = Vec::new();
    let mut model: HashMap<u64, (u64, PageFlags)> = HashMap::new();

    // Candidate set spanning all four table levels plus the last low pages.
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for i in 0..64u64 {
        let virt = REGION_BASE + i * PAGE;
        if seen.insert(virt) {
            candidates.push(virt);
        }
    }
    for i in 0..32u64 {
        let virt = REGION_BASE + i * TWO_MIB;
        if seen.insert(virt) {
            candidates.push(virt);
        }
    }
    for i in 0..16u64 {
        let virt = REGION_BASE + i * ONE_GIB;
        if seen.insert(virt) {
            candidates.push(virt);
        }
    }
    for i in 0..8u64 {
        let virt = REGION_BASE + i * (1u64 << 39);
        if seen.insert(virt) {
            candidates.push(virt);
        }
    }
    for i in 0..16u64 {
        let virt = 0x0000_7FFF_FFFF_F000u64 - i * PAGE;
        if seen.insert(virt) {
            candidates.push(virt);
        }
    }
    assert!(candidates.len() > 100);

    let flag_options = [
        PageFlags::NONE,
        PageFlags::NO_EXECUTE,
        PageFlags::WRITABLE,
        PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
        PageFlags::USER | PageFlags::NO_EXECUTE,
        PageFlags::USER | PageFlags::WRITABLE,
        PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
    ];
    let mut rng = 0x1234_5678_9ABC_DEF1u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    for step in 0..5000usize {
        let candidate = candidates[(next() as usize) % candidates.len()];
        if let Some((expected_phys, expected_flags)) = model.remove(&candidate) {
            let returned = space
                .unmap_page(candidate)
                .unwrap_or_else(|err| panic!("step {step}: unmap {candidate:#x}: {err}"));
            assert_eq!(returned, expected_phys, "step {step}: unmap phys");
            return_held_frame(&mut space, &mut held, returned);
            assert!(!space.is_mapped(candidate));
            // A second unmap must be a side-effect-free NotMapped.
            let live = handle.borrow().live();
            assert_eq!(
                space.unmap_page(candidate),
                Err(PagingError::NotMapped),
                "step {step}: double unmap"
            );
            assert_eq!(handle.borrow().live(), live);
            let _ = expected_flags;
        } else {
            let flags = flag_options[(next() as usize) % flag_options.len()];
            let phys = alloc_raw(&mut space);
            held.push(phys);
            space
                .map_page(candidate, phys, flags)
                .unwrap_or_else(|err| panic!("step {step}: map {candidate:#x}: {err}"));
            model.insert(candidate, (phys, flags));
            let translation = space.translate_full(candidate).unwrap();
            assert_eq!(translation.phys, phys, "step {step}");
            assert_eq!(
                translation.flags,
                flags | PageFlags::PRESENT,
                "step {step}"
            );
        }

        if step % 97 == 0 {
            for (virt, (phys, flags)) in &model {
                let translation = space.translate_full(*virt).unwrap();
                assert_eq!(translation.phys, *phys);
                assert_eq!(translation.flags, *flags | PageFlags::PRESENT);
                assert_eq!(space.translate(*virt + 0x77), Some(*phys + 0x77));
            }
            let state = handle.borrow();
            assert!(state.invalid_frees.is_empty(), "step {step}: {:?}", state.invalid_frees);
            assert!(state.double_frees.is_empty(), "step {step}: {:?}", state.double_frees);
        }
    }

    // Unmap everything left and verify every table frame is reclaimed.
    let remaining: Vec<(u64, (u64, PageFlags))> = model.drain().collect();
    for (virt, (phys, _flags)) in remaining {
        assert_eq!(space.unmap_page(virt).unwrap(), phys);
        return_held_frame(&mut space, &mut held, phys);
    }
    assert!(held.is_empty());
    assert!(model.is_empty());
    assert_eq!(table_frames(&handle, 0), 1, "only PML4 remains");
    for index in 0..ENTRIES_PER_TABLE {
        assert!(
            !space.pml4_entry(index).unwrap().is_present(),
            "leftover PML4 entry {index}"
        );
    }
    assert_clean_provider(&handle, "random stress");
    free_pml4(&mut space, &handle);
    assert_eq!(handle.borrow().alloc_success, handle.borrow().free_success);
}

// ---------------------------------------------------------------------------
// Integration with FrameAllocator
// ---------------------------------------------------------------------------

#[test]
fn frame_allocator_and_paging_integration_balances_real_bitmap() {
    let total = 128usize;
    // Back the allocator's physical offsets with one contiguous, page-aligned
    // host buffer, then use new_with_phys_offset(offset = base_va).
    let mut backing: Vec<AlignedPage> = Vec::with_capacity(total);
    for _ in 0..total {
        backing.push(AlignedPage([0xA5; PAGE_BYTES]));
    }
    let base_va = backing.as_ptr() as u64;
    assert_eq!(base_va % PAGE, 0);
    let bitmap = vec![0u8; FrameAllocator::bitmap_bytes(total)].into_boxed_slice();
    let bitmap: &'static mut [u8] = Box::leak(bitmap);
    let mut allocator = FrameAllocator::new(bitmap, total);
    // Frame 0 is reserved (as the low 1 MiB is in the kernel): the identity
    // AddressSpace cannot dereference physical address 0 on the host.
    allocator.mark_free(PAGE, (total as u64 - 1) * PAGE);
    assert_eq!(allocator.stats().free_frames, total - 1);

    // SAFETY: every frame returned by `allocator` is an aligned offset below
    // `total * PAGE`, writable for the test lifetime at `base_va + phys`.
    let mut space =
        unsafe { AddressSpace::new_with_phys_offset(&mut allocator, base_va) }.unwrap();
    let pml4 = space.pml4_phys();
    assert_zero_frame(base_va + pml4, "real FrameAllocator PML4");
    assert_eq!(space.frames().stats().free_frames, total - 2);
    assert_eq!(space.frames().stats().allocated_frames, 2);

    let mut held = Vec::new();
    let flags = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let mut virt_pages = Vec::new();
    for region in 0..4u64 {
        for offset in 0..2u64 {
            let virt = 0x0000_0000_1000_0000u64 + region * TWO_MIB + offset * PAGE;
            let phys = space
                .frames_mut()
                .alloc_frame()
                .expect("allocator frame for data");
            held.push(phys);
            space.map_page(virt, phys, flags).unwrap();
            virt_pages.push((virt, phys));
        }
    }
    // PML4 + PDPT + PD + 4 PTs + 8 data frames = 15 allocated frames.
    assert_eq!(space.frames().stats().free_frames, total - 16);
    assert_eq!(space.frames().stats().allocated_frames, 16);

    for &(virt, phys) in &virt_pages {
        assert_eq!(space.translate(virt), Some(phys));
    }
    for &(virt, phys) in &virt_pages {
        assert_eq!(space.unmap_page(virt).unwrap(), phys);
        return_held_frame(&mut space, &mut held, phys);
    }
    assert!(held.is_empty());
    assert_eq!(
        space.frames().stats().allocated_frames,
        2,
        "reserved frame 0 plus PML4 remain in real bitmap allocator"
    );
    assert_eq!(space.frames().stats().free_frames, total - 2);

    // Manual PML4 reclaim (AddressSpace currently has no Drop). This proves
    // the allocator's owned bitmap accepts the PML4 free and restores balance.
    space.frames_mut().free_frame(pml4).unwrap();
    assert_eq!(space.frames().stats().allocated_frames, 1);
    assert_eq!(space.frames().stats().free_frames, total - 1);
    drop(space);
    assert_eq!(allocator.stats().allocated_frames, 1);
    assert_eq!(allocator.stats().free_frames, total - 1);
    assert_eq!(
        allocator.stats().alloc_calls,
        allocator.stats().free_calls,
        "real FrameAllocator alloc/free call counts balance"
    );
}

// ---------------------------------------------------------------------------
// Known defect regression: unaligned identity_map_range base
// ---------------------------------------------------------------------------

#[test]
fn identity_map_range_rejects_unaligned_base_with_existing_mapping() {
    let provider = TestProvider::new(16);
    let handle = provider.handle();
    let mut space = AddressSpace::new(provider).unwrap();
    let data = alloc_raw(&mut space);
    let existing_va = 0x1000u64;
    // Make sure the existing mapping is deliberately not identity (data is a
    // host pointer, not 0x1000) and at the page containing the unaligned base.
    assert_ne!(data, existing_va);
    space
        .map_page(existing_va, data, PageFlags::WRITABLE)
        .unwrap();

    // Without an existing mapping, an unaligned base fails with NotAligned.
    assert_eq!(
        space.identity_map_range(0x3001, PAGE, PageFlags::WRITABLE),
        Err(PagingError::NotAligned)
    );

    // With an existing mapping at 0x1000, the current implementation silently
    // skips pos=0x1001, advances to 0x2001, exits, and returns Ok even though
    // the byte at 0x2000 (inside the requested range) was never mapped.
    let result = space.identity_map_range(0x1001, PAGE, PageFlags::WRITABLE);
    assert_eq!(
        result,
        Err(PagingError::NotAligned),
        "unaligned base must be rejected consistently and must not return Ok"
    );
    assert!(
        !space.is_mapped(0x2000),
        "rejected unaligned identity_map_range must not install any mapping"
    );
    assert_clean_provider(&handle, "unaligned identity map");
}
