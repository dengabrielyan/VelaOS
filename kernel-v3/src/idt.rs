// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! In-place edits of the single `rustos-cpu` IDT.
//!
//! kernel-v3 never creates a second descriptor table: it patches one gate of
//! the already-loaded 256-entry IDT and leaves `LIDT` alone. Two users exist:
//!
//! * [`crate::pe_host`] installs the DPL-3 `int 0x80` gate for the ring-3 PE
//!   service;
//! * [`crate::ps2_irq`] installs the IRQ12 (vector 44) stub that reads the
//!   mouse byte and acknowledges the 8259 pair.

use core::arch::asm;

use rustos_cpu::asm::InterruptGuard;
use rustos_cpu::gdt;

/// One 16-byte x86_64 IDT gate (same layout as `rustos-cpu`'s private type).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct IdtGate {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

const _: () = assert!(core::mem::size_of::<IdtGate>() == 16);

/// The 10-byte operand of `sidt`.
#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

#[cfg(feature = "gui")]
impl IdtGate {
    pub fn address(&self) -> u64 {
        self.offset_low as u64 | (self.offset_mid as u64) << 16 | (self.offset_high as u64) << 32
    }
}

/// Replace one gate of the live IDT and return its complete previous descriptor.
///
/// `dpl3` selects a DPL-3 trap-style interrupt gate (`0xEE`, used by
/// `int 0x80`) instead of a DPL-0 interrupt gate (`0x8E`, used by IRQs).
///
/// # Safety
///
/// `handler` must be a valid 64-bit entry point with the ABI the vector
/// expects, and the vector must not be in use by anything else.
pub unsafe fn install_gate(vector: u8, handler: u64, dpl3: bool) -> IdtGate {
    let gate = IdtGate {
        offset_low: handler as u16,
        selector: gdt::KERNEL_CODE,
        ist: 0,
        type_attr: if dpl3 { 0xEE } else { 0x8E },
        offset_mid: (handler >> 16) as u16,
        offset_high: (handler >> 32) as u32,
        reserved: 0,
    };
    unsafe { replace_gate(vector, gate) }
}

/// # Safety
/// The replacement must be a valid gate for this vector on the active CPU.
pub unsafe fn replace_gate(vector: u8, replacement: IdtGate) -> IdtGate {
    let _irq = InterruptGuard::new();
    let mut pointer = DescriptorTablePointer { limit: 0, base: 0 };
    // SAFETY: SIDT writes exactly the 10-byte descriptor-table pointer of
    // the live IDT; the gate index is < 256 and the entry is replaced in
    // place (no LIDT, no second table). Interrupts are off, so the 16-byte
    // write cannot be observed half-done.
    unsafe {
        asm!("sidt [{}]", in(reg) &mut pointer, options(nostack));
        let gate = (pointer.base as *mut IdtGate).add(vector as usize);
        let previous = core::ptr::read_volatile(gate);
        core::ptr::write_volatile(gate, replacement);
        previous
    }
}
