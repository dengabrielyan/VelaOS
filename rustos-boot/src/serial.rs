//! COM1 (16550 UART) serial output.
//!
//! This is the only output channel of the loader: UEFI consoles are not used
//! at all, so the same code works before and after `ExitBootServices` and
//! inside the PE program we run.

use core::arch::asm;
use core::fmt::{self, Write};

const COM1: u16 = 0x3f8;

fn outb(port: u16, value: u8) {
    // SAFETY: `out` to an I/O port is a privileged instruction, but a UEFI
    // application runs in ring 0, and COM1 is the standard PC serial port.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
             options(nomem, nostack, preserves_flags));
    }
}

fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: as above; reading a legacy I/O port is safe in ring 0.
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Initialize COM1 for 115200 baud, 8 data bits, no parity, 1 stop bit.
pub fn init() {
    outb(COM1 + 1, 0x00); // disable UART interrupts
    outb(COM1 + 3, 0x80); // enable divisor latch (DLAB)
    outb(COM1, 0x01); // divisor low byte: 1 -> 115200 baud
    outb(COM1 + 1, 0x00); // divisor high byte
    outb(COM1 + 3, 0x03); // 8 bits, no parity, one stop bit
    outb(COM1 + 2, 0xc7); // enable and clear FIFOs, 14-byte threshold
    outb(COM1 + 4, 0x0b); // DTR, RTS and OUT2
}

/// Write one byte, waiting (bounded) for the transmit register to be free.
///
/// The bound matters: if the UART is missing, `hlt`-style blocking on a bit
/// that never changes would hang the loader, so output is dropped instead.
pub fn write_byte(byte: u8) {
    for _ in 0..1_000_000 {
        if inb(COM1 + 5) & 0x20 != 0 {
            // transmit holding register empty
            outb(COM1, byte);
            return;
        }
    }
}

pub fn write_bytes(bytes: &[u8]) {
    for &byte in bytes {
        write_byte(byte);
    }
}

pub fn write_str(text: &str) {
    write_bytes(text.as_bytes());
}

/// Wait until the UART has shifted out everything we wrote (TEMT).
/// Bounded for the same reason as `write_byte`.
pub fn flush() {
    for _ in 0..1_000_000 {
        if inb(COM1 + 5) & 0x40 != 0 {
            return;
        }
    }
}

/// `core::fmt::Write` adapter so `format_args!` can be used without `alloc`.
pub struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write_str(text);
        Ok(())
    }
}

/// Print formatted text to COM1. Formatting errors are ignored: serial output
/// is best effort and must never abort the loader.
pub fn print(args: fmt::Arguments) {
    let _ = Serial.write_fmt(args);
}
