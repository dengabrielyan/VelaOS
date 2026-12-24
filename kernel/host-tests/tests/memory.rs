//! Host tests for the hardware-independent kernel memory code.
//!
//! The modules are included from the kernel source directly, so the tests run
//! exactly the code that ships in the kernel binary. Their own `#[cfg(test)]`
//! unit tests (memory map parsing, frame allocator, heap) are collected into
//! this harness as well.

#![allow(dead_code)]

#[path = "../../src/uefi.rs"]
mod uefi;
#[path = "../../src/memmap.rs"]
mod memmap;
#[path = "../../src/frame.rs"]
mod frame;
#[path = "../../src/heap.rs"]
mod heap;
