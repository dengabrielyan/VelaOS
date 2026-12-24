//! Kernel console: a pluggable writer with COM1 as the default.
//!
//! Exception handlers print through [`print`]; a test or a kernel can
//! redirect the output with [`set_writer`] without touching the handlers.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicUsize, Ordering};

/// Signature of a console writer.
pub type WriterFn = fn(&str);

static WRITER: AtomicUsize = AtomicUsize::new(0);

/// Redirect console output to `writer` (`None` restores COM1).
pub fn set_writer(writer: Option<WriterFn>) {
    let address = match writer {
        Some(function) => function as usize,
        None => 0,
    };
    WRITER.store(address, Ordering::Relaxed);
}

/// Print a string to the registered writer (COM1 by default).
pub fn print(text: &str) {
    let address = WRITER.load(Ordering::Relaxed);
    if address == 0 {
        crate::serial::write_str(text);
    } else {
        // SAFETY: `WRITER` only ever holds a `WriterFn` stored by
        // `set_writer` (function pointers are non-zero on x86_64).
        let writer: WriterFn = unsafe { core::mem::transmute::<usize, WriterFn>(address) };
        writer(text);
    }
}

/// Print formatted text to the console.
pub fn print_fmt(args: fmt::Arguments<'_>) {
    let _ = Printer.write_fmt(args);
}

struct Printer;

impl Write for Printer {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        print(text);
        Ok(())
    }
}

/// Print an unsigned value in decimal.
pub fn print_dec(value: u64) {
    let mut buffer = [0u8; 20];
    let mut index = buffer.len();
    let mut rest = value;
    loop {
        index -= 1;
        buffer[index] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    // SAFETY: the slice only contains ASCII digits.
    print(core::str::from_utf8(&buffer[index..]).unwrap_or("?"));
}

/// Print an unsigned value in hexadecimal with a `0x` prefix and no leading
/// zeroes (`0x0` for zero).
pub fn print_hex(value: u64) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    print("0x");
    let mut started = false;
    for shift in (0..16).rev() {
        let digit = ((value >> (shift * 4)) & 0xF) as usize;
        if digit != 0 || started || shift == 0 {
            started = true;
            let byte = [DIGITS[digit]];
            // SAFETY: one ASCII hex digit.
            print(core::str::from_utf8(&byte).unwrap_or("?"));
        }
    }
}

/// Print to the kernel console (COM1 by default).
#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {
        $crate::console::print_fmt(format_args!($($arg)*))
    };
}

/// Print a line to the kernel console, CRLF terminated.
#[macro_export]
macro_rules! kprintln {
    () => {
        $crate::kprint!("\r\n")
    };
    ($($arg:tt)*) => {{
        $crate::kprint!($($arg)*);
        $crate::kprint!("\r\n");
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::sync::Mutex;
    use std::vec::Vec;

    static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    fn capture(text: &str) {
        OUTPUT.lock().unwrap().extend_from_slice(text.as_bytes());
    }

    fn captured() -> String {
        let mut guard = OUTPUT.lock().unwrap();
        let text = String::from_utf8(guard.clone()).unwrap();
        guard.clear();
        text
    }

    #[test]
    fn hex_and_dec_formatting() {
        set_writer(Some(capture));
        print_hex(0);
        print_hex(0xdead_beef);
        print_dec(0);
        print_dec(1234567);
        assert_eq!(captured(), "0x00xdeadbeef01234567");
        set_writer(None);
    }
}
