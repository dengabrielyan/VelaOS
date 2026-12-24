//! COM1 serial output, available before and after `ExitBootServices`.

use core::fmt::{self, Write};

use rustos_storage::port::{inb, outb};

/// COM1 I/O port.
pub const COM1: u16 = 0x3F8;

/// Initialise COM1 for 115200 8N1 with a FIFO.
pub fn init() {
    outb(COM1 + 1, 0x00); // disable UART interrupts
    outb(COM1 + 3, 0x80); // DLAB on
    outb(COM1 + 0, 0x01); // divisor low: 1 -> 115200 baud
    outb(COM1 + 1, 0x00); // divisor high
    outb(COM1 + 3, 0x03); // 8 bits, no parity, one stop bit
    outb(COM1 + 2, 0xC7); // FIFO enable, clear, 14-byte threshold
    outb(COM1 + 4, 0x0B); // DTR, RTS, OUT2
}

/// Write one byte, waiting for the transmit register (bounded, so a machine
/// without a UART cannot hang the boot).
pub fn write_byte(byte: u8) {
    for _ in 0..1_000_000 {
        if inb(COM1 + 5) & 0x20 != 0 {
            outb(COM1, byte);
            return;
        }
    }
}

/// Write a string (`\n` becomes CRLF).
pub fn write_str(text: &str) {
    for &byte in text.as_bytes() {
        if byte == b'\n' {
            write_byte(b'\r');
        }
        write_byte(byte);
    }
}

/// A [`fmt::Write`] sink over COM1, for the VFS shell helpers.
pub struct SerialWriter;

impl Write for SerialWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write_str(text);
        Ok(())
    }
}

/// Format and print to COM1.
pub fn print(args: fmt::Arguments<'_>) {
    let _ = SerialWriter.write_fmt(args);
}

/// Print to COM1 (works before and after ExitBootServices).
#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => { $crate::serial::print(format_args!($($arg)*)) };
}

/// Print a line to COM1.
#[macro_export]
macro_rules! kprintln {
    () => { $crate::kprint!("\n") };
    ($($arg:tt)*) => { $crate::kprint!("{}\n", format_args!($($arg)*)) };
}
