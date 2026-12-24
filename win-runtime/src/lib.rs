//! Host-independent Win32 user-mode runtime used by `rustos-pe-kernel`.
//!
//! The crate contains no privileged code and no host pointers in its public
//! ABI. Guest memory, console output, wall-clock-free services and guest file
//! descriptors are supplied through [`GuestBackend`]. Kernel-side file access
//! is supplied through [`HostServices`]; the runtime never invents a
//! successful file operation when the host cannot perform it.
//!
//! * [`catalog`] is the authoritative list of implemented imports.
//! * [`runtime`] owns per-process arguments, environment, guest handles,
//!   module state and the guest heap.
//! * [`window`] is the extensible `user32` call gateway for `win-apps`.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(test)]
extern crate std;

pub mod backend;
pub mod call;
pub mod catalog;
mod cell;
pub mod error;
pub mod runtime;
pub mod utf;
pub mod window;

mod api;
#[cfg(test)]
mod tests;

pub use backend::{
    ConsoleStream, GuestBackend, HostFileStat, HostServices,
};
pub use call::{arg, CallContext, RawWinContext, WIN32_SYSCALL_BASE};
pub use catalog::{ApiFunction, ApiSpec, API_SPECS};
pub use error::*;
pub use runtime::{
    module_mask_for_dll, EnvironmentVar, LaunchParameters, Runtime, HEAP_BASE, HEAP_END,
    HEAP_SIZE,
};
pub use window::{
    register_window_call, register_wndproc_lookup, unregister_window_call, wndproc_for,
    WindowCall, WndProcLookup,
};

/// Dispatch one catalog API. Returns `(return_value, win32_error, exit_code)`.
///
/// A non-zero `win32_error` is also stored through
/// [`GuestBackend::set_last_error`], matching Win32 failure behaviour; a
/// successful call does not clear the previous error. `exit_code` is `Some`
/// when a CRT termination API requested process exit.
pub fn dispatch(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> DispatchResult {
    let outcome = api::dispatch(function, context, runtime, backend);
    if outcome.error != 0 {
        backend.set_last_error(outcome.error);
    }
    DispatchResult {
        value: outcome.value,
        error: outcome.error,
        exit_code: outcome.exit_code,
    }
}

/// Handle legacy `WriteFile` on a guest file descriptor created through
/// `CreateFileA/W`. Console handles continue through `pe-kernel`'s original
/// system call path.
pub fn write_file_guest(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> DispatchResult {
    match api::write_file_guest(context, runtime, backend) {
        Ok(value) => DispatchResult {
            value,
            error: 0,
            exit_code: None,
        },
        Err(error) => {
            backend.set_last_error(error);
            DispatchResult {
                value: 0,
                error,
                exit_code: None,
            }
        }
    }
}

/// Result of one Win32 API dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchResult {
    /// Value returned in `rax`.
    pub value: u64,
    /// Win32 error code, or zero on success.
    pub error: u32,
    /// Requested process exit code for CRT `exit`/`abort`, if any.
    pub exit_code: Option<u32>,
}
