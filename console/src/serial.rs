//! COM1 (16550 UART) serial output at 115200 8N1.
//!
//! Serial is the optional mirror of the visible console: the screen is the
//! primary output, but a headless QEMU run can only verify what it reads on
//! the serial line. It also keeps working after `ExitBootServices` because it
//! only touches legacy I/O ports.

use core::fmt::{self, Write};

use crate::port::{inb, outb};

/// COM1 base I/O port.
pub const COM1: u16 = 0x3f8;

const DATA: u16 = COM1;
const IER: u16 = COM1 + 1;
const FCR: u16 = COM1 + 2;
const LCR: u16 = COM1 + 3;
const MCR: u16 = COM1 + 4;
const LSR: u16 = COM1 + 5;

const LSR_DATA_READY: u8 = 0x01;
const LSR_THRE: u8 = 0x20;

/// Bounded wait so a missing UART cannot hang the machine forever.
const TX_RETRIES: usize = 1_000_000;

/// Configure COM1 for 115200 baud, 8 data bits, no parity, one stop bit.
pub fn init() {
    // SAFETY: COM1 is the standard PC serial port and these are the
    // documented 16550 register offsets.
    unsafe {
        outb(IER, 0x00); // disable UART interrupts
        outb(LCR, 0x80); // DLAB on
        outb(DATA, 0x01); // divisor low: 1 -> 115200
        outb(IER, 0x00); // divisor high
        outb(LCR, 0x03); // 8N1, DLAB off
        outb(FCR, 0xc7); // FIFO enable+clear, 14-byte threshold
        outb(MCR, 0x0b); // DTR, RTS, OUT2
    }
}

/// Write one byte exactly as given (no CR/LF translation), waiting for the
/// transmit register with a bounded retry.
pub fn write_byte(byte: u8) {
    for _ in 0..TX_RETRIES {
        // SAFETY: LSR is a read-only status register of COM1.
        if unsafe { inb(LSR) } & LSR_THRE != 0 {
            // SAFETY: THRE is set, writing the data register is correct.
            unsafe { outb(DATA, byte) };
            return;
        }
        core::hint::spin_loop();
    }
}

/// Write a string, translating `\n` to CRLF so terminals render it properly.
pub fn write_str(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            write_byte(b'\r');
        }
        write_byte(byte);
    }
}

/// Mirror callback for [`crate::text::Console::set_mirror`]: writes one console
/// byte to COM1, expanding `\n` to CRLF. A plain `fn` so it coerces to the
/// `fn(u8)` callback type.
pub fn console_mirror(byte: u8) {
    if byte == b'\n' {
        write_byte(b'\r');
    }
    write_byte(byte);
}

/// Read a byte if the UART has one (non-blocking).
pub fn try_read_byte() -> Option<u8> {
    // SAFETY: reading LSR then the data register when ready is the documented
    // 16550 receive path.
    unsafe {
        if inb(LSR) & LSR_DATA_READY != 0 {
            Some(inb(DATA))
        } else {
            None
        }
    }
}

/// Wait (bounded) until the UART has shifted out everything written.
pub fn flush() {
    for _ in 0..TX_RETRIES {
        // SAFETY: LSR is a read-only status register of COM1.
        if unsafe { inb(LSR) } & 0x40 != 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

/// A [`fmt::Write`] adapter over COM1.
pub struct Serial;

impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        crate::serial::write_str(text);
        Ok(())
    }
}

/// Format and write to COM1 (used by [`serial_print!`]).
#[doc(hidden)]
pub fn _print(args: fmt::Arguments<'_>) {
    let _ = Serial.write_fmt(args);
}

/// Print to COM1 (no automatic newline).
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {
        $crate::serial::_print(core::format_args!($($arg)*))
    };
}

/// Print to COM1 followed by CRLF.
#[macro_export]
macro_rules! serial_println {
    () => {
        $crate::serial_print!("\r\n")
    };
    ($($arg:tt)*) => {{
        $crate::serial::_print(core::format_args!($($arg)*));
        $crate::serial::_print(core::format_args!("\r\n"));
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_write_adapter_compiles() {
        // We must not touch COM1 during host tests, but the adapter must be a
        // valid `fmt::Write` implementation.
        fn assert_write<T: fmt::Write>() {}
        assert_write::<Serial>();
    }
}
