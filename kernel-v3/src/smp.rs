// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Kernel-side SMP discovery and work-routing foundation.
//!
//! This module is intentionally isolated from the legacy single-core
//! `kernel.rs`/`gui.rs` boot path. It consumes the pure `rustos_cpu::smp`
//! foundation and existing `rustos_drivers::acpi` RSDP/SDT helpers, then
//! exposes a small manager the integrator can own after the CPU/APIC bring-up
//! is wired. Discovery reads ACPI through a caller-supplied physical-memory
//! callback so it can run while the firmware/early identity map is active and
//! is fully host-testable with a synthetic memory image.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU64, Ordering};

use rustos_cpu::smp::ap::{ApBootParams, ApStartup, ApicIpiSender, IpiSender};
use rustos_cpu::smp::apic::{
    apic_base, read_msr, startup_vector, write_msr, IpiMode, LocalApic, LAPIC_EOI, LAPIC_ID,
    X2APIC_MSR_EOI, X2APIC_MSR_ID,
};
use rustos_cpu::smp::percpu::{CpuLifecycle, PerCpuTables};
use rustos_cpu::smp::sched::SmpScheduler;
use rustos_cpu::smp::sync::SpinLock;
use rustos_cpu::smp::tlb::TlbShootdown;
use rustos_cpu::smp::topology::{CpuTopology, Madt, MadtError, TopologyError};
use rustos_cpu::smp::trampoline::{
    install_trampoline, signal_ap_failed, signal_ap_online, ApBootBlock, ApEntry,
    TRAMPOLINE_PAGE_SIZE,
};
use rustos_cpu::smp::work::SmpCoordinator;
use rustos_cpu::smp::{WorkItem, MAX_CPUS};
use rustos_drivers::acpi::{self, Rsdp};
use core::arch::naked_asm;

/// Maximum root table (RSDT/XSDT) size copied into the fixed boot buffer.
pub const MAX_ROOT_BYTES: usize = 4096;
/// Maximum MADT size copied into the fixed boot buffer.
pub const MAX_MADT_BYTES: usize = 8192;
/// Maximum root-table pointers inspected during discovery.
pub const MAX_ROOT_ENTRIES: usize = 64;
/// Inline work-queue capacity exposed by [`SmpManager`].
pub const WORK_QUEUE_CAPACITY: usize = 128;
/// Spurious vector used when bringing up each AP local APIC.
pub const SMP_SPURIOUS_VECTOR: u8 = 0xFF;
/// Reschedule IPI vector (handler acknowledges EOI; task switching is wired
/// separately by the per-CPU scheduler integration).
pub const SMP_RESCHED_VECTOR: u8 = 0xFC;
/// TLB shootdown IPI vector; must match `rustos_cpu::smp::TLB_SHOOTDOWN_VECTOR`.
pub const SMP_TLB_VECTOR: u8 = rustos_cpu::smp::TLB_SHOOTDOWN_VECTOR;
/// Per-CPU LAPIC timer vector.
pub const SMP_TIMER_VECTOR: u8 = 0xFE;
/// Initial LAPIC timer count (uncalibrated; periodic wakeup/probe only).
pub const SMP_LAPIC_TIMER_INITIAL: u32 = 10_000_000;

static AP_PER_CPU_TABLES: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static AP_WORKER_ENTRY: SpinLock<Option<ApEntry>> = SpinLock::new(None);
static BSP_APIC_HANDLE: SpinLock<Option<LocalApic>> = SpinLock::new(None);
static SMP_TLB: TlbShootdown = TlbShootdown::new();
static SMP_SCHEDULER: SmpScheduler<32> = SmpScheduler::new();
static MANAGER_PTR: AtomicU64 = AtomicU64::new(0);
static PROBE_JOBS: AtomicU64 = AtomicU64::new(0);

struct SyncUninit<T> {
    value: UnsafeCell<MaybeUninit<T>>,
}

// SAFETY: `MANAGER_STORAGE`/`AP_STARTUPS` are written once during single-core
// boot before APs start, then only read from APs/ISRs.
unsafe impl<T> Sync for SyncUninit<T> {}

impl<T> SyncUninit<T> {
    const fn new() -> Self {
        Self {
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }
}

static MANAGER_STORAGE: SyncUninit<SmpManager> = SyncUninit::new();
static AP_STARTUPS: [SyncUninit<ApStartup>; MAX_CPUS] = [const { SyncUninit::new() }; MAX_CPUS];

/// Return the installed global SMP manager, if bring-up ran.
pub fn global_manager() -> Option<&'static SmpManager> {
    let pointer = MANAGER_PTR.load(Ordering::Acquire);
    (pointer != 0).then(|| {
        // SAFETY: pointer is published only after `MANAGER_STORAGE` was written.
        unsafe { &*(pointer as usize as *const SmpManager) }
    })
}

/// Install the single global `SmpManager` in static storage.
pub fn install_manager(manager: SmpManager) -> &'static SmpManager {
    if let Some(existing) = global_manager() {
        return existing;
    }
    // SAFETY: single-threaded early boot; the cell is written before publication.
    unsafe {
        let slot = MANAGER_STORAGE.value.get();
        (*slot).write(manager);
        let stored = (*slot).assume_init_ref();
        MANAGER_PTR.store(stored as *const SmpManager as usize as u64, Ordering::Release);
        stored
    }
}

/// Register the prepared per-CPU GDT/TSS/IDT block for one AP. The caller must
/// keep the `PerCpuTables` alive for as long as the AP is online.
pub fn register_ap_tables(cpu_index: usize, tables: *const PerCpuTables) -> Result<(), ()> {
    if cpu_index == 0 || cpu_index >= MAX_CPUS || tables.is_null() {
        return Err(());
    }
    AP_PER_CPU_TABLES[cpu_index].store(tables as usize as u64, Ordering::Release);
    Ok(())
}

pub fn ap_tables(cpu_index: usize) -> Option<*const PerCpuTables> {
    if cpu_index == 0 || cpu_index >= MAX_CPUS {
        return None;
    }
    let address = AP_PER_CPU_TABLES[cpu_index].load(Ordering::Acquire);
    (address != 0).then_some(address as usize as *const PerCpuTables)
}

pub fn clear_ap_tables(cpu_index: usize) -> Option<*const PerCpuTables> {
    if cpu_index == 0 || cpu_index >= MAX_CPUS {
        return None;
    }
    let address = AP_PER_CPU_TABLES[cpu_index].swap(0, Ordering::AcqRel);
    (address != 0).then_some(address as usize as *const PerCpuTables)
}

/// Install the optional AP worker entry called after the AP is online.
pub fn set_ap_worker_entry(entry: ApEntry) {
    *AP_WORKER_ENTRY.lock() = Some(entry);
}

pub fn clear_ap_worker_entry() {
    *AP_WORKER_ENTRY.lock() = None;
}

/// Global TLB shootdown state; the release integration must add a gate for
/// `rustos_cpu::smp::TLB_SHOOTDOWN_VECTOR` whose handler calls [`handle_tlb_ipi`].
pub fn tlb_shootdown() -> &'static TlbShootdown {
    &SMP_TLB
}

pub fn handle_tlb_ipi(cpu_index: usize) -> bool {
    SMP_TLB.handle_ipi(cpu_index)
}

/// Global per-CPU scheduler; timer/reschedule handlers call `on_timer_irq`.
pub fn scheduler() -> &'static SmpScheduler<32> {
    &SMP_SCHEDULER
}

pub fn on_timer_irq(cpu_index: usize) -> bool {
    SMP_SCHEDULER.on_tick(cpu_index)
}

/// Rust AP entry called by `smp_trampoline` after CR3/GDT/stack setup.
///
/// Loads the registered per-CPU GDT/TSS/IDT, initializes the local APIC, then
/// publishes the startup handshake and optionally transfers control to the
/// registered worker entry. With no worker registered the AP parks with
/// interrupts still disabled (the safe state for an unconfigured AP).
pub extern "C" fn ap_entry(block: *const ApBootBlock) -> ! {
    if block.is_null() {
        ap_park();
    }
    // SAFETY: the trampoline passes a live block in the identity-mapped low page.
    let cpu_index = unsafe { (*block).cpu_index } as usize;
    if cpu_index == 0 || cpu_index >= MAX_CPUS {
        // SAFETY: non-null block validated above.
        unsafe { signal_ap_failed(block, 1) };
        ap_park();
    }
    let tables = AP_PER_CPU_TABLES[cpu_index].load(Ordering::Acquire) as usize
        as *const PerCpuTables;
    if tables.is_null() {
        // SAFETY: non-null block validated above.
        unsafe { signal_ap_failed(block, 2) };
        ap_park();
    }
    // SAFETY: registered table block is stable and this CPU now owns it while
    // interrupts are still disabled by the trampoline.
    unsafe { (&*tables).load() };
    // SAFETY: ring 0 AP entry, interrupts disabled, APIC MMIO/x2APIC available
    // (mapping is an integration requirement documented in SMP-PLAN.md).
    match unsafe { LocalApic::init_xapic(SMP_SPURIOUS_VECTOR) } {
        Ok(_apic) => {
            // Work is delivered by fixed reschedule IPIs from the submitting
            // CPU. Do not arm a periodic AP timer here: an idle AP should sit
            // in HLT, not wake thousands of times per second to poll an empty
            // queue and burn host CPU.
            // SAFETY: startup record pointer belongs to the live boot block.
            unsafe { signal_ap_online(block) };
            // Direct AP-side work item proves this CPU executed real Rust code
            // before the polling worker loop takes shared jobs.
            probe_job(cpu_index);
        }
        Err(_) => {
            // SAFETY: startup record pointer belongs to the live boot block.
            unsafe { signal_ap_failed(block, 3) };
            ap_park();
        }
    }
    let worker = *AP_WORKER_ENTRY.lock();
    if let Some(entry) = worker {
        // Per-CPU IDT is loaded; enable IPIs/timer before entering worker loop.
        // SAFETY: ring 0, valid IDT gates installed by boot integration.
        unsafe { core::arch::asm!("sti", options(nostack)) };
        entry(block);
    }
    ap_park()
}

fn ap_park() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// Default AP worker entry: drains `SmpManager` jobs and sleeps with HLT
/// when idle. The `cli`/`sti; hlt` sequence closes the classic lost-wakeup
/// race with a concurrent submit+IPI from another CPU (`sti` shadows
/// interrupts until after `hlt`, so a pending IPI wakes the CPU immediately).
pub extern "C" fn ap_worker_entry(block: *const ApBootBlock) -> ! {
    if block.is_null() {
        ap_park();
    }
    // SAFETY: non-null boot block from trampoline.
    let cpu_index = unsafe { (*block).cpu_index } as usize;
    if let Some(manager) = global_manager() {
        loop {
            // Block local interrupts while probing the shared queue so an IPI
            // cannot be lost between the empty check and HLT below.
            // SAFETY: ring 0, called on an AP with a valid per-CPU IDT.
            unsafe { core::arch::asm!("cli", options(nostack, preserves_flags)) };
            if let Some(item) = manager.coordinator.take_job() {
                // Workers may need timer/IRQ preemption while executing.
                // SAFETY: same ring-0 AP context.
                unsafe { core::arch::asm!("sti", options(nostack, preserves_flags)) };
                item.run();
                manager.coordinator.record_completion(cpu_index);
                continue;
            }
            // "sti; hlt" is an interrupt-shadow pair: an IPI that arrives
            // after the empty check but before HLT still wakes this CPU.
            // SAFETY: IF is restored before halting; the timer/IPI gates do
            // not require a return value here.
            unsafe {
                core::arch::asm!("sti", "hlt", options(nostack, preserves_flags));
            }
        }
    } else {
        ap_park()
    }
}

/// Wake every online AP worker after a job is submitted to the shared queue.
/// Fixed-delivery IPIs are idempotent while the target is in HLT or already
/// running: the reschedule stub only acknowledges EOI and returns.
fn wake_ap_workers(manager: &SmpManager, bsp_apic: &LocalApic) {
    let count = manager.topology.cpu_count();
    for cpu_index in 1..count {
        if !manager.coordinator.is_online(cpu_index) {
            continue;
        }
        let Some(cpu) = manager.topology.cpu(cpu_index) else {
            continue;
        };
        let _ = bsp_apic.send_ipi(cpu.apic_id, IpiMode::Fixed, SMP_RESCHED_VECTOR);
    }
}

/// True once at least one AP has completed the bring-up handshake.
pub fn ap_workers_available() -> bool {
    global_manager()
        .map(|manager| manager.online_count() > 1)
        .unwrap_or(false)
}

/// Submit one kernel job to the shared SMP work queue and IPI-wake online APs.
///
/// Returns `false` when no AP worker is online or the bounded queue is full;
/// callers keep a single-core fallback for those cases.
pub fn submit_work(item: WorkItem) -> bool {
    let Some(manager) = global_manager() else {
        return false;
    };
    if manager.online_count() <= 1 {
        return false;
    }
    if manager.submit(item).is_err() {
        return false;
    }
    if let Some(apic) = *BSP_APIC_HANDLE.lock() {
        wake_ap_workers(manager, &apic);
    }
    true
}

fn probe_job(_arg: usize) {
    PROBE_JOBS.fetch_add(1, Ordering::Relaxed);
}

pub fn probe_jobs_done() -> u64 {
    PROBE_JOBS.load(Ordering::Acquire)
}

fn current_cpu_index() -> Option<usize> {
    let manager = global_manager()?;
    // SAFETY: ring 0; IA32_APIC_BASE/APIC ID read.
    let (x2apic, base) = unsafe { apic_base() };
    let apic_id = if x2apic {
        // SAFETY: x2APIC enabled in IA32_APIC_BASE.
        unsafe { read_msr(X2APIC_MSR_ID) as u32 }
    } else {
        // SAFETY: caller identity-maps the local APIC page.
        unsafe { core::ptr::read_volatile((base + u64::from(LAPIC_ID)) as *const u32) >> 24 }
    };
    manager.topology.index_of_apic_id(apic_id)
}

fn eoi_current_apic() {
    // SAFETY: ring 0; writes the current local APIC EOI register.
    let (x2apic, base) = unsafe { apic_base() };
    if x2apic {
        // SAFETY: x2APIC enabled.
        unsafe { write_msr(X2APIC_MSR_EOI, 0) };
    } else {
        // SAFETY: caller identity-maps the local APIC page.
        unsafe {
            core::ptr::write_volatile((base + u64::from(LAPIC_EOI)) as *mut u32, 0);
        }
    }
}

extern "sysv64" fn irq_resched_body() {
    eoi_current_apic();
}

extern "sysv64" fn irq_tlb_body() {
    if let Some(cpu_index) = current_cpu_index() {
        let _ = SMP_TLB.handle_ipi(cpu_index);
    }
    eoi_current_apic();
}

extern "sysv64" fn irq_timer_body() {
    if let Some(cpu_index) = current_cpu_index() {
        let _ = SMP_SCHEDULER.on_tick(cpu_index);
    }
    eoi_current_apic();
}

#[unsafe(naked)]
pub unsafe extern "C" fn irq_resched() {
    naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push rbx",
        "cld",
        "mov rbx, rsp",
        "and rsp, -16",
        "sub rsp, 512",
        "fxsave64 [rsp]",
        "call {handler}",
        "fxrstor64 [rsp]",
        "mov rsp, rbx",
        "pop rbx",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "iretq",
        handler = sym irq_resched_body,
    );
}

#[unsafe(naked)]
pub unsafe extern "C" fn irq_tlb() {
    naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push rbx",
        "cld",
        "mov rbx, rsp",
        "and rsp, -16",
        "sub rsp, 512",
        "fxsave64 [rsp]",
        "call {handler}",
        "fxrstor64 [rsp]",
        "mov rsp, rbx",
        "pop rbx",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "iretq",
        handler = sym irq_tlb_body,
    );
}

#[unsafe(naked)]
pub unsafe extern "C" fn irq_timer() {
    naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push rbx",
        "cld",
        "mov rbx, rsp",
        "and rsp, -16",
        "sub rsp, 512",
        "fxsave64 [rsp]",
        "call {handler}",
        "fxrstor64 [rsp]",
        "mov rsp, rbx",
        "pop rbx",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "iretq",
        handler = sym irq_timer_body,
    );
}

#[unsafe(naked)]
pub unsafe extern "C" fn irq_spurious() {
    naked_asm!("iretq");
}

/// `(vector, handler)` pairs to install into the BSP IDT before per-CPU IDT
/// copies are captured. Spurious interrupts need no EOI; other handlers do.
pub fn gate_handlers() -> [(u8, u64); 4] {
    [
        (SMP_RESCHED_VECTOR, irq_resched as *const () as usize as u64),
        (SMP_TLB_VECTOR, irq_tlb as *const () as usize as u64),
        (SMP_TIMER_VECTOR, irq_timer as *const () as usize as u64),
        (SMP_SPURIOUS_VECTOR, irq_spurious as *const () as usize as u64),
    ]
}

/// Failure modes of early SMP discovery/config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmpError {
    NoRsdp,
    BadRootTable,
    NoMadt,
    MadtTooLarge,
    Madt(MadtError),
    Topology(TopologyError),
    NoIoApic,
    NotInitialized,
}

impl From<MadtError> for SmpError {
    fn from(error: MadtError) -> Self {
        Self::Madt(error)
    }
}

fn read_into(
    read: &mut impl FnMut(u64, &mut [u8]) -> bool,
    address: u64,
    out: &mut [u8],
) -> bool {
    if address == 0 || address.checked_add(out.len() as u64).is_none() {
        return false;
    }
    read(address, out)
}

fn parse_rsdp_at(read: &mut impl FnMut(u64, &mut [u8]) -> bool, address: u64) -> Option<Rsdp> {
    let mut bytes = [0u8; 36];
    if !read_into(&mut *read, address, &mut bytes[..20]) {
        return None;
    }
    if &bytes[0..8] != &b"RSD PTR "[..] {
        return None;
    }
    let revision = bytes[15];
    let len = if revision >= 2 {
        if !read_into(&mut *read, address + 20, &mut bytes[20..36]) {
            return None;
        }
        36
    } else {
        20
    };
    acpi::parse_rsdp(&bytes[..len])
}

fn find_rsdp(
    read: &mut impl FnMut(u64, &mut [u8]) -> bool,
    hint: u64,
) -> Option<(u64, Rsdp)> {
    if hint != 0 {
        if let Some(rsdp) = parse_rsdp_at(&mut *read, hint) {
            return Some((hint, rsdp));
        }
    }
    let mut ebda_bytes = [0u8; 2];
    let windows = {
        let mut ebda = 0u64;
        if read_into(&mut *read, 0x40e, &mut ebda_bytes) {
            let segment = u16::from_le_bytes(ebda_bytes) as u64;
            if (0x8_0000..0xA_0000).contains(&(segment << 4)) {
                ebda = segment << 4;
            }
        }
        if ebda != 0 {
            [Some((ebda, ebda + 1024)), Some((0xE_0000, 0x10_0000))]
        } else {
            [None, Some((0xE_0000, 0x10_0000))]
        }
    };
    for window in windows.into_iter().flatten() {
        let mut address = window.0 & !0xF;
        while address + 20 <= window.1 {
            if let Some(rsdp) = parse_rsdp_at(&mut *read, address) {
                return Some((address, rsdp));
            }
            address += 16;
        }
    }
    None
}

fn read_root_table(
    read: &mut impl FnMut(u64, &mut [u8]) -> bool,
    address: u64,
    xsdt: bool,
    buffer: &mut [u8; MAX_ROOT_BYTES],
) -> Result<usize, SmpError> {
    if address == 0 {
        return Err(SmpError::BadRootTable);
    }
    let mut header = [0u8; 36];
    if !read_into(&mut *read, address, &mut header) {
        return Err(SmpError::BadRootTable);
    }
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let expected: &[u8; 4] = if xsdt { b"XSDT" } else { b"RSDT" };
    if &header[0..4] != &expected[..] || length < 36 || length > MAX_ROOT_BYTES {
        return Err(SmpError::BadRootTable);
    }
    buffer[..36].copy_from_slice(&header);
    if length > 36 && !read_into(&mut *read, address + 36, &mut buffer[36..length]) {
        return Err(SmpError::BadRootTable);
    }
    if acpi::validate_sdt_table(&buffer[..length]).is_none() {
        return Err(SmpError::BadRootTable);
    }
    Ok(length)
}

fn scan_root_for_madt(
    read: &mut impl FnMut(u64, &mut [u8]) -> bool,
    root_address: u64,
    xsdt: bool,
) -> Result<Option<Madt>, SmpError> {
    let mut root = [0u8; MAX_ROOT_BYTES];
    let root_len = read_root_table(&mut *read, root_address, xsdt, &mut root)?;
    let mut entries = [0u64; MAX_ROOT_ENTRIES];
    let (total, stored) = acpi::enumerate_root_entries(&root[..root_len], &mut entries)
        .map_err(|_| SmpError::BadRootTable)?;
    if total > stored {
        // Refuse to silently miss a MADT that lives after the bounded
        // root-entry buffer.
        return Err(SmpError::BadRootTable);
    }
    for entry in &entries[..stored] {
        if *entry == 0 {
            continue;
        }
        let mut header = [0u8; 36];
        if !read_into(&mut *read, *entry, &mut header) {
            continue;
        }
        if &header[0..4] != &b"APIC"[..] {
            continue;
        }
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if length < 44 || length > MAX_MADT_BYTES {
            if length > MAX_MADT_BYTES {
                return Err(SmpError::MadtTooLarge);
            }
            continue;
        }
        let mut madt_bytes = [0u8; MAX_MADT_BYTES];
        madt_bytes[..36].copy_from_slice(&header);
        let Some(payload_address) = (*entry).checked_add(36) else {
            continue;
        };
        if length > 36 && !read_into(&mut *read, payload_address, &mut madt_bytes[36..length]) {
            continue;
        }
        return Madt::parse_madt(&madt_bytes[..length])
            .map(Some)
            .map_err(SmpError::Madt);
    }
    Ok(None)
}

/// Discover the ACPI MADT table through a physical-memory reader.
///
/// `read(address, out)` must copy `out.len()` bytes from physical address
/// `address` and return `false` if any byte is inaccessible. The callback is
/// used only for bounded reads (36-byte headers, <=4 KiB root table and
/// <=8 KiB MADT); no heap allocation or MMIO is performed.
pub fn discover_madt(
    mut read: impl FnMut(u64, &mut [u8]) -> bool,
    rsdp_hint: u64,
) -> Result<Madt, SmpError> {
    let (_, rsdp) = find_rsdp(&mut read, rsdp_hint).ok_or(SmpError::NoRsdp)?;
    if rsdp.xsdt_address.is_none() && rsdp.rsdt_address.is_none() {
        return Err(SmpError::BadRootTable);
    }
    let mut last_error = None;
    if let Some(xsdt_address) = rsdp.xsdt_address {
        match scan_root_for_madt(&mut read, xsdt_address, true) {
            Ok(Some(madt)) => return Ok(madt),
            Ok(None) => {}
            Err(error) => last_error = Some(error),
        }
    }
    if let Some(rsdt_address) = rsdp.rsdt_address {
        match scan_root_for_madt(&mut read, u64::from(rsdt_address), false) {
            Ok(Some(madt)) => return Ok(madt),
            Ok(None) => {}
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or(SmpError::NoMadt))
}

/// Kernel SMP manager: immutable topology, online CPU records and work queue.
pub struct SmpManager {
    pub madt: Madt,
    pub topology: CpuTopology,
    pub coordinator: SmpCoordinator<WORK_QUEUE_CAPACITY>,
}

impl SmpManager {
    pub fn from_madt(madt: Madt, bsp_apic_id: u32) -> Result<Self, SmpError> {
        let topology = CpuTopology::from_madt(&madt, bsp_apic_id).map_err(SmpError::Topology)?;
        let coordinator = SmpCoordinator::new(topology);
        Ok(Self {
            madt,
            topology,
            coordinator,
        })
    }

    pub fn discover(
        read: impl FnMut(u64, &mut [u8]) -> bool,
        rsdp_hint: u64,
        bsp_apic_id: u32,
    ) -> Result<Self, SmpError> {
        let madt = discover_madt(read, rsdp_hint)?;
        Self::from_madt(madt, bsp_apic_id)
    }

    pub fn cpu_count(&self) -> usize {
        self.topology.cpu_count()
    }

    pub fn ap_count(&self) -> usize {
        self.topology.ap_count()
    }

    pub fn online_count(&self) -> usize {
        self.coordinator.online_count()
    }

    pub fn mark_bsp_online(&self, now_ns: u64) -> Result<(), ()> {
        self.coordinator.register_bsp(now_ns)
    }

    pub fn mark_ap_online(&self, cpu_index: usize, now_ns: u64) -> Result<(), ()> {
        self.coordinator.register_online_ap(cpu_index, now_ns)
    }

    pub fn submit(&self, item: WorkItem) -> Result<(), WorkItem> {
        self.coordinator.submit(item)
    }

    /// Execute at most one queued job on behalf of an online AP worker.
    pub fn run_one_job(&self, cpu_index: usize) -> bool {
        if !self.coordinator.is_online(cpu_index) {
            return false;
        }
        let Some(item) = self.coordinator.take_job() else {
            return false;
        };
        item.run();
        self.coordinator.record_completion(cpu_index)
    }

    pub fn pending_jobs(&self) -> usize {
        self.coordinator.pending_jobs()
    }

    pub fn set_cpu_state(&self, cpu_index: usize, state: CpuLifecycle) -> bool {
        self.coordinator.set_state(cpu_index, state)
    }

    /// Return the first online AP index, useful for a minimal worker loop.
    pub fn first_online_ap(&self) -> Option<usize> {
        (1..self.topology.cpu_count()).find(|cpu| self.coordinator.is_online(*cpu))
    }

    /// Number of online CPUs (including the BSP).
    pub fn active_cpus(&self) -> usize {
        self.online_count()
    }

    pub fn work_done(&self, cpu_index: usize) -> Option<u64> {
        self.coordinator.work_done(cpu_index)
    }

    /// Minimal AP worker loop: drain queued jobs for an online CPU and invoke
    /// `idle` when the queue is empty. The caller owns interrupt/APIC setup
    /// and the `idle` implementation (typically `hlt` with IRQs enabled).
    pub fn run_worker_loop(&self, cpu_index: usize, mut idle: impl FnMut()) -> ! {
        loop {
            if self.run_one_job(cpu_index) {
                core::hint::spin_loop();
            } else {
                idle();
            }
        }
    }
}

const PHYS_ACPI_LIMIT: u64 = 0x1_0000_0000;

/// Read ACPI tables through the firmware identity map. Must be called before
/// `vm::init` switches away from firmware page tables.
///
/// # Safety
/// Ring 0, physical memory below 4 GiB is identity mapped and readable.
pub unsafe fn discover_madt_identity(rsdp_hint: u64) -> Result<Madt, SmpError> {
    discover_madt(
        |address, out| {
            // SAFETY: bounded identity-mapped physical read; caller contract.
            unsafe { read_physical_identity(address, out) }
        },
        rsdp_hint,
    )
}

unsafe fn read_physical_identity(address: u64, out: &mut [u8]) -> bool {
    if address == 0 {
        return false;
    }
    let Some(end) = address.checked_add(out.len() as u64) else {
        return false;
    };
    if end > PHYS_ACPI_LIMIT {
        return false;
    }
    for (index, byte) in out.iter_mut().enumerate() {
        // SAFETY: volatile byte read from identity-mapped physical address.
        *byte = unsafe { core::ptr::read_volatile((address + index as u64) as *const u8) };
    }
    true
}

/// First working AP bring-up slice: discover topology/manager, allocate
/// per-CPU tables/stacks, install the low-page trampoline, run INIT-SIPI-SIPI
/// through the local APIC and wait for each AP's `ap_entry` handshake. One
/// probe work item per online AP proves the per-CPU worker loop executes real
/// jobs; BSP remains free to continue boot/GUI.
///
/// # Safety
/// Ring 0, interrupts disabled, after `vm::init` (identity map of RAM), before
/// the scheduler/GUI starts. `trampoline_page` must be a reserved identity-
/// mapped page < 1 MiB. `alloc_frames(n)` must return n contiguous free frames
/// that are identity-mapped and stay allocated forever. Gate handlers from
/// [`gate_handlers`] must already be installed in the BSP IDT.
pub unsafe fn bring_up_aps<F>(
    madt: Madt,
    bsp_apic_id: u32,
    trampoline_page: u64,
    paging_root: u64,
    mut alloc_frames: F,
) -> Result<&'static SmpManager, SmpError>
where
    F: FnMut(usize) -> Option<u64>,
{
    let _ = startup_vector(trampoline_page).map_err(|_| SmpError::NotInitialized)?;
    let manager = install_manager(SmpManager::from_madt(madt, bsp_apic_id)?);
    rustos_console::serial_println!(
        "[smp] begin cpus={} aps={} bsp_apic_id={}",
        manager.cpu_count(),
        manager.ap_count(),
        bsp_apic_id
    );
    if manager.mark_bsp_online(0).is_err() {
        return Err(SmpError::NotInitialized);
    }
    // SAFETY: ring 0, IDT + spurious gate installed before this call.
    let bsp_apic = unsafe { LocalApic::init_xapic(SMP_SPURIOUS_VECTOR) }
        .map_err(|_| SmpError::NotInitialized)?;
    *BSP_APIC_HANDLE.lock() = Some(bsp_apic);
    rustos_console::serial_println!("[smp] BSP local APIC enabled");
    set_ap_worker_entry(ap_worker_entry);

    // SAFETY: caller reserved this low page and it is identity mapped in the
    // active kernel PML4; SIPI requires a page < 1 MiB.
    let page = unsafe {
        core::slice::from_raw_parts_mut(
            trampoline_page as usize as *mut u8,
            TRAMPOLINE_PAGE_SIZE,
        )
    };
    let cpu_count = manager.topology.cpu_count();
    let mut probe_submitted = 0u64;

    for cpu_index in 1..cpu_count {
        let Some(cpu) = manager.topology.cpu(cpu_index) else {
            continue;
        };
        // 2 pages tables (4.2 KiB used) + 16 pages kernel stack + 4 pages IST1.
        let Some(block_addr) = alloc_frames(22) else {
            let _ = manager.set_cpu_state(cpu_index, CpuLifecycle::Failed);
            continue;
        };
        rustos_console::serial_println!(
            "[smp] AP{} allocated tables/stacks at {:#x} apic_id={}",
            cpu_index,
            block_addr,
            cpu.apic_id
        );
        let tables_addr = block_addr;
        let stack_base = block_addr + 2 * 4096;
        let df_base = block_addr + 18 * 4096;
        let stack_top = stack_base + 16 * 4096;
        let df_top = df_base + 4 * 4096;

        let tables = tables_addr as usize as *mut PerCpuTables;
        // SAFETY: freshly allocated contiguous frames, identity mapped and
        // reserved for the lifetime of the online CPU.
        unsafe {
            core::ptr::write(tables, PerCpuTables::new());
            (&mut *tables).prepare(stack_top, df_top);
        }
        if register_ap_tables(cpu_index, tables).is_err() {
            let _ = manager.set_cpu_state(cpu_index, CpuLifecycle::Failed);
            continue;
        }

        // SAFETY: static per-CPU startup slot; written before AP is started.
        let startup = unsafe {
            let slot = AP_STARTUPS[cpu_index].value.get();
            (*slot).write(ApStartup::new(cpu_index, cpu.apic_id, bsp_apic_id));
            (*slot).assume_init_ref()
        };
        let params = ApBootParams {
            cpu_index,
            apic_id: cpu.apic_id,
            trampoline_page,
            kernel_stack_top: stack_top,
            paging_root,
        };
        let block = match ApBootBlock::from_params(
            &params,
            ap_entry,
            startup as *const ApStartup as usize as u64,
        ) {
            Ok(block) => block,
            Err(_) => {
                let _ = manager.set_cpu_state(cpu_index, CpuLifecycle::Failed);
                continue;
            }
        };
        if install_trampoline(&mut page[..], trampoline_page, &block).is_err() {
            let _ = manager.set_cpu_state(cpu_index, CpuLifecycle::Failed);
            continue;
        }
        rustos_console::serial_println!("[smp] AP{} trampoline installed", cpu_index);

        let inner = ApicIpiSender::new(bsp_apic, |microseconds: u32| {
            for _ in 0..microseconds {
                for _ in 0..1000 {
                    core::hint::spin_loop();
                }
            }
        });
        let mut sender = LoggingIpiSender { inner, cpu_index };
        if startup.start(&params, &mut sender).is_err() {
            rustos_console::serial_println!("[smp] AP{} INIT/SIPI send failed", cpu_index);
            let _ = manager.set_cpu_state(cpu_index, CpuLifecycle::Failed);
            continue;
        }
        rustos_console::serial_println!("[smp] AP{} INIT/SIPI sent", cpu_index);
        let mut spins = 0u32;
        match startup.wait_online(|| {
            if spins >= 20_000_000 {
                true
            } else {
                spins += 1;
                false
            }
        }) {
            Ok(()) => {
                rustos_console::serial_println!("[smp] AP{} handshake online", cpu_index);
                if manager.mark_ap_online(cpu_index, 0).is_ok()
                    && manager
                        .submit(WorkItem::new(probe_job, cpu_index))
                        .is_ok()
                {
                    probe_submitted += 1;
                    wake_ap_workers(manager, &bsp_apic);
                }
            }
            Err(_) => {
                rustos_console::serial_println!("[smp] AP{} handshake timeout", cpu_index);
                let _ = manager.set_cpu_state(cpu_index, CpuLifecycle::Failed);
            }
        }
    }

    let mut spins = 0u32;
    // Each online AP increments once directly in `ap_entry` and once in the
    // worker loop for its submitted probe job.
    let expected_probes = probe_submitted.saturating_mul(2);
    while spins < 20_000_000 && PROBE_JOBS.load(Ordering::Acquire) < expected_probes {
        spins += 1;
        core::hint::spin_loop();
    }
    rustos_console::serial_println!(
        "[smp] bring-up done online={} probes={}",
        manager.online_count(),
        PROBE_JOBS.load(Ordering::Acquire)
    );
    Ok(manager)
}

struct LoggingIpiSender<F> {
    inner: ApicIpiSender<F>,
    cpu_index: usize,
}

impl<F: FnMut(u32)> IpiSender for LoggingIpiSender<F> {
    fn send_init(&mut self, apic_id: u32) -> Result<(), ()> {
        rustos_console::serial_println!("[smp] AP{} sending INIT apic_id={}", self.cpu_index, apic_id);
        let result = self.inner.send_init(apic_id);
        rustos_console::serial_println!("[smp] AP{} INIT result={:?}", self.cpu_index, result);
        result
    }

    fn send_startup(&mut self, apic_id: u32, vector: u8) -> Result<(), ()> {
        rustos_console::serial_println!(
            "[smp] AP{} sending SIPI apic_id={} vector={:#x}",
            self.cpu_index, apic_id, vector
        );
        let result = self.inner.send_startup(apic_id, vector);
        rustos_console::serial_println!("[smp] AP{} SIPI result={:?}", self.cpu_index, result);
        result
    }

    fn delay_us(&mut self, microseconds: u32) {
        rustos_console::serial_println!("[smp] AP{} delay {} us", self.cpu_index, microseconds);
        self.inner.delay_us(microseconds);
        rustos_console::serial_println!("[smp] AP{} delay complete", self.cpu_index);
    }
}
