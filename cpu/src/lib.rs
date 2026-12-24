// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-cpu`: the CPU layer of the RustOS kernel.
//!
//! This crate owns the lowest level of the kernel that runs on the bare
//! CPU:
//!
//! * [`gdt`] - GDT with null, kernel code/data, user code/data and a TSS
//!   (with `rsp0` and an IST stack for `#DF`).
//! * [`interrupts`] - a 256-entry IDT, exception/IRQ stubs, exception
//!   reporting (vector, error code, RIP/CS/RFLAGS, CR2 for `#PF`) and
//!   dispatch to the timer, the PIC and the scheduler.
//! * [`pic`] - 8259 PIC remapped to vectors 32..47, mask/unmask and EOI.
//! * [`pit`] - 8254 PIT at ~100 Hz feeding a tick counter (IRQ0).
//! * [`sched`] - kernel threads with per-thread stacks and a preemptive
//!   round-robin scheduler driven by the PIT.
//! * [`serial`]/[`console`] - COM1 output and the writer callback used by
//!   the exception handlers.
//!
//! The crate is `no_std`, has no external dependencies and only contains
//! x86_64 code. It is meant to be linked into a ring-0 environment (a UEFI
//! application after `ExitBootServices`, or the kernel proper).
//!
//! ```text
//! unsafe { rustos_cpu::init(100) };  // GDT/TSS, IDT, PIC, PIT
//! sched::init();
//! sched::spawn(entry, stack);
//! unsafe { asm::sti() };
//! ```

#![cfg_attr(not(test), no_std)]

pub mod asm;
pub mod console;
pub mod gdt;
pub mod interrupts;
pub mod pic;
pub mod pit;
pub mod rtc;
pub mod sched;
pub mod serial;
pub mod smp;
pub mod stack;
pub mod sync;

/// Install the GDT/TSS and IDT, remap and mask the PIC and program the PIT.
///
/// # Safety
///
/// Must be called exactly once, in ring 0, with interrupts disabled, after
/// the firmware's own GDT/IDT are no longer needed (i.e. after
/// `ExitBootServices` in a UEFI application or early in a kernel). Replacing
/// the GDT/IDT underneath running firmware code is not safe.
pub unsafe fn init(hz: u32) {
    // SAFETY: forwarded from the caller: ring 0, interrupts off, once.
    unsafe {
        gdt::init();
        interrupts::init();
        pic::remap();
        pit::init(hz);
    }
}
