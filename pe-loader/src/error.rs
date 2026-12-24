//! Typed errors returned by the PE parser.

use core::fmt;

/// Every failure mode of this crate.
///
/// The parser never panics on untrusted input; malformed or truncated data is
/// reported through one of these variants instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PeError {
    /// The input is too short to contain the DOS header.
    TooShort,
    /// The DOS header does not start with `MZ`.
    BadDosMagic,
    /// The `PE\0\0` signature was not found at `e_lfanew`.
    BadPeSignature,
    /// `e_lfanew` points outside the input.
    InvalidPeOffset,
    /// The COFF file header is truncated.
    TruncatedCoffHeader,
    /// The optional header is truncated or internally inconsistent.
    TruncatedOptionalHeader,
    /// The optional header magic is neither PE32 (`0x10b`) nor PE32+ (`0x20b`).
    UnsupportedOptionalHeaderMagic,
    /// The section table is truncated or its size overflows.
    TruncatedSectionTable,
    /// A size or offset calculation overflowed.
    IntegerOverflow,
    /// The requested RVA is not backed by file data.
    RvaNotMapped,
    /// A section's raw data extends past the end of the file.
    SectionDataOutOfBounds,
    /// A section would be copied outside `SizeOfImage`.
    SectionOutOfImage,
    /// Section/file/headers alignment fields are invalid.
    InvalidAlignment,
    /// A section header is structurally invalid (overlap, bounds, count, or
    /// bad flags/offsets for its declared alignment).
    InvalidSection,
    /// Two sections have overlapping virtual spans.
    OverlappingSections,
    /// A NUL-terminated string has no terminator within the accepted limit.
    CStringTooLong,
    /// The import directory or one of its thunk tables is malformed.
    MalformedImport,
    /// A relocation block is malformed.
    MalformedRelocation,
    /// The export directory is malformed.
    MalformedExport,
    /// The caller-provided destination is smaller than `SizeOfImage`.
    BufferTooSmall,
    /// The image uses a relocation kind this mapper cannot apply.
    UnsupportedRelocation,
    /// A relocation points outside the mapped image.
    InvalidRelocationTarget,
    /// Generic truncation while reading a fixed-size field.
    Truncated,
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::TooShort => "input is too short for a DOS header",
            Self::BadDosMagic => "missing MZ DOS signature",
            Self::BadPeSignature => "missing PE signature",
            Self::InvalidPeOffset => "e_lfanew points outside the input",
            Self::TruncatedCoffHeader => "truncated COFF file header",
            Self::TruncatedOptionalHeader => "truncated or inconsistent optional header",
            Self::UnsupportedOptionalHeaderMagic => "unsupported optional header magic",
            Self::TruncatedSectionTable => "truncated section table",
            Self::IntegerOverflow => "size or offset overflow",
            Self::RvaNotMapped => "RVA is not backed by file data",
            Self::SectionDataOutOfBounds => "section data extends past the end of the file",
            Self::SectionOutOfImage => "section extends past SizeOfImage",
            Self::InvalidAlignment => "invalid PE section or file alignment",
            Self::InvalidSection => "invalid PE section header",
            Self::OverlappingSections => "PE sections overlap in virtual memory",
            Self::CStringTooLong => "unterminated string",
            Self::MalformedImport => "malformed import table",
            Self::MalformedRelocation => "malformed relocation block",
            Self::MalformedExport => "malformed export directory",
            Self::BufferTooSmall => "destination buffer is smaller than SizeOfImage",
            Self::UnsupportedRelocation => "unsupported base relocation kind",
            Self::InvalidRelocationTarget => "relocation target is outside the image",
            Self::Truncated => "unexpected end of input",
        };
        f.write_str(text)
    }
}

impl core::error::Error for PeError {}
