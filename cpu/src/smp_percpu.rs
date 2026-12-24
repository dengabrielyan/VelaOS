// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Per-CPU metadata, descriptor-table storage and CPU-local slots.
//!
//! The legacy `gdt`, `interrupts` and `sched` modules keep one global
//! table/state and rely on `cli` for single-core exclusion. This module
//! provides the separate per-CPU GDT/TSS/IDT storage that an AP bootstrap
//! needs: every CPU gets its own GDT (with a TSS descriptor pointing at that
//! CPU's TSS), its own TSS stacks and its own IDT copy. The integration plan
//! keeps the existing BSP tables until the AP trampoline is wired.

use core::arch::asm;
use core::mem::size_of;
use core::ptr;
use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

use super::MAX_CPUS;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_CODE: u16 = 0x18;
pub const USER_DATA: u16 = 0x20;
pub const TSS_SELECTOR: u16 = 0x28;
pub const GDT_ENTRIES: usize = 7;

/// 10-byte operand used by `lgdt`, `lidt` and `sidt`.
#[repr(C, packed)]
pub struct DescriptorTablePointer {
    pub limit: u16,
    pub base: u64,
}

/// x86-64 104-byte task state segment.
#[repr(C, packed)]
pub struct Tss {
    reserved0: u32,
    rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

impl Tss {
    pub const fn new() -> Self {
        Self {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            iomap_base: size_of::<Self>() as u16,
        }
    }
}

/// Encode one 8-byte x86-64 GDT descriptor.
pub const fn make_descriptor(base: u32, limit: u32, access: u8, flags: u8) -> u64 {
    let mut descriptor = 0u64;
    descriptor |= (limit & 0xFFFF) as u64;
    descriptor |= ((base & 0xFFFF) as u64) << 16;
    descriptor |= (((base >> 16) & 0xFF) as u64) << 32;
    descriptor |= (access as u64) << 40;
    descriptor |= (((limit >> 16) & 0xF) as u64) << 48;
    descriptor |= ((flags as u64) & 0xF) << 52;
    descriptor |= (((base >> 24) & 0xFF) as u64) << 56;
    descriptor
}

/// Encode the two GDT slots of a 64-bit available TSS descriptor.
pub const fn tss_descriptor(base: u64, limit: u32) -> (u64, u64) {
    (
        make_descriptor(base as u32, limit, 0x89, 0x0),
        base >> 32,
    )
}

fn write_tss_u64(tss: *mut Tss, offset: usize, value: u64) {
    // SAFETY: `tss` points at a live packed TSS; offset is a valid field.
    unsafe {
        (tss as *mut u8)
            .add(offset)
            .cast::<u64>()
            .write_unaligned(value);
    }
}

fn read_tss_u64(tss: *const Tss, offset: usize) -> u64 {
    // SAFETY: same as `write_tss_u64`; read_unaligned tolerates packed layout.
    unsafe { (tss as *const u8).add(offset).cast::<u64>().read_unaligned() }
}

/// Per-CPU GDT and TSS pair. Must be placed at a stable static address
/// before [`CpuGdt::prepare`] is called; the TSS descriptor points into self.
#[repr(C, align(16))]
pub struct CpuGdt {
    entries: [u64; GDT_ENTRIES],
    tss: Tss,
}

impl CpuGdt {
    pub const fn new() -> Self {
        Self {
            entries: [0; GDT_ENTRIES],
            tss: Tss::new(),
        }
    }

    /// Fill descriptors and TSS stack pointers for this CPU.
    ///
    /// `kernel_stack_top` is `TSS.rsp0`; `df_stack_top` is IST1. Both must
    /// be 16-byte aligned kernel stacks that remain valid while the CPU is
    /// running user or interrupt code.
    pub fn prepare(&mut self, kernel_stack_top: u64, df_stack_top: u64) {
        self.tss = Tss::new();
        let tss_ptr = ptr::addr_of_mut!(self.tss);
        let tss_addr = tss_ptr as u64;
        write_tss_u64(tss_ptr, core::mem::offset_of!(Tss, rsp0), kernel_stack_top);
        write_tss_u64(tss_ptr, core::mem::offset_of!(Tss, ist), df_stack_top);
        // SAFETY: offset points at the packed iomap_base field.
        unsafe {
            (tss_ptr as *mut u8)
                .add(core::mem::offset_of!(Tss, iomap_base))
                .cast::<u16>()
                .write_unaligned(size_of::<Tss>() as u16);
        }
        let (tss_low, tss_high) = tss_descriptor(tss_addr, (size_of::<Tss>() - 1) as u32);
        self.entries = [
            0,
            make_descriptor(0, 0xF_FFFF, 0x9A, 0xA), // kernel code
            make_descriptor(0, 0xF_FFFF, 0x92, 0xC), // kernel data
            make_descriptor(0, 0xF_FFFF, 0xFA, 0xA), // user code
            make_descriptor(0, 0xF_FFFF, 0xF2, 0xC), // user data
            tss_low,
            tss_high,
        ];
    }

    pub fn entries(&self) -> &[u64; GDT_ENTRIES] {
        &self.entries
    }

    pub fn tss_address(&self) -> u64 {
        ptr::addr_of!(self.tss) as u64
    }

    /// Raw `TSS.rsp0` value (safe with packed layout).
    pub fn rsp0(&self) -> u64 {
        read_tss_u64(ptr::addr_of!(self.tss), core::mem::offset_of!(Tss, rsp0))
    }

    /// Raw IST entry (0-based IST index).
    pub fn ist(&self, index: usize) -> u64 {
        if index >= 7 {
            return 0;
        }
        read_tss_u64(
            ptr::addr_of!(self.tss),
            core::mem::offset_of!(Tss, ist) + index * size_of::<u64>(),
        )
    }

    /// Update `TSS.rsp0` for this CPU without touching other fields.
    pub fn set_rsp0(&mut self, top: u64) {
        write_tss_u64(
            ptr::addr_of_mut!(self.tss),
            core::mem::offset_of!(Tss, rsp0),
            top,
        );
    }

    /// Load this CPU's GDT/TSS. The table must live at a stable address and
    /// the caller must be at ring 0 with interrupts disabled.
    pub unsafe fn load(&self) {
        let gdtr = DescriptorTablePointer {
            limit: (size_of::<[u64; GDT_ENTRIES]>() - 1) as u16,
            base: self.entries.as_ptr() as u64,
        };
        // SAFETY: valid flat descriptors and exclusive per-CPU table.
        unsafe {
            asm!("lgdt [{}]", in(reg) &gdtr, options(readonly, nostack, preserves_flags));
            // Selectors match KERNEL_CODE (0x08) and KERNEL_DATA (0x10).
            asm!(
                "mov ax, 0x10",
                "mov ds, ax",
                "mov es, ax",
                "mov ss, ax",
                "mov fs, ax",
                "mov gs, ax",
                "push 0x08",
                "lea rax, [rip + 2f]",
                "push rax",
                "retfq",
                "2:",
                out("rax") _,
                options(preserves_flags),
            );
            // `ltr` reads the TSS descriptor from the GDT; do not mark it
            // `nomem` so the compiler keeps descriptor stores ordered before it.
            asm!("ltr ax", in("ax") TSS_SELECTOR, options(nostack, preserves_flags));
        }
    }
}

impl Default for CpuGdt {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-CPU copy of the 256-gate IDT (4 KiB).
///
/// The gate stubs are identical on every CPU, so copying the BSP's IDT after
/// `rustos_cpu::init` preserves all exception/IRQ handlers while giving each
/// CPU independent IDT storage for future per-CPU gate changes.
#[repr(C, align(16))]
pub struct PerCpuIdt {
    bytes: [u8; 4096],
}

impl PerCpuIdt {
    pub const fn new() -> Self {
        Self { bytes: [0; 4096] }
    }

    /// Copy the currently loaded IDT (4 KiB) into this per-CPU storage.
    ///
    /// # Safety
    /// Ring 0; the current IDT must contain 256 valid 16-byte gates.
    pub unsafe fn capture_current(&mut self) {
        let mut pointer = DescriptorTablePointer { limit: 0, base: 0 };
        // SAFETY: SIDT writes the 10-byte descriptor-table pointer.
        unsafe {
            asm!("sidt [{}]", in(reg) &mut pointer, options(nostack));
        }
        let base = pointer.base as usize as *const u8;
        if base.is_null() || pointer.limit < 4095 {
            return;
        }
        // SAFETY: caller guarantees a populated 256-entry IDT at SIDT base.
        unsafe {
            ptr::copy_nonoverlapping(base, self.bytes.as_mut_ptr(), self.bytes.len());
        }
    }

    /// Load this per-CPU copy with LIDT.
    ///
    /// # Safety
    /// Ring 0; `self` must stay alive and unmodified while this CPU uses it.
    pub unsafe fn load(&self) {
        let pointer = DescriptorTablePointer {
            limit: (self.bytes.len() - 1) as u16,
            base: self.bytes.as_ptr() as u64,
        };
        // SAFETY: valid 256-gate IDT copy owned by this CPU.
        unsafe {
            asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl Default for PerCpuIdt {
    fn default() -> Self {
        Self::new()
    }
}

/// Complete per-CPU descriptor storage for an AP bootstrap.
#[repr(C, align(16))]
pub struct PerCpuTables {
    pub gdt: CpuGdt,
    pub idt: PerCpuIdt,
}

impl PerCpuTables {
    pub const fn new() -> Self {
        Self {
            gdt: CpuGdt::new(),
            idt: PerCpuIdt::new(),
        }
    }

    /// Prepare GDT/TSS and copy the current BSP IDT into this CPU's table.
    ///
    /// # Safety
    /// Ring 0, interrupts disabled, called once after the BSP IDT exists.
    pub unsafe fn prepare(&mut self, kernel_stack_top: u64, df_stack_top: u64) {
        self.gdt.prepare(kernel_stack_top, df_stack_top);
        // SAFETY: caller guarantees the current IDT is ready.
        unsafe { self.idt.capture_current() };
    }

    /// Load both descriptor tables on the calling CPU.
    ///
    /// # Safety
    /// Ring 0, interrupts disabled, stable static placement, valid stacks.
    pub unsafe fn load(&self) {
        // SAFETY: forwarded to the per-table loaders.
        unsafe {
            self.gdt.load();
            self.idt.load();
        }
    }
}

impl Default for PerCpuTables {
    fn default() -> Self {
        Self::new()
    }
}

/// Fixed-size, 16-byte aligned kernel stack for one CPU.
///
/// A CPU owns its stack exclusively after it has been started. The type is
/// intentionally separate from `crate::stack::Stack` so the SMP foundation
/// can be included by the path-based host tests before `cpu/src/lib.rs` is
/// wired; integration may use either storage as long as the top passed to
/// [`CpuGdt::prepare`] and the AP trampoline stays 16-byte aligned.
#[repr(align(16))]
pub struct CpuStack<const N: usize> {
    memory: UnsafeCell<[u8; N]>,
}

// SAFETY: ownership is transferred to one CPU; `bytes` is unsafe and
// requires exclusive access, just like `crate::stack::Stack`.
unsafe impl<const N: usize> Sync for CpuStack<N> {}

impl<const N: usize> CpuStack<N> {
    pub const fn new() -> Self {
        Self {
            memory: UnsafeCell::new([0; N]),
        }
    }

    pub const fn len(&self) -> usize {
        N
    }

    pub const fn is_empty(&self) -> bool {
        N == 0
    }

    pub fn bottom(&self) -> u64 {
        self.memory.get() as usize as u64
    }

    /// Highest address of the stack rounded down to 16 bytes (System V
    /// entry alignment).
    pub fn top(&self) -> u64 {
        let end = self.bottom().saturating_add(N as u64);
        end & !0xF
    }

    /// Mutable stack bytes; the caller must ensure this CPU is not using the
    /// stack concurrently.
    ///
    /// # Safety
    /// Exclusive ownership of the CPU stack for the duration of the borrow.
    pub unsafe fn bytes(&self) -> &mut [u8] {
        // SAFETY: forwarded from the caller; the stack is 16-byte aligned.
        unsafe { &mut *self.memory.get() }
    }
}

impl<const N: usize> Default for CpuStack<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Role of a logical CPU in the boot topology.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CpuRole {
    Bootstrap = 0,
    Application = 1,
}

/// Lifecycle state tracked by the SMP coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CpuLifecycle {
    Offline = 0,
    Starting = 1,
    Online = 2,
    Failed = 3,
}

impl CpuLifecycle {
    const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Offline,
            1 => Self::Starting,
            2 => Self::Online,
            _ => Self::Failed,
        }
    }
}

/// Atomic per-CPU runtime record (indexed by logical CPU number).
pub struct CpuRuntimeInfo {
    pub index: usize,
    pub apic_id: u32,
    pub role: CpuRole,
    state: AtomicU8,
    pub work_done: AtomicU64,
    pub started_ns: AtomicU64,
}

impl CpuRuntimeInfo {
    pub const fn new(index: usize, apic_id: u32, role: CpuRole) -> Self {
        Self {
            index,
            apic_id,
            role,
            state: AtomicU8::new(CpuLifecycle::Offline as u8),
            work_done: AtomicU64::new(0),
            started_ns: AtomicU64::new(0),
        }
    }

    pub fn state(&self) -> CpuLifecycle {
        CpuLifecycle::from_u8(self.state.load(Ordering::Acquire))
    }

    pub fn set_state(&self, state: CpuLifecycle) {
        self.state.store(state as u8, Ordering::Release);
    }

    pub fn mark_started(&self, now_ns: u64) {
        self.started_ns.store(now_ns, Ordering::Release);
        self.set_state(CpuLifecycle::Online);
    }

    pub fn record_work(&self) {
        self.work_done.fetch_add(1, Ordering::Relaxed);
    }
}

/// Fixed-capacity per-CPU slots protected by spinlocks.
///
/// Install one value per logical CPU; no heap allocation is required.
pub struct PerCpu<T> {
    slots: [UnsafeCell<MaybeUninit<T>>; MAX_CPUS],
    occupied: [AtomicBool; MAX_CPUS],
    locked: [AtomicBool; MAX_CPUS],
}

// SAFETY: slots are guarded by per-slot atomic locks; values are moved in/out
// under the lock and `T: Send` permits transfer between CPUs.
unsafe impl<T: Send> Send for PerCpu<T> {}
unsafe impl<T: Send> Sync for PerCpu<T> {}

impl<T> PerCpu<T> {
    pub const fn new() -> Self {
        Self {
            slots: [const { UnsafeCell::new(MaybeUninit::uninit()) }; MAX_CPUS],
            occupied: [const { AtomicBool::new(false) }; MAX_CPUS],
            locked: [const { AtomicBool::new(false) }; MAX_CPUS],
        }
    }

    fn lock_slot(&self, cpu: usize) {
        while self.locked[cpu]
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
    }

    fn unlock_slot(&self, cpu: usize) {
        self.locked[cpu].store(false, Ordering::Release);
    }

    fn slot_mut(&self, cpu: usize) -> &mut T {
        // SAFETY: caller holds the slot lock and checked `occupied`.
        unsafe { (*self.slots[cpu].get()).assume_init_mut() }
    }

    /// Install a value for `cpu`; returns it unchanged if the slot is
    /// occupied or `cpu` is out of range.
    pub fn set(&self, cpu: usize, value: T) -> Result<(), T> {
        if cpu >= MAX_CPUS {
            return Err(value);
        }
        self.lock_slot(cpu);
        if self.occupied[cpu].load(Ordering::Acquire) {
            self.unlock_slot(cpu);
            return Err(value);
        }
        // SAFETY: the slot was unoccupied and this CPU holds its lock.
        unsafe {
            (*self.slots[cpu].get()).write(value);
        }
        self.occupied[cpu].store(true, Ordering::Release);
        self.unlock_slot(cpu);
        Ok(())
    }

    /// Replace an occupied slot and return the previous value.
    pub fn replace(&self, cpu: usize, value: T) -> Result<Option<T>, T> {
        if cpu >= MAX_CPUS {
            return Err(value);
        }
        self.lock_slot(cpu);
        let previous = if self.occupied[cpu].load(Ordering::Acquire) {
            // SAFETY: occupied and locked; read the old value before writing.
            let old = unsafe { (*self.slots[cpu].get()).assume_init_read() };
            Some(old)
        } else {
            None
        };
        // SAFETY: slot is either uninitialized or its old value was moved out.
        unsafe {
            (*self.slots[cpu].get()).write(value);
        }
        self.occupied[cpu].store(true, Ordering::Release);
        self.unlock_slot(cpu);
        Ok(previous)
    }

    /// Borrow the slot's value under its spinlock.
    pub fn with<R>(&self, cpu: usize, f: impl FnOnce(Option<&mut T>) -> R) -> R {
        if cpu >= MAX_CPUS {
            return f(None);
        }
        self.lock_slot(cpu);
        let occupied = self.occupied[cpu].load(Ordering::Acquire);
        let result = if occupied {
            f(Some(self.slot_mut(cpu)))
        } else {
            f(None)
        };
        self.unlock_slot(cpu);
        result
    }

    pub fn remove(&self, cpu: usize) -> Option<T> {
        if cpu >= MAX_CPUS {
            return None;
        }
        self.lock_slot(cpu);
        let value = if self.occupied[cpu].load(Ordering::Acquire) {
            // SAFETY: occupied and locked; move out the initialized value.
            let value = unsafe { (*self.slots[cpu].get()).assume_init_read() };
            self.occupied[cpu].store(false, Ordering::Release);
            Some(value)
        } else {
            None
        };
        self.unlock_slot(cpu);
        value
    }

    pub fn is_installed(&self, cpu: usize) -> bool {
        cpu < MAX_CPUS && self.occupied[cpu].load(Ordering::Acquire)
    }

    pub fn count(&self) -> usize {
        self.occupied
            .iter()
            .filter(|slot| slot.load(Ordering::Acquire))
            .count()
    }
}

impl<T> Drop for PerCpu<T> {
    fn drop(&mut self) {
        for cpu in 0..MAX_CPUS {
            if self.occupied[cpu].load(Ordering::Relaxed) {
                // SAFETY: occupied slots contain initialized values; `&mut
                // self` proves no other accessor is running during drop.
                unsafe {
                    (*self.slots[cpu].get()).assume_init_drop();
                }
            }
        }
    }
}

impl<T> Default for PerCpu<T> {
    fn default() -> Self {
        Self::new()
    }
}
