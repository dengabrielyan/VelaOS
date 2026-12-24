// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! The kernel's single text-console sink.
//!
//! After boot it is a `rustos-console` framebuffer console: glyphs and cursor
//! are drawn into a cached RAM backbuffer, and only dirty rectangles are
//! copied to GOP VRAM. Every displayed byte is mirrored to COM1 by the console
//! crate, so the serial log remains the automation surface. Input is polled
//! from the PS/2 keyboard first and COM1 second.
//!
//! [`KernelOut`] and [`KernelKeys`] are the zero-sized adapters that plug this
//! sink into the `rustos-shell` engine (`ConsoleSink` / `KeyInput`); the shell
//! never owns the hardware, so kernel messages keep using the same sink.
//!
//! Access is serialized by disabling interrupts on this single-core kernel.
//! A re-entrant attempt (panic inside a sink write) falls back to COM1 rather
//! than aliasing the console.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use rustos_console::keyboard::Keyboard;
use rustos_console::serial;
use rustos_console::FramebufferConsole;
use rustos_cpu::asm::InterruptGuard;
use rustos_cpu::sync::SyncUnsafeCell;
use rustos_kernel_v3::text::split_crlf;

/// Capacity of the GUI text queue (kernel + PE output between drains).
#[cfg(feature = "gui")]
const TEXT_QUEUE_CAPACITY: usize = 8192;
/// Sentinel pushed by [`clear`]: the GUI drains it as "clear the terminal".
#[cfg(feature = "gui")]
pub const CLEAR_MARKER: u8 = 0x0c;

/// The hardware console: framebuffer output + polled keyboard.
pub struct KernelConsole {
    console: FramebufferConsole<'static>,
    keyboard: Option<Keyboard>,
}

impl KernelConsole {
    fn write_bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.console.put_byte(*byte);
        }
    }

    fn write_str(&mut self, text: &str) {
        self.console.write_str(text);
    }

    fn clear(&mut self) {
        self.console.clear();
    }

    fn read_key(&mut self) -> Option<u8> {
        let key = self.keyboard.as_mut().and_then(Keyboard::read_char);
        key.or_else(serial::try_read_byte)
    }
}

/// `rustos-shell` output adapter: writes to the global kernel sink.
pub struct KernelOut;

impl rustos_shell::ConsoleSink for KernelOut {
    fn write_bytes(&mut self, bytes: &[u8]) {
        // Keep lone CRs (line repaint) but not the CR of a CRLF pair: the
        // COM1 mirror expands LF to CRLF by itself.
        split_crlf(bytes, write_bytes);
    }

    fn clear(&mut self) {
        clear();
    }
}

/// `rustos-shell` key source: polled PS/2 first, then COM1.
pub struct KernelKeys;

impl rustos_shell::KeyInput for KernelKeys {
    fn read_key(&mut self) -> Option<u8> {
        read_key()
    }
}

static SINK: SyncUnsafeCell<Option<KernelConsole>> = SyncUnsafeCell::new(None);
static SINK_BUSY: AtomicBool = AtomicBool::new(false);

/// True once the GUI desktop owns the screen. From then on console text goes
/// to COM1 and to the GUI terminal (through [`TEXT_QUEUE`]) instead of the
/// text framebuffer console.
#[cfg(feature = "gui")]
static GUI_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Bytes waiting to be drained into the GUI terminal.
#[cfg(feature = "gui")]
static TEXT_QUEUE: SyncUnsafeCell<[u8; TEXT_QUEUE_CAPACITY]> =
    SyncUnsafeCell::new([0; TEXT_QUEUE_CAPACITY]);
#[cfg(feature = "gui")]
static TEXT_HEAD: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
#[cfg(feature = "gui")]
static TEXT_TAIL: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Install the framebuffer console. Must be called after `ExitBootServices`
/// (the backbuffer was already allocated by Boot Services).
pub fn init(
    console: FramebufferConsole<'static>,
    keyboard: Option<Keyboard>,
) {
    let _irq = InterruptGuard::new();
    // SAFETY: interrupts are off on a single core; this is the one init.
    unsafe {
        *SINK.get() = Some(KernelConsole { console, keyboard });
    }
}

/// Switch console output to the GUI terminal + COM1.
///
/// Kernel messages and the ring-3 PE's `WriteFile` bytes are queued here and
/// drained by the GUI loop into the terminal window; the serial mirror keeps
/// the automation transcript complete.
#[cfg(feature = "gui")]
pub fn enter_gui() {
    let _irq = InterruptGuard::new();
    GUI_ACTIVE.store(true, Ordering::Release);
}

/// Whether the GUI owns console output.
#[cfg(feature = "gui")]
pub fn gui_active() -> bool {
    GUI_ACTIVE.load(Ordering::Acquire)
}

/// Pop one byte queued for the GUI terminal.
#[cfg(feature = "gui")]
pub fn pop_text() -> Option<u8> {
    let _irq = InterruptGuard::new();
    let head = TEXT_HEAD.load(Ordering::Relaxed);
    if head == TEXT_TAIL.load(Ordering::Acquire) {
        return None;
    }
    // SAFETY: interrupts are off, so this is the only consumer; the producer
    // only writes at `tail`, which differs from `head` while non-empty.
    let byte = unsafe { (*TEXT_QUEUE.get())[head] };
    TEXT_HEAD.store((head + 1) % TEXT_QUEUE_CAPACITY, Ordering::Release);
    Some(byte)
}

/// Queue bytes for the GUI terminal (caller holds the interrupt guard).
#[cfg(feature = "gui")]
fn queue_text(bytes: &[u8]) {
    for &byte in bytes {
        let tail = TEXT_TAIL.load(Ordering::Relaxed);
        let next = (tail + 1) % TEXT_QUEUE_CAPACITY;
        if next == TEXT_HEAD.load(Ordering::Acquire) {
            return; // full: drop, COM1 still has the byte
        }
        // SAFETY: single producer (interrupts off); the consumer only reads
        // at `head`.
        unsafe { (*TEXT_QUEUE.get())[tail] = byte };
        TEXT_TAIL.store(next, Ordering::Release);
    }
}

/// Run `f` with exclusive access to the sink.
///
/// Returns `None` when there is no sink yet or a re-entrant call was detected.
fn with_sink<R>(f: impl FnOnce(&mut KernelConsole) -> R) -> Option<R> {
    let irq = InterruptGuard::new();
    if SINK_BUSY.swap(true, Ordering::Acquire) {
        return None;
    }
    // SAFETY: SINK_BUSY makes this the only live access; interrupts are off,
    // and the flag is cleared before `irq` restores them.
    let result = unsafe { (*SINK.get()).as_mut().map(f) };
    SINK_BUSY.store(false, Ordering::Release);
    drop(irq);
    result
}

/// Write UTF-8 text to the sink (COM1 fallback before init).
pub fn write_str(text: &str) {
    #[cfg(feature = "gui")]
    if gui_active() {
        let _irq = InterruptGuard::new();
        queue_text(text.as_bytes());
        drop(_irq);
        serial::write_str(text);
        return;
    }
    if with_sink(|sink| sink.write_str(text)).is_none() {
        serial::write_str(text);
    }
}

/// Write raw bytes to the sink (COM1 fallback before init).
pub fn write_bytes(bytes: &[u8]) {
    #[cfg(feature = "gui")]
    if gui_active() {
        {
            let _irq = InterruptGuard::new();
            queue_text(bytes);
        }
        for &byte in bytes {
            serial::console_mirror(byte);
        }
        return;
    }
    if with_sink(|sink| sink.write_bytes(bytes)).is_none() {
        for byte in bytes {
            serial::write_byte(*byte);
        }
    }
}

/// Clear the visible console.
pub fn clear() {
    #[cfg(feature = "gui")]
    if gui_active() {
        let _irq = InterruptGuard::new();
        queue_text(&[CLEAR_MARKER]);
        drop(_irq);
        serial::write_str("\x1b[2J\x1b[H");
        return;
    }
    if with_sink(|sink| sink.clear()).is_none() {
        serial::write_str("\x1b[2J\x1b[H");
    }
}

/// Poll one key from PS/2 or COM1.
pub fn read_key() -> Option<u8> {
    #[cfg(feature = "gui")]
    if gui_active() {
        // The GUI owns the i8042 through the PS/2 pump and IRQ12; a polled
        // keyboard read here would steal mouse bytes.
        return serial::try_read_byte();
    }
    with_sink(|sink| sink.read_key())
        .flatten()
        .or_else(serial::try_read_byte)
}

/// Format into a bounded stack buffer and write once.
pub fn _print(args: fmt::Arguments<'_>) {
    write_fmt(args);
}

/// Bounded formatting entry point shared with the panic handler.
pub fn write_fmt(args: fmt::Arguments<'_>) {
    let mut buffer = StackWriter::default();
    let _ = buffer.write_fmt(args);
    write_str(buffer.as_str());
}

/// Fixed-size formatter: no heap, safe in exception and panic context.
struct StackWriter {
    bytes: [u8; 2048],
    len: usize,
}

impl Default for StackWriter {
    fn default() -> Self {
        Self {
            bytes: [0; 2048],
            len: 0,
        }
    }
}

impl StackWriter {
    fn as_str(&self) -> &str {
        // fmt only emits valid UTF-8, but a truncation may cut a multi-byte
        // sequence; fall back to empty rather than panicking.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl Write for StackWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let bytes = text.as_bytes();
        let room = self.bytes.len().saturating_sub(self.len);
        let take = bytes.len().min(room);
        self.bytes[self.len..self.len + take].copy_from_slice(&bytes[..take]);
        self.len += take;
        Ok(())
    }
}
