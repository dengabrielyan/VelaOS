//! `rustos-kexec` runs a native x86-64 Windows PE32+ image in an already-running
//! kernel context.
//!
//! The crate is `no_std`, allocates nothing itself and has no dependencies
//! other than [`rustos_pe_loader`]. The caller supplies the image memory, COM1
//! (or any other) output sink, import resolver and exit handler through
//! [`KexecApi`].
//!
//! [`run_pe`] maps the image, applies base relocations, patches the import
//! address table and calls the PE entry point with the Win64 ABI. The demo
//! `ExitProcess` stub returns through a small assembly context trampoline, so
//! the kernel keeps running and receives the process exit code.
//!
//! This is intentionally a single-threaded, single-image facility. It is not a
//! Windows process implementation: there is no SEH, TLS, thread support or
//! user/kernel separation.

#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(not(target_arch = "x86_64"))]
compile_error!("rustos-kexec only supports x86-64 PE32+ images");

#[cfg(test)]
extern crate std;

mod api;
mod context;
mod error;
mod kernel32;
mod loader;

pub use api::{ImportSymbol, KexecApi};
pub use context::exit_current_image;
pub use error::KexecError;
pub use kernel32::{kernel32_stub, ExitProcess, GetStdHandle, WriteFile};
pub use loader::run_pe;
