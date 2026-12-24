// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-usermode`: ring 3 (user mode) support for RustOS.
//!
//! The crate is `no_std` and has no external dependencies. It provides:
//!
//! * a GDT with kernel/user code and data segments plus a 64-bit TSS,
//! * an IDT with a DPL 3 `int 0x80` syscall gate and exception handlers,
//! * 4-level page-table construction (identity-mapped kernel, user pages),
//! * the ring 3 entry/exit code (`iretq` in, kernel continuation out),
//! * the `int 0x80` syscall ABI and handlers (`write`, `exit`, `getpid`, `yield`),
//! * a tiny embedded user program used by the QEMU selftest.
//!
//! See `README.md` for the ABI description.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod gdt;
pub mod idt;
pub mod paging;
pub mod serial;
pub mod syscall;
pub mod usermode;
pub mod userprog;
