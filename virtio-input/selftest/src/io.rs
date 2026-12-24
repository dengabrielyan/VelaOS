//! COM1 serial output/input and x86 port I/O, self-contained for this app.

use core::arch::asm;
use core::fmt::{self, Write};

const COM1: u16 = 0x3F8;
const DATA: u16 = COM1;
const IER: u16 = COM1 + 1;
const FCR: u16 = COM1 + 2;
const LCR: u16 = COM1 + 3;
const MCR: u16 = COM1 + 4;
const LSR: u16 = COM1 + 5;
const TX_RETRIES: usize = 1_000_000;

#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: caller guarantees the port is valid in ring 0.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
             options(nomem, nostack, preserves_flags));
    }
}

#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: caller guarantees the port is valid in ring 0.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value,
             options(nomem, nostack, preserves_flags));
    }
}

#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: caller guarantees the port is valid in ring 0.
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port,
             options(nomem, nostack, preserves_flags));
    }
    value
}

pub fn cli() {
    // SAFETY: ring 0 instruction, also legal in UEFI.
    unsafe {
        asm!("cli", options(nomem, nostack));
    }
}

pub fn serial_init() {
    // SAFETY: standard 16550 COM1 register sequence.
    unsafe {
        outb(IER, 0x00);
        outb(LCR, 0x80);
        outb(DATA, 0x01);
        outb(IER, 0x00);
        outb(LCR, 0x03);
        outb(FCR, 0xC7);
        outb(MCR, 0x0B);
    }
}

pub fn write_byte(byte: u8) {
    for _ in 0..TX_RETRIES {
        // SAFETY: LSR is read-only status; write DATA only when THRE is set.
        unsafe {
            if inb(LSR) & 0x20 != 0 {
                outb(DATA, byte);
                return;
            }
        }
        core::hint::spin_loop();
    }
}

pub fn write_str(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            write_byte(b'\r');
        }
        write_byte(byte);
    }
}

pub fn try_read_byte() -> Option<u8> {
    // SAFETY: check line status data-ready before reading the UART data port.
    unsafe {
        if inb(LSR) & 0x01 != 0 {
            Some(inb(DATA))
        } else {
            None
        }
    }
}

struct Serial;

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write_str(s);
        Ok(())
    }
}

pub fn write_fmt(args: fmt::Arguments<'_>) {
    let mut serial = Serial;
    let _ = serial.write_fmt(args);
}
