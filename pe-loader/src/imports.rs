//! Import directory: descriptors, thunks and IAT addresses.

use crate::error::PeError;
use crate::pe::PeFile;
use crate::util::{read_u16, read_u32, read_u64};

/// Longest DLL or function name accepted from the import tables.
const MAX_NAME: usize = 4096;
/// Size of one import descriptor.
const DESCRIPTOR_SIZE: u32 = 20;

/// One imported symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Import<'a> {
    /// DLL name without the trailing NUL, for example `b"kernel32.dll"`.
    pub dll_name: &'a [u8],
    /// Function name without the trailing NUL, for named imports.
    pub name: Option<&'a [u8]>,
    /// Ordinal for ordinal imports.
    pub ordinal: Option<u16>,
    /// Hint byte from the hint/name table, for named imports.
    pub hint: Option<u16>,
    /// RVA of this entry in the import address table (zero if there is no IAT).
    pub iat_rva: u32,
}

/// Flattened iterator over every imported symbol of every import descriptor.
///
/// Items are `Result`s so a malformed table is reported instead of panicking.
/// After the first error the iterator ends.
#[derive(Debug)]
pub struct Imports<'a, 'f> {
    file: &'f PeFile<'a>,
    directory_rva: u32,
    index: u32,
    max_index: u32,
    thunks: Option<ThunkIter<'a, 'f>>,
    pending_error: Option<PeError>,
    done: bool,
}

impl<'a, 'f> Imports<'a, 'f> {
    pub(crate) fn new(file: &'f PeFile<'a>) -> Self {
        let directory = file.data_directory(1);
        let directory_rva = directory.map_or(0, |d| d.virtual_address);
        let directory_size = directory.map_or(0, |d| d.size);

        let mut pending_error = None;
        let max_index = if directory_rva == 0 {
            0
        } else if directory_size >= DESCRIPTOR_SIZE {
            directory_size / DESCRIPTOR_SIZE
        } else if directory_size == 0 {
            // No size given: rely on the all-zero terminator, bounded by file size.
            u32::try_from(file.data().len() / DESCRIPTOR_SIZE as usize).unwrap_or(u32::MAX)
        } else {
            pending_error = Some(PeError::MalformedImport);
            0
        };

        Self {
            file,
            directory_rva,
            index: 0,
            max_index,
            thunks: None,
            pending_error,
            done: false,
        }
    }

    fn descriptor_rva(&self, index: u32) -> Result<u32, PeError> {
        let offset = index
            .checked_mul(DESCRIPTOR_SIZE)
            .ok_or(PeError::IntegerOverflow)?;
        self.directory_rva
            .checked_add(offset)
            .ok_or(PeError::IntegerOverflow)
    }
}

impl<'a, 'f> Iterator for Imports<'a, 'f> {
    type Item = Result<Import<'a>, PeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        if let Some(error) = self.pending_error.take() {
            self.done = true;
            return Some(Err(error));
        }

        loop {
            let next_thunk = match self.thunks.as_mut() {
                Some(thunks) => thunks.next(),
                None => None,
            };
            match next_thunk {
                Some(Ok(import)) => return Some(Ok(import)),
                Some(Err(error)) => {
                    self.thunks = None;
                    self.done = true;
                    return Some(Err(error));
                }
                None => self.thunks = None,
            }

            if self.index >= self.max_index {
                self.done = true;
                return None;
            }

            let rva = match self.descriptor_rva(self.index) {
                Ok(rva) => rva,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };
            self.index += 1;

            let descriptor = match self.file.rva_slice(rva, DESCRIPTOR_SIZE as usize) {
                Ok(descriptor) => descriptor,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };
            if descriptor.iter().all(|&byte| byte == 0) {
                self.done = true;
                return None;
            }

            let original_first_thunk = match read_u32(descriptor, 0) {
                Ok(value) => value,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };
            let name_rva = match read_u32(descriptor, 12) {
                Ok(value) => value,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };
            let first_thunk = match read_u32(descriptor, 16) {
                Ok(value) => value,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };

            if name_rva == 0 {
                self.done = true;
                return Some(Err(PeError::MalformedImport));
            }
            let dll_name = match self.file.cstr_at_rva(name_rva, MAX_NAME) {
                Ok(name) => name,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            };

            // A descriptor with no thunk table simply imports nothing.
            let thunk_rva = if original_first_thunk != 0 {
                original_first_thunk
            } else {
                first_thunk
            };
            if thunk_rva == 0 {
                continue;
            }

            self.thunks = Some(ThunkIter {
                file: self.file,
                dll_name,
                thunk_rva,
                iat_rva: first_thunk,
                index: 0,
                entry_size: if self.file.is_pe32_plus() { 8 } else { 4 },
                done: false,
            });
        }
    }
}

/// Iterator over the entries of one thunk table (the ILT or the IAT).
#[derive(Debug)]
struct ThunkIter<'a, 'f> {
    file: &'f PeFile<'a>,
    dll_name: &'a [u8],
    thunk_rva: u32,
    iat_rva: u32,
    index: u32,
    entry_size: u32,
    done: bool,
}

impl<'a, 'f> ThunkIter<'a, 'f> {
    fn fail(&mut self, error: PeError) -> Option<Result<Import<'a>, PeError>> {
        self.done = true;
        Some(Err(error))
    }
}

impl<'a, 'f> Iterator for ThunkIter<'a, 'f> {
    type Item = Result<Import<'a>, PeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let offset = match self.index.checked_mul(self.entry_size) {
            Some(offset) => offset,
            None => return self.fail(PeError::IntegerOverflow),
        };
        let entry_rva = match self.thunk_rva.checked_add(offset) {
            Some(rva) => rva,
            None => return self.fail(PeError::IntegerOverflow),
        };
        let entry = match self.file.rva_slice(entry_rva, self.entry_size as usize) {
            Ok(entry) => entry,
            Err(error) => return self.fail(error),
        };

        let (value, ordinal_bit) = if self.entry_size == 8 {
            match read_u64(entry, 0) {
                Ok(value) => (value, 1u64 << 63),
                Err(error) => return self.fail(error),
            }
        } else {
            match read_u32(entry, 0) {
                Ok(value) => (u64::from(value), 1u64 << 31),
                Err(error) => return self.fail(error),
            }
        };

        if value == 0 {
            self.done = true;
            return None;
        }

        let iat_rva = if self.iat_rva == 0 {
            0
        } else {
            match self.iat_rva.checked_add(offset) {
                Some(rva) => rva,
                None => return self.fail(PeError::IntegerOverflow),
            }
        };

        let import = if value & ordinal_bit != 0 {
            Import {
                dll_name: self.dll_name,
                name: None,
                ordinal: Some((value & 0xffff) as u16),
                hint: None,
                iat_rva,
            }
        } else {
            let name_rva = match u32::try_from(value) {
                Ok(rva) => rva,
                Err(_) => return self.fail(PeError::MalformedImport),
            };
            let hint = match self.file.rva_slice(name_rva, 2) {
                Ok(bytes) => match read_u16(bytes, 0) {
                    Ok(hint) => hint,
                    Err(error) => return self.fail(error),
                },
                Err(error) => return self.fail(error),
            };
            let name = match name_rva
                .checked_add(2)
                .ok_or(PeError::IntegerOverflow)
                .and_then(|rva| self.file.cstr_at_rva(rva, MAX_NAME))
            {
                Ok(name) => name,
                Err(error) => return self.fail(error),
            };
            Import {
                dll_name: self.dll_name,
                name: Some(name),
                ordinal: None,
                hint: Some(hint),
                iat_rva,
            }
        };

        self.index += 1;
        Some(Ok(import))
    }
}

impl PeFile<'_> {
    /// Iterate over all imported symbols.
    ///
    /// The iterator walks the import descriptors and, for each one, its thunk
    /// table. When `OriginalFirstThunk` is zero the `FirstThunk` (IAT) is used
    /// instead. Null terminators end the descriptor list and each thunk table.
    /// Malformed entries are yielded as [`PeError`] items.
    pub fn imports(&self) -> Imports<'_, '_> {
        Imports::new(self)
    }
}
