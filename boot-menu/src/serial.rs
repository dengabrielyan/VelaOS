//! COM1 (16550-compatible UART) output and non-blocking input.

use core::arch::asm;

/// COM1 I/O base.
const COM1: u16 = 0x3f8;
/// Line Status Register offset (COM1 + 5 = 0x3FD).
const LSR: u16 = 5;
/// LSR bit 0: received data is available.
const LSR_DATA_READY: u8 = 0x01;
/// LSR bit 5: transmit holding register is empty.
const LSR_THR_EMPTY: u8 = 0x20;

#[inline]
fn outb(port: u16, value: u8) {
    // Port I/O has no memory side effects.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
             options(nomem, nostack, preserves_flags));
    }
}

#[inline]
fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Initialize COM1 at 115200 8N1 with FIFOs enabled.
pub fn init() {
    outb(COM1 + 1, 0x00); // disable interrupts
    outb(COM1 + 3, 0x80); // DLAB on
    outb(COM1 + 0, 0x01); // divisor low = 1 -> 115200 baud
    outb(COM1 + 1, 0x00); // divisor high = 0
    outb(COM1 + 3, 0x03); // 8 bits, no parity, one stop bit
    outb(COM1 + 2, 0xc7); // FIFO enable/clear, 14-byte threshold
    outb(COM1 + 4, 0x0b); // DTR, RTS, OUT2
}

/// Write one byte, waiting for the transmit holding register.
pub fn write_byte(byte: u8) {
    while inb(COM1 + LSR) & LSR_THR_EMPTY == 0 {}
    outb(COM1, byte);
}

/// Write a string; `\n` is expanded to `\r\n` for terminal displays.
pub fn write_str(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            write_byte(b'\r');
        }
        write_byte(byte);
    }
}

/// Non-blocking read: returns one byte when the UART has data.
pub fn try_read_byte() -> Option<u8> {
    if inb(COM1 + LSR) & LSR_DATA_READY != 0 {
        Some(inb(COM1))
    } else {
        None
    }
}
