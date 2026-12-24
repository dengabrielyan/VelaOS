//! COM1 serial driver for the 16550-compatible UART (115200 8N1).
//!
//! The port I/O uses inline assembly and is therefore x86-specific; this
//! crate is built for `x86_64-unknown-uefi`.

use core::arch::asm;
use core::fmt;

/// COM1 base I/O port.
pub const COM1: u16 = 0x3F8;

const DATA: u16 = COM1; // +0: receive/transmit
const IER: u16 = COM1 + 1; // +1: interrupt enable
const FCR: u16 = COM1 + 2; // +2: FIFO control
const LCR: u16 = COM1 + 3; // +3: line control
const MCR: u16 = COM1 + 4; // +4: modem control
const LSR: u16 = COM1 + 5; // +5: line status

const LSR_DATA_READY: u8 = 0x01;
const LSR_THRE: u8 = 0x20;

/// Write a byte to an I/O port.
#[inline]
unsafe fn outb(port: u16, value: u8) {
    // SAFETY: caller guarantees the port belongs to the COM1 UART.
    unsafe {
        asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Read a byte from an I/O port.
#[inline]
unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: caller guarantees the port belongs to the COM1 UART.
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

/// COM1 serial port handle.
///
/// This is a zero-sized handle; the UART itself is global hardware. Create
/// one with [`Serial::new`] and call [`Serial::init`] once before using it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Serial;

impl Serial {
    /// Create a handle for COM1.
    pub const fn new() -> Self {
        Self
    }

    /// Configure COM1 for 115200 baud, 8 data bits, no parity, 1 stop bit.
    pub fn init(&self) {
        // SAFETY: COM1 is the standard PC serial port and these are the
        // documented 16550 configuration registers.
        unsafe {
            outb(IER, 0x00); // disable UART interrupts
            outb(LCR, 0x80); // enable DLAB
            outb(DATA, 0x01); // divisor low byte: 1 -> 115200 baud
            outb(IER, 0x00); // divisor high byte: 0
            outb(LCR, 0x03); // 8N1, DLAB off
            outb(FCR, 0xC7); // enable + clear FIFOs, 14-byte threshold
            outb(MCR, 0x0B); // DTR, RTS, OUT2
        }
    }

    /// Current line status register value.
    pub fn line_status(&self) -> u8 {
        // SAFETY: LSR is a read-only status register of COM1.
        unsafe { inb(LSR) }
    }

    /// Write one byte, waiting until the transmit holding register is empty.
    pub fn write_byte(&self, byte: u8) {
        // SAFETY: polling THRE and writing the data register is the normal
        // 16550 transmit path.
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

    /// Write a string.
    pub fn write_str(&self, text: &str) {
        self.write_bytes(text.as_bytes());
    }

    /// Read a byte if one is available (non-blocking).
    pub fn try_read_byte(&self) -> Option<u8> {
        // SAFETY: reading LSR then the data register when ready is the
        // documented 16550 receive path.
        unsafe {
            if inb(LSR) & LSR_DATA_READY != 0 {
                Some(inb(DATA))
            } else {
                None
            }
        }
    }

    /// Block until a byte arrives and return it.
    pub fn read_byte(&self) -> u8 {
        loop {
            if let Some(byte) = self.try_read_byte() {
                return byte;
            }
            core::hint::spin_loop();
        }
    }
}

impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        Serial::write_str(self, text);
        Ok(())
    }
}

static SERIAL: Serial = Serial::new();

/// Global COM1 handle.
pub fn com1() -> &'static Serial {
    &SERIAL
}

/// Format and write to COM1 (used by the `serial_print!` macros).
#[doc(hidden)]
pub fn _print(args: fmt::Arguments<'_>) {
    use fmt::Write as _;
    let mut serial = Serial::new();
    let _ = serial.write_fmt(args);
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
