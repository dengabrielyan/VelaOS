//! Host tests for `rustos-process-vm` against real `rustos-kernel-v3` page
//! tables and a 4 KiB-aligned frame provider with a fixed, reusable pool.
//!
//! The provider deliberately poisons every frame with `0xA5` before handing
//! it out, so a missing table zero or data zero is immediately visible.

use std::cell::RefCell;
use std::rc::Rc;

use rustos_memory_core::paging::{
    FrameProvider, PageFlags, PagingError, Translation, PAGE_SIZE,
};

use rustos_process_vm::{
    NoTlbFlush, ProcessVm, Prot, TlbFlush, USER_SPACE_LIMIT, VmConfig, VmError, VmKind, VmRange,
    VmState, VmaInfo,
};

const PAGE: usize = 4096;
const POISON: u8 = 0xA5;

#[repr(align(4096))]
struct AlignedPage([u8; PAGE]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Alloc(u64),
    Free(u64),
    FlushPage(u64),
    FlushAll,
}

#[derive(Default)]
struct PoolState {
    frames: Vec<u64>,
    allocated: Vec<bool>,
    alloc_calls: usize,
    free_calls: usize,
    events: Vec<Event>,
}

impl PoolState {
    fn live(&self) -> usize {
        self.allocated.iter().filter(|value| **value).count()
    }

    fn index_of(&self, frame: u64) -> Option<usize> {
        self.frames.iter().position(|candidate| *candidate == frame)
    }

    fn is_allocated(&self, frame: u64) -> bool {
        self.index_of(frame)
            .map(|index| self.allocated[index])
            .unwrap_or(false)
    }

    fn event_positions(&self, event: Event) -> Vec<usize> {
        self.events
            .iter()
            .enumerate()
            .filter_map(|(index, candidate)| (*candidate == event).then_some(index))
            .collect()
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
            let page = Box::new(AlignedPage([0; PAGE]));
            frames.push(page.0.as_ptr() as u64);
            pages.push(page);
        }
        let state = PoolState {
            allocated: vec![false; capacity],
            frames,
            ..PoolState::default()
        };
        Self {
            pages,
            state: Rc::new(RefCell::new(state)),
        }
    }

    fn handle(&self) -> Rc<RefCell<PoolState>> {
        self.state.clone()
    }
}

impl FrameProvider for TestProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let (index, frame) = {
            let mut state = self.state.borrow_mut();
            let index = state.allocated.iter().position(|allocated| !*allocated)?;
            state.allocated[index] = true;
            state.alloc_calls += 1;
            let frame = state.frames[index];
            state.events.push(Event::Alloc(frame));
            (index, frame)
        };
        // Dirty recycled frame: every consumer must zero what it needs.
        self.pages[index].0.fill(POISON);
        Some(frame)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let mut state = self.state.borrow_mut();
        let Some(index) = state.index_of(frame) else {
            return Err(PagingError::OutOfRange);
        };
        if !state.allocated[index] {
            return Err(PagingError::DoubleFree);
        }
        state.allocated[index] = false;
        state.free_calls += 1;
        state.events.push(Event::Free(frame));
        Ok(())
    }
}

struct SharedTlb {
    state: Rc<RefCell<PoolState>>,
}

impl TlbFlush for SharedTlb {
    fn flush_page(&mut self, virt: u64) {
        self.state.borrow_mut().events.push(Event::FlushPage(virt));
    }

    fn flush_all(&mut self) {
        self.state.borrow_mut().events.push(Event::FlushAll);
    }
}

type TestVm<const N: usize = 32> = ProcessVm<TestProvider, N>;

fn new_vm(capacity: usize) -> (TestVm, Rc<RefCell<PoolState>>) {
    let provider = TestProvider::new(capacity);
    let state = provider.handle();
    let vm = ProcessVm::new(provider).expect("create address space");
    (vm, state)
}

fn new_vm_with_config(
    capacity: usize,
    config: VmConfig,
) -> (TestVm, Rc<RefCell<PoolState>>) {
    let provider = TestProvider::new(capacity);
    let state = provider.handle();
    let vm = ProcessVm::with_config(provider, config).expect("create address space");
    (vm, state)
}

fn clear_events(state: &Rc<RefCell<PoolState>>) {
    state.borrow_mut().events.clear();
}

fn events(state: &Rc<RefCell<PoolState>>) -> Vec<Event> {
    state.borrow().events.clone()
}

fn frame_bytes(phys: u64) -> &'static [u8] {
    // SAFETY: `phys` is a live frame address owned by the test provider for
    // the duration of the test; the host identity-maps it.
    unsafe { core::slice::from_raw_parts(phys as usize as *const u8, PAGE) }
}

fn write_frame_bytes(phys: u64, bytes: &[u8]) {
    assert!(bytes.len() <= PAGE);
    // SAFETY: the frame is owned by the test VM/provider and writable.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), phys as usize as *mut u8, bytes.len());
    }
}

fn assert_frame_zero(phys: u64) {
    let bytes = frame_bytes(phys);
    if let Some((offset, value)) = bytes.iter().enumerate().find(|(_, byte)| **byte != 0) {
        panic!("frame {phys:#x} not zero at offset {offset:#x}: {value:#x}");
    }
}

fn assert_frame_eq(phys: u64, expected: u8) {
    assert!(
        frame_bytes(phys).iter().all(|byte| *byte == expected),
        "frame {phys:#x} is not filled with {expected:#x}"
    );
}

fn page_addr(base: u64, page: u64) -> u64 {
    base + page * PAGE_SIZE
}

fn assert_user_flags(translation: &Translation, prot: Prot) {
    assert!(translation.flags.contains(PageFlags::PRESENT));
    assert!(translation.flags.contains(PageFlags::USER));
    assert_eq!(
        translation.flags.contains(PageFlags::WRITABLE),
        prot.is_writable(),
        "WRITABLE mismatch for {prot:?}"
    );
    assert_eq!(
        translation.flags.contains(PageFlags::NO_EXECUTE),
        !prot.is_executable(),
        "NO_EXECUTE mismatch for {prot:?}"
    );
    // W^X: no leaf may ever be both writable and executable.
    assert!(
        !(translation.flags.contains(PageFlags::WRITABLE)
            && !translation.flags.contains(PageFlags::NO_EXECUTE)),
        "W^X violated by leaf flags {:?}",
        translation.flags
    );
}

// ---------------------------------------------------------------------------
// Configuration and lifecycle
// ---------------------------------------------------------------------------

#[test]
fn config_validation_and_initial_state() {
    assert_eq!(VmConfig::DEFAULT.validate(), Ok(()));
    assert_eq!(VmConfig::new(0, USER_SPACE_LIMIT).validate(), Ok(()));
    assert_eq!(
        VmConfig::new(USER_SPACE_LIMIT - PAGE_SIZE, USER_SPACE_LIMIT).validate(),
        Ok(())
    );

    for (start, end) in [
        (0x1001, 0x2000),
        (0x1000, 0x2001),
        (0x2000, 0x2000),
        (0x3000, 0x2000),
        (0, 0),
        (0x1000, USER_SPACE_LIMIT + PAGE_SIZE),
        (0xFFFF_8000_0000_0000, 0xFFFF_8000_0000_2000),
    ] {
        assert_eq!(
            VmConfig::new(start, end).validate(),
            Err(VmError::InvalidArena),
            "config {start:#x}..{end:#x}"
        );
    }

    // Invalid config is rejected before AddressSpace::new allocates a PML4.
    let provider = TestProvider::new(4);
    let state = provider.handle();
    let rejected =
        ProcessVm::<TestProvider, 8>::with_config(provider, VmConfig::new(1, 0x2000));
    assert!(matches!(rejected, Err(VmError::InvalidArena)));
    assert_eq!(state.borrow().alloc_calls, 0);

    // Zero frames: AddressSpace::new fails cleanly.
    let provider = TestProvider::new(0);
    let state = provider.handle();
    assert!(matches!(
        ProcessVm::<TestProvider, 8>::new(provider),
        Err(VmError::OutOfFrames)
    ));
    assert_eq!(state.borrow().live(), 0);

    let (vm, state) = new_vm(8);
    assert_eq!(vm.config(), VmConfig::DEFAULT);
    assert_eq!(vm.vma_count(), 0);
    assert!(vm.vmas().is_empty());
    assert!(vm.vma(0).is_none());
    assert!(vm.find_vma(0x1000).is_none());
    assert_eq!(vm.pml4_phys(), state.borrow().frames[0]);
    assert_eq!(vm.pml4_phys() % PAGE_SIZE, 0);
    assert_eq!(state.borrow().live(), 1);
    assert!(state.borrow().is_allocated(vm.pml4_phys()));
    assert!(vm.address_space().pml4_entry(0).unwrap().bits() == 0);
    assert!(!vm.is_mapped(0x1000));
    assert_eq!(vm.translate(0x1000), None);
    assert_eq!(vm.translate_full(0x1000), None);

    let pml4 = vm.pml4_phys();
    vm.destroy(&mut NoTlbFlush).unwrap();
    {
        let state = state.borrow();
        assert_eq!(state.live(), 0);
        assert_eq!(state.alloc_calls, 1);
        assert_eq!(state.free_calls, 1);
        assert!(!state.is_allocated(pml4));
    }
}

#[test]
fn drop_without_destroy_cleans_every_frame_best_effort() {
    let (mut vm, state) = new_vm(16);
    let range = vm
        .reserve(0x20_0000, 3 * PAGE_SIZE, VmKind::Image)
        .unwrap();
    vm.commit(range.start, range.len, Prot::READ_WRITE, &mut NoTlbFlush)
        .unwrap();
    let stack = vm.reserve_stack(0, 2).unwrap();
    vm.commit_stack(&stack, &mut NoTlbFlush).unwrap();
    assert!(state.borrow().live() > 1);

    drop(vm);
    let state = state.borrow();
    assert_eq!(state.live(), 0);
    assert_eq!(state.alloc_calls, state.free_calls);
    assert!(state.allocated.iter().all(|allocated| !*allocated));
}

#[test]
fn destroy_reclaims_tables_in_multiple_pml4_slots() {
    let (mut vm, state) = new_vm(32);
    let mut tlb = NoTlbFlush;
    let low_slot = 0x0000_0080_0000_0000; // PML4 index 1 (512 GiB)
    let high_slot = USER_SPACE_LIMIT - PAGE_SIZE; // PML4 index 255 (last low page)
    vm.reserve(low_slot, PAGE_SIZE, VmKind::Private).unwrap();
    vm.reserve(high_slot, PAGE_SIZE, VmKind::Image).unwrap();
    vm.commit(low_slot, PAGE_SIZE, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    vm.commit(high_slot, PAGE_SIZE, Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    assert_user_flags(&vm.translate_full(low_slot).unwrap(), Prot::READ_WRITE);
    assert_user_flags(&vm.translate_full(high_slot).unwrap(), Prot::READ_EXECUTE);
    // PML4 + 2 data + 2 * (PDPT + PD + PT).
    assert_eq!(state.borrow().live(), 1 + 2 + 6);
    let pml4 = vm.pml4_phys();
    vm.destroy(&mut tlb).unwrap();
    let state = state.borrow();
    assert_eq!(state.live(), 0);
    assert_eq!(state.alloc_calls, state.free_calls);
    assert!(!state.is_allocated(pml4));
}

// ---------------------------------------------------------------------------
// Range validation, intersection and placement
// ---------------------------------------------------------------------------

#[test]
fn reserve_validates_ranges_alignment_canonical_and_overflow() {
    let (mut vm, state) = new_vm(16);

    // Invalid lengths.
    for len in [0, 1, PAGE_SIZE - 1, PAGE_SIZE + 1, 3 * PAGE_SIZE - 8] {
        let expected = if len == 0 {
            VmError::InvalidLength
        } else {
            VmError::NotPageAligned
        };
        assert_eq!(
            vm.reserve(0, len, VmKind::Private),
            Err(expected),
            "auto len {len}"
        );
        assert_eq!(
            vm.reserve(0x10000, len, VmKind::Private),
            Err(expected),
            "explicit len {len}"
        );
    }

    // Unaligned addresses.
    for addr in [1, 0xFFF, 0x1001, 0x20_0001] {
        assert_eq!(
            vm.reserve(addr, PAGE_SIZE, VmKind::Private),
            Err(VmError::NotPageAligned),
            "addr {addr:#x}"
        );
    }

    // Overflow wins before canonicality/arena checks.
    assert_eq!(
        vm.reserve(0xFFFF_FFFF_FFFF_F000, 2 * PAGE_SIZE, VmKind::Private),
        Err(VmError::AddressOverflow)
    );
    assert_eq!(
        vm.reserve(u64::MAX - PAGE_SIZE + 1, 2 * PAGE_SIZE, VmKind::Private),
        Err(VmError::AddressOverflow)
    );

    // Non-canonical starts and a range whose last byte crosses the canonical
    // hole are rejected even when the arithmetic fits.
    assert_eq!(
        vm.reserve(USER_SPACE_LIMIT, PAGE_SIZE, VmKind::Private),
        Err(VmError::NonCanonical)
    );
    assert_eq!(
        vm.reserve(0xFFFF_7FFF_FFFF_F000, PAGE_SIZE, VmKind::Private),
        Err(VmError::NonCanonical)
    );
    assert_eq!(
        vm.reserve(
            USER_SPACE_LIMIT - PAGE_SIZE,
            2 * PAGE_SIZE,
            VmKind::Private
        ),
        Err(VmError::NonCanonical)
    );

    // Canonical kernel-half and below-arena addresses are outside the arena.
    assert_eq!(
        vm.reserve(0xFFFF_8000_0000_0000, PAGE_SIZE, VmKind::Private),
        Err(VmError::OutsideArena)
    );
    assert_eq!(
        vm.reserve(0x1000, PAGE_SIZE, VmKind::Private),
        Err(VmError::OutsideArena)
    );

    // The last canonical low page is inside the default arena and can be
    // reserved (end is the exclusive USER_SPACE_LIMIT bound).
    let top = vm
        .reserve(USER_SPACE_LIMIT - PAGE_SIZE, PAGE_SIZE, VmKind::Image)
        .unwrap();
    assert_eq!(top.start, 0x0000_7FFF_FFFF_F000);
    assert_eq!(top.end(), USER_SPACE_LIMIT);
    assert_eq!(vm.vma_count(), 1);
    assert_eq!(state.borrow().live(), 1, "reserve allocates no frames");

    // Zero length is rejected by commit/decommit/release too.
    let mut tlb = NoTlbFlush;
    assert_eq!(
        vm.commit(top.start, 0, Prot::READ, &mut tlb),
        Err(VmError::InvalidLength)
    );
    assert_eq!(vm.decommit(top.start, 0, &mut tlb), Err(VmError::InvalidLength));
    assert_eq!(vm.release(top.start, 0), Err(VmError::InvalidLength));
}

#[test]
fn reserve_overlap_adjacency_first_fit_and_coalescing() {
    // Four-page arena makes automatic placement deterministic.
    let config = VmConfig::new(0x10000, 0x14000);
    let (mut vm, state) = new_vm_with_config(8, config);

    let first = vm.reserve(0, PAGE_SIZE, VmKind::Private).unwrap();
    assert_eq!(first, VmRange { start: 0x10000, len: PAGE_SIZE });
    let second = vm.reserve(0, PAGE_SIZE, VmKind::Private).unwrap();
    assert_eq!(second, VmRange { start: 0x11000, len: PAGE_SIZE });
    // Adjacent same-kind reservations coalesce into one VMA.
    assert_eq!(vm.vma_count(), 1);
    assert_eq!(vm.vma(0).unwrap().len, 2 * PAGE_SIZE);

    // Different kind prevents coalescing; sorted order is preserved.
    let third = vm.reserve(0x12000, PAGE_SIZE, VmKind::Image).unwrap();
    assert_eq!(third.start, 0x12000);
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(vm.vma(0).unwrap().start, 0x10000);
    assert_eq!(vm.vma(1).unwrap().kind, VmKind::Image);
    // An explicit overlapping range of the same kind is still rejected.
    assert_eq!(
        vm.reserve(0x10000, PAGE_SIZE, VmKind::Private),
        Err(VmError::Overlap)
    );
    assert_eq!(
        vm.reserve(0x12000, PAGE_SIZE, VmKind::Image),
        Err(VmError::Overlap)
    );
    // Touching from both sides is allowed (the fourth page is free).
    let fourth = vm.reserve(0x13000, PAGE_SIZE, VmKind::Stack).unwrap();
    assert_eq!(fourth.start, 0x13000);
    assert_eq!(vm.vma_count(), 3);
    // Intersecting ranges that start before/after an existing VMA.
    assert_eq!(
        vm.reserve(0x10000 - PAGE_SIZE, 2 * PAGE_SIZE, VmKind::Private),
        Err(VmError::OutsideArena)
    );
    // Arena is now full: automatic placement fails, explicit fails.
    assert_eq!(
        vm.reserve(0, PAGE_SIZE, VmKind::Private),
        Err(VmError::ArenaExhausted)
    );
    assert_eq!(
        vm.reserve(0x10000, 2 * PAGE_SIZE, VmKind::Private),
        Err(VmError::Overlap)
    );
    assert_eq!(state.borrow().live(), 1, "reserve never touches frames");

    // Releasing the middle hole makes it available to exact first-fit.
    vm.release(0x12000, PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(
        vm.reserve(0, PAGE_SIZE, VmKind::Image).unwrap().start,
        0x12000
    );
    assert_eq!(vm.vma_count(), 3, "same-kind hole fill coalesces");

    // Overflowing auto request and oversized explicit ranges.
    assert_eq!(
        vm.reserve(0, 5 * PAGE_SIZE, VmKind::Private),
        Err(VmError::ArenaExhausted)
    );
    assert_eq!(
        vm.reserve(0x10000, 5 * PAGE_SIZE, VmKind::Private),
        Err(VmError::OutsideArena)
    );
}

#[test]
fn vma_slot_capacity_is_enforced_without_mutation() {
    let config = VmConfig::new(0x10000, 0x100000);
    let provider = TestProvider::new(8);
    let state = provider.handle();
    let mut vm: ProcessVm<TestProvider, 2> =
        ProcessVm::with_config(provider, config).unwrap();

    // Non-adjacent / different kinds need separate slots.
    vm.reserve(0x20000, PAGE_SIZE, VmKind::Private).unwrap();
    vm.reserve(0x30000, PAGE_SIZE, VmKind::Image).unwrap();
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(
        vm.reserve(0x40000, PAGE_SIZE, VmKind::Private),
        Err(VmError::OutOfVmaSlots)
    );
    assert_eq!(
        vm.reserve_stack(0, 2),
        Err(VmError::OutOfVmaSlots)
    );
    assert_eq!(vm.vma_count(), 2);
    assert!(vm.find_vma(0x40000).is_none());
    assert_eq!(state.borrow().live(), 1);
}

// ---------------------------------------------------------------------------
// Commit, protections and W^X
// ---------------------------------------------------------------------------

#[test]
fn commit_maps_real_tables_with_ro_rw_rx_and_nx() {
    let (mut vm, state) = new_vm(32);
    let mut tlb = NoTlbFlush;
    let base = 0x20_0000;
    let reserved = vm.reserve(base, 4 * PAGE_SIZE, VmKind::Image).unwrap();

    // Split one reservation into three adjacent committed protections plus an
    // uncommitted tail page.
    vm.commit(page_addr(base, 0), PAGE_SIZE, Prot::READ, &mut tlb)
        .unwrap();
    vm.commit(page_addr(base, 1), PAGE_SIZE, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    vm.commit(page_addr(base, 2), PAGE_SIZE, Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    vm.commit(base, reserved.len, Prot::READ, &mut tlb)
        .unwrap_err(); // spans committed and reserved -> AlreadyCommitted

    assert_eq!(vm.vma_count(), 4);
    let entries: Vec<VmaInfo> = vm.vmas().to_vec();
    assert_eq!(
        (entries[0].start, entries[0].len, entries[0].state, entries[0].prot),
        (page_addr(base, 0), PAGE_SIZE, VmState::Committed, Prot::READ)
    );
    assert_eq!(
        (entries[1].start, entries[1].len, entries[1].state, entries[1].prot),
        (
            page_addr(base, 1),
            PAGE_SIZE,
            VmState::Committed,
            Prot::READ_WRITE
        )
    );
    assert_eq!(
        (entries[2].start, entries[2].len, entries[2].state, entries[2].prot),
        (
            page_addr(base, 2),
            PAGE_SIZE,
            VmState::Committed,
            Prot::READ_EXECUTE
        )
    );
    assert_eq!(
        (entries[3].start, entries[3].len, entries[3].state, entries[3].prot),
        (page_addr(base, 3), PAGE_SIZE, VmState::Reserved, Prot::NONE)
    );

    let mut phys = [0u64; 3];
    for (page, prot) in [(0, Prot::READ), (1, Prot::READ_WRITE), (2, Prot::READ_EXECUTE)] {
        let virt = page_addr(base, page);
        let translation = vm.translate_full(virt).expect("committed page translated");
        assert_eq!(translation.phys % PAGE_SIZE, 0);
        assert_user_flags(&translation, prot);
        assert_frame_zero(translation.phys);
        phys[page as usize] = translation.phys;
        // Byte-granular translation inside the page.
        let offset = 0x123usize;
        let inner = vm.translate_full(virt + offset as u64).unwrap();
        assert_eq!(inner.phys, translation.phys + offset as u64);
        assert_eq!(inner.flags, translation.flags);
    }
    assert_ne!(phys[0], phys[1]);
    assert_ne!(phys[1], phys[2]);
    assert_ne!(phys[0], phys[2]);
    assert!(vm.find_vma(page_addr(base, 3)).unwrap().state == VmState::Reserved);
    assert!(!vm.is_mapped(page_addr(base, 3)));
    assert_eq!(state.borrow().live(), 1 + 3 + 3); // PML4 + 3 data + PDPT/PD/PT
    assert_eq!(vm.pml4_phys() % PAGE_SIZE, 0);

    // Re-committing an already committed page fails without touching tables.
    let before_live = state.borrow().live();
    let before_events = events(&state).len();
    assert_eq!(
        vm.commit(page_addr(base, 1), PAGE_SIZE, Prot::READ, &mut tlb),
        Err(VmError::AlreadyCommitted)
    );
    assert_eq!(state.borrow().live(), before_live);
    assert_eq!(events(&state).len(), before_events);
    assert_eq!(
        vm.commit(page_addr(base, 3) + PAGE_SIZE, PAGE_SIZE, Prot::READ, &mut tlb),
        Err(VmError::NotReserved)
    );
    assert_eq!(state.borrow().live(), before_live);
}

#[test]
fn invalid_protections_and_wx_are_rejected_before_any_mapping() {
    let (mut vm, state) = new_vm(16);
    let base = 0x300_0000;
    vm.reserve(base, PAGE_SIZE, VmKind::Image).unwrap();
    clear_events(&state);
    let mut tlb = SharedTlb { state: state.clone() };

    for (prot, expected) in [
        (Prot::NONE, VmError::InvalidProtection),
        (Prot::WRITE, VmError::InvalidProtection),
        (Prot::EXECUTE, VmError::InvalidProtection),
        (Prot::from_bits(0x08), VmError::InvalidProtection),
        (Prot::from_bits(0x20), VmError::InvalidProtection),
        (Prot::WRITE | Prot::EXECUTE, VmError::WxViolation),
        (Prot::READ | Prot::WRITE | Prot::EXECUTE, VmError::WxViolation),
    ] {
        assert_eq!(
            vm.commit(base, PAGE_SIZE, prot, &mut tlb),
            Err(expected),
            "prot {prot:?}"
        );
        assert_eq!(state.borrow().live(), 1, "no frames for {prot:?}");
        assert_eq!(vm.vma_count(), 1);
        assert_eq!(vm.vma(0).unwrap().state, VmState::Reserved);
        assert_eq!(vm.vma(0).unwrap().prot, Prot::NONE);
        assert!(!vm.is_mapped(base));
    }
    assert!(events(&state).is_empty(), "rejected commit must not flush or allocate");
}

// ---------------------------------------------------------------------------
// Zero initialization, neighbors and decommit/recommit
// ---------------------------------------------------------------------------

#[test]
fn zero_init_reuse_and_neighbor_pages_are_isolated() {
    let (mut vm, state) = new_vm(32);
    let mut tlb = NoTlbFlush;
    let base = 0x40_0000;
    vm.reserve(base, 4 * PAGE_SIZE, VmKind::Private).unwrap();
    vm.commit(base, 4 * PAGE_SIZE, Prot::READ_WRITE, &mut tlb)
        .unwrap();

    let mut phys = [0u64; 4];
    for (page, slot) in phys.iter_mut().enumerate() {
        let translation = vm.translate_full(page_addr(base, page as u64)).unwrap();
        assert_user_flags(&translation, Prot::READ_WRITE);
        assert_frame_zero(translation.phys);
        *slot = translation.phys;
    }
    for (index, frame) in phys.iter().enumerate() {
        assert!(
            !phys[..index].contains(frame),
            "frames must be distinct"
        );
    }

    // Fill each frame with a different pattern and check physical views.
    let patterns = [0x11u8, 0x22, 0x33, 0x44];
    for (frame, pattern) in phys.iter().zip(patterns) {
        write_frame_bytes(*frame, &[pattern; PAGE]);
        assert_frame_eq(*frame, pattern);
    }

    // Decommit only page 1; neighbors stay mapped to their exact frames and
    // keep their contents.
    vm.decommit(page_addr(base, 1), PAGE_SIZE, &mut tlb).unwrap();
    assert!(!vm.is_mapped(page_addr(base, 1)));
    for (page, keep) in [(0usize, true), (1, false), (2, true), (3, true)] {
        let virt = page_addr(base, page as u64);
        if keep {
            let translation = vm.translate_full(virt).unwrap();
            assert_eq!(translation.phys, phys[page]);
            assert_frame_eq(translation.phys, patterns[page]);
        } else {
            assert_eq!(vm.translate(virt), None);
        }
    }
    // The freed data frame is actually returned to the provider.
    assert!(!state.borrow().is_allocated(phys[1]));

    // Recommit page 1 after writing over the old frame: the newly allocated
    // frame (recycled or not) must be zeroed, while neighbors remain intact.
    write_frame_bytes(phys[1], &[0xEE; PAGE]);
    vm.commit(page_addr(base, 1), PAGE_SIZE, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    let fresh = vm.translate_full(page_addr(base, 1)).unwrap();
    assert_user_flags(&fresh, Prot::READ_WRITE);
    assert_frame_zero(fresh.phys);
    assert!(!phys[..1].contains(&fresh.phys));
    assert!(!phys[2..].contains(&fresh.phys));
    for (page, keep) in [(0usize, 0x11u8), (2, 0x33), (3, 0x44)] {
        let translation = vm.translate_full(page_addr(base, page as u64)).unwrap();
        assert_eq!(translation.phys, phys[page]);
        assert_frame_eq(translation.phys, keep);
    }
}

// ---------------------------------------------------------------------------
// Exhaustion and transactional rollback
// ---------------------------------------------------------------------------

#[test]
fn commit_out_of_frames_on_every_early_stage_rolls_back() {
    // First page needs PML4 + data + PDPT + PD + PT = 5 frames total.
    for capacity in [1usize, 2, 3, 4] {
        let provider = TestProvider::new(capacity);
        let state = provider.handle();
        let mut vm = ProcessVm::<TestProvider, 16>::new(provider).unwrap();
        let mut tlb = SharedTlb { state: state.clone() };
        let base = 0x50_0000;
        vm.reserve(base, PAGE_SIZE, VmKind::Private).unwrap();
        clear_events(&state);

        assert_eq!(
            vm.commit(base, PAGE_SIZE, Prot::READ_WRITE, &mut tlb),
            Err(VmError::OutOfFrames),
            "capacity {capacity}"
        );
        let state_ref = state.borrow();
        assert_eq!(state_ref.live(), 1, "only PML4 survives at cap {capacity}");
        assert_eq!(state_ref.alloc_calls - state_ref.free_calls, 1);
        assert!(state_ref.is_allocated(vm.pml4_phys()));
        drop(state_ref);
        assert!(!vm.is_mapped(base));
        assert_eq!(vm.translate(base), None);
        assert_eq!(vm.vma_count(), 1);
        assert_eq!(vm.vma(0).unwrap().state, VmState::Reserved);
        assert_eq!(vm.vma(0).unwrap().prot, Prot::NONE);
        assert_eq!(vm.vma(0).unwrap().len, PAGE_SIZE);
        assert!(events(&state).iter().all(|event| !matches!(event, Event::FlushPage(_))));
        vm.destroy(&mut NoTlbFlush).unwrap();
    }
}

#[test]
fn commit_failure_after_first_page_rolls_back_frames_tables_and_tlb() {
    // PML4 + page0 data + PDPT/PD/PT = 5 frames; page1 data allocation fails.
    let provider = TestProvider::new(5);
    let state = provider.handle();
    let mut vm = ProcessVm::<TestProvider, 16>::new(provider).unwrap();
    let mut tlb = SharedTlb { state: state.clone() };
    let base = 0x60_0000;
    vm.reserve(base, 2 * PAGE_SIZE, VmKind::Private).unwrap();
    clear_events(&state);

    assert_eq!(
        vm.commit(base, 2 * PAGE_SIZE, Prot::READ_WRITE, &mut tlb),
        Err(VmError::OutOfFrames)
    );
    {
        let state = state.borrow();
        assert_eq!(state.live(), 1, "rollback returns to PML4 only");
        assert_eq!(state.alloc_calls - state.free_calls, 1);
    }
    assert!(!vm.is_mapped(page_addr(base, 0)));
    assert!(!vm.is_mapped(page_addr(base, 1)));
    assert_eq!(vm.vma_count(), 1);
    let vma = vm.vma(0).unwrap();
    assert_eq!((vma.start, vma.len, vma.state, vma.prot), (base, 2 * PAGE_SIZE, VmState::Reserved, Prot::NONE));

    // First alloc after clearing is page0's data frame (table allocs follow).
    let log = events(&state);
    let data0 = log
        .iter()
        .find_map(|event| match event {
            Event::Alloc(frame) => Some(*frame),
            _ => None,
        })
        .expect("data frame allocation");
    let flushes = state.borrow().event_positions(Event::FlushPage(base));
    assert_eq!(flushes.len(), 2, "map flush + rollback unmap flush");
    let frees = state.borrow().event_positions(Event::Free(data0));
    assert_eq!(frees.len(), 1, "data frame freed exactly once");
    assert!(
        frees[0] > flushes[1],
        "data frame must be flushed after rollback unmap before free: {log:?}"
    );

    vm.destroy(&mut NoTlbFlush).unwrap();
}

#[test]
fn commit_failure_during_table_allocation_at_2m_boundary_rolls_back() {
    // Start at the last page of a 2 MiB region so the second page needs a new
    // PT frame. Page0: data+PDPT+PD+PT; page1: data succeeds, new PT fails.
    let provider = TestProvider::new(6);
    let state = provider.handle();
    let mut vm = ProcessVm::<TestProvider, 16>::new(provider).unwrap();
    let mut tlb = SharedTlb { state: state.clone() };
    let base = 0x1FF000; // next page is 0x200000 (new PDE/PT)
    vm.reserve(base, 2 * PAGE_SIZE, VmKind::Image).unwrap();
    clear_events(&state);

    assert_eq!(
        vm.commit(base, 2 * PAGE_SIZE, Prot::READ_EXECUTE, &mut tlb),
        Err(VmError::OutOfFrames)
    );
    {
        let state = state.borrow();
        assert_eq!(state.live(), 1);
        assert_eq!(state.alloc_calls - state.free_calls, 1);
    }
    assert!(!vm.is_mapped(base));
    assert!(!vm.is_mapped(0x200000));
    assert_eq!(vm.vma_count(), 1);
    assert_eq!(vm.vma(0).unwrap().state, VmState::Reserved);
    let flushes = state.borrow().event_positions(Event::FlushPage(base));
    assert_eq!(flushes.len(), 2);
    // One allocation happened for page0 data, then one for page1 data before
    // the failed table allocation: find page0's data frame as first alloc and
    // verify it is freed.
    let first_alloc = events(&state)
        .iter()
        .find_map(|event| match event {
            Event::Alloc(frame) => Some(*frame),
            _ => None,
        })
        .unwrap();
    assert!(state.borrow().event_positions(Event::Free(first_alloc)).len() == 1);
    vm.destroy(&mut NoTlbFlush).unwrap();
}

#[test]
fn commit_failure_keeps_split_capacity_precheck_side_effect_free() {
    let provider = TestProvider::new(1); // PML4 only -> commit will fail at data
    let state = provider.handle();
    let mut vm = ProcessVm::<TestProvider, 3>::new(provider).unwrap();
    let mut tlb = NoTlbFlush;
    vm.reserve(0x70_0000, PAGE_SIZE, VmKind::Private).unwrap();
    vm.reserve(0x70_1000, PAGE_SIZE, VmKind::Image).unwrap();
    vm.reserve(0x70_2000, PAGE_SIZE, VmKind::Stack).unwrap();
    assert_eq!(vm.vma_count(), 3);
    // Committing one full slot needs no split, so capacity passes and frame
    // exhaustion is reported; no VMA split may remain.
    assert_eq!(
        vm.commit(0x70_0000, PAGE_SIZE, Prot::READ, &mut tlb),
        Err(VmError::OutOfFrames)
    );
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(
        (vm.vma(0).unwrap().start, vm.vma(0).unwrap().state),
        (0x70_0000, VmState::Reserved)
    );
    assert_eq!(state.borrow().live(), 1);
    vm.destroy(&mut NoTlbFlush).unwrap();
}

// ---------------------------------------------------------------------------
// Decommit, release, adjacent states and VMA splitting
// ---------------------------------------------------------------------------

#[test]
fn decommit_and_release_handle_adjacent_states_and_coalesce() {
    let (mut vm, state) = new_vm(32);
    let mut tlb = NoTlbFlush;
    let base = 0x80_0000;
    vm.reserve(base, 4 * PAGE_SIZE, VmKind::Private).unwrap();
    vm.commit(page_addr(base, 0), PAGE_SIZE, Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    vm.commit(page_addr(base, 1), PAGE_SIZE, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    vm.commit(page_addr(base, 2), PAGE_SIZE, Prot::READ, &mut tlb)
        .unwrap();
    assert_eq!(vm.vma_count(), 4);

    let p0 = vm.translate(page_addr(base, 0)).unwrap();
    let p1 = vm.translate(page_addr(base, 1)).unwrap();
    let p2 = vm.translate(page_addr(base, 2)).unwrap();
    assert_eq!(state.borrow().live(), 1 + 3 + 3);

    // Decommit the middle page: only its frame is freed; neighbors keep
    // their exact physical frames and flags.
    vm.decommit(page_addr(base, 1), PAGE_SIZE, &mut tlb).unwrap();
    assert_eq!(vm.vma_count(), 4);
    assert_eq!(vm.vma(1).unwrap().state, VmState::Reserved);
    assert_eq!(vm.vma(1).unwrap().prot, Prot::NONE);
    assert!(!vm.is_mapped(page_addr(base, 1)));
    assert!(!state.borrow().is_allocated(p1));
    assert_eq!(vm.translate(page_addr(base, 0)), Some(p0));
    assert_eq!(vm.translate(page_addr(base, 2)), Some(p2));
    assert_eq!(
        state.borrow().live(),
        1 + 2 + 3,
        "only the data frame was freed, tables stay for neighbors"
    );

    // Recommit page1 as READ: coalesces with page2 (same kind/state/prot).
    vm.commit(page_addr(base, 1), PAGE_SIZE, Prot::READ, &mut tlb)
        .unwrap();
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(vm.vma(1).unwrap().start, page_addr(base, 1));
    assert_eq!(vm.vma(1).unwrap().len, 2 * PAGE_SIZE);
    assert_eq!(vm.vma(1).unwrap().prot, Prot::READ);
    let p1_new = vm.translate(page_addr(base, 1)).unwrap();
    assert_ne!(p1_new, p0);
    assert_ne!(p1_new, p2);
    assert_frame_zero(p1_new);
    assert_user_flags(&vm.translate_full(page_addr(base, 1)).unwrap(), Prot::READ);

    // Decommit page2: page1 and page2 become non-adjacent states and page2
    // coalesces with the reserved tail page3.
    vm.decommit(page_addr(base, 2), PAGE_SIZE, &mut tlb).unwrap();
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(vm.vma(1).unwrap().start, page_addr(base, 1));
    assert_eq!(vm.vma(1).unwrap().len, PAGE_SIZE);
    assert_eq!(vm.vma(2).unwrap().start, page_addr(base, 2));
    assert_eq!(vm.vma(2).unwrap().len, 2 * PAGE_SIZE);
    assert_eq!(vm.vma(2).unwrap().state, VmState::Reserved);
    assert!(!state.borrow().is_allocated(p2));
    assert_eq!(vm.translate(page_addr(base, 2)), None);
    assert_eq!(vm.translate(page_addr(base, 3)), None);

    // Decommit the remaining two pages separately; all reserved pages merge.
    vm.decommit(page_addr(base, 0), PAGE_SIZE, &mut tlb).unwrap();
    vm.decommit(page_addr(base, 1), PAGE_SIZE, &mut tlb).unwrap();
    assert_eq!(vm.vma_count(), 1);
    let reserved = vm.vma(0).unwrap();
    assert_eq!(
        (reserved.start, reserved.len, reserved.state, reserved.prot, reserved.kind),
        (
            base,
            4 * PAGE_SIZE,
            VmState::Reserved,
            Prot::NONE,
            VmKind::Private
        )
    );
    assert_eq!(state.borrow().live(), 1, "all data and lower tables reclaimed");
    assert!(state.borrow().is_allocated(vm.pml4_phys()));

    // Release the whole decommitted reservation.
    vm.release(base, 4 * PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 0);
    assert_eq!(vm.release(base, 4 * PAGE_SIZE), Err(VmError::NotReserved));
    vm.destroy(&mut NoTlbFlush).unwrap();
    assert_eq!(state.borrow().live(), 0);
}

#[test]
fn release_refuses_committed_and_handles_holes_without_coalescing_across_gap() {
    let config = VmConfig::new(0x90_0000, 0x90_4000);
    let (mut vm, state) = new_vm_with_config(16, config);
    let mut tlb = NoTlbFlush;

    vm.reserve(0, 4 * PAGE_SIZE, VmKind::Private).unwrap();
    vm.commit(0x90_0000, PAGE_SIZE, Prot::READ, &mut tlb)
        .unwrap();
    // Committed range cannot be released; metadata and frames stay intact.
    assert_eq!(
        vm.release(0x90_0000, PAGE_SIZE),
        Err(VmError::StillCommitted)
    );
    assert_eq!(
        vm.release(0x90_0000, 2 * PAGE_SIZE),
        Err(VmError::StillCommitted)
    );
    assert!(vm.is_mapped(0x90_0000));
    assert_eq!(vm.vma_count(), 2);

    // Release a reserved middle hole of the tail reservation.
    vm.release(0x90_2000, PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(vm.vmas()[0].state, VmState::Committed);
    assert_eq!((vm.vmas()[1].start, vm.vmas()[1].len), (0x90_1000, PAGE_SIZE));
    assert_eq!((vm.vmas()[2].start, vm.vmas()[2].len), (0x90_3000, PAGE_SIZE));
    // The hole is not a VMA and cannot be committed or released.
    assert!(vm.find_vma(0x90_2000).is_none());
    assert_eq!(
        vm.commit(0x90_2000, PAGE_SIZE, Prot::READ, &mut tlb),
        Err(VmError::NotReserved)
    );
    assert_eq!(vm.release(0x90_2000, PAGE_SIZE), Err(VmError::NotReserved));
    assert_eq!(state.borrow().live(), 1 + 1 + 3);

    // Automatic placement in the tiny arena reuses the hole and coalesces
    // with both reserved neighbors, proving no gap was bridged by release.
    let filled = vm.reserve(0, PAGE_SIZE, VmKind::Private).unwrap();
    assert_eq!(filled.start, 0x90_2000);
    assert_eq!(vm.vma_count(), 2); // committed page + coalesced pages 1..3
    assert_eq!(vm.find_vma(0x90_3000).unwrap().len, 3 * PAGE_SIZE);

    // Commit, then decommit, and finally release the committed page only.
    vm.decommit(0x90_0000, PAGE_SIZE, &mut tlb).unwrap();
    assert_eq!(vm.vma_count(), 1, "all reserved same-kind pages coalesce");
    vm.release(0x90_0000, 4 * PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 0);

    // Decommit rejects reserved, guard and hole ranges.
    let stack = vm.reserve_stack(0, 2).unwrap();
    assert_eq!(
        vm.decommit(stack.usable.start, stack.usable.len, &mut tlb),
        Err(VmError::NotCommitted)
    );
    assert_eq!(
        vm.decommit(stack.guard.start, stack.guard.len, &mut tlb),
        Err(VmError::NotCommitted)
    );
    assert_eq!(
        vm.decommit(0x90_0000, PAGE_SIZE, &mut tlb),
        Err(VmError::NotCommitted)
    );
    assert_eq!(vm.vma_count(), 2);
}

#[test]
fn split_capacity_is_checked_before_commit_or_decommit_mutations() {
    // Three slots: [p0 Private][p1..p3 Image][p3 Stack]
    let config = VmConfig::new(0xA00000, 0xA04000);
    let provider = TestProvider::new(32);
    let state = provider.handle();
    let mut vm: ProcessVm<TestProvider, 3> =
        ProcessVm::with_config(provider, config).unwrap();
    let mut tlb = SharedTlb { state: state.clone() };
    vm.reserve(0xA00000, PAGE_SIZE, VmKind::Private).unwrap();
    vm.reserve(0xA01000, 2 * PAGE_SIZE, VmKind::Image).unwrap();
    vm.reserve(0xA03000, PAGE_SIZE, VmKind::Stack).unwrap();
    assert_eq!(vm.vma_count(), 3);
    vm.commit(0xA00000, PAGE_SIZE, Prot::READ, &mut tlb).unwrap();
    vm.commit(0xA01000, 2 * PAGE_SIZE, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    vm.commit(0xA03000, PAGE_SIZE, Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    assert_eq!(vm.vma_count(), 3);
    let live = state.borrow().live();

    // Splitting the middle committed VMA by a partial decommit needs one
    // extra slot -> rejected before any unmap/free/TLB call.
    clear_events(&state);
    assert_eq!(
        vm.decommit(0xA01000, PAGE_SIZE, &mut tlb),
        Err(VmError::OutOfVmaSlots)
    );
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(state.borrow().live(), live);
    assert!(events(&state).is_empty());
    assert!(vm.is_mapped(0xA01000));
    assert!(vm.is_mapped(0xA02000));

    // A full-entry decommit needs no split and succeeds.
    vm.decommit(0xA01000, 2 * PAGE_SIZE, &mut tlb).unwrap();
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(vm.vma(1).unwrap().state, VmState::Reserved);
    let live_after_decommit = state.borrow().live();

    // A partial commit inside the reserved Image VMA needs a split -> rejected
    // before allocating a frame or installing a PTE.
    clear_events(&state);
    assert_eq!(
        vm.commit(0xA01000, PAGE_SIZE, Prot::READ, &mut tlb),
        Err(VmError::OutOfVmaSlots)
    );
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(state.borrow().live(), live_after_decommit);
    assert!(events(&state).is_empty());
    assert!(!vm.is_mapped(0xA01000));
    // Committing the whole entry fits and works.
    vm.commit(0xA01000, 2 * PAGE_SIZE, Prot::READ, &mut tlb)
        .unwrap();
    assert_eq!(vm.vma_count(), 3);

    vm.destroy(&mut SharedTlb { state: state.clone() }).unwrap();
    assert_eq!(state.borrow().live(), 0);
}

#[test]
fn release_capacity_uses_exact_final_count_and_rejects_without_mutation() {
    let config = VmConfig::new(0xB00000, 0xB04000);
    let provider = TestProvider::new(8);
    let state = provider.handle();
    let mut vm: ProcessVm<TestProvider, 1> =
        ProcessVm::with_config(provider, config).unwrap();
    vm.reserve(0xB00000, 4 * PAGE_SIZE, VmKind::Private).unwrap();
    assert_eq!(vm.vma_count(), 1);
    // Releasing the middle of a single entry would leave two entries, but
    // MAX_VMAS == 1 -> rejected without changing the VMA.
    assert_eq!(
        vm.release(0xB01000, PAGE_SIZE),
        Err(VmError::OutOfVmaSlots)
    );
    assert_eq!(vm.vma_count(), 1);
    assert_eq!(vm.vma(0).unwrap().len, 4 * PAGE_SIZE);
    // Releasing the whole entry has final count 0 and fits.
    vm.release(0xB00000, 4 * PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 0);
    assert_eq!(state.borrow().live(), 1);
    vm.destroy(&mut NoTlbFlush).unwrap();
}

#[test]
fn release_shifts_following_entries_without_overwriting_them() {
    let config = VmConfig::new(0x100_0000, 0x110_0000);
    let (mut vm, state) = new_vm_with_config(8, config);

    vm.reserve(0x100_0000, 3 * PAGE_SIZE, VmKind::Private).unwrap();
    vm.reserve(0x100_3000, 2 * PAGE_SIZE, VmKind::Image).unwrap();
    vm.reserve(0x100_5000, 2 * PAGE_SIZE, VmKind::Stack).unwrap();
    vm.reserve(0x100_7000, PAGE_SIZE, VmKind::Shared).unwrap();
    assert_eq!(vm.vma_count(), 4);

    // Release the first entry: the tail shifts left by one entry.
    vm.release(0x100_0000, 3 * PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(
        (vm.vma(0).unwrap().start, vm.vma(0).unwrap().len, vm.vma(0).unwrap().kind),
        (0x100_3000, 2 * PAGE_SIZE, VmKind::Image)
    );
    assert_eq!(
        (vm.vma(1).unwrap().start, vm.vma(1).unwrap().len, vm.vma(1).unwrap().kind),
        (0x100_5000, 2 * PAGE_SIZE, VmKind::Stack)
    );
    assert_eq!(
        (vm.vma(2).unwrap().start, vm.vma(2).unwrap().len, vm.vma(2).unwrap().kind),
        (0x100_7000, PAGE_SIZE, VmKind::Shared)
    );

    // Trim the first page of the Image entry (one remainder, tail unchanged).
    vm.release(0x100_3000, PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 3);
    assert_eq!(
        (vm.vma(0).unwrap().start, vm.vma(0).unwrap().len, vm.vma(0).unwrap().kind),
        (0x100_4000, PAGE_SIZE, VmKind::Image)
    );
    assert_eq!(vm.vma(1).unwrap().start, 0x100_5000);
    assert_eq!(vm.vma(2).unwrap().start, 0x100_7000);

    // Release the middle Stack entry: the tail shifts left by one entry.
    vm.release(0x100_5000, 2 * PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(
        (vm.vma(0).unwrap().start, vm.vma(0).unwrap().kind),
        (0x100_4000, VmKind::Image)
    );
    assert_eq!(
        (vm.vma(1).unwrap().start, vm.vma(1).unwrap().kind),
        (0x100_7000, VmKind::Shared)
    );

    // Both-splits release of the first entry with a following tail shifts the
    // tail right by one entry while preserving it.
    let mut vm2 = {
        let provider = TestProvider::new(8);
        ProcessVm::<TestProvider, 8>::with_config(provider, config).unwrap()
    };
    vm2.reserve(0x100_0000, 3 * PAGE_SIZE, VmKind::Private).unwrap();
    vm2.reserve(0x100_3000, PAGE_SIZE, VmKind::Image).unwrap();
    vm2.release(0x100_1000, PAGE_SIZE).unwrap();
    assert_eq!(vm2.vma_count(), 3);
    assert_eq!(
        (vm2.vma(0).unwrap().start, vm2.vma(0).unwrap().len, vm2.vma(0).unwrap().kind),
        (0x100_0000, PAGE_SIZE, VmKind::Private)
    );
    assert_eq!(
        (vm2.vma(1).unwrap().start, vm2.vma(1).unwrap().len, vm2.vma(1).unwrap().kind),
        (0x100_2000, PAGE_SIZE, VmKind::Private)
    );
    assert_eq!(
        (vm2.vma(2).unwrap().start, vm2.vma(2).unwrap().len, vm2.vma(2).unwrap().kind),
        (0x100_3000, PAGE_SIZE, VmKind::Image)
    );
    assert!(vm2.find_vma(0x100_1000).is_none());
    drop(vm2);

    vm.release(0x100_4000, PAGE_SIZE).unwrap();
    vm.release(0x100_7000, PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 0);
    drop(vm);
    assert_eq!(state.borrow().live(), 0);
}

#[test]
fn decommit_spans_different_protections_and_kinds() {
    let (mut vm, state) = new_vm(32);
    let mut tlb = NoTlbFlush;
    let base = 0xC00000;
    vm.reserve(base, PAGE_SIZE, VmKind::Image).unwrap();
    vm.reserve(base + PAGE_SIZE, PAGE_SIZE, VmKind::Private).unwrap();
    vm.commit(base, PAGE_SIZE, Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    vm.commit(base + PAGE_SIZE, PAGE_SIZE, Prot::READ, &mut tlb)
        .unwrap();
    let data0 = vm.translate(base).unwrap();
    let data1 = vm.translate(base + PAGE_SIZE).unwrap();
    assert_eq!(state.borrow().live(), 1 + 2 + 3);

    vm.decommit(base, 2 * PAGE_SIZE, &mut tlb).unwrap();
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(vm.vma(0).unwrap().kind, VmKind::Image);
    assert_eq!(vm.vma(0).unwrap().state, VmState::Reserved);
    assert_eq!(vm.vma(1).unwrap().kind, VmKind::Private);
    assert_eq!(vm.vma(1).unwrap().state, VmState::Reserved);
    assert_eq!(vm.vma(0).unwrap().prot, Prot::NONE);
    assert_eq!(vm.vma(1).unwrap().prot, Prot::NONE);
    assert!(!state.borrow().is_allocated(data0));
    assert!(!state.borrow().is_allocated(data1));
    assert_eq!(state.borrow().live(), 1);

    vm.release(base, 2 * PAGE_SIZE).unwrap();
    assert_eq!(vm.vma_count(), 0);
    vm.destroy(&mut NoTlbFlush).unwrap();
    assert_eq!(state.borrow().live(), 0);
}

// ---------------------------------------------------------------------------
// Stack with a dedicated guard page
// ---------------------------------------------------------------------------

#[test]
fn stack_reservation_has_separate_guard_page_and_rw_nx_commit() {
    let config = VmConfig::new(0xD00000, 0xD10000);
    let (mut vm, state) = new_vm_with_config(64, config);
    let mut tlb = SharedTlb { state: state.clone() };
    clear_events(&state);

    let stack = vm.reserve_stack(0, 4).unwrap();
    assert_eq!(
        stack.reservation,
        VmRange { start: 0xD00000, len: 5 * PAGE_SIZE }
    );
    assert_eq!(
        stack.guard,
        VmRange { start: 0xD00000, len: PAGE_SIZE }
    );
    assert_eq!(stack.guard.end(), stack.usable.start);
    assert_eq!(
        stack.usable,
        VmRange { start: 0xD01000, len: 4 * PAGE_SIZE }
    );
    assert_eq!(stack.usable.end(), stack.reservation.end());
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(vm.vma(0).unwrap().state, VmState::Guard);
    assert_eq!(vm.vma(0).unwrap().kind, VmKind::Stack);
    assert_eq!(vm.vma(1).unwrap().state, VmState::Reserved);
    assert_eq!(vm.vma(1).unwrap().kind, VmKind::Stack);
    assert!(!vm.is_mapped(stack.guard.start));
    assert_eq!(state.borrow().live(), 1, "stack reservation uses no frames");

    // The guard page can never be committed, either alone, as part of the
    // whole reservation, or via the stack helper.
    assert_eq!(
        vm.commit(stack.guard.start, PAGE_SIZE, Prot::READ, &mut tlb),
        Err(VmError::GuardPage)
    );
    assert_eq!(
        vm.commit(
            stack.reservation.start,
            stack.reservation.len,
            Prot::READ_WRITE,
            &mut tlb
        ),
        Err(VmError::GuardPage)
    );
    assert!(events(&state).is_empty());
    assert_eq!(state.borrow().live(), 1);
    assert_eq!(vm.vma_count(), 2);
    assert!(!vm.is_mapped(stack.guard.start));
    for page in 0..4 {
        assert!(!vm.is_mapped(stack.usable.start + page * PAGE_SIZE));
    }

    // commit_stack maps every usable page RW + NX and leaves the guard alone.
    vm.commit_stack(&stack, &mut tlb).unwrap();
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(vm.vma(0).unwrap().state, VmState::Guard);
    assert_eq!(vm.vma(1).unwrap().state, VmState::Committed);
    assert_eq!(vm.vma(1).unwrap().prot, Prot::READ_WRITE);
    for page in 0..4 {
        let virt = stack.usable.start + page * PAGE_SIZE;
        let translation = vm.translate_full(virt).unwrap();
        assert_user_flags(&translation, Prot::READ_WRITE);
        assert!(translation.flags.contains(PageFlags::NO_EXECUTE));
        assert!(translation.flags.contains(PageFlags::WRITABLE));
        assert_frame_zero(translation.phys);
    }
    assert_eq!(vm.translate(stack.guard.start), None);
    assert_eq!(vm.find_vma(stack.guard.start).unwrap().state, VmState::Guard);
    // The guard is the lowest page; the usable range is strictly above it.
    assert!(stack.guard.end() <= stack.usable.start);

    let alive_after_commit = state.borrow().live();
    clear_events(&state);
    assert_eq!(
        vm.commit_stack(&stack, &mut tlb),
        Err(VmError::AlreadyCommitted)
    );
    assert_eq!(state.borrow().live(), alive_after_commit);
    assert!(events(&state).is_empty());

    // Decommit the usable stack, keep the guard reserved, recommit, decommit,
    // then release the entire reservation (guard + reserved stack).
    vm.decommit(stack.usable.start, stack.usable.len, &mut tlb)
        .unwrap();
    assert_eq!(vm.vma_count(), 2);
    assert_eq!(vm.vma(0).unwrap().state, VmState::Guard);
    assert_eq!(vm.vma(1).unwrap().state, VmState::Reserved);
    assert_eq!(vm.vma(1).unwrap().prot, Prot::NONE);
    assert_eq!(state.borrow().live(), 1);
    assert_eq!(vm.translate(stack.guard.start), None);
    for page in 0..4 {
        assert_eq!(vm.translate(stack.usable.start + page * PAGE_SIZE), None);
    }

    vm.commit_stack(&stack, &mut tlb).unwrap();
    assert_eq!(vm.vma(1).unwrap().state, VmState::Committed);
    vm.decommit(stack.usable.start, stack.usable.len, &mut tlb)
        .unwrap();
    vm.release(stack.reservation.start, stack.reservation.len)
        .unwrap();
    assert_eq!(vm.vma_count(), 0);
    assert_eq!(state.borrow().live(), 1);
    // Stale StackRegion is no longer accepted.
    assert_eq!(
        vm.commit_stack(&stack, &mut tlb),
        Err(VmError::InvalidStackRegion)
    );
    assert_eq!(state.borrow().live(), 1);
}

#[test]
fn stack_validation_and_edge_cases() {
    let config = VmConfig::new(0xE00000, 0xE04000); // 4 pages
    let (mut vm, state) = new_vm_with_config(16, config);
    let mut tlb = NoTlbFlush;

    assert_eq!(vm.reserve_stack(0, 0), Err(VmError::InvalidLength));
    assert_eq!(
        vm.reserve_stack(0, u64::MAX),
        Err(VmError::AddressOverflow)
    );
    assert_eq!(vm.reserve_stack(0, 4), Err(VmError::ArenaExhausted));
    assert_eq!(
        vm.reserve_stack(0xE02000, 2),
        Err(VmError::OutsideArena)
    );
    assert_eq!(vm.vma_count(), 0);

    // Exact hint names the guard base.
    let stack = vm.reserve_stack(0xE01000, 2).unwrap();
    assert_eq!(stack.guard.start, 0xE01000);
    assert_eq!(stack.usable.start, 0xE02000);
    assert_eq!(vm.reserve_stack(0xE01000, 1), Err(VmError::Overlap));

    // Structural corruption of a StackRegion is rejected.
    let mut broken = stack;
    broken.usable.start += PAGE_SIZE;
    assert_eq!(
        vm.commit_stack(&broken, &mut tlb),
        Err(VmError::InvalidStackRegion)
    );
    let mut broken = stack;
    broken.reservation.len += PAGE_SIZE;
    assert_eq!(
        vm.commit_stack(&broken, &mut tlb),
        Err(VmError::InvalidStackRegion)
    );
    let mut broken = stack;
    broken.guard.len = 2 * PAGE_SIZE;
    assert_eq!(
        vm.commit_stack(&broken, &mut tlb),
        Err(VmError::InvalidStackRegion)
    );
    let overflowing = rustos_process_vm::StackRegion {
        reservation: VmRange {
            start: u64::MAX - PAGE_SIZE + 1,
            len: 2 * PAGE_SIZE,
        },
        guard: VmRange {
            start: u64::MAX - PAGE_SIZE + 1,
            len: PAGE_SIZE,
        },
        usable: VmRange {
            start: u64::MAX,
            len: PAGE_SIZE,
        },
    };
    assert_eq!(
        vm.commit_stack(&overflowing, &mut tlb),
        Err(VmError::InvalidStackRegion)
    );

    // Committing only the usable subrange with generic commit works too.
    vm.commit(stack.usable.start, stack.usable.len, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    assert_eq!(vm.find_vma(stack.guard.start).unwrap().state, VmState::Guard);
    assert_eq!(state.borrow().live(), 1 + 2 + 3);
    vm.decommit(stack.usable.start, stack.usable.len, &mut tlb)
        .unwrap();
    vm.release(stack.reservation.start, stack.reservation.len)
        .unwrap();
    assert_eq!(vm.vma_count(), 0);
    vm.destroy(&mut NoTlbFlush).unwrap();
    assert_eq!(state.borrow().live(), 0);
}

// ---------------------------------------------------------------------------
// Explicit TLB contract, multi-cycle balance and phys_offset support
// ---------------------------------------------------------------------------

#[test]
fn tlb_flush_order_and_frame_balance_across_cycles() {
    let provider = TestProvider::new(64);
    let state = provider.handle();
    let mut vm = ProcessVm::<TestProvider, 32>::new(provider).unwrap();
    let mut tlb = SharedTlb { state: state.clone() };
    let base = 0xF0_0000;
    clear_events(&state);

    // reserve is metadata-only: no frames, no TLB calls.
    vm.reserve(base, 8 * PAGE_SIZE, VmKind::Private).unwrap();
    assert!(events(&state).is_empty());
    assert_eq!(state.borrow().live(), 1);

    // commit: one flush per page after mapping, no frees.
    vm.commit(page_addr(base, 0), PAGE_SIZE, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    let log = events(&state);
    let allocs = log.iter().filter(|event| matches!(event, Event::Alloc(_))).count();
    let flushes: Vec<Event> = log
        .iter()
        .copied()
        .filter(|event| matches!(event, Event::FlushPage(_)))
        .collect();
    assert_eq!(flushes, vec![Event::FlushPage(base)]);
    assert!(allocs >= 1 + 3, "data + lower page tables were allocated");
    assert!(log.iter().all(|event| !matches!(event, Event::Free(_))));
    let data0 = vm.translate(base).unwrap();

    vm.commit(page_addr(base, 1), PAGE_SIZE, Prot::READ, &mut tlb)
        .unwrap();
    let flushes: Vec<Event> = events(&state)
        .into_iter()
        .filter(|event| matches!(event, Event::FlushPage(_)))
        .collect();
    assert_eq!(
        flushes,
        vec![Event::FlushPage(base), Event::FlushPage(base + PAGE_SIZE)]
    );
    let data1 = vm.translate(base + PAGE_SIZE).unwrap();

    // Committed release is refused and emits nothing.
    let before = events(&state).len();
    assert_eq!(
        vm.release(base, PAGE_SIZE),
        Err(VmError::StillCommitted)
    );
    assert_eq!(events(&state).len(), before);

    // decommit page0: flush_page(base) must precede free(data0).
    clear_events(&state);
    vm.decommit(base, PAGE_SIZE, &mut tlb).unwrap();
    let log = events(&state);
    let flush_index = state.borrow().event_positions(Event::FlushPage(base));
    let free_index = state.borrow().event_positions(Event::Free(data0));
    assert_eq!(flush_index.len(), 1);
    assert_eq!(free_index.len(), 1);
    assert!(
        flush_index[0] < free_index[0],
        "decommit must flush before freeing the data frame: {log:?}"
    );
    assert_eq!(vm.translate(base), None);
    assert_eq!(vm.translate(base + PAGE_SIZE), Some(data1));

    // decommit the last page in the 2 MiB region: empty lower tables are
    // reclaimed by unmap_page, then the data frame is flushed and freed.
    clear_events(&state);
    vm.decommit(base + PAGE_SIZE, PAGE_SIZE, &mut tlb).unwrap();
    let flush_index = state
        .borrow()
        .event_positions(Event::FlushPage(base + PAGE_SIZE));
    let free_index = state.borrow().event_positions(Event::Free(data1));
    assert_eq!(flush_index.len(), 1);
    assert_eq!(free_index.len(), 1);
    assert!(flush_index[0] < free_index[0]);
    assert_eq!(state.borrow().live(), 1);
    assert_eq!(
        state.borrow().alloc_calls - state.borrow().free_calls,
        1,
        "only PML4 is live"
    );
    let pml4 = vm.pml4_phys();

    // release of the now-reserved range emits no TLB calls.
    clear_events(&state);
    vm.release(base, 8 * PAGE_SIZE).unwrap();
    assert!(events(&state).is_empty());
    assert_eq!(vm.vma_count(), 0);

    // Multiple reserve/commit/decommit/release cycles with varying
    // protections and stack guard pages keep an exact frame balance.
    let protections = [Prot::READ, Prot::READ_WRITE, Prot::READ_EXECUTE];
    for cycle in 0..40u64 {
        let prot = protections[(cycle % protections.len() as u64) as usize];
        let image = vm
            .reserve(
                base + (cycle % 4) * 16 * PAGE_SIZE,
                4 * PAGE_SIZE,
                VmKind::Image,
            )
            .unwrap();
        let stack = vm.reserve_stack(0, 3).unwrap();
        assert!(stack.guard.end() == stack.usable.start);

        vm.commit(image.start, image.len, prot, &mut tlb).unwrap();
        vm.commit_stack(&stack, &mut tlb).unwrap();
        assert_eq!(vm.vma_count(), 3, "image, stack guard, stack usable");

        for page in 0..4 {
            let virt = image.start + page * PAGE_SIZE;
            let translation = vm.translate_full(virt).unwrap();
            assert_user_flags(&translation, prot);
            assert_frame_zero(translation.phys);
        }
        for page in 0..3 {
            let virt = stack.usable.start + page * PAGE_SIZE;
            let translation = vm.translate_full(virt).unwrap();
            assert_user_flags(&translation, Prot::READ_WRITE);
            assert_frame_zero(translation.phys);
        }
        assert_eq!(vm.translate(stack.guard.start), None);
        assert_eq!(vm.find_vma(stack.guard.start).unwrap().state, VmState::Guard);

        // Partial decommit/recommit in the middle of the image.
        vm.decommit(page_addr(image.start, 1), PAGE_SIZE, &mut tlb)
            .unwrap();
        assert!(!vm.is_mapped(page_addr(image.start, 1)));
        vm.commit(
            page_addr(image.start, 1),
            PAGE_SIZE,
            Prot::READ_WRITE,
            &mut tlb,
        )
        .unwrap();
        assert_frame_zero(vm.translate(page_addr(image.start, 1)).unwrap());

        // Decommit everything, release everything, verify PML4-only balance.
        vm.decommit(image.start, image.len, &mut tlb).unwrap();
        vm.decommit(stack.usable.start, stack.usable.len, &mut tlb)
            .unwrap();
        vm.release(image.start, image.len).unwrap();
        vm.release(stack.reservation.start, stack.reservation.len)
            .unwrap();
        assert_eq!(vm.vma_count(), 0);
        let state_ref = state.borrow();
        assert_eq!(
            state_ref.live(),
            1,
            "cycle {cycle}: only PML4 must remain allocated"
        );
        assert_eq!(state_ref.alloc_calls - state_ref.free_calls, 1);
        assert!(state_ref.is_allocated(pml4));
    }

    // destroy: each data page is flushed before free, flush_all before PML4 free.
    let final_stack = vm.reserve_stack(0, 2).unwrap();
    vm.commit_stack(&final_stack, &mut tlb).unwrap();
    let final_image = vm.reserve(base, 2 * PAGE_SIZE, VmKind::Image).unwrap();
    vm.commit(final_image.start, final_image.len, Prot::READ, &mut tlb)
        .unwrap();
    let data_pages = [
        final_stack.usable.start,
        final_stack.usable.start + PAGE_SIZE,
        final_image.start,
        final_image.start + PAGE_SIZE,
    ];
    let data_frames: Vec<u64> = data_pages
        .iter()
        .map(|virt| vm.translate(*virt).unwrap())
        .collect();
    clear_events(&state);
    vm.destroy(&mut tlb).unwrap();
    let log = events(&state);
    assert_eq!(state.borrow().live(), 0);
    assert_eq!(state.borrow().alloc_calls, state.borrow().free_calls);
    for (virt, frame) in data_pages.iter().zip(&data_frames) {
        let flush = state.borrow().event_positions(Event::FlushPage(*virt));
        let free = state.borrow().event_positions(Event::Free(*frame));
        assert_eq!(flush.len(), 1);
        assert_eq!(free.len(), 1);
        assert!(flush[0] < free[0], "destroy flush/free order: {log:?}");
    }
    let flush_all = state.borrow().event_positions(Event::FlushAll);
    let pml4_free = state.borrow().event_positions(Event::Free(pml4));
    assert_eq!(flush_all.len(), 1);
    assert_eq!(pml4_free.len(), 1);
    assert!(
        flush_all[0] < pml4_free[0],
        "destroy must flush all before freeing PML4: {log:?}"
    );
    assert_eq!(state.borrow().live(), 0);
}

#[test]
fn rollback_flushes_before_freeing_data_frame() {
    let provider = TestProvider::new(5);
    let state = provider.handle();
    let mut vm = ProcessVm::<TestProvider, 16>::new(provider).unwrap();
    let mut tlb = SharedTlb { state: state.clone() };
    let base = 0x110_0000;
    vm.reserve(base, 2 * PAGE_SIZE, VmKind::Private).unwrap();
    clear_events(&state);
    assert_eq!(
        vm.commit(base, 2 * PAGE_SIZE, Prot::READ_WRITE, &mut tlb),
        Err(VmError::OutOfFrames)
    );
    let log = events(&state);
    let data0 = log
        .iter()
        .find_map(|event| match event {
            Event::Alloc(frame) => Some(*frame),
            _ => None,
        })
        .unwrap();
    let flushes = state.borrow().event_positions(Event::FlushPage(base));
    let free_data = state.borrow().event_positions(Event::Free(data0));
    assert_eq!(flushes.len(), 2);
    assert_eq!(free_data.len(), 1);
    assert!(free_data[0] > flushes[1], "rollback log: {log:?}");
    vm.destroy(&mut NoTlbFlush).unwrap();
}

// ---------------------------------------------------------------------------
// phys_offset support
// ---------------------------------------------------------------------------

#[derive(Default)]
struct OffsetState {
    phys_offset: u64,
    allocated: Vec<bool>,
    alloc_calls: usize,
    free_calls: usize,
}

/// Provider whose exposed "physical" addresses are offsets from a contiguous
/// host allocation. `phys_offset + phys` points at the actual page, letting
/// the test exercise the non-identity `phys_offset` constructor path.
struct ContiguousProvider {
    pages: Vec<AlignedPage>,
    state: Rc<RefCell<OffsetState>>,
}

impl ContiguousProvider {
    fn new(capacity: usize) -> Self {
        let mut pages = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            pages.push(AlignedPage([0; PAGE]));
        }
        let base_va = pages.as_ptr() as u64;
        assert_eq!(base_va % PAGE as u64, 0);
        // Physical frame `(index + 1) * PAGE` lives at `base_va + index*PAGE`,
        // so the required offset is `base_va - PAGE`.
        Self {
            pages,
            state: Rc::new(RefCell::new(OffsetState {
                phys_offset: base_va - PAGE as u64,
                allocated: vec![false; capacity],
                alloc_calls: 0,
                free_calls: 0,
            })),
        }
    }

    fn handle(&self) -> Rc<RefCell<OffsetState>> {
        self.state.clone()
    }
}

impl FrameProvider for ContiguousProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let mut state = self.state.borrow_mut();
        let index = state.allocated.iter().position(|value| !*value)?;
        state.allocated[index] = true;
        state.alloc_calls += 1;
        let phys = ((index + 1) * PAGE) as u64;
        drop(state);
        // Dirty the frame so zeroing is observable.
        self.pages[index].0.fill(POISON);
        Some(phys)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let index = (frame / PAGE_SIZE) as usize;
        let mut state = self.state.borrow_mut();
        if index == 0 || index > state.allocated.len() {
            return Err(PagingError::OutOfRange);
        }
        let slot = index - 1;
        if !state.allocated[slot] {
            return Err(PagingError::DoubleFree);
        }
        state.allocated[slot] = false;
        state.free_calls += 1;
        Ok(())
    }
}

#[test]
fn phys_offset_constructor_zeroes_and_frees_real_frames() {
    let provider = ContiguousProvider::new(16);
    let state = provider.handle();
    let config = VmConfig::new(0x120_0000, 0x124_0000);
    // SAFETY: every frame returned by ContiguousProvider at physical address
    // `p` is writable at `phys_offset + p` for the provider's lifetime.
    let phys_offset = state.borrow().phys_offset;
    let mut vm = unsafe {
        ProcessVm::<ContiguousProvider, 16>::with_config_and_phys_offset(
            provider,
            config,
            phys_offset,
        )
    }
    .unwrap();
    let mut tlb = NoTlbFlush;
    let pml4 = vm.pml4_phys();
    assert_eq!(pml4, PAGE_SIZE, "first pool frame (index 0) is physical PAGE");
    assert_eq!(state.borrow().alloc_calls, 1);

    let range = vm.reserve(0x120_0000, 2 * PAGE_SIZE, VmKind::Private).unwrap();
    vm.commit(range.start, range.len, Prot::READ_WRITE, &mut tlb)
        .unwrap();
    let p0 = vm.translate(range.start).unwrap();
    let p1 = vm.translate(range.start + PAGE_SIZE).unwrap();
    assert_eq!(p0 % PAGE_SIZE, 0);
    assert_eq!(p1 % PAGE_SIZE, 0);
    assert_ne!(p0, p1);
    assert!(
        p0 < 16 * PAGE_SIZE as u64 && p1 < 16 * PAGE_SIZE as u64,
        "translation returns provider physical offsets, not virtual pointers"
    );
    // Physical frame contents live at `base_va + phys`, zeroed by zero_frame.
    let frame0 =
        unsafe { core::slice::from_raw_parts((phys_offset + p0) as *const u8, PAGE) };
    let frame1 =
        unsafe { core::slice::from_raw_parts((phys_offset + p1) as *const u8, PAGE) };
    assert!(frame0.iter().all(|byte| *byte == 0));
    assert!(frame1.iter().all(|byte| *byte == 0));

    vm.decommit(range.start, range.len, &mut tlb).unwrap();
    assert_eq!(state.borrow().free_calls, state.borrow().alloc_calls - 1);
    vm.release(range.start, range.len).unwrap();
    vm.destroy(&mut tlb).unwrap();
    let state = state.borrow();
    assert!(state.allocated.iter().all(|value| !*value));
    assert_eq!(state.alloc_calls, state.free_calls);
}
