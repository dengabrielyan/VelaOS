//! Regression tests for the strict Windows-style reservation contract and
//! shared page-table ownership around `rustos-process-vm`.

use std::cell::RefCell;
use std::rc::Rc;

use rustos_memory_core::paging::{
    AddressSpace, FrameProvider, PageFlags, PageTableEntry, PagingError, PAGE_SIZE,
};
use rustos_process_vm::{NoTlbFlush, ProcessVm, Prot, VmConfig, VmError, VmKind};

#[repr(align(4096))]
struct TestPage([u8; PAGE_SIZE as usize]);

#[derive(Default)]
struct PoolState {
    allocated: Vec<bool>,
    alloc_calls: usize,
    free_calls: usize,
    invalid_frees: Vec<u64>,
    double_frees: Vec<u64>,
    limit: Option<usize>,
}

struct Pool {
    _pages: Vec<Box<TestPage>>,
    frames: Vec<u64>,
    state: RefCell<PoolState>,
}

impl Pool {
    fn new(capacity: usize) -> Rc<Self> {
        let mut pages = Vec::with_capacity(capacity);
        let mut frames = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            let page = Box::new(TestPage([0xA5; PAGE_SIZE as usize]));
            frames.push(page.0.as_ptr() as u64);
            pages.push(page);
        }
        Rc::new(Self {
            _pages: pages,
            frames,
            state: RefCell::new(PoolState {
                allocated: vec![false; capacity],
                ..PoolState::default()
            }),
        })
    }

    fn provider(self: &Rc<Self>) -> Provider {
        Provider {
            pool: Rc::clone(self),
        }
    }

    fn live(&self) -> usize {
        self.state.borrow().allocated.iter().filter(|v| **v).count()
    }

    fn alloc_calls(&self) -> usize {
        self.state.borrow().alloc_calls
    }

    fn is_allocated(&self, frame: u64) -> bool {
        let state = self.state.borrow();
        self.frames
            .iter()
            .position(|candidate| *candidate == frame)
            .is_some_and(|index| state.allocated[index])
    }

    fn assert_clean(&self, context: &str) {
        let state = self.state.borrow();
        assert!(state.invalid_frees.is_empty(), "{context}: invalid frees {:?}", state.invalid_frees);
        assert!(state.double_frees.is_empty(), "{context}: double frees {:?}", state.double_frees);
    }
}

struct Provider {
    pool: Rc<Pool>,
}

impl FrameProvider for Provider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let mut state = self.pool.state.borrow_mut();
        if let Some(limit) = state.limit {
            if state.allocated.iter().filter(|v| **v).count() >= limit {
                return None;
            }
        }
        let index = state.allocated.iter().position(|value| !*value)?;
        state.allocated[index] = true;
        state.alloc_calls += 1;
        Some(self.pool.frames[index])
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let Some(index) = self.pool.frames.iter().position(|candidate| *candidate == frame) else {
            return Err(PagingError::OutOfRange);
        };
        let mut state = self.pool.state.borrow_mut();
        if !state.allocated[index] {
            state.double_frees.push(frame);
            return Err(PagingError::DoubleFree);
        }
        state.allocated[index] = false;
        state.free_calls += 1;
        Ok(())
    }
}

#[test]
fn mem_release_contract_requires_exact_decommitted_reservation() {
    let pool = Pool::new(128);
    let mut vm = ProcessVm::<Provider, 64>::with_config(
        pool.provider(),
        VmConfig::new(0x1_0000, 0x20_0000),
    )
    .unwrap();

    // Partially committed reservation cannot be released; after partial
    // decommit it still cannot until every committed page is decommitted.
    let first = vm
        .reserve(0x1_0000, 4 * PAGE_SIZE, VmKind::Private)
        .unwrap();
    vm.commit(0x1_0000, 2 * PAGE_SIZE, Prot::READ_WRITE, &mut NoTlbFlush)
        .unwrap();
    assert_eq!(
        vm.release_reservation(0x1_0000, 4 * PAGE_SIZE),
        Err(VmError::StillCommitted)
    );
    vm.decommit(0x1_0000, PAGE_SIZE, &mut NoTlbFlush).unwrap();
    assert_eq!(
        vm.release_reservation(0x1_0000, 4 * PAGE_SIZE),
        Err(VmError::StillCommitted)
    );
    vm.decommit(0x1_1000, PAGE_SIZE, &mut NoTlbFlush).unwrap();
    assert_eq!(vm.release_reservation(0x1_0000, 4 * PAGE_SIZE), Ok(first));
    assert_eq!(
        vm.release_reservation(0x1_0000, 4 * PAGE_SIZE),
        Err(VmError::NotReserved)
    );

    // Wrong base, a partial size and a zero size are rejected without
    // splitting or removing the reservation. The whole range succeeds.
    let second = vm
        .reserve(0x2_0000, 4 * PAGE_SIZE, VmKind::Private)
        .unwrap();
    vm.commit(0x2_0000, 4 * PAGE_SIZE, Prot::READ_WRITE, &mut NoTlbFlush)
        .unwrap();
    vm.decommit(0x2_0000, PAGE_SIZE, &mut NoTlbFlush).unwrap();
    vm.decommit(0x2_1000, 3 * PAGE_SIZE, &mut NoTlbFlush).unwrap();
    assert_eq!(
        vm.release_reservation(0x2_0000, 0),
        Err(VmError::InvalidLength)
    );
    assert_eq!(
        vm.release_reservation(0x2_1000, 3 * PAGE_SIZE),
        Err(VmError::NotReserved)
    );
    assert_eq!(
        vm.release_reservation(0x2_0000, 2 * PAGE_SIZE),
        Err(VmError::NotReserved)
    );
    assert_eq!(vm.vma_count(), 1, "rejected releases must not split VMAs");
    assert_eq!(vm.release_reservation(0x2_0000, 4 * PAGE_SIZE), Ok(second));
    assert_eq!(vm.vma_count(), 0);

    let pml4 = vm.pml4_phys();
    vm.destroy(&mut NoTlbFlush).unwrap();
    assert!(!pool.is_allocated(pml4));
    assert_eq!(pool.live(), 0);
    assert_eq!(pool.state.borrow().alloc_calls, pool.state.borrow().free_calls);
    pool.assert_clean("mem release contract");
}

#[test]
fn max_64_vma_capacity_rolls_back_without_mutation() {
    let pool = Pool::new(128);
    let mut vm = ProcessVm::<Provider, 64>::with_config(
        pool.provider(),
        VmConfig::new(0x1_0000, 0x20_0000),
    )
    .unwrap();

    // One two-page reservation plus 63 alternating one-page reservations
    // fills exactly all 64 inline VMA slots.
    let two = vm.reserve(0x1_0000, 2 * PAGE_SIZE, VmKind::Image).unwrap();
    for index in 0..63u64 {
        let kind = if index % 2 == 0 {
            VmKind::Image
        } else {
            VmKind::Private
        };
        vm.reserve(0x2_0000 + index * PAGE_SIZE, PAGE_SIZE, kind)
            .unwrap();
    }
    assert_eq!(vm.vma_count(), 64);
    assert_eq!(
        vm.reserve(0x3_0000, PAGE_SIZE, VmKind::Private),
        Err(VmError::OutOfVmaSlots)
    );

    // An interior commit would require splitting the two-page VMA; capacity
    // must be rejected before any frame allocation or VMA mutation.
    let vmas_before = vm.vmas().to_vec();
    let allocs_before = pool.alloc_calls();
    let live_before = pool.live();
    assert_eq!(
        vm.commit(0x1_1000, PAGE_SIZE, Prot::READ_WRITE, &mut NoTlbFlush),
        Err(VmError::OutOfVmaSlots)
    );
    assert_eq!(vm.vmas(), vmas_before.as_slice());
    assert_eq!(pool.alloc_calls(), allocs_before);
    assert_eq!(pool.live(), live_before);

    // A full-VMA commit needs no split, but frame exhaustion must roll back
    // its partial mappings and keep metadata untouched.
    pool.state.borrow_mut().limit = Some(live_before + 2);
    assert_eq!(
        vm.commit(two.start, two.len, Prot::READ_WRITE, &mut NoTlbFlush),
        Err(VmError::OutOfFrames)
    );
    assert_eq!(vm.vmas(), vmas_before.as_slice());
    assert_eq!(pool.live(), live_before);
    pool.state.borrow_mut().limit = None;

    // The same commit succeeds after capacity is restored and balances all
    // frames on decommit/release/destroy.
    vm.commit(two.start, two.len, Prot::READ_WRITE, &mut NoTlbFlush)
        .unwrap();
    vm.decommit(two.start, two.len, &mut NoTlbFlush).unwrap();
    for index in 0..63u64 {
        let addr = 0x2_0000 + index * PAGE_SIZE;
        vm.release_reservation(addr, PAGE_SIZE).unwrap();
    }
    vm.release_reservation(two.start, two.len).unwrap();
    assert_eq!(vm.vma_count(), 0);
    let pml4 = vm.pml4_phys();
    vm.destroy(&mut NoTlbFlush).unwrap();
    assert!(!pool.is_allocated(pml4));
    assert_eq!(pool.live(), 0);
    assert_eq!(pool.state.borrow().alloc_calls, pool.state.borrow().free_calls);
    pool.assert_clean("64 VMA capacity");
}

#[test]
fn process_vm_destroy_preserves_shared_supervisor_pml4_entries() {
    let pool = Pool::new(64);
    let parent_provider = pool.provider();
    let mut parent = AddressSpace::new(parent_provider).unwrap();
    let parent_data = parent.frames_mut().alloc_frame().unwrap();
    parent
        .map_page(0x1_0000, parent_data, PageFlags::WRITABLE | PageFlags::NO_EXECUTE)
        .unwrap();
    let parent_entry = parent.pml4_entry(0).unwrap();
    assert!(parent_entry.is_present() && !parent_entry.is_user());
    let parent_live = pool.live();

    let mut vm = ProcessVm::<Provider, 16>::with_config(
        pool.provider(),
        VmConfig::new(0x0000_7FFF_0000_0000, 0x0000_7FFF_0010_0000),
    )
    .unwrap();
    let child_pml4 = vm.pml4_phys();
    // Model pe_host's shared supervisor branch: copy the parent's PML4 entry
    // into the inactive child root without transferring ownership.
    // SAFETY: both PML4 frames are live, aligned, identity-mapped test pages.
    unsafe {
        let child_entries = child_pml4 as *mut PageTableEntry;
        child_entries.add(0).write(parent_entry);
    }
    let user = vm
        .reserve(0, 2 * PAGE_SIZE, VmKind::Private)
        .unwrap();
    vm.commit(user.start, user.len, Prot::READ_WRITE, &mut NoTlbFlush)
        .unwrap();
    assert!(pool.live() > parent_live);

    vm.destroy(&mut NoTlbFlush).unwrap();
    assert!(!pool.is_allocated(child_pml4));
    assert!(pool.is_allocated(parent_data), "parent data must survive child teardown");
    assert_eq!(pool.live(), parent_live, "only parent's table/data frames remain");
    assert_eq!(
        parent.translate(0x1_0000),
        Some(parent_data),
        "shared supervisor mapping must remain usable"
    );
    assert_eq!(parent.pml4_entry(0).unwrap().phys_addr(), parent_entry.phys_addr());
    pool.assert_clean("shared supervisor PML4 ownership");

    // Drop the parent AddressSpace without an automatic destructor: active
    // roots are never freed implicitly. Its live frames remain countable.
    drop(parent);
    assert_eq!(pool.live(), parent_live);
}
