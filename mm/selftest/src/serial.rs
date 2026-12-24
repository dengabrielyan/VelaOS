//! COM1 16550 serial output (115200 8N1).

use core::arch::asm;
use core::fmt;

const COM1: u16 = 0x3F8;

/// Write a byte to an I/O port.
///
/// # Safety
///
/// The port must belong to the caller.
unsafe fn outb(port: u16, value: u8) {
    // SAFETY: forwarded from the caller.
    unsafe {
        asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Write a 16-bit word to an I/O port.
///
/// # Safety
///
/// The port must belong to the caller.
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: forwarded from the caller.
    unsafe {
        asm!(
            "out dx, ax",
            in("dx") port,
            in("ax") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Read a byte from an I/O port.
///
/// # Safety
///
/// The port must belong to the caller.
unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: forwarded from the caller.
    unsafe {
        asm!(
            "in al, dx",
            out("al") value,
            in("dx") port,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}

/// Initialise COM1 for 115200 8N1.
pub fn init() {
    // SAFETY: these are the documented 16550 registers of COM1.
    unsafe {
        outb(COM1 + 1, 0x00); // interrupts off
        outb(COM1 + 3, 0x80); // DLAB on
        outb(COM1 + 0, 0x01); // divisor low: 115200
        outb(COM1 + 1, 0x00); // divisor high
        outb(COM1 + 3, 0x03); // 8N1
        outb(COM1 + 2, 0xC7); // FIFO on/clear
        outb(COM1 + 4, 0x0B); // DTR/RTS/OUT2
    }
}

/// Write one byte, polling for transmitter readiness.
pub fn write_byte(byte: u8) {
    if byte == b'\n' {
        write_byte(b'\r');
    }
    // SAFETY: COM1 is initialised and the LSR/data registers are valid.
    unsafe {
        while inb(COM1 + 5) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        outb(COM1, byte);
    }
}

/// Write a string.
pub fn write_str(text: &str) {
    for byte in text.bytes() {
        write_byte(byte);
    }
}

/// Writer usable with `core::fmt`.
pub struct SerialWriter;

impl fmt::Write for SerialWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write_str(text);
        Ok(())
    }
}

/// Print to COM1.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = core::write!($crate::serial::SerialWriter, $($arg)*);
    }};
}

/// Print to COM1 with a newline.
#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = core::writeln!($crate::serial::SerialWriter, $($arg)*);
    }};
}
