//! `rustos-mm` — memory management for the RustOS kernel.
//!
//! This crate is the reusable memory-management foundation of RustOS. It is
//! `no_std`, has **zero external dependencies** and is written for stable
//! Rust.
//!
//! It provides two layers:
//!
//! * [`frame`] — a bitmap physical-frame allocator built from a boot memory
//!   map, with explicit reservations and corruption-proof free/allocate
//!   accounting.
//! * [`paging`] — x86_64 4-level paging: an [`AddressSpace`] that owns its
//!   PML4/PDPT/PD/PT frames (obtained from a [`FrameProvider`]), maps and
//!   unmaps 4 KiB pages, maps identity ranges (using 2 MiB pages when
//!   possible), translates virtual to physical addresses and can be
//!   activated by loading CR3.
//!
//! # Kernel integration
//!
//! The intended kernel flow is:
//!
//! 1. Convert the firmware memory map into [`MemoryRegion`]s and reserve the
//!    kernel image, boot data, page tables and MMIO.
//! 2. Create a [`FrameAllocator`] over that map with a bitmap in kernel
//!    memory.
//! 3. Create an [`AddressSpace`] that borrows the allocator, map the kernel
//!    (identity or higher half), then [`AddressSpace::switch_to`].
//!
//! Host tests exercise the crate on synthetic memory maps; the `selftest`
//! subdirectory contains a UEFI application that does the same on real
//! page tables under QEMU.

#![cfg_attr(not(test), no_std)]
#![warn(missing_docs)]

pub mod error;
pub mod frame;
pub mod paging;

#[cfg(target_arch = "x86_64")]
pub mod x86_64;

pub use error::MmError;
pub use frame::{
    FrameAllocator, FrameState, FrameStats, MemoryRange, MemoryRegion, PAGE_SIZE,
};
pub use paging::{
    is_canonical, AddressSpace, FrameProvider, PageFlags, PageTable, PageTableEntry, Translation,
};

#[cfg(target_arch = "x86_64")]
pub use x86_64::{current_cr3, flush_tlb_all, invlpg};
