//! The `kernel32.dll` entry points exported by the shim.
//!
//! Every function is `extern "system"` (Windows x64 on the UEFI target) and
//! `#[unsafe(no_mangle)]`, so the PE loader can resolve imports to these
//! symbols directly.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::config::{exit_handler, output_writer};

/// Win32 `TRUE` (`BOOL`).
pub const TRUE: i32 = 1;
/// Win32 `FALSE` (`BOOL`).
pub const FALSE: i32 = 0;

/// Standard input pseudo-handle, `(DWORD)-10`.
pub const STD_INPUT_HANDLE: u32 = -10i32 as u32;
/// Standard output pseudo-handle, `(DWORD)-11`.
pub const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
/// Standard error pseudo-handle, `(DWORD)-12`.
pub const STD_ERROR_HANDLE: u32 = -12i32 as u32;
/// Win32 `INVALID_HANDLE_VALUE`, `(HANDLE)-1`.
pub const INVALID_HANDLE_VALUE: *mut c_void = usize::MAX as *mut c_void;

/// Win32 `ERROR_INVALID_FUNCTION`.
pub const ERROR_INVALID_FUNCTION: u32 = 1;
/// Win32 `ERROR_INVALID_HANDLE`.
pub const ERROR_INVALID_HANDLE: u32 = 6;
/// Win32 `ERROR_NOT_SUPPORTED`.
pub const ERROR_NOT_SUPPORTED: u32 = 50;
/// Win32 `ERROR_INVALID_PARAMETER`.
pub const ERROR_INVALID_PARAMETER: u32 = 87;

/// `GetLastError` storage. Win32 keeps this per thread; the bare-metal loader
/// is single-threaded, so one process-wide value is equivalent.
static LAST_ERROR: AtomicU32 = AtomicU32::new(0);

/// Reads the shim's `GetLastError` value.
#[must_use]
pub fn last_error() -> u32 {
    LAST_ERROR.load(Ordering::Relaxed)
}

/// Sets the shim's `GetLastError` value.
pub fn set_last_error(code: u32) {
    LAST_ERROR.store(code, Ordering::Relaxed);
}

/// Win32 `GetLastError`.
#[unsafe(no_mangle)]
pub extern "system" fn GetLastError() -> u32 {
    last_error()
}

/// Win32 `SetLastError`.
#[unsafe(no_mangle)]
pub extern "system" fn SetLastError(dw_err_code: u32) {
    set_last_error(dw_err_code);
}

/// Returns the Windows-style pseudo-handle value for a standard handle.
///
/// The value is sign-extended like `(LONG_PTR)(DWORD)n`, matching how a 64-bit
/// Windows process sees `STD_*_HANDLE`.
#[inline]
fn pseudo_handle(n_std_handle: u32) -> *mut c_void {
    (n_std_handle as i32 as isize) as *mut c_void
}

/// Compares a handle by its low 32 bits, so both the sign-extended
/// (`0xFFFF_FFFF_FFFF_FFF5`) and zero-extended (`0x0000_0000_FFFF_FFF5`)
/// encodings of a pseudo-handle are recognized. The loader passes only these
/// pseudo-handles, never real kernel handles, so the low words are unambiguous.
#[inline]
fn handle_id(handle: *mut c_void) -> u32 {
    handle as usize as u32
}

/// Win32 `GetStdHandle`.
///
/// Returns the pseudo-handle for `STD_INPUT_HANDLE`, `STD_OUTPUT_HANDLE` or
/// `STD_ERROR_HANDLE`. For any other value it returns `INVALID_HANDLE_VALUE`
/// and sets `GetLastError()` to `ERROR_INVALID_PARAMETER`, as Windows does.
///
/// The shim has no input device, so the stdin pseudo-handle is only an
/// identifier: no read function is implemented for it.
#[unsafe(no_mangle)]
pub extern "system" fn GetStdHandle(n_std_handle: u32) -> *mut c_void {
    match n_std_handle {
        STD_INPUT_HANDLE | STD_OUTPUT_HANDLE | STD_ERROR_HANDLE => pseudo_handle(n_std_handle),
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            INVALID_HANDLE_VALUE
        }
    }
}

/// Win32 `WriteFile`, for console output only.
///
/// Writes `n_number_of_bytes_to_write` bytes from `lp_buffer` through the
/// callback registered with [`crate::set_output_writer`] and stores the byte
/// count in `lp_number_of_bytes_written`.
///
/// Supported:
/// - `h_file` is the stdout or stderr pseudo-handle (from `GetStdHandle`).
/// - `lp_overlapped` is null (synchronous console writes).
/// - Zero-length writes, even with a null buffer.
///
/// On failure it returns [`FALSE`], sets `GetLastError()`, and writes `0` to
/// `lp_number_of_bytes_written` when that pointer is valid:
/// - `ERROR_INVALID_HANDLE`: not stdout/stderr.
/// - `ERROR_INVALID_PARAMETER`: null byte-count pointer, non-null
///   `lp_overlapped`, or a null buffer with a non-zero length.
/// - `ERROR_NOT_SUPPORTED`: no output writer is registered.
///
/// # Safety
///
/// `lp_buffer` must be readable for `n_number_of_bytes_to_write` bytes,
/// `lp_number_of_bytes_written` must be writable or null, and
/// `lp_overlapped` must be null or point to a valid `OVERLAPPED` (it is
/// rejected, but must still be a valid pointer to pass).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn WriteFile(
    h_file: *mut c_void,
    lp_buffer: *const u8,
    n_number_of_bytes_to_write: u32,
    lp_number_of_bytes_written: *mut u32,
    lp_overlapped: *mut c_void,
) -> i32 {
    if !lp_number_of_bytes_written.is_null() {
        // SAFETY: the caller guarantees a writable pointer (documented above).
        unsafe { lp_number_of_bytes_written.write(0) };
    }

    let handle = handle_id(h_file);
    if handle != STD_OUTPUT_HANDLE && handle != STD_ERROR_HANDLE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if lp_number_of_bytes_written.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !lp_overlapped.is_null() {
        // The shim has no asynchronous I/O; pretending to complete an
        // overlapped write would silently corrupt the caller's OVERLAPPED.
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if n_number_of_bytes_to_write == 0 {
        return TRUE;
    }
    if lp_buffer.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let Some(writer) = output_writer() else {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    };

    // SAFETY: `lp_buffer` is valid for the requested length and the writer
    // contract (see `OutputWriter`) requires it to consume the bytes without
    // unwinding or re-entering the shim.
    unsafe { writer(lp_buffer, n_number_of_bytes_to_write as usize) };
    // SAFETY: checked non-null above; the caller guarantees writability.
    unsafe { lp_number_of_bytes_written.write(n_number_of_bytes_to_write) };
    TRUE
}

/// Win32 `ExitProcess`.
///
/// Calls the handler registered with [`crate::set_exit_handler`], which never
/// returns, so the loader can print the exit code and return to firmware or
/// stop the machine. With no handler registered, it halts forever.
///
/// # Safety
///
/// The registered handler must uphold its contract (never return, leave the
/// machine in a sane state), and calling this function terminates the
/// current program: no destructors or cleanup code run.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ExitProcess(u_exit_code: u32) -> ! {
    match exit_handler() {
        // SAFETY: the registered handler's contract is to never return.
        Some(handler) => unsafe { handler(u_exit_code) },
        None => loop {
            core::hint::spin_loop();
        },
    }
}
