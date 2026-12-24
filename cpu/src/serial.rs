//! COM1 serial output (115200 8N1), the kernel's debug console.

use core::fmt;

use crate::asm::{inb, outb};

/// I/O base of the first 16550-compatible UART.
pub const COM1: u16 = 0x3F8;

const DATA: u16 = COM1;
const IER: u16 = COM1 + 1;
const FCR: u16 = COM1 + 2;
const LCR: u16 = COM1 + 3;
const MCR: u16 = COM1 + 4;
const LSR: u16 = COM1 + 5;

const LSR_THR_EMPTY: u8 = 0x20;

/// Program COM1 for 115200 8N1 with FIFOs on and interrupts off.
pub fn init() {
    // SAFETY: COM1 is a standard UART; these are its documented registers.
    unsafe {
        outb(IER, 0x00); // no UART interrupts (we poll)
        outb(LCR, 0x80); // DLAB on
        outb(DATA, 0x01); // divisor 1 -> 115200 baud
        outb(IER, 0x00);
        outb(LCR, 0x03); // 8 bits, no parity, one stop bit
        outb(FCR, 0xC7); // FIFO on, clear both queues, 14-byte threshold
        outb(MCR, 0x0B); // DTR, RTS, OUT2 (IRQ line gate)
    }
}

/// Write one byte, waiting for the transmit holding register.
pub fn write_byte(byte: u8) {
    // SAFETY: COM1 registers, ring 0 (or UEFI) environment.
    unsafe {
        while inb(LSR) & LSR_THR_EMPTY == 0 {
            core::hint::spin_loop();
        }
        outb(DATA, byte);
    }
}

/// Write a string as-is (no CRLF translation).
pub fn write_str(text: &str) {
    for byte in text.bytes() {
        write_byte(byte);
    }
}

/// `core::fmt::Write` adapter over COM1.
pub struct SerialWriter;

impl fmt::Write for SerialWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write_str(text);
        Ok(())
    }
}

/// Print formatted text to COM1.
pub fn print_fmt(args: fmt::Arguments<'_>) {
    use fmt::Write;
    let _ = SerialWriter.write_fmt(args);
}
