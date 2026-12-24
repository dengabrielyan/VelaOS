// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-vfs` -- the RustOS virtual filesystem and path layer.
//!
//! A thin, read-only VFS over the FAT32 volume mounted by
//! [`rustos_storage`]: it owns the mounted filesystem, a current working
//! directory and a FAT-style path model, and exposes shell-style helpers
//! (`dir`, `cd`, `type`) that write into any [`core::fmt::Write`] sink.
//!
//! Layers:
//!
//! * [`path`] -- [`Path`]: FAT-style normalization (`/` and `\` separators,
//!   `.`/`..`, repeated separators, case-insensitive comparison, fixed
//!   length limits).
//! * [`error`] -- [`VfsError`]: a neutral error enum, independent of POSIX
//!   errno and NTSTATUS.
//! * [`vfs`] -- [`Vfs`]: mount a block device, resolve paths against the
//!   cwd, list/stat/read files, and simple [`File`] handles.
//! * [`shell`] -- [`cmd_dir`], [`cmd_cd`], [`cmd_type`]: human-readable
//!   output for a command shell, with no kernel dependency.
//!
//! Everything is `#![no_std]`, zero external crates, read-only: there is no
//! write, create, delete or rename operation.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod error;
pub mod path;
pub mod shell;
pub mod vfs;

pub use error::VfsError;
pub use path::{Components, Path, MAX_COMPONENTS, MAX_COMPONENT_BYTES, MAX_PATH_BYTES};
pub use shell::{cmd_cd, cmd_dir, cmd_type, cmd_type_with_buffer, ShellError, TYPE_BUFFER_SIZE};
pub use vfs::{DirEntryInfo, File, Stat, Vfs};
