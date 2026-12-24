//! x86 port I/O and privileged instructions.
//!
//! Everything here is `unsafe`: the caller must use a valid port and run in
//! ring 0 (a UEFI application and our kernel both do).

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

/// Read one 16-bit word from an I/O port.
#[inline]
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: caller guarantees the port is valid for this access.
    unsafe {
        asm!("in ax, dx", out("ax") value, in("dx") port,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Short delay by reading an unused port (the traditional POST delay).
#[inline]
pub fn io_wait() {
    // SAFETY: port 0x80 is the POST diagnostic port on PCs; reading it has no
    // side effects we depend on. Machines without it return 0xff.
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

/// Halt the CPU until the next interrupt, forever.
pub fn halt() -> ! {
    loop {
        // SAFETY: privileged instruction, ring 0 only.
        unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
    }
}
