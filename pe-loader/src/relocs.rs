//! Base relocation directory parsing.

use crate::error::PeError;
use crate::pe::PeFile;
use crate::util::read_u16;

/// Kind of a base relocation entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocKind {
    /// Padding entry; nothing to do.
    Absolute,
    /// Add the high 16 bits of the delta to a 16-bit field.
    High,
    /// Add the low 16 bits of the delta to a 16-bit field.
    Low,
    /// Add the 32-bit delta to a 32-bit field.
    HighLow,
    /// High 16 bits plus a following adjustment entry.
    HighAdj,
    /// Add the 64-bit delta to a 64-bit field (PE32+).
    Dir64,
    /// A kind this crate does not interpret; carried verbatim for the caller.
    Unknown(u8),
}

impl RelocKind {
    /// Decode the four-bit relocation type.
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Absolute,
            1 => Self::High,
            2 => Self::Low,
            3 => Self::HighLow,
            4 => Self::HighAdj,
            10 => Self::Dir64,
            other => Self::Unknown(other),
        }
    }

    /// The raw four-bit type.
    pub const fn raw(self) -> u8 {
        match self {
            Self::Absolute => 0,
            Self::High => 1,
            Self::Low => 2,
            Self::HighLow => 3,
            Self::HighAdj => 4,
            Self::Dir64 => 10,
            Self::Unknown(other) => other,
        }
    }

    /// A short human-readable name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Absolute => "ABSOLUTE",
            Self::High => "HIGH",
            Self::Low => "LOW",
            Self::HighLow => "HIGHLOW",
            Self::HighAdj => "HIGHADJ",
            Self::Dir64 => "DIR64",
            Self::Unknown(_) => "UNKNOWN",
        }
    }
}

/// One base relocation: a kind and the RVA it applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relocation {
    /// Relocation kind.
    pub kind: RelocKind,
    /// RVA of the field to patch, relative to the image base.
    pub rva: u32,
}

/// Iterator over a relocation directory.
///
/// Blocks are walked one at a time. `ABSOLUTE` padding entries are skipped.
/// Unknown kinds are still yielded (as [`RelocKind::Unknown`]) so a caller can
/// decide what to do. Malformed block headers are yielded as errors and end the
/// iterator.
#[derive(Debug)]
pub struct Relocations<'a> {
    data: &'a [u8],
    offset: usize,
    block_end: usize,
    entry_offset: usize,
    page_rva: u32,
    pending_error: Option<PeError>,
    done: bool,
}

impl<'a> Relocations<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            offset: 0,
            block_end: 0,
            entry_offset: 0,
            page_rva: 0,
            pending_error: None,
            done: false,
        }
    }

    pub(crate) fn with_error(error: PeError) -> Self {
        Self {
            data: &[],
            offset: 0,
            block_end: 0,
            entry_offset: 0,
            page_rva: 0,
            pending_error: Some(error),
            done: false,
        }
    }
}

impl Iterator for Relocations<'_> {
    type Item = Result<Relocation, PeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        if let Some(error) = self.pending_error.take() {
            self.done = true;
            return Some(Err(error));
        }

        loop {
            if self.entry_offset < self.block_end {
                let entry = match read_u16(self.data, self.entry_offset) {
                    Ok(entry) => entry,
                    Err(error) => {
                        self.done = true;
                        return Some(Err(error));
                    }
                };
                self.entry_offset += 2;

                let kind = RelocKind::from_raw((entry >> 12) as u8);
                if kind == RelocKind::Absolute {
                    continue;
                }
                let offset = u32::from(entry & 0x0fff);
                let rva = match u64::from(self.page_rva)
                    .checked_add(u64::from(offset))
                    .and_then(|rva| u32::try_from(rva).ok())
                {
                    Some(rva) => rva,
                    None => {
                        self.done = true;
                        return Some(Err(PeError::MalformedRelocation));
                    }
                };
                return Some(Ok(Relocation { kind, rva }));
            }

            let remaining = self.data.len().saturating_sub(self.offset);
            if remaining == 0 {
                self.done = true;
                return None;
            }
            // A directory size that ends in padding shorter than a block header
            // is treated as padding, not as a block.
            if remaining < 8 {
                self.done = true;
                return None;
            }

            let page_rva = match crate::util::read_u32(self.data, self.offset) {
                Ok(value) => value,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };
            let block_size = match crate::util::read_u32(self.data, self.offset + 4) {
                Ok(value) => value,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };
            let block_size = match usize::try_from(block_size) {
                Ok(value) => value,
                Err(_) => {
                    self.done = true;
                    return Some(Err(PeError::MalformedRelocation));
                }
            };

            if block_size < 8 || block_size > remaining || (block_size - 8) % 2 != 0 {
                self.done = true;
                return Some(Err(PeError::MalformedRelocation));
            }

            self.page_rva = page_rva;
            self.block_end = self.offset + block_size;
            self.entry_offset = self.offset + 8;
            self.offset = self.block_end;
        }
    }
}

impl PeFile<'_> {
    /// Iterate over the image's base relocations.
    ///
    /// Returns an empty iterator when there is no relocation directory. A
    /// directory that cannot be resolved yields one error item.
    pub fn relocations(&self) -> Relocations<'_> {
        match self.data_directory(5) {
            Some(directory) if directory.virtual_address != 0 && directory.size != 0 => {
                match self.rva_slice(directory.virtual_address, directory.size as usize) {
                    Ok(data) => Relocations::new(data),
                    Err(error) => Relocations::with_error(error),
                }
            }
            _ => Relocations::new(&[]),
        }
    }
}
