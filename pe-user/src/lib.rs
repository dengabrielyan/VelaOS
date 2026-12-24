// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-pe-user`: run a real Windows PE32+ executable at CPL3.
//!
//! The crate combines a small ring 3 kernel (GDT/TSS, IDT, page tables,
//! `int 0x80`) with a PE loader that maps a Windows `.exe` into user memory and
//! replaces its `kernel32.dll` imports with user-mode thunks. Each thunk
//! translates the Win64 calling convention into the RustOS syscall ABI, so the
//! PE never leaves ring 3 and the kernel never executes PE code.
//!
//! No external crates are used; the only dependency is the sibling
//! `rustos-pe-loader` (a `no_std` PE parser) through a path dependency.
//!
//! See `README.md` for the ABI, the memory layout and the limitations.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod gdt;
pub mod idt;
pub mod paging;
pub mod pe_image;
pub mod serial;
pub mod syscall;
pub mod thunks;
pub mod usermode;
