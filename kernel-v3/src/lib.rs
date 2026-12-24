// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS kernel v3 - the host-testable core of the unified Stage-1 kernel.
//!
//! The library owns the pure data structures and policies: the physical frame
//! allocator, the kernel heap, UEFI memory-map parsing, 4-level paging, the
//! VFS-backed shell commands ([`fs_shell`]) and the preemption-evidence
//! policy. The shell engine itself is `rustos-shell`, the filesystem is
//! `rustos-vfs` over `rustos-storage`.
//!
//! The UEFI binary (`src/main.rs`, feature `uefi`) adds the machine-specific
//! integration: the firmware stub, GOP/backbuffer capture, ExitBootServices,
//! the single `rustos-cpu` GDT/TSS/IDT/PIC/PIT layer, its preemptive scheduler,
//! the kernel's own CR3, the framebuffer console, AHCI/FAT32 and the
//! PS/2 + COM1 shell.

#![cfg_attr(not(test), no_std)]

pub use rustos_memory_core::{frame, paging};
pub mod file_browser;
pub mod fs_shell;
pub mod gui_term;
pub mod heap;
pub mod memmap;
pub mod preemption;
pub mod pe_image;
pub mod wifi;
pub mod vbe;
pub mod text;
pub mod mouse_queue;
pub mod smp;
