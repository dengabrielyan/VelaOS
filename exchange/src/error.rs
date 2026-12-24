//! Errors reported by the exchange store, block adapters and share importer.

use core::fmt;

/// Error returned by [`crate::Store`], [`crate::BlockDevice`] and share I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A name or path argument is malformed.
    InvalidName,
    /// A single path component exceeds [`crate::MAX_NAME_BYTES`].
    NameTooLong,
    /// Another sibling already has the requested name.
    NameConflict,
    /// The requested object or parent does not exist.
    NotFound,
    /// The operation requires a directory.
    NotDirectory,
    /// The operation requires a file.
    IsDirectory,
    /// A directory still has children.
    DirectoryNotEmpty,
    /// The root or one of the predefined exchange folders is protected.
    Protected,
    /// The persistent store has no free data clusters.
    NoSpace,
    /// All object slots are occupied.
    TooManyEntries,
    /// A file would exceed the 32-bit size limit.
    FileTooLarge,
    /// The metadata generation counter is exhausted.
    Full,
    /// A move would create a directory cycle.
    Cycle,
    /// Block device capacity or metadata failed validation.
    Corrupt(&'static str),
    /// The host share pack failed validation.
    InvalidShare(&'static str),
    /// The image has an unknown format version.
    UnsupportedVersion(u16),
    /// The image starts with an unexpected magic value.
    BadMagic,
    /// A file's content did not match its manifest SHA-256.
    HashMismatch,
    /// The block adapter reported an I/O failure.
    Device,
    /// Caller-provided destination buffer is smaller than the file.
    BufferTooSmall,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName => f.write_str("invalid name"),
            Self::NameTooLong => f.write_str("name is too long"),
            Self::NameConflict => f.write_str("name already exists"),
            Self::NotFound => f.write_str("object not found"),
            Self::NotDirectory => f.write_str("object is not a directory"),
            Self::IsDirectory => f.write_str("object is a directory"),
            Self::DirectoryNotEmpty => f.write_str("directory is not empty"),
            Self::Protected => f.write_str("protected exchange folder"),
            Self::NoSpace => f.write_str("exchange disk is full"),
            Self::TooManyEntries => f.write_str("exchange object limit reached"),
            Self::FileTooLarge => f.write_str("file exceeds 4 GiB size limit"),
            Self::Full => f.write_str("metadata generation counter is exhausted"),
            Self::Cycle => f.write_str("move would create a cycle"),
            Self::Corrupt(reason) => write!(f, "corrupt exchange data: {reason}"),
            Self::InvalidShare(reason) => write!(f, "invalid host share pack: {reason}"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported exchange format version {version}")
            }
            Self::BadMagic => f.write_str("bad exchange magic"),
            Self::HashMismatch => f.write_str("file SHA-256 does not match manifest"),
            Self::Device => f.write_str("block device I/O error"),
            Self::BufferTooSmall => f.write_str("destination buffer is too small"),
        }
    }
}

impl core::error::Error for Error {}
