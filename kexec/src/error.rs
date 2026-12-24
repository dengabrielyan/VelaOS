//! Typed errors returned by `rustos-kexec`.

use core::fmt;

use rustos_pe_loader::PeError;

/// Every failure mode of loading or preparing a PE image.
///
/// Malformed PE headers, sections, relocations and import tables are reported
/// as errors; the library does not panic on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KexecError {
    /// The PE parser or mapper rejected the image.
    Pe(PeError),
    /// The image is PE32 rather than PE32+.
    NotPe32Plus,
    /// The COFF machine is not x86-64 (`0x8664`).
    UnsupportedMachine(u16),
    /// `SizeOfImage` is zero or cannot be represented as `usize`.
    InvalidImageSize,
    /// The entry point RVA is zero or outside `SizeOfImage`.
    InvalidEntryPoint(u32),
    /// Another `run_pe` call is active. The executor is not reentrant.
    Reentrant,
    /// The image allocator refused the request.
    AllocationFailed,
    /// The allocator returned fewer than `SizeOfImage` bytes.
    ImageBufferTooSmall {
        /// Bytes required by `SizeOfImage`.
        needed: usize,
        /// Bytes actually returned.
        available: usize,
    },
    /// The allocator returned memory that is not 4 KiB aligned.
    ImageNotAligned {
        /// Required alignment in bytes.
        required: usize,
        /// Address returned by the allocator.
        actual: usize,
    },
    /// The import directory or one of its thunk tables is malformed.
    ImportTable(PeError),
    /// An IAT slot RVA is outside the mapped image.
    ImportSlotOutOfImage(u32),
    /// An import descriptor has thunks but no `FirstThunk`/IAT.
    MissingImportAddressTable,
    /// The resolver does not implement the requested DLL.
    UnsupportedImportDll,
    /// The resolver does not implement the requested named function.
    UnresolvedImport,
    /// Ordinal imports are not supported.
    OrdinalImportUnsupported,
    /// The image has no usable relocations and contains an absolute reference
    /// to its preferred image base.
    ImageNotRelocatable {
        /// RVA of the offending 8-byte value.
        rva: u32,
    },
    /// `image_base + entry_rva` overflowed.
    EntryAddressOverflow,
}

impl From<PeError> for KexecError {
    fn from(error: PeError) -> Self {
        Self::Pe(error)
    }
}

impl fmt::Display for KexecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pe(error) => write!(f, "PE error: {error}"),
            Self::NotPe32Plus => f.write_str("only PE32+ images are supported"),
            Self::UnsupportedMachine(machine) => {
                write!(f, "unsupported COFF machine 0x{machine:04x} (need x86-64)")
            }
            Self::InvalidImageSize => f.write_str("SizeOfImage is zero or too large"),
            Self::InvalidEntryPoint(rva) => {
                write!(f, "invalid PE entry point RVA 0x{rva:x}")
            }
            Self::Reentrant => f.write_str("another PE image is already running"),
            Self::AllocationFailed => f.write_str("image allocation failed"),
            Self::ImageBufferTooSmall { needed, available } => write!(
                f,
                "image buffer is too small: need {needed} bytes, got {available}"
            ),
            Self::ImageNotAligned { required, actual } => write!(
                f,
                "image buffer at 0x{actual:x} is not {required}-byte aligned"
            ),
            Self::ImportTable(error) => write!(f, "malformed import table: {error}"),
            Self::ImportSlotOutOfImage(rva) => {
                write!(
                    f,
                    "import address table slot at RVA 0x{rva:x} is outside the image"
                )
            }
            Self::MissingImportAddressTable => {
                f.write_str("import descriptor has thunks but no FirstThunk/IAT")
            }
            Self::UnsupportedImportDll => f.write_str("unsupported import DLL"),
            Self::UnresolvedImport => f.write_str("unresolved named import"),
            Self::OrdinalImportUnsupported => f.write_str("ordinal imports are not supported"),
            Self::ImageNotRelocatable { rva } => write!(
                f,
                "image has no relocations but contains an absolute self-reference at RVA 0x{rva:x}"
            ),
            Self::EntryAddressOverflow => f.write_str("entry address overflow"),
        }
    }
}

impl core::error::Error for KexecError {}
