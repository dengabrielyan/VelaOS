//! Loading a PE32+ image into user memory and wiring its `kernel32` imports
//! to user-mode thunks.
//!
//! The PE is mapped at a fixed user virtual address (not at its preferred
//! `ImageBase`). Base relocations are applied when the image has them; when it
//! has none, the mapped image is scanned for absolute pointers into the
//! preferred image range and loading is refused if any are found (the same
//! conservative check `rustos-kexec` uses). `demo.exe` has no relocation
//! directory and contains no absolute image pointers, so it is genuinely
//! position independent.

use rustos_pe_loader::{map_image_with_relocations, PeError, PeFile};

use crate::paging::{align_up, PAGE_SIZE};
use crate::thunks::{self, Thunk, ThunkError};

/// `IMAGE_FILE_MACHINE_AMD64`.
pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
/// Data directory index of the base relocation table.
pub const DIRECTORY_BASE_RELOCATION: usize = 5;
/// `IMAGE_SCN_MEM_EXECUTE`.
pub const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
/// Size of an IAT slot in a PE32+ image.
pub const PE32_PLUS_THUNK_SIZE: usize = 8;

/// Errors from the user-mode PE setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeUserError {
    /// The PE parser rejected the image.
    Pe(PeError),
    /// The image is not PE32+.
    NotPe32Plus,
    /// The image is not x86-64.
    UnsupportedMachine(u16),
    /// `SizeOfImage` is zero or the entry point is outside the image.
    InvalidEntryPoint(u32),
    /// `SizeOfImage` does not fit the address space / reserved region.
    InvalidImageSize,
    /// The thunk page is too small.
    Thunk(ThunkError),
    /// An import descriptor has no import address table slot.
    MissingIat,
    /// An import slot lies outside the mapped image.
    IatOutOfImage(u32),
    /// An import from a DLL other than `kernel32.dll`.
    UnsupportedDll,
    /// An ordinal import, which this loader does not resolve.
    OrdinalImport,
    /// A `kernel32` function other than the three implemented ones.
    UnsupportedFunction,
    /// The image has no relocations but contains an absolute pointer into its
    /// preferred image range at this RVA.
    ImageNotRelocatable {
        /// RVA of the offending pointer.
        rva: u32,
    },
}

impl From<PeError> for PeUserError {
    fn from(error: PeError) -> Self {
        Self::Pe(error)
    }
}

impl From<ThunkError> for PeUserError {
    fn from(error: ThunkError) -> Self {
        Self::Thunk(error)
    }
}

/// What [`load_image`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadInfo {
    /// Entry point RVA (`ImageBase + AddressOfEntryPoint` on Windows).
    pub entry_rva: u32,
    /// `SizeOfImage` from the optional header.
    pub image_size: u32,
    /// `SizeOfImage` rounded up to a page.
    pub mapped_size: u64,
    /// Which thunks the import table referenced.
    pub thunks_used: [bool; thunks::THUNK_COUNT],
    /// True when base relocations were applied for the new load address.
    pub relocations_applied: bool,
}

/// Validate that `pe` is a PE32+ x86-64 image with a usable entry point.
pub fn validate(pe: &PeFile<'_>) -> Result<(), PeUserError> {
    if !pe.is_pe32_plus() {
        return Err(PeUserError::NotPe32Plus);
    }
    if pe.machine() != IMAGE_FILE_MACHINE_AMD64 {
        return Err(PeUserError::UnsupportedMachine(pe.machine()));
    }
    let size = pe.size_of_image();
    let entry = pe.entry_point_rva();
    if size == 0 || entry == 0 || entry >= size {
        return Err(PeUserError::InvalidEntryPoint(entry));
    }
    Ok(())
}

/// True when the image declares a base relocation table.
pub fn has_base_relocations(pe: &PeFile<'_>) -> bool {
    match pe.data_directory(DIRECTORY_BASE_RELOCATION) {
        Some(directory) => directory.virtual_address != 0 && directory.size >= 8,
        None => false,
    }
}

/// `SizeOfImage` rounded up to a 4 KiB page.
pub fn mapped_size(pe: &PeFile<'_>) -> Result<u64, PeUserError> {
    align_up(u64::from(pe.size_of_image())).ok_or(PeUserError::InvalidImageSize)
}

/// Number of 4 KiB pages the image occupies.
pub fn page_count(pe: &PeFile<'_>) -> Result<u64, PeUserError> {
    Ok(mapped_size(pe)? / PAGE_SIZE)
}

/// Map `pe` at `image_base` (a user virtual address), install the thunks at
/// `thunk_base` and patch the IAT.
///
/// `image` is the kernel's writable view of the user image mapping (it must be
/// at least `SizeOfImage` bytes, usually `page_count * PAGE_SIZE`), and
/// `thunk_page` is the writable view of the thunk page.
pub fn load_image(
    pe: &PeFile<'_>,
    image: &mut [u8],
    image_base: u64,
    thunk_page: &mut [u8],
    thunk_base: u64,
) -> Result<LoadInfo, PeUserError> {
    validate(pe)?;
    let image_size = pe.size_of_image();
    if image.len() < image_size as usize {
        return Err(PeUserError::InvalidImageSize);
    }

    let delta = image_base.wrapping_sub(pe.image_base()) as i64;
    map_image_with_relocations(pe, image, delta)?;

    let has_relocations = has_base_relocations(pe);
    if delta != 0 && !has_relocations {
        verify_position_independent(pe, image)?;
    }

    thunks::write_thunks(thunk_page)?;
    let thunks_used = patch_imports(pe, image, thunk_base)?;

    Ok(LoadInfo {
        entry_rva: pe.entry_point_rva(),
        image_size,
        mapped_size: mapped_size(pe)?,
        thunks_used,
        relocations_applied: delta != 0 && has_relocations,
    })
}

fn patch_imports(
    pe: &PeFile<'_>,
    image: &mut [u8],
    thunk_base: u64,
) -> Result<[bool; thunks::THUNK_COUNT], PeUserError> {
    let mut used = [false; thunks::THUNK_COUNT];
    for import in pe.imports() {
        let import = import.map_err(PeUserError::Pe)?;
        if !import.dll_name.eq_ignore_ascii_case(b"kernel32.dll") {
            return Err(PeUserError::UnsupportedDll);
        }
        let name = match import.name {
            Some(name) => name,
            None => return Err(PeUserError::OrdinalImport),
        };
        let thunk = match name {
            b"GetStdHandle" => Thunk::GetStdHandle,
            b"WriteFile" => Thunk::WriteFile,
            b"ExitProcess" => Thunk::ExitProcess,
            _ => return Err(PeUserError::UnsupportedFunction),
        };
        if import.iat_rva == 0 {
            return Err(PeUserError::MissingIat);
        }
        let start = import.iat_rva as usize;
        let end = start
            .checked_add(PE32_PLUS_THUNK_SIZE)
            .ok_or(PeUserError::IatOutOfImage(import.iat_rva))?;
        let slot = image
            .get_mut(start..end)
            .ok_or(PeUserError::IatOutOfImage(import.iat_rva))?;
        slot.copy_from_slice(&thunk.address(thunk_base).to_le_bytes());
        used[thunk.slot()] = true;
    }
    Ok(used)
}

/// Without relocations, moving the image is only safe when no initialized
/// section contains an 8-byte absolute pointer into the preferred image range.
fn verify_position_independent(pe: &PeFile<'_>, image: &[u8]) -> Result<(), PeUserError> {
    let low = pe.image_base();
    let size = u64::from(pe.size_of_image());
    let high = low.checked_add(size).ok_or(PeUserError::InvalidImageSize)?;

    for section in pe.sections() {
        let raw_size = section.size_of_raw_data as usize;
        if raw_size == 0 {
            continue;
        }
        let virtual_size = section.virtual_size as usize;
        let copy_len = if virtual_size == 0 {
            raw_size
        } else {
            core::cmp::min(virtual_size, raw_size)
        };
        if copy_len < 8 {
            continue;
        }

        let start = section.virtual_address as usize;
        let end = start
            .checked_add(copy_len)
            .ok_or(PeUserError::Pe(PeError::IntegerOverflow))?;
        let data = image
            .get(start..end)
            .ok_or(PeUserError::Pe(PeError::SectionOutOfImage))?;

        for offset in 0..=data.len() - 8 {
            let word: [u8; 8] = data[offset..offset + 8]
                .try_into()
                .map_err(|_| PeUserError::Pe(PeError::Truncated))?;
            let value = u64::from_le_bytes(word);
            if value >= low && value < high {
                let offset = u32::try_from(offset).map_err(|_| PeUserError::InvalidImageSize)?;
                let rva = section
                    .virtual_address
                    .checked_add(offset)
                    .ok_or(PeUserError::InvalidImageSize)?;
                return Err(PeUserError::ImageNotRelocatable { rva });
            }
        }
    }
    Ok(())
}

/// True when the image page at `page_index` overlaps an executable section.
/// The headers page and data-only pages are mapped non-executable (NX).
pub fn image_page_is_executable(pe: &PeFile<'_>, page_index: u64) -> bool {
    let page_start = page_index.saturating_mul(PAGE_SIZE);
    let page_end = page_start.saturating_add(PAGE_SIZE);
    for section in pe.sections() {
        if section.characteristics & IMAGE_SCN_MEM_EXECUTE == 0 {
            continue;
        }
        let start = u64::from(section.virtual_address);
        let span = u64::from(section.virtual_size).max(u64::from(section.size_of_raw_data));
        let end = start.saturating_add(span);
        if start < page_end && end > page_start {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thunks::THUNK_SLOT_SIZE;

    const DEMO: &[u8] = include_bytes!("../../fixtures/demo.exe");
    const IMAGE_BASE: u64 = 0x7FFF_0000_0000;
    const THUNK_BASE: u64 = 0x7FFF_0001_0000;

    fn load_demo() -> (
        rustos_pe_loader::PeFile<'static>,
        std::vec::Vec<u8>,
        std::vec::Vec<u8>,
        LoadInfo,
    ) {
        let pe = PeFile::parse(DEMO).expect("demo.exe parses");
        let mut image = vec![0u8; page_count(&pe).unwrap() as usize * PAGE_SIZE as usize];
        let mut thunk_page = vec![0u8; PAGE_SIZE as usize];
        let info = load_image(&pe, &mut image, IMAGE_BASE, &mut thunk_page, THUNK_BASE)
            .expect("demo loads");
        (pe, image, thunk_page, info)
    }

    #[test]
    fn demo_is_a_pe32_plus_x86_64_image() {
        let pe = PeFile::parse(DEMO).unwrap();
        assert!(pe.is_pe32_plus());
        assert_eq!(pe.machine(), IMAGE_FILE_MACHINE_AMD64);
        assert_eq!(validate(&pe), Ok(()));
        assert_eq!(pe.entry_point_rva(), 0x1000);
        assert_eq!(pe.size_of_image(), 0x4000);
        assert_eq!(page_count(&pe), Ok(4));
        assert!(!has_base_relocations(&pe), "demo has no relocation directory");
    }

    #[test]
    fn demo_maps_at_the_user_base_and_patches_the_iat() {
        let (_pe, image, thunk_page, info) = load_demo();
        assert_eq!(info.entry_rva, 0x1000);
        assert_eq!(info.image_size, 0x4000);
        assert_eq!(info.mapped_size, 0x4000);
        assert_eq!(info.thunks_used, [true, true, true]);
        assert!(!info.relocations_applied);

        // The IAT (RVA 0x20d0) holds the user-space thunk addresses.
        let iat = &image[0x20d0..0x20e8];
        assert_eq!(
            &iat[0..8],
            &Thunk::ExitProcess.address(THUNK_BASE).to_le_bytes()
        );
        assert_eq!(
            &iat[8..16],
            &Thunk::GetStdHandle.address(THUNK_BASE).to_le_bytes()
        );
        assert_eq!(
            &iat[16..24],
            &Thunk::WriteFile.address(THUNK_BASE).to_le_bytes()
        );

        // Thunk slots carry the thunk code.
        for thunk in [Thunk::GetStdHandle, Thunk::WriteFile, Thunk::ExitProcess] {
            let start = thunk.slot() * THUNK_SLOT_SIZE;
            assert_eq!(
                &thunk_page[start..start + thunk.code().len()],
                thunk.code()
            );
        }

        // The demo's message is mapped at its RVA (0x2000).
        assert!(image[0x2000..].starts_with(b"Hello from a real PE32+"));
    }

    #[test]
    fn demo_image_pages_are_executable_only_for_text() {
        let pe = PeFile::parse(DEMO).unwrap();
        assert!(!image_page_is_executable(&pe, 0)); // headers
        assert!(image_page_is_executable(&pe, 1)); // .text at RVA 0x1000
        assert!(!image_page_is_executable(&pe, 2)); // .rdata
        assert!(!image_page_is_executable(&pe, 3)); // .pdata
    }

    #[test]
    fn absolute_image_pointers_without_relocations_are_rejected() {
        // Copy demo and plant an absolute pointer into the preferred image
        // range in .text (RVA 0x1004 = file offset 0x404).
        let mut file = DEMO.to_vec();
        file[0x404..0x40c].copy_from_slice(&0x1400_01000u64.to_le_bytes());
        let pe = PeFile::parse(&file).unwrap();
        let mut image = vec![0u8; 0x4000];
        map_image_with_relocations(&pe, &mut image, 0x1234).unwrap();
        assert_eq!(
            verify_position_independent(&pe, &image),
            Err(PeUserError::ImageNotRelocatable { rva: 0x1004 })
        );
        let mut thunk_page = [0u8; 4096];
        assert_eq!(
            load_image(&pe, &mut image, IMAGE_BASE, &mut thunk_page, THUNK_BASE),
            Err(PeUserError::ImageNotRelocatable { rva: 0x1004 })
        );
    }

    #[test]
    fn truncated_input_is_rejected_without_panicking() {
        let pe = PeFile::parse(&DEMO[..128]);
        assert!(pe.is_err());
    }
}
