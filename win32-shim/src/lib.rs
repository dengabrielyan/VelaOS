#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
//! Minimal `kernel32`-compatible shim for the RustOS PE loader.
//!
//! RustOS loads and runs Windows PE32+ console executables on bare-metal UEFI.
//! This crate provides the handful of `kernel32.dll` entry points those
//! executables import, plus a name resolver the loader uses to patch the PE
//! import table.
//!
//! The crate is `no_std`, has no dependencies, and keeps all mutable state in
//! atomics, so it is sound for the single-threaded bare-metal loader while
//! still being free of data races if threading is ever added.
//!
//! # Loader integration
//!
//! 1. Register where `WriteFile` output goes (for example COM1 serial):
//!    [`set_output_writer`].
//! 2. Register what `ExitProcess` does (print the code, then return to
//!    firmware or stop the machine): [`set_exit_handler`].
//! 3. For every PE import, call [`resolve_import`] with the DLL and function
//!    names from the import table. `Some(address)` means the import is
//!    supported; `None` means the loader must fail with a clear diagnostic.
//!
//! ```ignore
//! unsafe fn serial_writer(bytes: *const u8, len: usize) { /* ... */ }
//! unsafe fn exit_to_firmware(code: u32) -> ! { /* ... */ }
//!
//! rustos_win32_shim::set_output_writer(Some(serial_writer));
//! rustos_win32_shim::set_exit_handler(Some(exit_to_firmware));
//!
//! let addr = rustos_win32_shim::resolve_import(b"kernel32.dll", b"WriteFile");
//! assert!(addr.is_some());
//! ```
//!
//! # Exported symbols
//!
//! The entry points are `extern "system"` (the Windows x64 ABI on the UEFI
//! target) and `#[unsafe(no_mangle)]`, so a linked PE sees them under their
//! Win32 names: `GetStdHandle`, `WriteFile`, `ExitProcess`, `GetLastError`,
//! `SetLastError`.

#[cfg(test)]
extern crate std;

mod config;
mod kernel32;
mod resolver;

pub use config::{
    ExitHandler, OutputWriter, exit_handler, output_writer, set_exit_handler, set_output_writer,
};
pub use kernel32::{
    ERROR_INVALID_FUNCTION, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    ExitProcess, FALSE, GetLastError, GetStdHandle, INVALID_HANDLE_VALUE, STD_ERROR_HANDLE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetLastError, TRUE, WriteFile, last_error, set_last_error,
};
pub use resolver::{resolve_export, resolve_import};

#[cfg(test)]
mod tests;
