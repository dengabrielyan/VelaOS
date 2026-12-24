//! Minimal, bounds-checked PE32+ parser.
//!
//! It extracts exactly what the loader needs: the optional-header fields, the
//! section table, and iterators over the import and base-relocation
//! directories. Every read goes through checked slicing and checked
//! arithmetic, so malformed input yields a `PeError` and never a panic.

use core::fmt;

pub const MACHINE_AMD64: u16 = 0x8664;
pub const OPTIONAL_MAGIC_PE32PLUS: u16 = 0x20b;

pub const DIR_IMPORT: usize = 1;
pub const DIR_BASERELOC: usize = 5;

const MAX_SECTIONS: usize = 96;
const MAX_IMPORT_DESCRIPTORS: usize = 4096;
const MAX_THUNKS: usize = 65536;
const MAX_NAME: usize = 512;

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;

/// A bounds-checked PE error. `detail` is usually an RVA, an offset or a value.
#[derive(Clone, Copy, Debug)]
pub struct PeError {
    pub what: &'static str,
    pub detail: usize,
}

impl PeError {
    pub const fn new(what: &'static str, detail: usize) -> Self {
        Self { what, detail }
    }
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at 0x{:x})", self.what, self.detail)
    }
}

pub type Result<T> = core::result::Result<T, PeError>;

// ---------------------------------------------------------------------------
// Bounds-checked byte access
// ---------------------------------------------------------------------------

fn bytes(data: &[u8], offset: usize, len: usize) -> Result<&[u8]> {
    let end = offset
        .checked_add(len)
        .ok_or(PeError::new("offset overflow", offset))?;
    data.get(offset..end)
        .ok_or(PeError::new("read past end of file", offset))
}

fn u16_at(data: &[u8], offset: usize) -> Result<u16> {
    let raw = bytes(data, offset, 2)?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    let raw = bytes(data, offset, 4)?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn u64_at(data: &[u8], offset: usize) -> Result<u64> {
    let raw = bytes(data, offset, 8)?;
    Ok(u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

// ---------------------------------------------------------------------------
// Image structures
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
pub struct DataDir {
    pub rva: u32,
    pub size: u32,
}

#[derive(Clone, Copy, Default)]
pub struct Section {
    pub name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
    pub size_of_raw_data: u32,
    pub pointer_to_raw_data: u32,
    pub characteristics: u32,
}

impl Section {
    pub fn name_str(&self) -> &str {
        let end = self
            .name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..end]).unwrap_or("<invalid>")
    }

    /// Address-space extent of the section (what `rva_to_offset` maps).
    pub fn span(&self) -> u32 {
        self.virtual_size.max(self.size_of_raw_data)
    }

    pub fn contains_rva(&self, rva: u32) -> bool {
        rva >= self.virtual_address && ((rva - self.virtual_address) as u64) < self.span() as u64
    }

    /// How many bytes are actually initialized from the file: the raw data,
    /// clipped to the virtual size so a section can never spill into the next.
    pub fn copy_len(&self) -> u32 {
        if self.virtual_size == 0 {
            self.size_of_raw_data
        } else {
            self.size_of_raw_data.min(self.virtual_size)
        }
    }
}

pub struct PeImage<'a> {
    pub data: &'a [u8],
    pub image_base: u64,
    pub entry_rva: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub section_alignment: u32,
    pub file_alignment: u32,
    pub subsystem: u16,
    pub dll_characteristics: u16,
    dirs: [DataDir; 16],
    sections: [Section; MAX_SECTIONS],
    section_count: usize,
}

impl<'a> PeImage<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if data.len() < 0x40 {
            return Err(PeError::new("file is smaller than a DOS header", data.len()));
        }
        if bytes(data, 0, 2)? != b"MZ" {
            return Err(PeError::new("missing MZ signature", 0));
        }

        let e_lfanew = u32_at(data, 0x3c)? as usize;
        let nt = bytes(data, e_lfanew, 24)?; // PE signature + COFF header
        if &nt[..4] != b"PE\0\0" {
            return Err(PeError::new("missing PE signature", e_lfanew));
        }
        let machine = u16::from_le_bytes([nt[4], nt[5]]);
        if machine != MACHINE_AMD64 {
            return Err(PeError::new("machine is not x86-64", machine as usize));
        }
        let section_count = u16::from_le_bytes([nt[6], nt[7]]) as usize;
        if section_count == 0 || section_count > MAX_SECTIONS {
            return Err(PeError::new(
                "unsupported number of sections",
                section_count,
            ));
        }
        let optional_size = u16::from_le_bytes([nt[20], nt[21]]) as usize;
        let optional = e_lfanew
            .checked_add(24)
            .ok_or(PeError::new("optional header offset overflow", e_lfanew))?;
        bytes(data, optional, optional_size)?;
        if optional_size < 112 {
            return Err(PeError::new(
                "optional header too small for PE32+",
                optional_size,
            ));
        }

        let magic = u16_at(data, optional)?;
        if magic != OPTIONAL_MAGIC_PE32PLUS {
            return Err(PeError::new(
                "optional header is not PE32+ (magic)",
                magic as usize,
            ));
        }
        let entry_rva = u32_at(data, optional + 16)?;
        let image_base = u64_at(data, optional + 24)?;
        let section_alignment = u32_at(data, optional + 32)?;
        let file_alignment = u32_at(data, optional + 36)?;
        let size_of_image = u32_at(data, optional + 56)?;
        let size_of_headers = u32_at(data, optional + 60)?;
        let subsystem = u16_at(data, optional + 68)?;
        let dll_characteristics = u16_at(data, optional + 70)?;
        let directory_count = u32_at(data, optional + 108)? as usize;

        if !section_alignment.is_power_of_two() || !file_alignment.is_power_of_two() {
            return Err(PeError::new(
                "section/file alignment is not a power of two",
                section_alignment as usize,
            ));
        }
        if size_of_image == 0 || size_of_image % section_alignment != 0 {
            return Err(PeError::new(
                "SizeOfImage is zero or not section-aligned",
                size_of_image as usize,
            ));
        }
        if size_of_headers == 0
            || size_of_headers > size_of_image
            || size_of_headers as usize > data.len()
        {
            return Err(PeError::new(
                "SizeOfHeaders is invalid",
                size_of_headers as usize,
            ));
        }
        if entry_rva == 0 || entry_rva >= size_of_image {
            return Err(PeError::new(
                "entry point outside the image",
                entry_rva as usize,
            ));
        }
        if image_base.checked_add(size_of_image as u64).is_none() {
            return Err(PeError::new("ImageBase + SizeOfImage overflows", 0));
        }

        // Section table.
        let section_table = optional
            .checked_add(optional_size)
            .ok_or(PeError::new("section table offset overflow", optional))?;
        bytes(
            data,
            section_table,
            section_count
                .checked_mul(40)
                .ok_or(PeError::new("section table size overflow", section_count))?,
        )?;
        let mut sections = [Section::default(); MAX_SECTIONS];
        for (index, slot) in sections.iter_mut().take(section_count).enumerate() {
            let offset = section_table + index * 40;
            let raw = bytes(data, offset, 40)?;
            let mut name = [0u8; 8];
            name.copy_from_slice(&raw[..8]);
            let section = Section {
                name,
                virtual_size: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
                virtual_address: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
                size_of_raw_data: u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]),
                pointer_to_raw_data: u32::from_le_bytes([raw[20], raw[21], raw[22], raw[23]]),
                characteristics: u32::from_le_bytes([raw[36], raw[37], raw[38], raw[39]]),
            };
            let span = section.span() as u64;
            if section.virtual_address as u64 + span > size_of_image as u64 {
                return Err(PeError::new(
                    "section does not fit into SizeOfImage",
                    section.virtual_address as usize,
                ));
            }
            if section.size_of_raw_data != 0 {
                let raw_end = section.pointer_to_raw_data as u64 + section.size_of_raw_data as u64;
                if raw_end > data.len() as u64 {
                    return Err(PeError::new(
                        "section raw data outside the file",
                        section.pointer_to_raw_data as usize,
                    ));
                }
            }
            *slot = section;
        }

        // Data directories.
        let mut dirs = [DataDir::default(); 16];
        let used_dirs = directory_count.min(16);
        if 112 + used_dirs * 8 > optional_size {
            return Err(PeError::new(
                "optional header too small for its data directories",
                directory_count,
            ));
        }
        for (index, slot) in dirs.iter_mut().take(used_dirs).enumerate() {
            let offset = optional + 112 + index * 8;
            *slot = DataDir {
                rva: u32_at(data, offset)?,
                size: u32_at(data, offset + 4)?,
            };
        }

        let image = PeImage {
            data,
            image_base,
            entry_rva,
            size_of_image,
            size_of_headers,
            section_alignment,
            file_alignment,
            subsystem,
            dll_characteristics,
            dirs,
            sections,
            section_count,
        };

        for index in [DIR_IMPORT, DIR_BASERELOC] {
            let dir = image.dir(index);
            if dir.rva != 0 {
                let end = dir.rva as u64 + dir.size as u64;
                if dir.rva >= image.size_of_image || end > image.size_of_image as u64 {
                    return Err(PeError::new(
                        "data directory outside the image",
                        dir.rva as usize,
                    ));
                }
            }
        }

        let entry_section = image
            .section_containing(entry_rva)
            .ok_or(PeError::new(
                "entry point is not inside any section",
                entry_rva as usize,
            ))?;
        if entry_section.characteristics & IMAGE_SCN_MEM_EXECUTE == 0 {
            return Err(PeError::new(
                "entry point section is not executable",
                entry_rva as usize,
            ));
        }

        image.validate_imports()?;
        image.validate_relocations()?;
        Ok(image)
    }

    pub fn dir(&self, index: usize) -> DataDir {
        self.dirs.get(index).copied().unwrap_or_default()
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections[..self.section_count]
    }

    pub fn section_containing(&self, rva: u32) -> Option<&Section> {
        self.sections()
            .iter()
            .find(|section| section.contains_rva(rva))
    }

    /// Map an RVA to a file offset, for reads of the on-disk image.
    pub fn rva_to_offset(&self, rva: u32) -> Result<usize> {
        if rva < self.size_of_headers {
            return if (rva as usize) < self.data.len() {
                Ok(rva as usize)
            } else {
                Err(PeError::new("header RVA outside the file", rva as usize))
            };
        }
        for section in self.sections() {
            if section.contains_rva(rva) {
                let delta = rva - section.virtual_address;
                if delta >= section.size_of_raw_data {
                    return Err(PeError::new(
                        "RVA points into the zero-filled tail of a section",
                        rva as usize,
                    ));
                }
                let offset = section.pointer_to_raw_data as usize + delta as usize;
                if offset < self.data.len() {
                    return Ok(offset);
                }
                return Err(PeError::new("RVA maps outside the file", rva as usize));
            }
        }
        Err(PeError::new(
            "RVA is not mapped by any section",
            rva as usize,
        ))
    }

    pub fn read_u16(&self, rva: u32) -> Result<u16> {
        u16_at(self.data, self.rva_to_offset(rva)?)
    }

    /// Read a NUL-terminated ASCII string at `rva`, bounded by `MAX_NAME`.
    pub fn read_cstr(&self, rva: u32) -> Result<&'a str> {
        let offset = self.rva_to_offset(rva)?;
        let tail = self
            .data
            .get(offset..)
            .ok_or(PeError::new("string RVA outside the file", rva as usize))?;
        let len = tail
            .iter()
            .take(MAX_NAME)
            .position(|&byte| byte == 0)
            .ok_or(PeError::new("unterminated string", rva as usize))?;
        core::str::from_utf8(&tail[..len])
            .map_err(|_| PeError::new("string is not valid UTF-8", rva as usize))
    }

    /// Import entry name: a 2-byte hint followed by the NUL-terminated name.
    pub fn import_name(&self, hint_name_rva: u32) -> Result<&'a str> {
        let _hint = self.read_u16(hint_name_rva)?;
        let name_rva = hint_name_rva
            .checked_add(2)
            .ok_or(PeError::new("import name RVA overflow", hint_name_rva as usize))?;
        self.read_cstr(name_rva)
    }

    pub fn import_descriptors(&self) -> ImportDescriptors<'_, 'a> {
        ImportDescriptors { pe: self, index: 0 }
    }

    pub fn thunks(&self, rva: u32) -> Thunks<'_, 'a> {
        Thunks {
            pe: self,
            rva,
            index: 0,
        }
    }

    pub fn relocations(&self) -> Relocations<'_, 'a> {
        Relocations {
            pe: self,
            started: false,
            cursor: 0,
            block_end: 0,
            dir_end: 0,
            page_rva: 0,
        }
    }

    fn validate_imports(&self) -> Result<()> {
        if self.dir(DIR_IMPORT).rva == 0 {
            return Ok(());
        }
        let mut descriptors = 0usize;
        for descriptor in self.import_descriptors() {
            let descriptor = descriptor?;
            descriptors += 1;
            let _ = self.read_cstr(descriptor.dll_name_rva)?;
            if descriptor.first_thunk == 0 {
                return Err(PeError::new(
                    "import descriptor without FirstThunk",
                    descriptor.dll_name_rva as usize,
                ));
            }
            let thunk_rva = if descriptor.original_first_thunk != 0 {
                descriptor.original_first_thunk
            } else {
                descriptor.first_thunk
            };
            let mut index = 0u64;
            for thunk in self.thunks(thunk_rva) {
                let thunk = thunk?;
                if thunk & (1 << 63) == 0 {
                    let _ = self.import_name((thunk & 0x7fff_ffff) as u32)?;
                }
                let iat_slot = descriptor.first_thunk as u64 + index * 8;
                if iat_slot + 8 > self.size_of_image as u64 {
                    return Err(PeError::new(
                        "import address table entry outside the image",
                        iat_slot as usize,
                    ));
                }
                index += 1;
            }
            if index == 0 {
                return Err(PeError::new(
                    "import DLL without any functions",
                    descriptor.dll_name_rva as usize,
                ));
            }
        }
        if descriptors == 0 {
            return Err(PeError::new(
                "import directory without descriptors",
                self.dir(DIR_IMPORT).rva as usize,
            ));
        }
        Ok(())
    }

    fn validate_relocations(&self) -> Result<()> {
        if self.dir(DIR_BASERELOC).rva == 0 {
            return Ok(());
        }
        for entry in self.relocations() {
            let entry = entry?;
            if entry.rva as u64 >= self.size_of_image as u64 {
                return Err(PeError::new(
                    "relocation RVA outside the image",
                    entry.rva as usize,
                ));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Import directory iteration
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct ImportDescriptor {
    pub original_first_thunk: u32,
    pub first_thunk: u32,
    pub dll_name_rva: u32,
}

pub struct ImportDescriptors<'pe, 'a> {
    pe: &'pe PeImage<'a>,
    index: usize,
}

impl<'pe, 'a> Iterator for ImportDescriptors<'pe, 'a> {
    type Item = Result<ImportDescriptor>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= MAX_IMPORT_DESCRIPTORS {
            return Some(Err(PeError::new(
                "too many import descriptors",
                self.index,
            )));
        }
        let index = self.index;
        let entry_offset = match (index as u64).checked_mul(20) {
            Some(value) if value <= u32::MAX as u64 => value as u32,
            _ => {
                return Some(Err(PeError::new(
                    "import descriptor offset overflow",
                    index,
                )))
            }
        };
        let rva = match self.pe.dir(DIR_IMPORT).rva.checked_add(entry_offset) {
            Some(rva) => rva,
            None => return Some(Err(PeError::new("import descriptor RVA overflow", index))),
        };
        let offset = match self.pe.rva_to_offset(rva) {
            Ok(offset) => offset,
            Err(error) => return Some(Err(error)),
        };
        let raw = match bytes(self.pe.data, offset, 20) {
            Ok(raw) => raw,
            Err(error) => return Some(Err(error)),
        };
        let original_first_thunk = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let dll_name_rva = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
        let first_thunk = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]);
        self.index += 1;
        if original_first_thunk == 0 && dll_name_rva == 0 && first_thunk == 0 {
            return None; // null terminator
        }
        Some(Ok(ImportDescriptor {
            original_first_thunk,
            first_thunk,
            dll_name_rva,
        }))
    }
}

pub struct Thunks<'pe, 'a> {
    pe: &'pe PeImage<'a>,
    rva: u32,
    index: usize,
}

impl<'pe, 'a> Iterator for Thunks<'pe, 'a> {
    type Item = Result<u64>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= MAX_THUNKS {
            return Some(Err(PeError::new("too many import thunks", self.index)));
        }
        let rva = self.rva as u64 + self.index as u64 * 8;
        if rva > u32::MAX as u64 {
            return Some(Err(PeError::new("thunk RVA overflow", self.index)));
        }
        let offset = match self.pe.rva_to_offset(rva as u32) {
            Ok(offset) => offset,
            Err(error) => return Some(Err(error)),
        };
        let value = match u64_at(self.pe.data, offset) {
            Ok(value) => value,
            Err(error) => return Some(Err(error)),
        };
        if value == 0 {
            return None; // end of the thunk array
        }
        self.index += 1;
        Some(Ok(value))
    }
}

// ---------------------------------------------------------------------------
// Base relocation iteration
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct RelocEntry {
    pub kind: u16,
    pub rva: u32,
}

pub struct Relocations<'pe, 'a> {
    pe: &'pe PeImage<'a>,
    started: bool,
    cursor: usize,
    block_end: usize,
    dir_end: usize,
    page_rva: u32,
}

impl<'pe, 'a> Iterator for Relocations<'pe, 'a> {
    type Item = Result<RelocEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if !self.started {
            self.started = true;
            let dir = self.pe.dir(DIR_BASERELOC);
            if dir.rva == 0 {
                return None;
            }
            let start = match self.pe.rva_to_offset(dir.rva) {
                Ok(start) => start,
                Err(error) => return Some(Err(error)),
            };
            let end = match start.checked_add(dir.size as usize) {
                Some(end) if end <= self.pe.data.len() => end,
                _ => {
                    return Some(Err(PeError::new(
                        "relocation directory outside the file",
                        dir.rva as usize,
                    )))
                }
            };
            self.cursor = start;
            self.dir_end = end;
        }

        loop {
            if self.cursor >= self.block_end {
                if self.cursor >= self.dir_end {
                    return None;
                }
                let page_rva = match u32_at(self.pe.data, self.cursor) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(error)),
                };
                let block_size = match u32_at(self.pe.data, self.cursor + 4) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(error)),
                };
                if block_size < 8 || block_size % 2 != 0 {
                    return Some(Err(PeError::new(
                        "invalid relocation block size",
                        block_size as usize,
                    )));
                }
                let block_end = match self.cursor.checked_add(block_size as usize) {
                    Some(end) if end <= self.dir_end => end,
                    _ => {
                        return Some(Err(PeError::new(
                            "relocation block exceeds its directory",
                            self.cursor,
                        )))
                    }
                };
                self.page_rva = page_rva;
                self.cursor += 8;
                self.block_end = block_end;
            }

            let raw = match u16_at(self.pe.data, self.cursor) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            self.cursor += 2;
            let kind = raw >> 12;
            let offset = (raw & 0x0fff) as u32;
            let rva = match self.page_rva.checked_add(offset) {
                Some(rva) => rva,
                None => {
                    return Some(Err(PeError::new(
                        "relocation RVA overflow",
                        self.page_rva as usize,
                    )))
                }
            };
            if kind == 0 {
                continue; // IMAGE_REL_BASED_ABSOLUTE is padding
            }
            return Some(Ok(RelocEntry { kind, rva }));
        }
    }
}
