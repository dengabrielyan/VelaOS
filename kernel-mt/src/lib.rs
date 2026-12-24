//! Host-testable pieces of the multithreaded RustOS kernel.
//!
//! The UEFI binary (`src/main.rs`) links this library together with
//! `rustos-cpu`. Keeping the hardware-free modules here lets `cargo test` run
//! exactly the same memory-map, frame-allocator, heap and fairness code on the
//! host.

#![cfg_attr(not(test), no_std)]

pub mod frame;
pub mod heap;
pub mod memmap;
pub mod mt;
pub mod uefi;
