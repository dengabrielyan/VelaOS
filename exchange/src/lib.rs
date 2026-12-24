// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Persistent RustOS file exchange and host share-pack import.
//!
//! The crate is `#![no_std]`, uses no allocator and has no dependencies.
//! [`Store`] keeps a 128-object tree (`Exchange` root with `Downloads` and
//! `Shared`) in fixed memory and stores file data as chained 4 KiB clusters
//! on a dedicated `RUSTXFER` block device (32 MiB).
//!
//! Metadata uses two alternating checksummed generations, so a failed commit
//! leaves the previous generation readable. [`share`] validates and imports
//! a canonical read-only `RUSHARE1` pack produced by `vm/exchange.sh`,
//! checking every file's streaming SHA-256 before committing atomically.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

mod error;
mod hash;
mod store;
pub mod share;

pub use error::Error;
pub use hash::{crc32, crc32_update, sha256, Sha256};
pub use store::{Entry, MountState, Store};

/// Block device sector size.
pub const SECTOR_SIZE: usize = 512;
/// Exchange image size in sectors (32 MiB).
pub const EXCHANGE_SECTORS: u64 = 65_536;
/// Size of one allocation cluster.
pub const CLUSTER_SIZE: usize = 4 * 1024;
/// Sectors per allocation cluster.
pub const CLUSTER_SECTORS: u64 = (CLUSTER_SIZE / SECTOR_SIZE) as u64;
/// First metadata copy, in logical sectors.
pub const METADATA_LBA0: u64 = 512;
/// Second metadata copy, in logical sectors.
pub const METADATA_LBA1: u64 = 576;
/// Number of sectors in one metadata copy.
pub const METADATA_SECTORS: u64 = 64;
/// First data cluster sector.
pub const DATA_START_LBA: u64 = 1024;
/// Number of data clusters in the exchange image.
pub const DATA_CLUSTERS: usize = ((EXCHANGE_SECTORS - DATA_START_LBA) / CLUSTER_SECTORS) as usize;
/// Maximum number of tree objects, including the root and predefined folders.
pub const MAX_OBJECTS: usize = 128;
/// Maximum UTF-8 byte length of one path component.
pub const MAX_NAME_BYTES: usize = 96;
/// Root object id.
pub const ROOT: u16 = 0;
/// Predefined `Downloads` directory id.
pub const DOWNLOADS: u16 = 1;
/// Predefined `Shared` directory id.
pub const SHARED: u16 = 2;

/// Raw block device used by [`Store`] and [`share`].
///
/// Implementations translate logical 512-byte sector numbers directly to
/// device sectors. The persistent exchange image starts at LBA 0 of its own
/// dedicated virtio-blk device.
pub trait BlockDevice {
    /// Device capacity in 512-byte sectors.
    fn capacity_sectors(&self) -> u64;
    /// Read one sector.
    fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), Error>;
    /// Write one sector. Read-only share devices return an error here.
    fn write_sector(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) -> Result<(), Error>;
    /// Flush completed writes.
    fn flush(&mut self) -> Result<(), Error>;
}
