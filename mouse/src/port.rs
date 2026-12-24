//! The two x86 I/O port instructions used by the PS/2 driver.

use core::arch::asm;

/// Write `value` to 8-bit I/O port `port`.
///
/// # Safety
/// Ring 0 only; the caller must ensure the port is safe to write.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: forwarded from the caller.
    unsafe {
        asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        )
    }
}

/// Read one byte from 8-bit I/O port `port`.
///
/// # Safety
/// Ring 0 only; the caller must ensure the port is safe to read.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: forwarded from the caller.
    unsafe {
        asm!(
            "in al, dx",
            in("dx") port,
            out("al") value,
            options(nomem, nostack, preserves_flags)
        )
    }
    value
}
