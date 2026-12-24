//! The VFS error type.
//!
//! [`VfsError`] is deliberately neutral: it is not a POSIX `errno` and not an
//! NTSTATUS. An ABI frontend maps it once at the syscall boundary (see
//! `outputs/rustos/SYSCALL-ARCH.md`).

use core::fmt;

use rustos_storage::fat32::FatError;

/// Errors returned by the VFS, path and shell layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VfsError {
    /// The path is malformed (empty is fine; NUL, `:` or a bad component is not).
    InvalidPath(&'static str),
    /// A path or one of its components exceeded the fixed buffer limits.
    NameTooLong { len: usize, max: usize },
    /// More components than the path model and the FAT backend accept.
    PathTooDeep { depth: usize, max: usize },
    /// No such file or directory.
    NotFound,
    /// A path component that should be a directory is a file.
    NotADirectory,
    /// A file operation was applied to a directory.
    IsADirectory,
    /// The caller's buffer cannot hold the requested data.
    BufferTooSmall { buffer: usize, needed: usize },
    /// A path form the current single-volume VFS does not support.
    Unsupported(&'static str),
    /// The underlying FAT32/block layer failed.
    Storage(FatError),
}

impl VfsError {
    /// The underlying storage error, when there is one.
    pub fn storage_error(&self) -> Option<FatError> {
        match self {
            VfsError::Storage(error) => Some(*error),
            _ => None,
        }
    }
}

impl From<FatError> for VfsError {
    fn from(error: FatError) -> Self {
        // Keep the semantically meaningful cases first class; everything
        // else (bad BPB, cluster chain errors, block I/O) stays available
        // through the Storage variant for diagnostics.
        match error {
            FatError::NotFound => VfsError::NotFound,
            FatError::NotADirectory => VfsError::NotADirectory,
            FatError::IsADirectory => VfsError::IsADirectory,
            FatError::BufferTooSmall { buffer, needed } => {
                VfsError::BufferTooSmall { buffer, needed }
            }
            other => VfsError::Storage(other),
        }
    }
}

impl fmt::Display for VfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VfsError::InvalidPath(reason) => write!(f, "invalid path: {}", reason),
            VfsError::NameTooLong { len, max } => {
                write!(f, "name too long: {} bytes (max {})", len, max)
            }
            VfsError::PathTooDeep { depth, max } => {
                write!(f, "path too deep: {} component(s) (max {})", depth, max)
            }
            VfsError::NotFound => write!(f, "file not found"),
            VfsError::NotADirectory => write!(f, "not a directory"),
            VfsError::IsADirectory => write!(f, "is a directory"),
            VfsError::BufferTooSmall { buffer, needed } => {
                write!(
                    f,
                    "buffer too small: {} bytes for {} needed",
                    buffer, needed
                )
            }
            VfsError::Unsupported(what) => write!(f, "unsupported: {}", what),
            VfsError::Storage(error) => write!(f, "storage: {}", error),
        }
    }
}

impl core::error::Error for VfsError {}
