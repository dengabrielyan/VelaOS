//! Configuration hooks and global state of the shim.
//!
//! The shim is loaded into a single-threaded bare-metal UEFI application, so
//! process-wide state is an accurate model of Win32's per-process/per-thread
//! state. The values live in atomics rather than `static mut`: this avoids
//! data races (and the `static_mut_refs` footgun) at no cost on x86_64, where
//! these atomics are lock-free.

use core::sync::atomic::{AtomicUsize, Ordering};

/// Callback used by [`crate::WriteFile`] to emit bytes to stdout/stderr.
///
/// # Safety
///
/// The shim calls this function with a non-null `bytes` pointer that is valid
/// for reads of `len` bytes for the duration of the call. The callback must
/// not unwind or panic, must not return before consuming the bytes, and must
/// not re-enter `WriteFile` with the same writer.
pub type OutputWriter = unsafe fn(bytes: *const u8, len: usize);

/// Callback used by [`crate::ExitProcess`].
///
/// # Safety
///
/// The handler must never return. It is expected to print `exit_code` (for
/// example to serial) and then return to UEFI boot services, reset the
/// system, or halt the machine.
pub type ExitHandler = unsafe fn(exit_code: u32) -> !;

/// Registered output writer, stored as a function address (`0` = none).
static OUTPUT_WRITER: AtomicUsize = AtomicUsize::new(0);
/// Registered exit handler, stored as a function address (`0` = none).
static EXIT_HANDLER: AtomicUsize = AtomicUsize::new(0);

/// Registers the output writer used by `WriteFile`, or clears it with `None`.
pub fn set_output_writer(writer: Option<OutputWriter>) {
    OUTPUT_WRITER.store(writer.map_or(0, |f| f as usize), Ordering::SeqCst);
}

/// Returns the currently registered output writer, if any.
#[must_use]
pub fn output_writer() -> Option<OutputWriter> {
    let raw = OUTPUT_WRITER.load(Ordering::SeqCst);
    if raw == 0 {
        return None;
    }
    // SAFETY: non-zero values in OUTPUT_WRITER are only ever produced by
    // `set_output_writer` from a live `OutputWriter` function pointer, and
    // function code is valid for the whole lifetime of the program.
    Some(unsafe { core::mem::transmute::<usize, OutputWriter>(raw) })
}

/// Registers the handler called by `ExitProcess`, or clears it with `None`.
///
/// With no handler registered, `ExitProcess` halts in a loop.
pub fn set_exit_handler(handler: Option<ExitHandler>) {
    EXIT_HANDLER.store(handler.map_or(0, |f| f as usize), Ordering::SeqCst);
}

/// Returns the currently registered exit handler, if any.
#[must_use]
pub fn exit_handler() -> Option<ExitHandler> {
    let raw = EXIT_HANDLER.load(Ordering::SeqCst);
    if raw == 0 {
        return None;
    }
    // SAFETY: non-zero values in EXIT_HANDLER are only ever produced by
    // `set_exit_handler` from a live `ExitHandler` function pointer, and
    // function code is valid for the whole lifetime of the program.
    Some(unsafe { core::mem::transmute::<usize, ExitHandler>(raw) })
}
