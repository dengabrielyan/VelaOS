//! COM1 (16550 UART) output and raw x86 port I/O helpers.
//!
//! Adapted from the sibling `pe-user` selftest kernel.

use core::arch::asm;
use core::fmt;

/// COM1 base I/O port.
pub const COM1: u16 = 0x3F8;

const DATA: u16 = COM1;
const IER: u16 = COM1 + 1;
const FCR: u16 = COM1 + 2;
const LCR: u16 = COM1 + 3;
const MCR: u16 = COM1 + 4;
const LSR: u16 = COM1 + 5;

const LSR_THRE: u8 = 0x20;

/// Write `value` to the 8-bit I/O port `port`.
///
/// # Safety
///
/// The caller must own `port` and run at a privilege level allowed to do
/// port I/O.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: `out` only touches the port the caller granted us.
    unsafe {
        asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Read the 8-bit I/O port `port`.
///
/// # Safety
///
/// Same contract as [`outb`].
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: `in` only touches the port the caller granted us.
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

/// Write `value` to the 16-bit I/O port `port`.
///
/// # Safety
///
/// Same contract as [`outb`].
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: `out` only touches the port the caller granted us.
    unsafe {
        asm!(
            "out dx, ax",
            in("dx") port,
            in("ax") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Handle for the COM1 UART.
#[derive(Clone, Copy, Debug, Default)]
pub struct Serial;

impl Serial {
    /// Create a handle for COM1.
    pub const fn new() -> Self {
        Self
    }

    /// Configure COM1 for 115200 8N1, FIFOs enabled, interrupts disabled.
    pub fn init(&self) {
        // SAFETY: COM1 is the standard PC serial port and these are the
        // documented 16550 configuration registers.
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

    /// Write one byte, waiting for the transmit holding register.
    pub fn write_byte(&self, byte: u8) {
        // SAFETY: polling THRE and writing DATA is the normal 16550 TX path.
        unsafe {
            while inb(LSR) & LSR_THRE == 0 {
                core::hint::spin_loop();
            }
            outb(DATA, byte);
        }
    }

    /// Write a byte slice.
    pub fn write_bytes(&self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }
}

static SERIAL: Serial = Serial::new();

/// Global COM1 handle.
pub fn com1() -> &'static Serial {
    &SERIAL
}

/// Console sink: write raw bytes to COM1.
pub fn write_serial(bytes: &[u8]) {
    com1().write_bytes(bytes);
}

/// Format and write to COM1.
#[doc(hidden)]
pub fn _print(args: fmt::Arguments<'_>) {
    use fmt::Write as _;
    struct Writer;
    impl fmt::Write for Writer {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            com1().write_bytes(text.as_bytes());
            Ok(())
        }
    }
    let _ = Writer.write_fmt(args);
}

/// Print to COM1.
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
