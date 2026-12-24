//! Export directory: DLL name, named exports and their ordinals.

use crate::error::PeError;
use crate::pe::PeFile;
use crate::util::{read_u16, read_u32};

/// Longest DLL or export name accepted from the export tables.
const MAX_NAME: usize = 4096;
/// Size of the export directory header.
const EXPORT_HEADER_SIZE: usize = 40;

/// Parsed export directory header and its tables.
#[derive(Debug, Clone, Copy)]
pub struct ExportDirectory<'a> {
    /// Name of the exporting DLL, without the trailing NUL.
    pub dll_name: &'a [u8],
    /// Ordinal of the first exported function.
    pub ordinal_base: u32,
    /// Number of entries in the function address table.
    pub number_of_functions: u32,
    /// Number of entries in the name pointer table.
    pub number_of_names: u32,
    functions: &'a [u8],
    names: &'a [u8],
    name_ordinals: &'a [u8],
}

impl<'a> ExportDirectory<'a> {
    /// RVA of the function at `index` in the export address table.
    ///
    /// An RVA that points inside the export directory is a forwarder string,
    /// not code; callers that execute exports should check for that.
    pub fn function_rva(&self, index: u32) -> Option<u32> {
        if index >= self.number_of_functions {
            return None;
        }
        let offset = usize::try_from(index).ok()?.checked_mul(4)?;
        read_u32(self.functions, offset).ok()
    }

    /// RVA of the name string for name-table entry `index`.
    pub fn name_rva(&self, index: u32) -> Option<u32> {
        if index >= self.number_of_names {
            return None;
        }
        let offset = usize::try_from(index).ok()?.checked_mul(4)?;
        read_u32(self.names, offset).ok()
    }

    /// Function-table index for name-table entry `index`.
    pub fn name_ordinal_index(&self, index: u32) -> Option<u16> {
        if index >= self.number_of_names {
            return None;
        }
        let offset = usize::try_from(index).ok()?.checked_mul(2)?;
        read_u16(self.name_ordinals, offset).ok()
    }
}

/// One named export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Export<'a> {
    /// Export name, without the trailing NUL.
    pub name: &'a [u8],
    /// Ordinal (the export ordinal base plus the name's ordinal index).
    pub ordinal: u32,
    /// RVA from the export address table (may be a forwarder string RVA).
    pub rva: u32,
}

/// Iterator over named exports.
///
/// Unnamed exports are not yielded; use [`ExportDirectory::function_rva`] to
/// reach every entry of the function table.
#[derive(Debug)]
pub struct Exports<'a, 'f> {
    file: &'f PeFile<'a>,
    names: &'a [u8],
    name_ordinals: &'a [u8],
    functions: &'a [u8],
    ordinal_base: u32,
    index: u32,
    count: u32,
}

impl<'a, 'f> Iterator for Exports<'a, 'f> {
    type Item = Result<Export<'a>, PeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let index = self.index;
        self.index += 1;

        let name_offset = match usize::try_from(index)
            .ok()
            .and_then(|index| index.checked_mul(4))
        {
            Some(offset) => offset,
            None => return Some(Err(PeError::IntegerOverflow)),
        };
        let name_rva = match read_u32(self.names, name_offset) {
            Ok(rva) => rva,
            Err(error) => return Some(Err(error)),
        };

        let ordinal_offset = match usize::try_from(index)
            .ok()
            .and_then(|index| index.checked_mul(2))
        {
            Some(offset) => offset,
            None => return Some(Err(PeError::IntegerOverflow)),
        };
        let ordinal_index = match read_u16(self.name_ordinals, ordinal_offset) {
            Ok(value) => value,
            Err(error) => return Some(Err(error)),
        };

        let function_offset = match usize::from(ordinal_index).checked_mul(4) {
            Some(offset) => offset,
            None => return Some(Err(PeError::IntegerOverflow)),
        };
        let rva = match read_u32(self.functions, function_offset) {
            Ok(rva) => rva,
            Err(_) => return Some(Err(PeError::MalformedExport)),
        };

        let ordinal = match self.ordinal_base.checked_add(u32::from(ordinal_index)) {
            Some(ordinal) => ordinal,
            None => return Some(Err(PeError::IntegerOverflow)),
        };

        let name = match self.file.cstr_at_rva(name_rva, MAX_NAME) {
            Ok(name) => name,
            Err(error) => return Some(Err(error)),
        };

        Some(Ok(Export { name, ordinal, rva }))
    }
}

impl<'a> PeFile<'a> {
    /// Parse the export directory, if the image has one.
    pub fn export_directory(&self) -> Result<Option<ExportDirectory<'a>>, PeError> {
        let directory = match self.data_directory(0) {
            Some(directory) if directory.virtual_address != 0 => directory,
            _ => return Ok(None),
        };
        if (directory.size as usize) < EXPORT_HEADER_SIZE {
            return Err(PeError::MalformedExport);
        }

        let header = self.rva_slice(directory.virtual_address, EXPORT_HEADER_SIZE)?;
        let name_rva = read_u32(header, 12)?;
        let ordinal_base = read_u32(header, 16)?;
        let number_of_functions = read_u32(header, 20)?;
        let number_of_names = read_u32(header, 24)?;
        let functions_rva = read_u32(header, 28)?;
        let names_rva = read_u32(header, 32)?;
        let name_ordinals_rva = read_u32(header, 36)?;

        let dll_name = if name_rva == 0 {
            &[][..]
        } else {
            self.cstr_at_rva(name_rva, MAX_NAME)?
        };

        let functions = self.table(functions_rva, number_of_functions, 4)?;
        let names = self.table(names_rva, number_of_names, 4)?;
        let name_ordinals = self.table(name_ordinals_rva, number_of_names, 2)?;

        Ok(Some(ExportDirectory {
            dll_name,
            ordinal_base,
            number_of_functions,
            number_of_names,
            functions,
            names,
            name_ordinals,
        }))
    }

    /// Iterate over named exports, if the image has an export directory.
    pub fn exports(&self) -> Result<Option<Exports<'a, '_>>, PeError> {
        let directory = match self.export_directory()? {
            Some(directory) => directory,
            None => return Ok(None),
        };
        Ok(Some(Exports {
            file: self,
            names: directory.names,
            name_ordinals: directory.name_ordinals,
            functions: directory.functions,
            ordinal_base: directory.ordinal_base,
            index: 0,
            count: directory.number_of_names,
        }))
    }

    fn table(&self, rva: u32, count: u32, element_size: usize) -> Result<&'a [u8], PeError> {
        if count == 0 {
            return Ok(&[]);
        }
        if rva == 0 {
            return Err(PeError::MalformedExport);
        }
        let size = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(element_size))
            .ok_or(PeError::IntegerOverflow)?;
        self.rva_slice(rva, size)
    }
}
