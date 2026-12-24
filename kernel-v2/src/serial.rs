//! COM1 (16550 UART) serial output, 115200 8N1.
//!
//! This is the kernel's only console. It works before and after
//! `ExitBootServices` because it only touches legacy I/O ports, never UEFI
//! Boot Services.

use core::fmt::{self, Write};

use crate::port::{inb, outb};

const COM1: u16 = 0x3f8;

/// Poll `LSR.THRE` before every byte. The bounded retry keeps a missing UART
/// from hanging the kernel forever; output is dropped instead.
const TX_RETRIES: usize = 1_000_000;

/// Configure COM1 for 115200 baud, 8 data bits, no parity, one stop bit.
pub fn init() {
    // SAFETY: COM1 is the standard PC serial port and these are the
    // documented 16550 register offsets.
    unsafe {
        outb(COM1 + 1, 0x00); // disable UART interrupts
        outb(COM1 + 3, 0x80); // DLAB on
        outb(COM1, 0x01); // divisor low: 1 -> 115200
        outb(COM1 + 1, 0x00); // divisor high
        outb(COM1 + 3, 0x03); // 8N1, DLAB off
        outb(COM1 + 2, 0xc7); // FIFO enable+clear, 14-byte threshold
        outb(COM1 + 4, 0x0b); // DTR, RTS, OUT2
    }
}

/// Write one byte, waiting (bounded) for the transmit register.
pub fn write_byte(byte: u8) {
    for _ in 0..TX_RETRIES {
        // SAFETY: LSR is a read-only status register of COM1.
        if unsafe { inb(COM1 + 5) } & 0x20 != 0 {
            // SAFETY: THRE is set, writing the data register is correct.
            unsafe { outb(COM1, byte) };
            return;
        }
        core::hint::spin_loop();
    }
}

/// Write a string slice to COM1.
pub fn write_str(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            write_byte(b'\r');
        }
        write_byte(byte);
    }
}

/// Wait (bounded) until the UART has shifted out everything written.
pub fn flush() {
    for _ in 0..TX_RETRIES {
        // SAFETY: LSR is a read-only status register of COM1.
        if unsafe { inb(COM1 + 5) } & 0x40 != 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

/// Non-blocking read of one received byte.
///
/// Returns `Some(byte)` when the UART's data-ready bit is set, `None`
/// otherwise. The shell polls this; UART interrupts stay disabled, so the
/// PIT interrupt is what wakes the CPU from `hlt`.
pub fn try_read() -> Option<u8> {
    // SAFETY: LSR (COM1+5) is a read-only status register; when bit 0 (data
    // ready) is set, reading the data register returns the received byte.
    unsafe {
        if inb(COM1 + 5) & 0x01 != 0 { Some(inb(COM1)) } else { None }
    }
}

/// `core::fmt::Write` adapter so `format_args!` works without `alloc`.
pub struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write_str(text);
        Ok(())
    }
}

/// Print formatted text to COM1.
pub fn print(args: fmt::Arguments<'_>) {
    let _ = Serial.write_fmt(args);
}

/// Print to COM1.
#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {
        $crate::serial::print(core::format_args!($($arg)*))
    };
}

/// Print to COM1 followed by a newline.
#[macro_export]
macro_rules! kprintln {
    () => {
        $crate::serial::print(core::format_args!("\n"))
    };
    ($($arg:tt)*) => {{
        $crate::serial::print(core::format_args!($($arg)*));
        $crate::serial::print(core::format_args!("\n"));
    }};
}
