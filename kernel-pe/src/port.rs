//! x86 port I/O and a few privileged instructions.
//!
//! Everything here is `unsafe`: the caller is responsible for using a valid
//! I/O port and for running in ring 0 (a UEFI application and our kernel both
//! do).

use core::arch::asm;

/// Write one byte to an I/O port.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: caller guarantees the port is valid for this access.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
             options(nomem, nostack, preserves_flags));
    }
}

/// Write one 16-bit word to an I/O port.
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: caller guarantees the port is valid for this access.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value,
             options(nomem, nostack, preserves_flags));
    }
}

/// Read one byte from an I/O port.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: caller guarantees the port is valid for this access.
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Small delay by reading an unused port (the traditional POST delay).
#[inline]
pub fn io_wait() {
    // SAFETY: port 0x80 is the POST diagnostic port on PCs; reading it has no
    // side effects we depend on. On machines without it reads return 0xff.
    unsafe {
        let _ = inb(0x80);
    }
}

/// Disable maskable interrupts.
#[inline]
pub fn cli() {
    // SAFETY: privileged instruction, ring 0 only.
    unsafe { asm!("cli", options(nomem, nostack)) };
}

/// Enable maskable interrupts.
#[inline]
pub fn sti() {
    // SAFETY: privileged instruction, ring 0 only.
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Halt until the next interrupt (interrupts must be enabled to wake).
#[inline]
pub fn hlt() {
    // SAFETY: privileged instruction, ring 0 only.
    unsafe { asm!("hlt", options(nomem, nostack)) };
}

/// Read CR2 (the faulting linear address of the last page fault).
#[inline]
pub fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading a control register is ring 0 only.
    unsafe { asm!("mov {}, cr2", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Read CR3 (the current page-table root).
#[inline]
pub fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading a control register is ring 0 only.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Read RFLAGS.
#[inline]
pub fn read_rflags() -> u64 {
    let value: u64;
    // SAFETY: reading flags is always allowed in ring 0.
    unsafe { asm!("pushfq; pop {}", out(reg) value, options(nomem)) };
    value
}

/// Read RSP (for diagnostics inside exception handlers).
#[inline]
pub fn read_rsp() -> u64 {
    let value: u64;
    // SAFETY: reading the stack pointer is always valid.
    unsafe { asm!("mov {}, rsp", out(reg) value, options(nomem, nostack)) };
    value
}

/// Interrupts enabled in RFLAGS?
#[inline]
pub fn interrupts_enabled() -> bool {
    read_rflags() & (1 << 9) != 0
}
