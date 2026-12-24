//! RustOS kernel v0.2 - hardware-independent core.
//!
//! This library holds the parts of the kernel that are pure logic and can run
//! on the host under `cargo test`: the physical frame allocator, the kernel
//! heap, UEFI memory-map parsing, 4-level paging (ported from
//! `outputs/rustos/mm`), and the serial shell's line editor/command parser.
//!
//! The `rustos-kernel-v2` binary (`src/main.rs`) adds the machine-specific
//! half - the UEFI stub, GDT/TSS, IDT, PIC/PIT, COM1, CR3 switching, the
//! mapping proof and the hardware-facing shell loop - and builds for
//! `x86_64-unknown-uefi`.

#![cfg_attr(not(test), no_std)]

pub mod frame;
pub mod heap;
pub mod memmap;
pub mod paging;
pub mod shell;
pub mod uefi;
