// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
//! A dependency-free, `no_std` parser and mapper for PE32 and PE32+ images.
//!
//! `rustos-pe-loader` is meant to sit underneath a UEFI or kernel loader:
//! it parses untrusted Portable Executable bytes, exposes the headers,
//! sections, imports, exports and base relocations, and can copy an image into
//! a caller-provided buffer with relocations applied.
//!
//! The crate never panics on malformed input: every read is bounds-checked and
//! failures are reported as [`PeError`]. It contains no `unsafe` code and no
//! external dependencies.
//!
//! # Example
//!
//! ```no_run
//! use rustos_pe_loader::{map_image_with_relocations, PeFile};
//!
//! # fn load(file: &[u8], image: &mut [u8]) -> Result<(), rustos_pe_loader::PeError> {
//! let pe = PeFile::parse(file)?;
//! let delta = 0i64; // actual_load_base - pe.image_base()
//! map_image_with_relocations(&pe, image, delta)?;
//! let entry_rva = pe.entry_point_rva();
//! # let _ = entry_rva;
//! # Ok(())
//! # }
//! ```
//!
//! # UEFI loader notes
//!
//! * The crate allocates nothing. Allocate `SizeOfImage` bytes with
//!   `EFI_BOOT_SERVICES.AllocatePages`, pass the slice to
//!   [`map_image_with_relocations`], then jump to
//!   `image_base + entry_point_rva`.
//! * Resolve imports with [`PeFile::imports`]; each [`Import`] carries the DLL
//!   name, function name or ordinal, and the IAT RVA to patch.
//! * All accessors are `const`-free ordinary methods and work on any target,
//!   including `x86_64-unknown-uefi`.

mod error;
mod exports;
mod imports;
mod map;
mod pe;
mod relocs;
mod util;

pub use error::PeError;
pub use exports::{Export, ExportDirectory, Exports};
pub use imports::{Import, Imports};
pub use map::{map_image, map_image_with_relocations};
pub use pe::{CoffHeader, DataDirectory, OptionalHeader, PeFile, Section, Sections};
pub use relocs::{RelocKind, Relocation, Relocations};
