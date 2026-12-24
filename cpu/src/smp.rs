// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! SMP/multicore foundation for `rustos-cpu`.
//!
//! This is a new isolated module tree. It is intentionally not wired into
//! the legacy single-core `gdt`, `interrupts`, `sched` or `lib.rs` init path
//! yet: the integration plan in `.wave-mvp/pe-memory/SMP-PLAN.md` lists the
//! exact wiring and QEMU checks for the next phase.
//!
//! Modules:
//! * [`topology`] — ACPI MADT parser, logical CPU numbering and `CpuSet`;
//! * [`sync`] — `SpinLock`, `Once`, `WorkQueue`;
//! * [`percpu`] — per-CPU GDT/TSS/IDT storage, runtime metadata, `PerCpu<T>`;
//! * [`apic`] — xAPIC/x2APIC/I/O APIC registers and pure IPI encoders;
//! * [`ap`] — INIT/SIPI startup state machine and bounded wait protocol;
//! * [`work`] — `SmpCoordinator` online table and work-queue policy.
//! * [`trampoline`] — low-1MiB real→64-bit AP trampoline and boot block;
//! * [`tlb`] — cross-CPU TLB shootdown generation/ack protocol;
//! * [`sched`] — per-CPU round-robin scheduler and context switch.

/// Maximum logical CPUs supported by the foundation (fits in `u64` masks).
pub const MAX_CPUS: usize = 64;
const _: () = assert!(MAX_CPUS <= 64);

#[path = "smp_topology.rs"]
pub mod topology;
#[path = "smp_sync.rs"]
pub mod sync;
#[path = "smp_percpu.rs"]
pub mod percpu;
#[path = "smp_apic.rs"]
pub mod apic;
#[path = "smp_ap.rs"]
pub mod ap;
#[path = "smp_work.rs"]
pub mod work;
#[path = "smp_trampoline.rs"]
pub mod trampoline;
#[path = "smp_tlb.rs"]
pub mod tlb;
#[path = "smp_sched.rs"]
pub mod sched;

pub use ap::{
    ApBootError, ApBootParams, ApBootStage, ApStartup, ApicIpiSender, IpiSender,
};
pub use apic::{
    current_apic_id, encode_lvt_timer, initial_apic_id, timer_divide_bits, x2apic_id,
    x2apic_supported, ApicError, IpiMode, IoApic, TimerMode, X2Apic, XApic,
    IOAPIC_REDIR_ACTIVE_LOW, IOAPIC_REDIR_LEVEL, IOAPIC_REDIR_MASKED, XAPIC_ICR_ASSERT,
};
pub use apic::LocalApic as LocalApicController;
pub use percpu::{
    CpuGdt, CpuLifecycle, CpuRole, CpuRuntimeInfo, CpuStack, PerCpu, PerCpuIdt, PerCpuTables,
    GDT_ENTRIES, KERNEL_CODE, KERNEL_DATA, TSS_SELECTOR, USER_CODE, USER_DATA,
};
pub use sync::{
    IrqSpinLock, IrqSpinLockGuard, Once, SpinLock, SpinLockGuard, WorkItem, WorkQueue,
};
pub use topology::{
    CpuSet, CpuTopology, IoApic as MadtIoApic, IsoOverride, LapicNmi, LocalApic,
    LogicalCpu, Madt, MadtError, TopologyError, X2Apic as MadtX2Apic,
};
pub use work::SmpCoordinator;
pub use trampoline::{
    install_trampoline, signal_ap_failed, signal_ap_online, trampoline_code, ApBootBlock, ApEntry,
    TrampolineError, BOOT_BLOCK_MAGIC, BOOT_BLOCK_OFFSET, BOOT_BLOCK_VERSION, GDT_OFFSET,
    LONG64_OFFSET, TRAMPOLINE_PAGE_SIZE,
};
pub use tlb::{
    flush_tlb_range, ActiveShootdown, FixedIpiSender, ShootdownError, TlbShootdown,
    TLB_SHOOTDOWN_VECTOR,
};
pub use sched::{
    build_initial_stack, switch_context, RunQueue, SchedError, SmpScheduler, TaskId, TaskState,
    DEFAULT_QUANTUM_TICKS, FRAME_BYTES, FXSAVE_BYTES, FXSAVE_OFFSET, GPR_SAVE_OFFSET, MAX_TASKS,
    RETURN_ADDRESS_OFFSET,
};
