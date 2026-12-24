// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-storage` -- the RustOS read-only storage stack.
//!
//! Layers, bottom-up:
//!
//! * [`port`] -- x86 port I/O and the TSC-based timeout helper.
//! * [`pci`] -- PCI configuration space access through 0xCF8/0xCFC and
//!   discovery of the AHCI controller (class 0x01, subclass 0x06, prog-if 0x01).
//! * [`ahci`] -- an AHCI (SATA) driver: HBA reset, port stop/start, IDENTIFY
//!   DEVICE and READ DMA EXT (LBA48), polled with explicit timeouts.
//! * [`fat32`] -- a read-only FAT32 parser on top of any [`fat32::BlockDevice`]:
//!   BPB parsing, FAT cluster chains, 8.3 + LFN directory entries, traversal,
//!   directory listing and bounded file reads.
//! * [`fnv`] -- FNV-1a 64-bit, used to fingerprint files.
//!
//! Everything is `#![no_std]`, zero external crates, single-threaded. The DMA
//! buffers handed to the AHCI controller must be identity mapped (virtual
//! address == physical address), which is true for the UEFI self-test
//! environment after `ExitBootServices`.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod ahci;
pub mod block;
pub mod fat32;
pub mod fnv;
pub mod pci;
pub mod port;

pub use ahci::{Ahci, AhciError, Dma, IdentifyInfo, PortStatus};
pub use block::{BlockDevice, BlockError};
pub use fat32::{DirEntry, Fat32, FatError};
pub use pci::{AhciController, PciAddress, PciConfig};
