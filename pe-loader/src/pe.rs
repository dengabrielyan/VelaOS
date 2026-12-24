//! DOS/COFF/optional headers, data directories and the section table.

use crate::error::PeError;
use crate::util::{cstr, range, read_u16, read_u32, read_u64};

/// The 20-byte COFF file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoffHeader {
    /// Target machine (`0x8664` for x86-64, `0x14c` for i386, ...).
    pub machine: u16,
    /// Number of section table entries.
    pub number_of_sections: u16,
    /// Linker timestamp.
    pub time_date_stamp: u32,
    /// File offset of the symbol table, or zero.
    pub pointer_to_symbol_table: u32,
    /// Number of symbol table entries.
    pub number_of_symbols: u32,
    /// Size in bytes of the optional header that follows.
    pub size_of_optional_header: u16,
    /// COFF characteristics flags.
    pub characteristics: u16,
}

/// The fields of the optional header that RustOS needs.
///
/// Both PE32 (`0x10b`) and PE32+ (`0x20b`) layouts are normalized here:
/// [`OptionalHeader::image_base`] is always 64-bit and
/// [`OptionalHeader::is_pe32_plus`] tells which layout was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionalHeader {
    /// Raw magic (`0x10b` or `0x20b`).
    pub magic: u16,
    /// RVA of the entry point.
    pub address_of_entry_point: u32,
    /// Preferred load address.
    pub image_base: u64,
    /// Section alignment in memory.
    pub section_alignment: u32,
    /// File alignment on disk.
    pub file_alignment: u32,
    /// Total mapped size of the image.
    pub size_of_image: u32,
    /// Size of all headers, rounded to `file_alignment`.
    pub size_of_headers: u32,
    /// Windows subsystem (3 is the console subsystem).
    pub subsystem: u16,
    /// DLL characteristics flags.
    pub dll_characteristics: u16,
    /// Initial stack reserve in bytes (from the optional header).
    pub size_of_stack_reserve: u64,
    /// Initial stack commit in bytes (from the optional header).
    pub size_of_stack_commit: u64,
    /// Initial heap reserve in bytes (from the optional header).
    pub size_of_heap_reserve: u64,
    /// Initial heap commit in bytes (from the optional header).
    pub size_of_heap_commit: u64,
    /// Number of data directory entries declared by the header.
    pub number_of_rva_and_sizes: u32,
    /// True for the PE32+ (`0x20b`) layout.
    pub is_pe32_plus: bool,
}

impl OptionalHeader {
    fn parse(bytes: &[u8]) -> Result<Self, PeError> {
        let magic = read_u16(bytes, 0).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let is_pe32_plus = match magic {
            0x10b => false,
            0x20b => true,
            _ => return Err(PeError::UnsupportedOptionalHeaderMagic),
        };
        let fixed_size = if is_pe32_plus { 112 } else { 96 };
        if bytes.len() < fixed_size {
            return Err(PeError::TruncatedOptionalHeader);
        }

        let address_of_entry_point =
            read_u32(bytes, 16).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let image_base = if is_pe32_plus {
            read_u64(bytes, 24).map_err(|_| PeError::TruncatedOptionalHeader)?
        } else {
            u64::from(read_u32(bytes, 28).map_err(|_| PeError::TruncatedOptionalHeader)?)
        };
        let section_alignment =
            read_u32(bytes, 32).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let file_alignment = read_u32(bytes, 36).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let size_of_image = read_u32(bytes, 56).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let size_of_headers = read_u32(bytes, 60).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let subsystem = read_u16(bytes, 68).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let dll_characteristics =
            read_u16(bytes, 70).map_err(|_| PeError::TruncatedOptionalHeader)?;
        let (size_of_stack_reserve, size_of_stack_commit, size_of_heap_reserve, size_of_heap_commit) =
            if is_pe32_plus {
                (
                    read_u64(bytes, 72).map_err(|_| PeError::TruncatedOptionalHeader)?,
                    read_u64(bytes, 80).map_err(|_| PeError::TruncatedOptionalHeader)?,
                    read_u64(bytes, 88).map_err(|_| PeError::TruncatedOptionalHeader)?,
                    read_u64(bytes, 96).map_err(|_| PeError::TruncatedOptionalHeader)?,
                )
            } else {
                (
                    u64::from(
                        read_u32(bytes, 72).map_err(|_| PeError::TruncatedOptionalHeader)?,
                    ),
                    u64::from(
                        read_u32(bytes, 76).map_err(|_| PeError::TruncatedOptionalHeader)?,
                    ),
                    u64::from(
                        read_u32(bytes, 80).map_err(|_| PeError::TruncatedOptionalHeader)?,
                    ),
                    u64::from(
                        read_u32(bytes, 84).map_err(|_| PeError::TruncatedOptionalHeader)?,
                    ),
                )
            };
        let directories_offset = if is_pe32_plus { 108 } else { 92 };
        let number_of_rva_and_sizes =
            read_u32(bytes, directories_offset).map_err(|_| PeError::TruncatedOptionalHeader)?;

        Ok(Self {
            magic,
            address_of_entry_point,
            image_base,
            section_alignment,
            file_alignment,
            size_of_image,
            size_of_headers,
            subsystem,
            dll_characteristics,
            size_of_stack_reserve,
            size_of_stack_commit,
            size_of_heap_reserve,
            size_of_heap_commit,
            number_of_rva_and_sizes,
            is_pe32_plus,
        })
    }

    /// Size of the fixed part of this optional header, in bytes.
    pub const fn fixed_size(&self) -> usize {
        if self.is_pe32_plus {
            112
        } else {
            96
        }
    }
}

/// One entry of the optional header's data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DataDirectory {
    /// RVA of the directory, or zero when absent.
    pub virtual_address: u32,
    /// Size of the directory in bytes.
    pub size: u32,
}

/// One section table entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section {
    /// Raw 8-byte name, usually NUL padded.
    pub name: [u8; 8],
    /// Size of the section when mapped.
    pub virtual_size: u32,
    /// RVA of the section.
    pub virtual_address: u32,
    /// Size of the section's file data.
    pub size_of_raw_data: u32,
    /// File offset of the section's data.
    pub pointer_to_raw_data: u32,
    /// File offset of COFF relocations.
    pub pointer_to_relocations: u32,
    /// File offset of line numbers.
    pub pointer_to_linenumbers: u32,
    /// Number of COFF relocation entries.
    pub number_of_relocations: u16,
    /// Number of line number entries.
    pub number_of_linenumbers: u16,
    /// Section characteristics flags.
    pub characteristics: u32,
}

impl Section {
    /// The section name with trailing NUL bytes removed.
    pub fn name_bytes(&self) -> &[u8] {
        let mut len = self.name.len();
        while len > 0 && self.name[len - 1] == 0 {
            len -= 1;
        }
        &self.name[..len]
    }

    /// The section name as UTF-8, if it is valid UTF-8.
    pub fn name_str(&self) -> Option<&str> {
        core::str::from_utf8(self.name_bytes()).ok()
    }

    /// True when `rva` falls inside this section's virtual span.
    ///
    /// The span is `max(virtual_size, size_of_raw_data)`, matching how the
    /// Windows loader rounds sections up to `section_alignment`.
    pub fn contains_rva(&self, rva: u32) -> bool {
        let start = u64::from(self.virtual_address);
        let span = u64::from(self.virtual_size).max(u64::from(self.size_of_raw_data));
        let value = u64::from(rva);
        value >= start && value < start.saturating_add(span)
    }
}

/// Iterator over the section table.
#[derive(Debug, Clone)]
pub struct Sections<'a> {
    table: &'a [u8],
    index: usize,
    count: usize,
}

impl<'a> Sections<'a> {
    fn new(table: &'a [u8], count: usize) -> Self {
        Self {
            table,
            index: 0,
            count,
        }
    }
}

impl Iterator for Sections<'_> {
    type Item = Section;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let start = self.index.checked_mul(40)?;
        let end = start.checked_add(40)?;
        let record = self.table.get(start..end)?;
        self.index += 1;

        let name: [u8; 8] = record.get(0..8)?.try_into().ok()?;
        let word = |offset: usize| -> Option<u32> {
            let bytes = record.get(offset..offset + 4)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?))
        };
        let half = |offset: usize| -> Option<u16> {
            let bytes = record.get(offset..offset + 2)?;
            Some(u16::from_le_bytes(bytes.try_into().ok()?))
        };

        Some(Section {
            name,
            virtual_size: word(8)?,
            virtual_address: word(12)?,
            size_of_raw_data: word(16)?,
            pointer_to_raw_data: word(20)?,
            pointer_to_relocations: word(24)?,
            pointer_to_linenumbers: word(28)?,
            number_of_relocations: half(32)?,
            number_of_linenumbers: half(34)?,
            characteristics: word(36)?,
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count.saturating_sub(self.index);
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for Sections<'_> {}
impl core::iter::FusedIterator for Sections<'_> {}

/// A parsed PE image borrowing the original file bytes.
///
/// Construct one with [`PeFile::parse`]. All header structures are validated
/// once; later accessors cannot panic.
#[derive(Debug, Clone)]
pub struct PeFile<'a> {
    data: &'a [u8],
    coff: CoffHeader,
    optional: OptionalHeader,
    directories: &'a [u8],
    directory_count: usize,
    section_table: &'a [u8],
}

impl<'a> PeFile<'a> {
    /// Parse and validate the DOS, PE, COFF, optional and section headers.
    ///
    /// The section table and every fixed-size header are bounds-checked
    /// against `data`. Section payloads and directories are checked lazily
    /// when they are accessed.
    pub fn parse(data: &'a [u8]) -> Result<Self, PeError> {
        if data.len() < 64 {
            return Err(PeError::TooShort);
        }
        if data.get(0..2) != Some(b"MZ") {
            return Err(PeError::BadDosMagic);
        }
        let e_lfanew = read_u32(data, 0x3c)?;
        let pe_offset = usize::try_from(e_lfanew).map_err(|_| PeError::InvalidPeOffset)?;
        let signature = range(data, pe_offset, 4).map_err(|_| PeError::InvalidPeOffset)?;
        if signature != b"PE\0\0" {
            return Err(PeError::BadPeSignature);
        }

        let coff_offset = pe_offset.checked_add(4).ok_or(PeError::InvalidPeOffset)?;
        let coff = range(data, coff_offset, 20).map_err(|_| PeError::TruncatedCoffHeader)?;
        let coff_header = CoffHeader {
            machine: read_u16(coff, 0)?,
            number_of_sections: read_u16(coff, 2)?,
            time_date_stamp: read_u32(coff, 4)?,
            pointer_to_symbol_table: read_u32(coff, 8)?,
            number_of_symbols: read_u32(coff, 12)?,
            size_of_optional_header: read_u16(coff, 16)?,
            characteristics: read_u16(coff, 18)?,
        };

        let optional_offset = coff_offset
            .checked_add(20)
            .ok_or(PeError::IntegerOverflow)?;
        let optional_size = usize::from(coff_header.size_of_optional_header);
        let optional_bytes = range(data, optional_offset, optional_size)
            .map_err(|_| PeError::TruncatedOptionalHeader)?;
        let optional_header = OptionalHeader::parse(optional_bytes)?;

        let fixed_size = optional_header.fixed_size();
        let available_slots = (optional_size - fixed_size) / 8;
        let declared_slots = usize::try_from(optional_header.number_of_rva_and_sizes)
            .map_err(|_| PeError::IntegerOverflow)?;
        let directory_count = core::cmp::min(declared_slots, available_slots);
        let directory_offset = optional_offset
            .checked_add(fixed_size)
            .ok_or(PeError::IntegerOverflow)?;
        let directory_bytes = directory_count
            .checked_mul(8)
            .ok_or(PeError::IntegerOverflow)?;
        let directories = range(data, directory_offset, directory_bytes)
            .map_err(|_| PeError::TruncatedOptionalHeader)?;

        let section_offset = optional_offset
            .checked_add(optional_size)
            .ok_or(PeError::IntegerOverflow)?;
        let section_bytes = usize::from(coff_header.number_of_sections)
            .checked_mul(40)
            .ok_or(PeError::IntegerOverflow)?;
        let section_table = range(data, section_offset, section_bytes)
            .map_err(|_| PeError::TruncatedSectionTable)?;

        Ok(Self {
            data,
            coff: coff_header,
            optional: optional_header,
            directories,
            directory_count,
            section_table,
        })
    }

    /// The raw file bytes this image was parsed from.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// The COFF file header.
    pub const fn coff_header(&self) -> CoffHeader {
        self.coff
    }

    /// The normalized optional header.
    pub const fn optional_header(&self) -> OptionalHeader {
        self.optional
    }

    /// Target machine, for example `0x8664` (x86-64) or `0x14c` (i386).
    pub const fn machine(&self) -> u16 {
        self.coff.machine
    }

    /// Preferred load address.
    pub const fn image_base(&self) -> u64 {
        self.optional.image_base
    }

    /// Total mapped size of the image.
    pub const fn size_of_image(&self) -> u32 {
        self.optional.size_of_image
    }

    /// RVA of the entry point.
    pub const fn entry_point_rva(&self) -> u32 {
        self.optional.address_of_entry_point
    }

    /// Windows subsystem (3 is the console subsystem).
    pub const fn subsystem(&self) -> u16 {
        self.optional.subsystem
    }

    /// DLL characteristics flags.
    pub const fn dll_characteristics(&self) -> u16 {
        self.optional.dll_characteristics
    }

    /// Initial stack reserve from the optional header, in bytes.
    pub const fn size_of_stack_reserve(&self) -> u64 {
        self.optional.size_of_stack_reserve
    }

    /// Initial stack commit from the optional header, in bytes.
    pub const fn size_of_stack_commit(&self) -> u64 {
        self.optional.size_of_stack_commit
    }

    /// Initial heap reserve from the optional header, in bytes.
    pub const fn size_of_heap_reserve(&self) -> u64 {
        self.optional.size_of_heap_reserve
    }

    /// Initial heap commit from the optional header, in bytes.
    pub const fn size_of_heap_commit(&self) -> u64 {
        self.optional.size_of_heap_commit
    }

    /// True when the optional header uses the PE32+ layout.
    pub const fn is_pe32_plus(&self) -> bool {
        self.optional.is_pe32_plus
    }

    /// Size of all headers, as recorded in the optional header.
    pub const fn size_of_headers(&self) -> u32 {
        self.optional.size_of_headers
    }

    /// Section alignment in memory.
    pub const fn section_alignment(&self) -> u32 {
        self.optional.section_alignment
    }

    /// File alignment on disk.
    pub const fn file_alignment(&self) -> u32 {
        self.optional.file_alignment
    }

    /// Number of data directories actually available in this image.
    ///
    /// This is `min(NumberOfRvaAndSizes, space in the optional header)`.
    pub const fn number_of_data_directories(&self) -> usize {
        self.directory_count
    }

    /// Data directory `index`, or `None` when the image does not declare it.
    ///
    /// Index 1 is imports, 5 is base relocations and 0 is exports.
    pub fn data_directory(&self, index: usize) -> Option<DataDirectory> {
        if index >= self.directory_count {
            return None;
        }
        let offset = index.checked_mul(8)?;
        Some(DataDirectory {
            virtual_address: read_u32(self.directories, offset).ok()?,
            size: read_u32(self.directories, offset + 4).ok()?,
        })
    }

    /// Maximum number of sections accepted by strict validation.
    pub const MAX_VALIDATED_SECTIONS: usize = 96;

    /// Strictly validate alignment fields, headers and every section.
    ///
    /// This catches malformed images before page mapping or importing:
    /// invalid file/section alignment, headers outside the file/image,
    /// section count over the PE limit, unaligned section RVAs/file offsets,
    /// raw data outside the file or overlapping the headers, virtual spans
    /// outside `SizeOfImage`, and overlapping section virtual spans.
    pub fn validate_sections(&self) -> Result<(), PeError> {
        let file_alignment = self.optional.file_alignment;
        let section_alignment = self.optional.section_alignment;
        if file_alignment == 0
            || !file_alignment.is_power_of_two()
            || file_alignment > 0x1_0000
            || section_alignment == 0
            || !section_alignment.is_power_of_two()
            || section_alignment < file_alignment
        {
            return Err(PeError::InvalidAlignment);
        }
        let image_size = u64::from(self.optional.size_of_image);
        if image_size == 0 || image_size % u64::from(section_alignment) != 0 {
            return Err(PeError::InvalidSection);
        }
        let headers = u64::from(self.optional.size_of_headers);
        if headers == 0
            || headers > self.data.len() as u64
            || headers > image_size
            || headers % u64::from(file_alignment) != 0
        {
            return Err(PeError::InvalidSection);
        }
        let section_count = usize::from(self.coff.number_of_sections);
        if section_count > Self::MAX_VALIDATED_SECTIONS {
            return Err(PeError::InvalidSection);
        }

        let mut spans = [(0u64, 0u64); Self::MAX_VALIDATED_SECTIONS];
        let mut span_count = 0usize;
        for section in self.sections() {
            let raw_size = u64::from(section.size_of_raw_data);
            let raw_start = u64::from(section.pointer_to_raw_data);
            if raw_size != 0 {
                if section.pointer_to_raw_data % file_alignment != 0
                    || section.size_of_raw_data % file_alignment != 0
                    || raw_start < headers
                {
                    return Err(PeError::InvalidSection);
                }
                let raw_end = raw_start
                    .checked_add(raw_size)
                    .ok_or(PeError::IntegerOverflow)?;
                if raw_end > self.data.len() as u64 {
                    return Err(PeError::SectionDataOutOfBounds);
                }
            }

            let virtual_address = u64::from(section.virtual_address);
            if virtual_address % u64::from(section_alignment) != 0 {
                return Err(PeError::InvalidSection);
            }
            let span = u64::from(section.virtual_size).max(raw_size);
            let virtual_end = virtual_address
                .checked_add(span)
                .ok_or(PeError::IntegerOverflow)?;
            if virtual_end > image_size {
                return Err(PeError::SectionOutOfImage);
            }
            if span != 0 {
                for &(other_start, other_end) in &spans[..span_count] {
                    if virtual_address < other_end && other_start < virtual_end {
                        return Err(PeError::OverlappingSections);
                    }
                }
                spans[span_count] = (virtual_address, virtual_end);
                span_count += 1;
            }
        }
        Ok(())
    }

    /// Iterate over the section table.
    pub fn sections(&self) -> Sections<'a> {
        Sections::new(
            self.section_table,
            usize::from(self.coff.number_of_sections),
        )
    }

    /// Translate an RVA into a file offset.
    ///
    /// Returns [`PeError::RvaNotMapped`] when the RVA lies in a zero-filled
    /// part of a section or outside every section, and
    /// [`PeError::SectionDataOutOfBounds`] when the computed offset is past
    /// the end of the file.
    pub fn rva_to_file_offset(&self, rva: u32) -> Result<u32, PeError> {
        let value = u64::from(rva);
        if value < u64::from(self.optional.size_of_headers) {
            if value < self.data.len() as u64 {
                return u32::try_from(value).map_err(|_| PeError::IntegerOverflow);
            }
            return Err(PeError::SectionDataOutOfBounds);
        }
        for section in self.sections() {
            let start = u64::from(section.virtual_address);
            let span = u64::from(section.virtual_size).max(u64::from(section.size_of_raw_data));
            if value < start || value >= start.saturating_add(span) {
                continue;
            }
            let delta = value - start;
            if delta >= u64::from(section.size_of_raw_data) {
                return Err(PeError::RvaNotMapped);
            }
            let offset = u64::from(section.pointer_to_raw_data) + delta;
            if offset >= self.data.len() as u64 {
                return Err(PeError::SectionDataOutOfBounds);
            }
            return u32::try_from(offset).map_err(|_| PeError::IntegerOverflow);
        }
        Err(PeError::RvaNotMapped)
    }

    /// Borrow `len` bytes at `rva` from the file.
    pub(crate) fn rva_slice(&self, rva: u32, len: usize) -> Result<&'a [u8], PeError> {
        let offset =
            usize::try_from(self.rva_to_file_offset(rva)?).map_err(|_| PeError::IntegerOverflow)?;
        range(self.data, offset, len).map_err(|_| PeError::SectionDataOutOfBounds)
    }

    /// Read a NUL-terminated string at `rva`, capped at `max` bytes.
    pub(crate) fn cstr_at_rva(&self, rva: u32, max: usize) -> Result<&'a [u8], PeError> {
        let offset =
            usize::try_from(self.rva_to_file_offset(rva)?).map_err(|_| PeError::IntegerOverflow)?;
        cstr(self.data, offset, max)
    }
}
