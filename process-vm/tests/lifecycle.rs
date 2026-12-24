//! Process-lifecycle stress and regression tests for `rustos-process-vm`.
//!
//! Every test builds real `rustos_memory_core::paging` page tables over a
//! 4 KiB-aligned, frame-poisoning provider and launches the same PE-like
//! template:
//!
//! * image base `0x7fff00000000`;
//! * 16..=40 image pages split into contiguous RX / R / RW sections;
//! * one separate RX thunk page;
//! * a 16-page stack with a dedicated guard page;
//! * a fresh `ProcessVm` for every launch, over a persistent frame pool.
//!
//! The suite covers 256 sequential lifecycle launches, 128 parallel launches
//! on isolated address spaces with identical virtual addresses, middle-of-
//! allocation failures with transactional rollback, explicit TLB-hook
//! ordering, and `Drop` during partial initialization.

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Instant;

use rustos_memory_core::paging::{
    FrameProvider, PageFlags, PagingError, Translation, PAGE_SIZE,
};
use rustos_process_vm::{
    ProcessVm, Prot, StackRegion, TlbFlush, USER_SPACE_LIMIT, VmConfig, VmError, VmKind, VmState,
};

const PAGE: usize = PAGE_SIZE as usize;
const POISON: u8 = 0xA5;
const PE_BASE: u64 = 0x0000_7FFF_0000_0000;
const STACK_PAGES: usize = 16;

const SEQUENTIAL_RUNS: usize = 256;
const PARALLEL_WORKERS: usize = 8;
const PARALLEL_ROUNDS: usize = 16;
const PARALLEL_ROUND_VARIANT_STEP: usize = 2;

#[allow(dead_code)]
#[repr(align(4096))]
struct AlignedPage([u8; PAGE]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Alloc(u64),
    Free(u64),
    FlushPage(u64),
    FlushAll,
}

struct PoolInner {
    frames: Vec<u64>,
    allocated: Vec<bool>,
    alloc_calls: usize,
    free_calls: usize,
    events: Vec<Event>,
}

/// Persistent, thread-safe frame pool shared by separate `ProcessVm`
/// instances. Each allocated frame is poisoned with `0xA5` so zero-init bugs
/// are visible immediately.
struct FramePool {
    pages: Vec<core::cell::UnsafeCell<AlignedPage>>,
    inner: Mutex<PoolInner>,
    record_events: bool,
}

// SAFETY: the page array itself is never mutated or reallocated after
// construction. A page's bytes are accessed only while its bitmap bit is set
// under `inner`; allocation gives that frame to exactly one owner until
// `free_frame` clears the bit. Provider accesses happen before the owner sees
// the frame or after it has returned it.
unsafe impl Send for FramePool {}
unsafe impl Sync for FramePool {}

impl FramePool {
    fn new(capacity: usize, record_events: bool) -> Arc<Self> {
        let mut pages = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            pages.push(core::cell::UnsafeCell::new(AlignedPage([0; PAGE])));
        }
        let mut frames = Vec::with_capacity(capacity);
        for page in &pages {
            frames.push(page.get() as u64);
        }
        Arc::new(Self {
            pages,
            inner: Mutex::new(PoolInner {
                frames,
                allocated: vec![false; capacity],
                alloc_calls: 0,
                free_calls: 0,
                events: Vec::new(),
            }),
            record_events,
        })
    }

    fn provider(self: &Arc<Self>) -> PoolProvider {
        PoolProvider {
            pool: Arc::clone(self),
        }
    }

    fn live(&self) -> usize {
        let inner = self.inner.lock().unwrap();
        inner.allocated.iter().filter(|value| **value).count()
    }

    fn alloc_calls(&self) -> usize {
        self.inner.lock().unwrap().alloc_calls
    }

    fn free_calls(&self) -> usize {
        self.inner.lock().unwrap().free_calls
    }

    fn owns(&self, frame: u64) -> bool {
        self.inner.lock().unwrap().frames.iter().any(|f| *f == frame)
    }

    fn is_allocated(&self, frame: u64) -> bool {
        let inner = self.inner.lock().unwrap();
        inner
            .frames
            .iter()
            .position(|f| *f == frame)
            .map(|index| inner.allocated[index])
            .unwrap_or(false)
    }

    fn live_frames(&self) -> Vec<u64> {
        let inner = self.inner.lock().unwrap();
        inner
            .frames
            .iter()
            .enumerate()
            .filter_map(|(index, frame)| inner.allocated[index].then_some(*frame))
            .collect()
    }

    fn clear_events(&self) {
        self.inner.lock().unwrap().events.clear();
    }

    fn events(&self) -> Vec<Event> {
        self.inner.lock().unwrap().events.clone()
    }
}

struct PoolProvider {
    pool: Arc<FramePool>,
}

impl FrameProvider for PoolProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let (index, frame) = {
            let mut inner = self.pool.inner.lock().unwrap();
            let index = inner.allocated.iter().position(|allocated| !*allocated)?;
            inner.allocated[index] = true;
            inner.alloc_calls += 1;
            let frame = inner.frames[index];
            if self.pool.record_events {
                inner.events.push(Event::Alloc(frame));
            }
            (index, frame)
        };
        // SAFETY: index is exclusively allocated until free_frame; the
        // UnsafeCell page remains alive for the lifetime of the pool.
        unsafe {
            ptr::write_bytes(self.pool.pages[index].get() as *mut u8, POISON, PAGE);
        }
        Some(frame)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let mut inner = self.pool.inner.lock().unwrap();
        let Some(index) = inner.frames.iter().position(|f| *f == frame) else {
            return Err(PagingError::OutOfRange);
        };
        if !inner.allocated[index] {
            return Err(PagingError::DoubleFree);
        }
        inner.allocated[index] = false;
        inner.free_calls += 1;
        if self.pool.record_events {
            inner.events.push(Event::Free(frame));
        }
        Ok(())
    }
}

/// TLB hook shared with the pool event log, used for ordering regressions.
struct PoolTlb {
    pool: Arc<FramePool>,
}

impl TlbFlush for PoolTlb {
    fn flush_page(&mut self, virt: u64) {
        let mut inner = self.pool.inner.lock().unwrap();
        if self.pool.record_events {
            inner.events.push(Event::FlushPage(virt));
        }
    }

    fn flush_all(&mut self) {
        let mut inner = self.pool.inner.lock().unwrap();
        if self.pool.record_events {
            inner.events.push(Event::FlushAll);
        }
    }
}

/// Per-VM recording TLB hook for the stress loops.
#[derive(Default)]
struct RecordingTlb {
    pages: Vec<u64>,
    flush_all_calls: usize,
}

impl RecordingTlb {
    fn reset(&mut self) {
        self.pages.clear();
        self.flush_all_calls = 0;
    }
}

impl TlbFlush for RecordingTlb {
    fn flush_page(&mut self, virt: u64) {
        self.pages.push(virt);
    }

    fn flush_all(&mut self) {
        self.flush_all_calls += 1;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    va: u64,
    pages: usize,
}

impl Span {
    const fn new(va: u64, pages: usize) -> Self {
        Self { va, pages }
    }

    const fn len(self) -> u64 {
        self.pages as u64 * PAGE_SIZE
    }

    const fn end(self) -> u64 {
        self.va + self.len()
    }
}

#[derive(Clone, Copy, Debug)]
struct PeLayout {
    image_pages: usize,
    header: Span,
    text: Span,
    rdata: Span,
    data: Span,
    thunk: Span,
    stack_guard: Span,
    stack_usable: Span,
}

impl PeLayout {
    fn new(variant: usize) -> Self {
        let image_pages = 16 + variant % 25; // 16..=40
        let text_pages = 4 + variant % 5; // 4..=8, RX
        let rdata_pages = 3 + (variant / 5) % 4; // 3..=6, R
        let header_pages = 1; // R
        let data_pages = image_pages - header_pages - text_pages - rdata_pages;
        assert!(data_pages >= 1, "template must keep an RW .data section");
        assert_eq!(header_pages + text_pages + rdata_pages + data_pages, image_pages);

        let header = Span::new(PE_BASE, header_pages);
        let text = Span::new(header.end(), text_pages);
        let rdata = Span::new(text.end(), rdata_pages);
        let data = Span::new(rdata.end(), data_pages);
        let image_end = PE_BASE + image_pages as u64 * PAGE_SIZE;
        assert_eq!(data.end(), image_end);

        let thunk = Span::new(image_end, 1);
        let stack_guard = Span::new(thunk.end(), 1);
        let stack_usable = Span::new(stack_guard.end(), STACK_PAGES);
        let total_end = stack_usable.end();
        // All template pages fit in the same 2 MiB region (one PD/PT), so a
        // fully mapped VM owns exactly PML4 + PDPT + PD + PT = 4 table frames.
        assert!(
            total_end <= PE_BASE + 0x20_0000,
            "PE template must stay inside one 2 MiB region"
        );
        assert!(total_end <= USER_SPACE_LIMIT);

        Self {
            image_pages,
            header,
            text,
            rdata,
            data,
            thunk,
            stack_guard,
            stack_usable,
        }
    }

    fn expected_data_pages(&self) -> usize {
        self.image_pages + self.thunk.pages + self.stack_usable.pages
    }

    fn expected_live_frames(&self) -> usize {
        // PML4 + PDPT + PD + PT + data frames.
        4 + self.expected_data_pages()
    }

    fn committed_spans(&self) -> [(Span, Prot); 6] {
        [
            (self.header, Prot::READ),
            (self.text, Prot::READ_EXECUTE),
            (self.rdata, Prot::READ),
            (self.data, Prot::READ_WRITE),
            (self.thunk, Prot::READ_EXECUTE),
            (self.stack_usable, Prot::READ_WRITE),
        ]
    }

    fn expected_flush_pages(&self) -> Vec<u64> {
        let mut pages = Vec::with_capacity(self.expected_data_pages());
        for (span, _) in self.committed_spans() {
            for page in 0..span.pages as u64 {
                pages.push(span.va + page * PAGE_SIZE);
            }
        }
        pages
    }
}

#[derive(Clone, Copy)]
struct DataPage {
    virt: u64,
    phys: u64,
    prot: Prot,
}

fn assert_user_flags(translation: &Translation, prot: Prot, virt: u64) {
    assert!(
        translation.flags.contains(PageFlags::PRESENT),
        "{virt:#x}: PTE is not present"
    );
    assert!(
        translation.flags.contains(PageFlags::USER),
        "{virt:#x}: PTE is not user"
    );
    assert_eq!(
        translation.flags.contains(PageFlags::WRITABLE),
        prot.is_writable(),
        "{virt:#x}: WRITABLE mismatch for {prot:?}"
    );
    assert_eq!(
        translation.flags.contains(PageFlags::NO_EXECUTE),
        !prot.is_executable(),
        "{virt:#x}: NO_EXECUTE mismatch for {prot:?}"
    );
    assert!(
        !(translation.flags.contains(PageFlags::WRITABLE)
            && !translation.flags.contains(PageFlags::NO_EXECUTE)),
        "{virt:#x}: W^X violated by {:?}",
        translation.flags
    );
}

fn assert_mapping(
    vm: &ProcessVm<PoolProvider>,
    pool: &FramePool,
    virt: u64,
    prot: Prot,
) -> u64 {
    let translation = vm
        .translate_full(virt)
        .unwrap_or_else(|| panic!("{virt:#x}: expected mapping"));
    assert_user_flags(&translation, prot, virt);
    assert_eq!(translation.phys % PAGE_SIZE, 0);
    assert!(pool.owns(translation.phys), "{virt:#x}: frame not from pool");
    assert!(
        pool.is_allocated(translation.phys),
        "{virt:#x}: translated frame is not allocated"
    );
    translation.phys
}

fn frame_bytes(phys: u64) -> &'static [u8] {
    // SAFETY: phys is a live frame owned by the VM under test; host memory is
    // identity-addressable and the provider keeps the backing allocation alive.
    unsafe { core::slice::from_raw_parts(phys as usize as *const u8, PAGE) }
}

fn assert_zero_frame(phys: u64) {
    let bytes = frame_bytes(phys);
    if let Some((offset, value)) = bytes.iter().enumerate().find(|(_, byte)| **byte != 0) {
        panic!("frame {phys:#x} not zero at offset {offset:#x}: {value:#x}");
    }
}

fn marker_for(owner: usize, round: usize, page: usize) -> u64 {
    0x5A5A_0000_0000_0000
        | (((owner as u64) & 0x3FFF) << 32)
        | (((round as u64) & 0xFFFF) << 16)
        | ((page as u64) & 0xFFFF)
}

fn write_markers(pages: &[DataPage], owner: usize, round: usize) {
    for (index, page) in pages.iter().enumerate() {
        let marker = marker_for(owner, round, index);
        assert_ne!(marker, 0);
        // SAFETY: page.phys is exclusively owned by this live VM. Write the
        // first and last machine words to catch cross-page aliasing.
        unsafe {
            ptr::write_volatile(page.phys as usize as *mut u64, marker);
            ptr::write_volatile(
                (page.phys + PAGE as u64 - 8) as usize as *mut u64,
                !marker,
            );
        }
    }
}

fn check_markers(pages: &[DataPage], owner: usize, round: usize) -> bool {
    for (index, page) in pages.iter().enumerate() {
        let marker = marker_for(owner, round, index);
        // SAFETY: page.phys is owned by the VM and remains live during checks.
        let (head, tail) = unsafe {
            (
                ptr::read_volatile(page.phys as usize as *const u64),
                ptr::read_volatile((page.phys + PAGE as u64 - 8) as usize as *const u64),
            )
        };
        if head != marker || tail != !marker {
            return false;
        }
    }
    true
}

fn reserve_pe_regions(
    vm: &mut ProcessVm<PoolProvider>,
    layout: &PeLayout,
) -> Result<StackRegion, VmError> {
    vm.reserve(
        PE_BASE,
        layout.image_pages as u64 * PAGE_SIZE,
        VmKind::Image,
    )?;
    vm.reserve(layout.thunk.va, PAGE_SIZE, VmKind::Image)?;
    vm.reserve_stack(layout.stack_guard.va, STACK_PAGES as u64)
}

fn commit_pe_regions(
    vm: &mut ProcessVm<PoolProvider>,
    layout: &PeLayout,
    stack: &StackRegion,
    tlb: &mut dyn TlbFlush,
) -> Result<(), VmError> {
    vm.commit(layout.header.va, layout.header.len(), Prot::READ, tlb)?;
    vm.commit(
        layout.text.va,
        layout.text.len(),
        Prot::READ_EXECUTE,
        tlb,
    )?;
    vm.commit(layout.rdata.va, layout.rdata.len(), Prot::READ, tlb)?;
    vm.commit(
        layout.data.va,
        layout.data.len(),
        Prot::READ_WRITE,
        tlb,
    )?;
    vm.commit(
        layout.thunk.va,
        layout.thunk.len(),
        Prot::READ_EXECUTE,
        tlb,
    )?;
    vm.commit_stack(stack, tlb)?;
    Ok(())
}

fn validate_full_pe(
    vm: &ProcessVm<PoolProvider>,
    pool: &FramePool,
    layout: &PeLayout,
) -> Vec<DataPage> {
    assert_eq!(vm.vma_count(), 7, "expected 7 PE lifecycle VMAs");
    let expected_vmas = [
        (layout.header.va, layout.header.len(), VmState::Committed, VmKind::Image, Prot::READ),
        (
            layout.text.va,
            layout.text.len(),
            VmState::Committed,
            VmKind::Image,
            Prot::READ_EXECUTE,
        ),
        (
            layout.rdata.va,
            layout.rdata.len(),
            VmState::Committed,
            VmKind::Image,
            Prot::READ,
        ),
        (
            layout.data.va,
            layout.data.len(),
            VmState::Committed,
            VmKind::Image,
            Prot::READ_WRITE,
        ),
        (
            layout.thunk.va,
            layout.thunk.len(),
            VmState::Committed,
            VmKind::Image,
            Prot::READ_EXECUTE,
        ),
        (
            layout.stack_guard.va,
            layout.stack_guard.len(),
            VmState::Guard,
            VmKind::Stack,
            Prot::NONE,
        ),
        (
            layout.stack_usable.va,
            layout.stack_usable.len(),
            VmState::Committed,
            VmKind::Stack,
            Prot::READ_WRITE,
        ),
    ];
    for (index, (start, len, state, kind, prot)) in expected_vmas.iter().enumerate() {
        let vma = vm
            .vma(index)
            .unwrap_or_else(|| panic!("missing VMA index {index}"));
        assert_eq!(
            (vma.start, vma.len, vma.state, vma.kind, vma.prot),
            (*start, *len, *state, *kind, *prot),
            "VMA index {index} mismatch"
        );
    }

    let mut pages = Vec::with_capacity(layout.expected_data_pages());
    let mut seen = HashSet::with_capacity(layout.expected_data_pages());
    for (span, prot) in layout.committed_spans() {
        for page in 0..span.pages as u64 {
            let virt = span.va + page * PAGE_SIZE;
            let phys = assert_mapping(vm, pool, virt, prot);
            assert_zero_frame(phys);
            assert!(
                seen.insert(phys),
                "physical frame {phys:#x} mapped twice in one VM"
            );
            pages.push(DataPage { virt, phys, prot });
        }
    }
    assert!(
        vm.translate(layout.stack_guard.va).is_none(),
        "stack guard page must not be mapped"
    );
    assert!(!vm.is_mapped(layout.stack_guard.va));
    pages
}

fn setup_full_pe(
    vm: &mut ProcessVm<PoolProvider>,
    layout: &PeLayout,
    tlb: &mut dyn TlbFlush,
    pool: &FramePool,
) -> Result<Vec<DataPage>, VmError> {
    let stack = reserve_pe_regions(vm, layout)?;
    assert_eq!(stack.guard.start, layout.stack_guard.va);
    assert_eq!(stack.guard.len, layout.stack_guard.len());
    assert_eq!(stack.usable.start, layout.stack_usable.va);
    assert_eq!(stack.usable.len, layout.stack_usable.len());
    commit_pe_regions(vm, layout, &stack, tlb)?;
    Ok(validate_full_pe(vm, pool, layout))
}

fn assert_pool_clean(pool: &FramePool, context: &str) {
    assert_eq!(pool.live(), 0, "{context}: live frames remain");
    assert_eq!(
        pool.alloc_calls(),
        pool.free_calls(),
        "{context}: alloc/free calls differ"
    );
}

// ---------------------------------------------------------------------------
// 1. Sequential lifecycle stress: 256 PE launches
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_pe_template_256_runs_exact_frame_accounting() {
    let pool = FramePool::new(128, false);
    let mut total_data_pages = 0usize;
    let mut min_image_pages = usize::MAX;
    let mut max_image_pages = 0usize;
    let mut total_commit_flushes = 0usize;
    let mut total_teardown_flushes = 0usize;

    let started = Instant::now();
    for run in 0..SEQUENTIAL_RUNS {
        assert_eq!(pool.live(), 0, "run {run}: pool not empty at start");
        let alloc_before = pool.alloc_calls();
        let free_before = pool.free_calls();

        let layout = PeLayout::new(run);
        min_image_pages = min_image_pages.min(layout.image_pages);
        max_image_pages = max_image_pages.max(layout.image_pages);
        total_data_pages += layout.expected_data_pages();

        let mut tlb = RecordingTlb::default();
        let mut vm = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT)
            .unwrap_or_else(|err| panic!("run {run}: ProcessVm::with_config failed: {err}"));
        assert_eq!(pool.live(), 1, "run {run}: PML4 must be the only frame");

        let pages = setup_full_pe(&mut vm, &layout, &mut tlb, &pool)
            .unwrap_or_else(|err| panic!("run {run}: PE setup failed: {err}"));
        let expected_virts = layout.expected_flush_pages();

        // Commit: one flush per committed page, in ascending address order,
        // and never a flush_all.
        assert_eq!(
            tlb.pages, expected_virts,
            "run {run}: commit TLB flush sequence"
        );
        assert_eq!(tlb.flush_all_calls, 0, "run {run}: flush_all during commit");
        assert_eq!(
            pool.live(),
            layout.expected_live_frames(),
            "run {run}: live frame count after PE setup"
        );
        total_commit_flushes += tlb.pages.len();

        write_markers(&pages, 0, run);
        assert!(check_markers(&pages, 0, run), "run {run}: marker readback");

        tlb.reset();
        if run % 2 == 0 {
            // Direct process teardown with all pages committed.
            vm.destroy(&mut tlb)
                .unwrap_or_else(|err| panic!("run {run}: destroy failed: {err}"));
            assert_eq!(
                tlb.pages, expected_virts,
                "run {run}: destroy TLB flush sequence"
            );
            assert_eq!(tlb.flush_all_calls, 1, "run {run}: destroy flush_all count");
            total_teardown_flushes += tlb.pages.len();
        } else {
            // Explicit decommit -> release -> destroy process lifecycle.
            vm.decommit(
                PE_BASE,
                layout.image_pages as u64 * PAGE_SIZE,
                &mut tlb,
            )
            .unwrap_or_else(|err| panic!("run {run}: decommit image failed: {err}"));
            vm.decommit(layout.thunk.va, PAGE_SIZE, &mut tlb)
                .unwrap_or_else(|err| panic!("run {run}: decommit thunk failed: {err}"));
            vm.decommit(layout.stack_usable.va, layout.stack_usable.len(), &mut tlb)
                .unwrap_or_else(|err| panic!("run {run}: decommit stack failed: {err}"));
            assert_eq!(
                tlb.pages, expected_virts,
                "run {run}: decommit TLB flush sequence"
            );
            assert_eq!(tlb.flush_all_calls, 0, "run {run}: flush_all during decommit");
            total_teardown_flushes += tlb.pages.len();

            for page in &pages {
                assert!(
                    !vm.is_mapped(page.virt),
                    "run {run}: {:#x} still mapped after decommit",
                    page.virt
                );
            }
            assert!(
                !vm.is_mapped(layout.stack_guard.va),
                "run {run}: guard mapped after decommit"
            );

            let release_flush_count = tlb.pages.len();
            vm.release(PE_BASE, layout.image_pages as u64 * PAGE_SIZE)
                .unwrap_or_else(|err| panic!("run {run}: release image failed: {err}"));
            vm.release(layout.thunk.va, PAGE_SIZE)
                .unwrap_or_else(|err| panic!("run {run}: release thunk failed: {err}"));
            vm.release(
                layout.stack_guard.va,
                (STACK_PAGES as u64 + 1) * PAGE_SIZE,
            )
            .unwrap_or_else(|err| panic!("run {run}: release stack failed: {err}"));
            assert_eq!(
                tlb.pages.len(),
                release_flush_count,
                "run {run}: release must not call TLB hooks"
            );
            assert_eq!(vm.vma_count(), 0, "run {run}: VMAs remain after release");
            assert_eq!(pool.live(), 1, "run {run}: only PML4 must remain");

            let pml4 = vm.pml4_phys();
            let pages_before_destroy = tlb.pages.len();
            vm.destroy(&mut tlb)
                .unwrap_or_else(|err| panic!("run {run}: final destroy failed: {err}"));
            assert_eq!(
                tlb.pages.len(),
                pages_before_destroy,
                "run {run}: destroyed empty space flushed pages"
            );
            assert_eq!(tlb.flush_all_calls, 1, "run {run}: final destroy flush_all");
            assert!(!pool.is_allocated(pml4), "run {run}: PML4 still allocated");
        }

        assert_pool_clean(&pool, &format!("run {run}"));
        let expected_allocs = layout.expected_live_frames();
        assert_eq!(
            pool.alloc_calls() - alloc_before,
            expected_allocs,
            "run {run}: allocations per launch"
        );
        assert_eq!(
            pool.free_calls() - free_before,
            expected_allocs,
            "run {run}: frees per launch"
        );
    }
    let elapsed = started.elapsed();

    assert_eq!(min_image_pages, 16);
    assert_eq!(max_image_pages, 40);
    assert_eq!(total_commit_flushes, total_data_pages);
    assert_eq!(total_teardown_flushes, total_data_pages);
    assert_eq!(pool.alloc_calls(), total_data_pages + SEQUENTIAL_RUNS * 4);
    assert_eq!(pool.free_calls(), pool.alloc_calls());
    assert_pool_clean(&pool, "sequential stress end");

    let elapsed_us = elapsed.as_micros();
    println!(
        "[lifecycle] sequential runs={} elapsed_ms={:.3} us_per_run={:.1} image_pages={}..={} data_pages={} allocs={} frees={} live=0 commit_flushes={} teardown_flushes={} flush_all_per_run=1",
        SEQUENTIAL_RUNS,
        elapsed.as_secs_f64() * 1000.0,
        elapsed_us as f64 / SEQUENTIAL_RUNS as f64,
        min_image_pages,
        max_image_pages,
        total_data_pages,
        pool.alloc_calls(),
        pool.free_calls(),
        total_commit_flushes,
        total_teardown_flushes,
    );
}

// ---------------------------------------------------------------------------
// 2. Parallel isolated address spaces with identical VA layouts
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_parallel_isolated_spaces_same_virtual_layout() {
    const POOL_CAPACITY: usize = 640;
    let pool = FramePool::new(POOL_CAPACITY, false);
    let registry: Arc<Mutex<HashMap<u64, (usize, usize)>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let launches = Arc::new(AtomicUsize::new(0));

    let barrier_build = Arc::new(Barrier::new(PARALLEL_WORKERS));
    let barrier_write = Arc::new(Barrier::new(PARALLEL_WORKERS));
    let barrier_verify = Arc::new(Barrier::new(PARALLEL_WORKERS));
    let barrier_teardown = Arc::new(Barrier::new(PARALLEL_WORKERS));
    let barrier_settle = Arc::new(Barrier::new(PARALLEL_WORKERS));

    let round_layouts: Vec<PeLayout> = (0..PARALLEL_ROUNDS)
        .map(|round| PeLayout::new(round * PARALLEL_ROUND_VARIANT_STEP))
        .collect();
    let expected_total_allocs: usize = round_layouts
        .iter()
        .map(|layout| PARALLEL_WORKERS * layout.expected_live_frames())
        .sum();
    let peak_live_frames = PARALLEL_WORKERS
        * round_layouts
            .iter()
            .map(|layout| layout.expected_live_frames())
            .max()
            .unwrap();

    let started = Instant::now();
    let mut handles = Vec::with_capacity(PARALLEL_WORKERS);
    for worker in 0..PARALLEL_WORKERS {
        let pool = Arc::clone(&pool);
        let registry = Arc::clone(&registry);
        let launches = Arc::clone(&launches);
        let barrier_build = Arc::clone(&barrier_build);
        let barrier_write = Arc::clone(&barrier_write);
        let barrier_verify = Arc::clone(&barrier_verify);
        let barrier_teardown = Arc::clone(&barrier_teardown);
        let barrier_settle = Arc::clone(&barrier_settle);
        let round_layouts = round_layouts.clone();
        handles.push(std::thread::spawn(move || {
            let mut errors = Vec::new();
            for (round, layout) in round_layouts.iter().enumerate() {
                let mut tlb = RecordingTlb::default();
                let build = catch_unwind(AssertUnwindSafe(|| -> Result<(ProcessVm<PoolProvider>, Vec<DataPage>), String> {
                    let mut vm = ProcessVm::<PoolProvider>::with_config(
                        pool.provider(),
                        VmConfig::DEFAULT,
                    )
                    .map_err(|err| format!("worker {worker} round {round}: create: {err}"))?;
                    let data = setup_full_pe(&mut vm, layout, &mut tlb, &pool)
                        .map_err(|err| format!("worker {worker} round {round}: setup: {err}"))?;
                    Ok((vm, data))
                }));

                let mut active = match build {
                    Ok(Ok((vm, data))) => {
                        let expected_flushes = layout.expected_flush_pages();
                        if tlb.pages != expected_flushes || tlb.flush_all_calls != 0 {
                            errors.push(format!(
                                "worker {worker} round {round}: commit TLB hooks mismatch"
                            ));
                        }
                        Some((vm, data))
                    }
                    Ok(Err(err)) => {
                        errors.push(err);
                        None
                    }
                    Err(_) => {
                        errors.push(format!(
                            "worker {worker} round {round}: panic during setup"
                        ));
                        None
                    }
                };

                if let Some((vm, data)) = active.as_ref() {
                    launches.fetch_add(1, Ordering::SeqCst);
                    // All workers in this round use identical virtual addresses.
                    // A physical frame may not belong to two live VMs in the
                    // same round, including the PML4 frame.
                    let mut reg = registry.lock().unwrap();
                    let mut frames = Vec::with_capacity(data.len() + 1);
                    frames.push((vm.pml4_phys(), "pml4"));
                    for page in data {
                        frames.push((page.phys, "data"));
                    }
                    for (frame, label) in frames {
                        if let Some(&(previous_round, previous_worker)) = reg.get(&frame) {
                            if previous_round == round {
                                errors.push(format!(
                                    "worker {worker} round {round}: duplicate {label} frame {frame:#x} already owned by worker {previous_worker}"
                                ));
                            }
                        }
                        reg.insert(frame, (round, worker));
                    }
                }
                barrier_build.wait();

                if let Some((_, data)) = active.as_ref() {
                    let expected_live = PARALLEL_WORKERS * layout.expected_live_frames();
                    if pool.live() != expected_live {
                        errors.push(format!(
                            "worker {worker} round {round}: live frames {} != expected {}",
                            pool.live(),
                            expected_live
                        ));
                    }
                    write_markers(data, worker, round);
                }
                barrier_write.wait();

                if let Some((_, data)) = active.as_ref() {
                    if !check_markers(data, worker, round) {
                        errors.push(format!(
                            "worker {worker} round {round}: marker isolation failed"
                        ));
                    }
                }
                barrier_verify.wait();

                if let Some((mut vm, data)) = active.take() {
                    // Only teardown TLB hooks are checked below; the commit
                    // sequence was verified when the VM was built.
                    tlb.reset();
                    let teardown = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
                        if (worker + round) % 2 == 0 {
                            vm.destroy(&mut tlb).map_err(|err| {
                                format!("worker {worker} round {round}: destroy: {err}")
                            })?;
                            if tlb.pages.len() != layout.expected_data_pages()
                                || tlb.flush_all_calls != 1
                            {
                                return Err(format!(
                                    "worker {worker} round {round}: destroy TLB hooks mismatch"
                                ));
                            }
                        } else {
                            vm.decommit(
                                PE_BASE,
                                layout.image_pages as u64 * PAGE_SIZE,
                                &mut tlb,
                            )
                            .map_err(|err| format!("worker {worker} round {round}: decommit image: {err}"))?;
                            vm.decommit(layout.thunk.va, PAGE_SIZE, &mut tlb)
                                .map_err(|err| format!("worker {worker} round {round}: decommit thunk: {err}"))?;
                            vm.decommit(layout.stack_usable.va, layout.stack_usable.len(), &mut tlb)
                                .map_err(|err| format!("worker {worker} round {round}: decommit stack: {err}"))?;
                            for page in &data {
                                if vm.is_mapped(page.virt) {
                                    return Err(format!(
                                        "worker {worker} round {round}: {:#x} still mapped",
                                        page.virt
                                    ));
                                }
                            }
                            if vm.is_mapped(layout.stack_guard.va) {
                                return Err(format!(
                                    "worker {worker} round {round}: guard mapped"
                                ));
                            }
                            let flush_count = tlb.pages.len();
                            vm.release(PE_BASE, layout.image_pages as u64 * PAGE_SIZE)
                                .map_err(|err| format!("worker {worker} round {round}: release image: {err}"))?;
                            vm.release(layout.thunk.va, PAGE_SIZE)
                                .map_err(|err| format!("worker {worker} round {round}: release thunk: {err}"))?;
                            vm.release(
                                layout.stack_guard.va,
                                (STACK_PAGES as u64 + 1) * PAGE_SIZE,
                            )
                            .map_err(|err| format!("worker {worker} round {round}: release stack: {err}"))?;
                            if tlb.pages.len() != flush_count {
                                return Err(format!(
                                    "worker {worker} round {round}: release called TLB hooks"
                                ));
                            }
                            if vm.vma_count() != 0 {
                                return Err(format!(
                                    "worker {worker} round {round}: pre-final state vmas={}",
                                    vm.vma_count(),
                                ));
                            }
                            vm.destroy(&mut tlb).map_err(|err| {
                                format!("worker {worker} round {round}: final destroy: {err}")
                            })?;
                            if tlb.pages.len() != layout.expected_data_pages()
                                || tlb.flush_all_calls != 1
                            {
                                return Err(format!(
                                    "worker {worker} round {round}: final TLB hooks mismatch"
                                ));
                            }
                        }
                        Ok(())
                    }));
                    match teardown {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => errors.push(err),
                        Err(_) => errors.push(format!(
                            "worker {worker} round {round}: panic during teardown"
                        )),
                    }
                }
                barrier_teardown.wait();
                if pool.live() != 0 {
                    errors.push(format!(
                        "worker {worker} round {round}: pool live {} after all teardowns",
                        pool.live()
                    ));
                }
                barrier_settle.wait();
            }
            errors
        }));
    }

    let mut all_errors = Vec::new();
    for handle in handles {
        match handle.join() {
            Ok(errors) => all_errors.extend(errors),
            Err(_) => all_errors.push("worker thread panicked outside catch_unwind".to_string()),
        }
    }
    let elapsed = started.elapsed();

    assert!(
        all_errors.is_empty(),
        "parallel lifecycle errors:\n{}",
        all_errors.join("\n")
    );
    let expected_launches = PARALLEL_WORKERS * PARALLEL_ROUNDS;
    assert_eq!(launches.load(Ordering::SeqCst), expected_launches);
    assert_eq!(pool.alloc_calls(), expected_total_allocs);
    assert_eq!(pool.free_calls(), expected_total_allocs);
    assert_pool_clean(&pool, "parallel stress end");

    let elapsed_us = elapsed.as_micros();
    println!(
        "[lifecycle] parallel workers={} rounds={} launches={} elapsed_ms={:.3} us_per_launch={:.1} identical_va_base={:#x} peak_simultaneous_frames={} allocs={} frees={} live=0",
        PARALLEL_WORKERS,
        PARALLEL_ROUNDS,
        expected_launches,
        elapsed.as_secs_f64() * 1000.0,
        elapsed_us as f64 / expected_launches as f64,
        PE_BASE,
        peak_live_frames,
        pool.alloc_calls(),
        pool.free_calls(),
    );
}

// ---------------------------------------------------------------------------
// 3. Allocation failures in the middle of PE/stack setup
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_allocation_failures_rollback_and_exact_frames() {
    let started = Instant::now();
    let mut failure_cases = 0usize;
    let mut rollback_pages = 0usize;

    // 3a. Failure while creating the PML4 itself.
    {
        let pool = FramePool::new(0, false);
        let result = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT);
        assert!(matches!(result, Err(VmError::OutOfFrames)));
        assert_eq!(pool.alloc_calls(), 0);
        assert_pool_clean(&pool, "zero-capacity PML4 failure");
        failure_cases += 1;
    }

    // 3b. Failure at every early table-allocation stage of the first PE page:
    // capacities 1..=4 cover PML4 only, data-then-PDPT failure, partial
    // PDPT/PD allocation, and failure just before PT.
    for capacity in 1..=4usize {
        let pool = FramePool::new(capacity, false);
        let layout = PeLayout::new(capacity + 3);
        let mut vm = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT)
            .unwrap();
        vm.reserve(
            PE_BASE,
            layout.image_pages as u64 * PAGE_SIZE,
            VmKind::Image,
        )
        .unwrap();
        let before_vmas = vm.vmas().to_vec();
        let mut tlb = RecordingTlb::default();
        assert_eq!(
            vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut tlb),
            Err(VmError::OutOfFrames),
            "capacity {capacity}"
        );
        assert_eq!(vm.vmas(), before_vmas.as_slice());
        assert!(!vm.is_mapped(layout.header.va));
        assert_eq!(pool.live(), 1, "capacity {capacity}: only PML4 remains");
        assert_eq!(tlb.pages.len(), 0, "capacity {capacity}: nothing mapped");
        assert_eq!(tlb.flush_all_calls, 0);
        drop(vm);
        assert_pool_clean(&pool, &format!("table-stage failure cap {capacity}"));
        failure_cases += 1;
    }

    // 3c. Failure in the middle of committing the `.rdata` section after the
    // header and `.text` are already live.
    for (layout_variant, free_frames, use_drop) in [
        (20usize, 0usize, true),
        (21, 1, false),
        (22, 2, true),
        (23, 3, false),
    ] {
        let layout = PeLayout::new(layout_variant);
        let rdata_pages = layout.rdata.pages;
        let k = free_frames.min(rdata_pages - 1);
        let baseline_live = 4 + layout.header.pages + layout.text.pages;
        let pool = FramePool::new(baseline_live + k, false);
        let mut vm = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT)
            .unwrap();
        vm.reserve(
            PE_BASE,
            layout.image_pages as u64 * PAGE_SIZE,
            VmKind::Image,
        )
        .unwrap();
        let mut setup_tlb = RecordingTlb::default();
        vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut setup_tlb)
            .unwrap();
        vm.commit(
            layout.text.va,
            layout.text.len(),
            Prot::READ_EXECUTE,
            &mut setup_tlb,
        )
        .unwrap();
        assert_eq!(pool.live(), baseline_live);

        // Existing header/text mappings and their contents must survive the
        // failed rdata commit untouched.
        let mut existing_pages = Vec::new();
        for (span, prot) in layout.committed_spans()[..2].iter() {
            for page in 0..span.pages as u64 {
                let virt = span.va + page * PAGE_SIZE;
                existing_pages.push(DataPage {
                    virt,
                    phys: assert_mapping(&vm, &pool, virt, *prot),
                    prot: *prot,
                });
            }
        }
        let existing_phys: Vec<u64> = existing_pages.iter().map(|page| page.phys).collect();
        write_markers(&existing_pages, 1, layout_variant);
        let before_vmas = vm.vmas().to_vec();

        let alloc_before = pool.alloc_calls();
        let free_before = pool.free_calls();
        let mut tlb = RecordingTlb::default();
        let result = vm.commit(layout.rdata.va, layout.rdata.len(), Prot::READ, &mut tlb);
        assert_eq!(
            result,
            Err(VmError::OutOfFrames),
            "variant {layout_variant}, k={k}"
        );
        assert_eq!(vm.vmas(), before_vmas.as_slice(), "VMA unchanged after rollback");
        assert_eq!(
            pool.live(),
            baseline_live,
            "variance {layout_variant}, k={k}: rollback live"
        );
        assert_eq!(pool.alloc_calls() - alloc_before, k);
        assert_eq!(pool.free_calls() - free_before, k);

        for page in 0..rdata_pages as u64 {
            let virt = layout.rdata.va + page * PAGE_SIZE;
            assert!(!vm.is_mapped(virt), "{virt:#x} mapped after rollback");
            assert_eq!(vm.find_vma(virt).unwrap().state, VmState::Reserved);
        }
        assert_eq!(tlb.flush_all_calls, 0);
        let prefix: Vec<u64> = (0..k as u64)
            .map(|page| layout.rdata.va + page * PAGE_SIZE)
            .collect();
        let mut expected_flushes = prefix.clone();
        expected_flushes.extend_from_slice(&prefix);
        assert_eq!(tlb.pages, expected_flushes, "rollback TLB flush sequence");
        rollback_pages += k;

        for (index, old_phys) in existing_phys.iter().enumerate() {
            assert_eq!(
                assert_mapping(&vm, &pool, existing_pages[index].virt, existing_pages[index].prot),
                *old_phys,
                "existing mapping changed after rollback"
            );
        }
        assert!(check_markers(&existing_pages, 1, layout_variant));

        if use_drop {
            drop(vm);
        } else {
            let mut destroy_tlb = RecordingTlb::default();
            vm.destroy(&mut destroy_tlb).unwrap();
        }
        assert_pool_clean(
            &pool,
            &format!("rdata rollback variant {layout_variant} k {k}"),
        );
        failure_cases += 1;
    }

    // 3d. Failure in the middle of the 16-page stack commit after the whole
    // image and thunk are already committed.
    for (layout_variant, free_frames, use_drop) in [
        (7usize, 0usize, false),
        (8, 1, true),
        (9, 5, false),
        (10, 15, true),
    ] {
        let layout = PeLayout::new(layout_variant);
        let k = free_frames.min(STACK_PAGES - 1);
        let baseline_live = 4 + layout.image_pages + layout.thunk.pages;
        let pool = FramePool::new(baseline_live + k, false);
        let mut vm = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT)
            .unwrap();
        let mut setup_tlb = RecordingTlb::default();
        let stack = reserve_pe_regions(&mut vm, &layout).unwrap();
        vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut setup_tlb)
            .unwrap();
        vm.commit(
            layout.text.va,
            layout.text.len(),
            Prot::READ_EXECUTE,
            &mut setup_tlb,
        )
        .unwrap();
        vm.commit(layout.rdata.va, layout.rdata.len(), Prot::READ, &mut setup_tlb)
            .unwrap();
        vm.commit(
            layout.data.va,
            layout.data.len(),
            Prot::READ_WRITE,
            &mut setup_tlb,
        )
        .unwrap();
        vm.commit(
            layout.thunk.va,
            layout.thunk.len(),
            Prot::READ_EXECUTE,
            &mut setup_tlb,
        )
        .unwrap();
        assert_eq!(pool.live(), baseline_live);
        let before_vmas = vm.vmas().to_vec();

        let mut before_image_pages = Vec::new();
        for (span, prot) in layout.committed_spans()[..5].iter() {
            for page in 0..span.pages as u64 {
                let virt = span.va + page * PAGE_SIZE;
                before_image_pages.push(DataPage {
                    virt,
                    phys: assert_mapping(&vm, &pool, virt, *prot),
                    prot: *prot,
                });
            }
        }
        write_markers(&before_image_pages, 2, layout_variant);

        let alloc_before = pool.alloc_calls();
        let free_before = pool.free_calls();
        let mut tlb = RecordingTlb::default();
        let result = vm.commit_stack(&stack, &mut tlb);
        assert_eq!(
            result,
            Err(VmError::OutOfFrames),
            "stack failure variant {layout_variant}, k={k}"
        );
        assert_eq!(vm.vmas(), before_vmas.as_slice());
        assert_eq!(pool.live(), baseline_live);
        assert_eq!(pool.alloc_calls() - alloc_before, k);
        assert_eq!(pool.free_calls() - free_before, k);
        assert_eq!(vm.find_vma(layout.stack_guard.va).unwrap().state, VmState::Guard);
        assert_eq!(vm.find_vma(layout.stack_usable.va).unwrap().state, VmState::Reserved);
        assert!(!vm.is_mapped(layout.stack_guard.va));
        for page in 0..STACK_PAGES as u64 {
            let virt = layout.stack_usable.va + page * PAGE_SIZE;
            assert!(!vm.is_mapped(virt));
            assert_eq!(vm.find_vma(virt).unwrap().state, VmState::Reserved);
        }
        assert_eq!(tlb.flush_all_calls, 0);
        let prefix: Vec<u64> = (0..k as u64)
            .map(|page| layout.stack_usable.va + page * PAGE_SIZE)
            .collect();
        let mut expected_flushes = prefix.clone();
        expected_flushes.extend_from_slice(&prefix);
        assert_eq!(tlb.pages, expected_flushes, "stack rollback TLB sequence");
        assert!(check_markers(&before_image_pages, 2, layout_variant));
        rollback_pages += k;

        if use_drop {
            drop(vm);
        } else {
            let mut destroy_tlb = RecordingTlb::default();
            vm.destroy(&mut destroy_tlb).unwrap();
        }
        assert_pool_clean(
            &pool,
            &format!("stack rollback variant {layout_variant} k {k}"),
        );
        failure_cases += 1;
    }

    let elapsed = started.elapsed();
    println!(
        "[lifecycle] failures cases={} rollback_pages={} elapsed_ms={:.3} all_frames_returned=true",
        failure_cases,
        rollback_pages,
        elapsed.as_secs_f64() * 1000.0
    );
}

// ---------------------------------------------------------------------------
// 4. TLB hook regressions: ordering, rollback, release, destroy
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_tlb_hooks_order_pe_template() {
    let started = Instant::now();
    let layout = PeLayout::new(33);
    let pool = FramePool::new(128, true);
    let mut tlb = PoolTlb {
        pool: Arc::clone(&pool),
    };
    let mut vm = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT)
        .unwrap();
    pool.clear_events();

    // reserve is metadata-only: no allocations, frees or TLB events.
    let stack = reserve_pe_regions(&mut vm, &layout).unwrap();
    assert_eq!(vm.vma_count(), 3, "reserved image+thunk, guard, usable");
    assert!(pool.events().is_empty(), "reserve must not touch TLB/frames");

    // First commit allocates data and lower tables; the event stream ends in
    // exactly one flush for the mapped page.
    vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut tlb)
        .unwrap();
    let header_events = pool.events();
    assert_eq!(
        header_events
            .iter()
            .filter(|event| matches!(event, Event::Alloc(_)))
            .count(),
        4,
        "data + PDPT + PD + PT"
    );
    assert_eq!(
        header_events.last(),
        Some(&Event::FlushPage(layout.header.va))
    );
    assert!(!header_events.contains(&Event::FlushAll));
    assert!(!header_events.iter().any(|event| matches!(event, Event::Free(_))));
    pool.clear_events();

    // Commit remaining sections and stack: one flush per page, no flush_all.
    vm.commit(layout.text.va, layout.text.len(), Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    vm.commit(layout.rdata.va, layout.rdata.len(), Prot::READ, &mut tlb)
        .unwrap();
    vm.commit(layout.data.va, layout.data.len(), Prot::READ_WRITE, &mut tlb)
        .unwrap();
    vm.commit(layout.thunk.va, layout.thunk.len(), Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    vm.commit_stack(&stack, &mut tlb).unwrap();
    let pages = validate_full_pe(&vm, &pool, &layout);
    assert_eq!(pool.live(), layout.expected_live_frames());
    let commit_events = pool.events();
    let flushes: Vec<u64> = commit_events
        .iter()
        .filter_map(|event| match event {
            Event::FlushPage(virt) => Some(*virt),
            _ => None,
        })
        .collect();
    let mut expected = layout.expected_flush_pages();
    expected.retain(|virt| *virt != layout.header.va);
    assert_eq!(flushes, expected, "remaining commit flush order");
    assert!(!commit_events.contains(&Event::FlushAll));
    assert!(!commit_events.iter().any(|event| matches!(event, Event::Free(_))));

    // Committed release is rejected without emitting TLB/frame events.
    pool.clear_events();
    assert_eq!(
        vm.release(PE_BASE, layout.image_pages as u64 * PAGE_SIZE),
        Err(VmError::StillCommitted)
    );
    assert!(pool.events().is_empty(), "rejected release had side effects");

    // Decommit one middle section: exact event order is FlushPage(v), Free(p)
    // for every page, with no table frees (other sections share the PT).
    pool.clear_events();
    let text_pages: Vec<DataPage> = pages
        .iter()
        .copied()
        .filter(|page| page.virt >= layout.text.va && page.virt < layout.text.end())
        .collect();
    assert_eq!(text_pages.len(), layout.text.pages);
    vm.decommit(layout.text.va, layout.text.len(), &mut tlb)
        .unwrap();
    let mut expected_events = Vec::new();
    for page in &text_pages {
        expected_events.push(Event::FlushPage(page.virt));
        expected_events.push(Event::Free(page.phys));
    }
    assert_eq!(
        pool.events(),
        expected_events,
        "decommit interleaved flush-before-free order"
    );
    for page in &text_pages {
        assert!(!vm.is_mapped(page.virt));
        assert!(!pool.is_allocated(page.phys));
    }

    // Recommit the section: each new page is zeroed and flushed; no flush_all.
    pool.clear_events();
    vm.commit(layout.text.va, layout.text.len(), Prot::READ_EXECUTE, &mut tlb)
        .unwrap();
    let recommit_events = pool.events();
    let recommit_flushes: Vec<u64> = recommit_events
        .iter()
        .filter_map(|event| match event {
            Event::FlushPage(virt) => Some(*virt),
            _ => None,
        })
        .collect();
    let expected_text_virts: Vec<u64> = text_pages.iter().map(|page| page.virt).collect();
    assert_eq!(recommit_flushes, expected_text_virts);
    assert!(!recommit_events.contains(&Event::FlushAll));
    assert!(!recommit_events.iter().any(|event| matches!(event, Event::Free(_))));
    for page in &text_pages {
        let phys = assert_mapping(&vm, &pool, page.virt, Prot::READ_EXECUTE);
        assert_zero_frame(phys);
    }

    // Decommit the image as one multi-VMA range: exact per-page flush/free
    // pairs in ascending VA order.
    pool.clear_events();
    vm.decommit(PE_BASE, layout.image_pages as u64 * PAGE_SIZE, &mut tlb)
        .unwrap();
    let mut expected_image_events = Vec::new();
    for page in &pages {
        if page.virt < layout.data.end() {
            expected_image_events.push(Event::FlushPage(page.virt));
            expected_image_events.push(Event::Free(page.phys));
        }
    }
    assert_eq!(
        pool.events(),
        expected_image_events,
        "multi-VMA image decommit order"
    );

    // Decommit thunk: one flush/free pair.
    pool.clear_events();
    let thunk_page = *pages
        .iter()
        .find(|page| page.virt == layout.thunk.va)
        .unwrap();
    vm.decommit(layout.thunk.va, PAGE_SIZE, &mut tlb).unwrap();
    assert_eq!(
        pool.events(),
        vec![
            Event::FlushPage(thunk_page.virt),
            Event::Free(thunk_page.phys)
        ]
    );

    // Decommit stack usable: every data free is preceded by its flush; the
    // final unmap may free empty PT/PD/PDPT table frames first.
    pool.clear_events();
    let stack_pages: Vec<DataPage> = pages
        .iter()
        .copied()
        .filter(|page| page.virt >= layout.stack_usable.va)
        .collect();
    assert_eq!(stack_pages.len(), STACK_PAGES);
    vm.decommit(layout.stack_usable.va, layout.stack_usable.len(), &mut tlb)
        .unwrap();
    let stack_events = pool.events();
    for page in &stack_pages {
        let flush_index = stack_events
            .iter()
            .position(|event| *event == Event::FlushPage(page.virt))
            .expect("stack page flushed");
        let free_index = stack_events
            .iter()
            .position(|event| *event == Event::Free(page.phys))
            .expect("stack data frame freed");
        assert!(
            flush_index < free_index,
            "stack flush must precede data free: {stack_events:?}"
        );
    }
    assert!(!stack_events.contains(&Event::FlushAll));
    assert_eq!(pool.live(), 1, "only PML4 remains after decommit");
    for page in &pages {
        assert!(!vm.is_mapped(page.virt));
    }
    assert!(!vm.is_mapped(layout.stack_guard.va));

    // release must not emit any TLB/frame events.
    pool.clear_events();
    vm.release(PE_BASE, layout.image_pages as u64 * PAGE_SIZE)
        .unwrap();
    vm.release(layout.thunk.va, PAGE_SIZE).unwrap();
    vm.release(
        layout.stack_guard.va,
        (STACK_PAGES as u64 + 1) * PAGE_SIZE,
    )
    .unwrap();
    assert_eq!(vm.vma_count(), 0);
    assert!(pool.events().is_empty(), "release must not call TLB or free");
    assert_eq!(pool.live(), 1);

    // destroy of a fully decommitted space: flush_all strictly before PML4 free.
    let pml4 = vm.pml4_phys();
    pool.clear_events();
    vm.destroy(&mut tlb).unwrap();
    assert_eq!(
        pool.events(),
        vec![Event::FlushAll, Event::Free(pml4)],
        "empty destroy order"
    );
    assert_pool_clean(&pool, "first TLB regression VM");

    // Full committed destroy: filter out lower-table frees (which
    // AddressSpace::unmap_page performs before returning) and check that
    // every data frame is flushed before free, then FlushAll before PML4 free.
    let layout2 = PeLayout::new(34);
    let mut vm2 = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT)
        .unwrap();
    let pages2 = setup_full_pe(&mut vm2, &layout2, &mut tlb, &pool).unwrap();
    let pml4_2 = vm2.pml4_phys();
    let data_frames: HashSet<u64> = pages2.iter().map(|page| page.phys).collect();
    let live_frames = pool.live_frames();
    let table_frames: HashSet<u64> = live_frames
        .iter()
        .copied()
        .filter(|frame| !data_frames.contains(frame))
        .collect();
    assert_eq!(table_frames.len(), 4, "PML4 + PDPT + PD + PT");
    let lower_tables: HashSet<u64> = table_frames
        .iter()
        .copied()
        .filter(|frame| *frame != pml4_2)
        .collect();
    pool.clear_events();
    vm2.destroy(&mut tlb).unwrap();
    let destroy_events = pool.events();
    let raw_flushes: Vec<usize> = destroy_events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            Event::FlushPage(_) => Some(index),
            _ => None,
        })
        .collect();
    let raw_flush_all: Vec<usize> = destroy_events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| (*event == Event::FlushAll).then_some(index))
        .collect();
    let raw_pml4_free: Vec<usize> = destroy_events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| (*event == Event::Free(pml4_2)).then_some(index))
        .collect();
    assert_eq!(raw_flushes.len(), pages2.len());
    assert_eq!(raw_flush_all.len(), 1);
    assert_eq!(raw_pml4_free.len(), 1);
    assert!(raw_flush_all[0] < raw_pml4_free[0]);
    for page in &pages2 {
        let flush_index = destroy_events
            .iter()
            .position(|event| *event == Event::FlushPage(page.virt))
            .expect("data page flushed on destroy");
        let free_index = destroy_events
            .iter()
            .position(|event| *event == Event::Free(page.phys))
            .expect("data frame freed on destroy");
        assert!(
            flush_index < free_index,
            "destroy must flush {:#x} before freeing {:#x}: {destroy_events:?}",
            page.virt,
            page.phys
        );
    }
    let filtered: Vec<Event> = destroy_events
        .iter()
        .copied()
        .filter(|event| match event {
            Event::Free(frame) => !lower_tables.contains(frame),
            _ => true,
        })
        .collect();
    let mut expected_destroy = Vec::new();
    for page in &pages2 {
        expected_destroy.push(Event::FlushPage(page.virt));
        expected_destroy.push(Event::Free(page.phys));
    }
    expected_destroy.push(Event::FlushAll);
    expected_destroy.push(Event::Free(pml4_2));
    assert_eq!(
        filtered, expected_destroy,
        "destroy non-table event order (data flush/free, flush_all, PML4 free)"
    );
    assert_pool_clean(&pool, "second TLB regression VM");

    // Rollback TLB hooks: failed rdata commit after header+text are live.
    let layout3 = PeLayout::new(19);
    let k = 2usize.min(layout3.rdata.pages - 1);
    let baseline_live = 4 + layout3.header.pages + layout3.text.pages;
    let rollback_pool = FramePool::new(baseline_live + k, true);
    let mut rollback_tlb = PoolTlb {
        pool: Arc::clone(&rollback_pool),
    };
    let mut vm3 =
        ProcessVm::<PoolProvider>::with_config(rollback_pool.provider(), VmConfig::DEFAULT)
            .unwrap();
    vm3.reserve(
        PE_BASE,
        layout3.image_pages as u64 * PAGE_SIZE,
        VmKind::Image,
    )
    .unwrap();
    vm3.commit(layout3.header.va, layout3.header.len(), Prot::READ, &mut rollback_tlb)
        .unwrap();
    vm3.commit(
        layout3.text.va,
        layout3.text.len(),
        Prot::READ_EXECUTE,
        &mut rollback_tlb,
    )
    .unwrap();
    rollback_pool.clear_events();
    assert_eq!(
        vm3.commit(
            layout3.rdata.va,
            layout3.rdata.len(),
            Prot::READ,
            &mut rollback_tlb
        ),
        Err(VmError::OutOfFrames)
    );
    let rollback_events = rollback_pool.events();
    assert!(!rollback_events.contains(&Event::FlushAll));
    let data_alloc_frames: Vec<u64> = rollback_events
        .iter()
        .filter_map(|event| match event {
            Event::Alloc(frame) => Some(*frame),
            _ => None,
        })
        .collect();
    // Only data frames are allocated (tables already exist): exactly k.
    assert_eq!(data_alloc_frames.len(), k);
    for page in 0..k {
        let virt = layout3.rdata.va + page as u64 * PAGE_SIZE;
        let frame = data_alloc_frames[page];
        let flushes: Vec<usize> = rollback_events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| (*event == Event::FlushPage(virt)).then_some(index))
            .collect();
        let frees: Vec<usize> = rollback_events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| (*event == Event::Free(frame)).then_some(index))
            .collect();
        assert_eq!(flushes.len(), 2, "map flush + rollback unmap flush");
        assert_eq!(frees.len(), 1);
        assert!(
            frees[0] > flushes[1],
            "rollback freed data before unmap flush: {rollback_events:?}"
        );
    }
    assert_eq!(rollback_pool.live(), baseline_live);

    // Drop during partial initialization: cleanup uses NoTlbFlush, so it must
    // free every frame without adding TLB events.
    let flush_events_before_drop = rollback_pool
        .events()
        .iter()
        .filter(|event| matches!(event, Event::FlushPage(_) | Event::FlushAll))
        .count();
    drop(vm3);
    let after_drop = rollback_pool.events();
    let flush_events_after_drop = after_drop
        .iter()
        .filter(|event| matches!(event, Event::FlushPage(_) | Event::FlushAll))
        .count();
    assert_eq!(
        flush_events_before_drop, flush_events_after_drop,
        "Drop must not call TLB hooks"
    );
    assert_pool_clean(&rollback_pool, "rollback VM after partial drop");

    let elapsed = started.elapsed();
    println!(
        "[lifecycle] tlb_hooks vm1_events={} vm2_destroy_events={} rollback_events={} elapsed_ms={:.3}",
        expected_events.len() + expected_image_events.len() + 2,
        destroy_events.len(),
        rollback_events.len(),
        elapsed.as_secs_f64() * 1000.0
    );
}

// ---------------------------------------------------------------------------
// 5. Drop during partial initialization / failed setup
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_drop_during_partial_initialization() {
    let started = Instant::now();
    let mut cases = 0usize;
    let mut frames_returned = 0usize;
    let layout = PeLayout::new(24);

    // 5a. Newly created VM: only PML4 exists; drop frees it.
    {
        let pool = FramePool::new(8, true);
        let vm = ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT)
            .unwrap();
        assert_eq!(pool.live(), 1);
        drop(vm);
        assert_no_tlb_events_on_inactive_drop(&pool);
        assert_pool_clean(&pool, "drop fresh VM");
        cases += 1;
        frames_returned += 1;
    }

    // 5b. Reserved-only VM: reservations allocate no frames and drop frees PML4.
    {
        let pool = FramePool::new(8, true);
        let mut vm =
            ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT).unwrap();
        let _stack = reserve_pe_regions(&mut vm, &layout).unwrap();
        assert_eq!(pool.live(), 1);
        assert!(vm.vma_count() >= 2);
        drop(vm);
        assert_no_tlb_events_on_inactive_drop(&pool);
        assert_pool_clean(&pool, "drop reserved-only VM");
        cases += 1;
        frames_returned += 1;
    }

    // 5c. Header committed, then drop while the rest of the PE is still
    // uninitialized (no thunk, no stack commit).
    {
        let pool = FramePool::new(16, true);
        let mut vm =
            ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT).unwrap();
        let alloc_before = pool.alloc_calls();
        vm.reserve(
            PE_BASE,
            layout.image_pages as u64 * PAGE_SIZE,
            VmKind::Image,
        )
        .unwrap();
        let mut tlb = RecordingTlb::default();
        vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut tlb)
            .unwrap();
        assert_eq!(pool.live(), 5, "PML4 + data + PDPT + PD + PT");
        assert_eq!(tlb.pages, vec![layout.header.va]);
        let allocated_here = pool.alloc_calls() - alloc_before;
        drop(vm);
        assert_no_tlb_events_on_inactive_drop(&pool);
        assert_pool_clean(&pool, "drop after header only");
        assert_eq!(pool.alloc_calls() - alloc_before, allocated_here);
        cases += 1;
        frames_returned += allocated_here;
    }

    // 5d. Header + text committed, thunk and guard/usable stack reserved, but
    // stack guard commit attempted and rejected; drop must clean committed
    // pages/tables and ignore reserved/guard VMAs.
    {
        let pool = FramePool::new(32, true);
        let mut vm =
            ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT).unwrap();
        let mut tlb = RecordingTlb::default();
        let stack = reserve_pe_regions(&mut vm, &layout).unwrap();
        vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut tlb)
            .unwrap();
        vm.commit(
            layout.text.va,
            layout.text.len(),
            Prot::READ_EXECUTE,
            &mut tlb,
        )
        .unwrap();
        assert_eq!(
            vm.commit(
                stack.guard.start,
                stack.guard.len + stack.usable.len,
                Prot::READ_WRITE,
                &mut tlb
            ),
            Err(VmError::GuardPage)
        );
        let live_before = pool.live();
        assert_eq!(live_before, layout.expected_live_for_partial(1 + layout.text.pages));
        drop(vm);
        assert_no_tlb_events_on_inactive_drop(&pool);
        assert_pool_clean(&pool, "drop after partial image + guard error");
        cases += 1;
        frames_returned += live_before;
    }

    // 5e. Failed middle-of-allocation commit, then drop without teardown.
    {
        let k = 2usize.min(layout.rdata.pages - 1);
        let baseline_live = 4 + layout.header.pages + layout.text.pages;
        let pool = FramePool::new(baseline_live + k, true);
        let mut vm =
            ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT).unwrap();
        let mut tlb = RecordingTlb::default();
        vm.reserve(
            PE_BASE,
            layout.image_pages as u64 * PAGE_SIZE,
            VmKind::Image,
        )
        .unwrap();
        vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut tlb)
            .unwrap();
        vm.commit(
            layout.text.va,
            layout.text.len(),
            Prot::READ_EXECUTE,
            &mut tlb,
        )
        .unwrap();
        assert_eq!(
            vm.commit(layout.rdata.va, layout.rdata.len(), Prot::READ, &mut tlb),
            Err(VmError::OutOfFrames)
        );
        assert_eq!(pool.live(), baseline_live);
        drop(vm);
        assert_no_tlb_events_on_inactive_drop(&pool);
        assert_pool_clean(&pool, "drop after rollback");
        cases += 1;
        frames_returned += baseline_live;
    }

    // 5f. Stack commit fails in the middle after full image+thunk; drop.
    {
        let k = 3usize;
        let baseline_live = 4 + layout.image_pages + layout.thunk.pages;
        let pool = FramePool::new(baseline_live + k, true);
        let mut vm =
            ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT).unwrap();
        let mut tlb = RecordingTlb::default();
        let stack = reserve_pe_regions(&mut vm, &layout).unwrap();
        vm.commit(layout.header.va, layout.header.len(), Prot::READ, &mut tlb)
            .unwrap();
        vm.commit(
            layout.text.va,
            layout.text.len(),
            Prot::READ_EXECUTE,
            &mut tlb,
        )
        .unwrap();
        vm.commit(layout.rdata.va, layout.rdata.len(), Prot::READ, &mut tlb)
            .unwrap();
        vm.commit(layout.data.va, layout.data.len(), Prot::READ_WRITE, &mut tlb)
            .unwrap();
        vm.commit(layout.thunk.va, layout.thunk.len(), Prot::READ_EXECUTE, &mut tlb)
            .unwrap();
        assert_eq!(vm.commit_stack(&stack, &mut tlb), Err(VmError::OutOfFrames));
        assert_eq!(pool.live(), baseline_live);
        drop(vm);
        assert_no_tlb_events_on_inactive_drop(&pool);
        assert_pool_clean(&pool, "drop after stack rollback");
        cases += 1;
        frames_returned += baseline_live;
    }

    // 5g. Fully initialized PE dropped directly (implicit teardown).
    {
        let pool = FramePool::new(128, true);
        let mut vm =
            ProcessVm::<PoolProvider>::with_config(pool.provider(), VmConfig::DEFAULT).unwrap();
        let mut tlb = RecordingTlb::default();
        let pages = setup_full_pe(&mut vm, &layout, &mut tlb, &pool).unwrap();
        write_markers(&pages, 3, 0);
        let live_before = pool.live();
        assert_eq!(live_before, layout.expected_live_frames());
        drop(vm);
        assert_no_tlb_events_on_inactive_drop(&pool);
        assert_pool_clean(&pool, "drop fully initialized PE");
        cases += 1;
        frames_returned += live_before;
    }

    let elapsed = started.elapsed();
    println!(
        "[lifecycle] partial_drop cases={} frames_returned={} elapsed_ms={:.3} all_frames_returned=true no_tlb_on_drop=true",
        cases,
        frames_returned,
        elapsed.as_secs_f64() * 1000.0
    );
}

fn assert_no_tlb_events_on_inactive_drop(pool: &FramePool) {
    let events = pool.events();
    assert!(
        events
            .iter()
            .all(|event| matches!(event, Event::Alloc(_) | Event::Free(_))),
        "Drop must use NoTlbFlush and emit no TLB events: {events:?}"
    );
}

impl PeLayout {
    /// Live frames after partially committing a prefix of image data pages:
    /// 4 table frames + `committed_pages`.
    fn expected_live_for_partial(&self, committed_pages: usize) -> usize {
        4 + committed_pages
    }
}
