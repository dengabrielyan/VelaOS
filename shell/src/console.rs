//! The two hardware-facing traits of the shell.
//!
//! The kernel implements [`ConsoleSink`] over its framebuffer console,
//! serial port or both, and [`KeyInput`] over the PS/2 keyboard, serial
//! receiver or a scripted test source. Nothing in this crate depends on
//! UEFI, x86 port I/O or any particular device.

use core::fmt;

/// An output device for the shell.
///
/// Implementations decide how bytes reach the user: a framebuffer console
/// can interpret `\r`, `\n` and `\x08`, a serial port sends them as-is.
pub trait ConsoleSink {
    /// Write raw bytes to the console.
    fn write_bytes(&mut self, bytes: &[u8]);

    /// Clear the screen (and, typically, home the cursor).
    fn clear(&mut self);

    /// Write one byte. Convenience for [`ConsoleSink::write_bytes`].
    fn write_byte(&mut self, byte: u8) {
        self.write_bytes(&[byte]);
    }

    /// Write a string. Convenience for [`ConsoleSink::write_bytes`].
    fn write_str(&mut self, text: &str) {
        self.write_bytes(text.as_bytes());
    }

    /// Write a string followed by a newline.
    fn write_line(&mut self, text: &str) {
        self.write_str(text);
        self.write_byte(b'\n');
    }
}

/// A source of raw key bytes.
///
/// The shell consumes bytes, not decoded keys: printable ASCII arrives as
/// itself, Enter as `\r` or `\n`, Backspace as `\x08` or `\x7f`, Ctrl+C as
/// `\x03`, Ctrl+D as `\x04`, and the arrow keys as the usual escape
/// sequences (`ESC [ A` / `ESC [ B`).
pub trait KeyInput {
    /// Return the next key byte, or `None` when no key is available yet.
    ///
    /// A blocking implementation waits and returns `Some`; a polling
    /// implementation returns `None` immediately when the queue is empty.
    fn read_key(&mut self) -> Option<u8>;
}

/// Adapts a [`ConsoleSink`] to [`core::fmt::Write`], so `write!` can be used
/// without an allocator.
///
/// ```
/// use core::fmt::Write as _;
/// use rustos_shell::{ConsoleSink, SinkWriter};
///
/// struct CountingSink { bytes: usize }
/// impl ConsoleSink for CountingSink {
///     fn write_bytes(&mut self, bytes: &[u8]) { self.bytes += bytes.len(); }
///     fn clear(&mut self) { self.bytes = 0; }
/// }
///
/// let mut sink = CountingSink { bytes: 0 };
/// write!(SinkWriter::new(&mut sink), "{} + {} = {}", 2, 3, 5).unwrap();
/// assert_eq!(sink.bytes, "2 + 3 = 5".len());
/// ```
pub struct SinkWriter<'a> {
    sink: &'a mut dyn ConsoleSink,
}

impl<'a> SinkWriter<'a> {
    /// Wrap a console sink.
    pub fn new(sink: &'a mut dyn ConsoleSink) -> Self {
        Self { sink }
    }
}

impl fmt::Write for SinkWriter<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.sink.write_str(text);
        Ok(())
    }
}
