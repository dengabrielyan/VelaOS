//! `rustos-win-gui`: the host-side USER32/GDI subset used by RustOS to run
//! ordinary Win64 GUI executables.
//!
//! The crate is `no_std` with only the sibling `rustos-win-runtime` path
//! dependency for the window gateway (`gateway.rs`). It owns a single-threaded
//! [`server::WindowServer`] singleton (window classes, windows, controls,
//! message queue, GDI objects, display lists, timers) and exposes a compact
//! API dispatcher through [`api::dispatch`]. `pe-kernel` calls `dispatch` from
//! its `int 0x80` handler with a [`GuestMemory`] adapter for user-memory
//! copies; `gui/src/winapps.rs` reads the server state to paint hosted
//! windows and push input events.
//!
//! The guest ABI is deliberately ordinary Win64: imports are named
//! `user32.dll!CreateWindowExW`, `gdi32.dll!Rectangle`, etc., and the guest
//! message loop calls its own `WndProc` through the special
//! `DispatchMessageW` thunk supplied by `pe-kernel`.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_op_in_unsafe_fn)]

pub mod abi;
pub mod api;
pub mod gateway;
mod gdi;
pub mod render;
pub mod server;

#[cfg(test)]
mod tests;

pub use api::{dispatch, wndproc_for, GuestMemory};
pub use server::WindowServer;

/// `int 0x80` syscall number for USER32/GDI calls:
/// `a1 = api_id`, `a2 = pointer to eight-byte Win64 argument slots`.
pub const SYS_WIN_GUI: u64 = 0x40;
/// `int 0x80` syscall number returning the guest `WNDPROC` pointer for
/// `a1 = HWND` (used by the special `DispatchMessageW` thunk).
pub const SYS_WIN_GET_WNDPROC: u64 = 0x41;

/// Largest number of argument slots read for one Win32 API call
/// (CreateFontW has 14 parameters, CreateWindowExW has 12).
pub const MAX_API_ARGS: usize = 16;
