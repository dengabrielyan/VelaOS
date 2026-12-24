//! PE validation, mapping, import resolution and entry-point invocation.

use core::sync::atomic::{AtomicBool, Ordering};

use rustos_pe_loader::{map_image_with_relocations, PeError, PeFile};

use crate::api::{clear_api, install_api, ImportSymbol, KexecApi};
use crate::context::enter_image;
use crate::KexecError;

const IMAGE_ALIGNMENT: usize = 4096;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const DIRECTORY_BASE_RELOCATION: usize = 5;
const PE32_PLUS_THUNK_SIZE: usize = 8;

static RUN_ACTIVE: AtomicBool = AtomicBool::new(false);

struct RunGuard;

impl RunGuard {
    fn enter() -> Result<Self, KexecError> {
        if RUN_ACTIVE.swap(true, Ordering::AcqRel) {
            return Err(KexecError::Reentrant);
        }
        Ok(Self)
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        clear_api();
        RUN_ACTIVE.store(false, Ordering::Release);
    }
}

pub(crate) struct PreparedImage {
    #[allow(dead_code)] // host tests inspect the patched IAT
    pub(crate) image: &'static mut [u8],
    pub(crate) image_base: usize,
    pub(crate) entry: usize,
}

/// Load and execute a PE32+ x86-64 image.
///
/// The image is mapped into memory returned by
/// [`KexecApi::allocate_image`], relocated if needed, and its imports are
/// resolved through [`KexecApi::resolve_import`]. The entry point is called
/// with `(image_base, 0, 0)` using the Win64 ABI.
///
/// Returns the value passed to `ExitProcess`, or the entry point's `EAX` if it
/// returns normally. The image must be single-threaded and must not use
/// Windows services beyond what the host's resolver implements.
pub fn run_pe<A: KexecApi>(image_bytes: &[u8], api: &mut A) -> Result<u32, KexecError> {
    let _guard = RunGuard::enter()?;
    let prepared = prepare_image(image_bytes, api)?;
    install_api(api);
    Ok(enter_image(prepared.entry, prepared.image_base, 0, 0))
}

pub(crate) fn prepare_image<A: KexecApi>(
    image_bytes: &[u8],
    api: &mut A,
) -> Result<PreparedImage, KexecError> {
    let pe = PeFile::parse(image_bytes)?;
    validate_pe(&pe)?;

    let size = usize::try_from(pe.size_of_image()).map_err(|_| KexecError::InvalidImageSize)?;
    let image = api.allocate_image(size, IMAGE_ALIGNMENT)?;
    if image.len() < size {
        return Err(KexecError::ImageBufferTooSmall {
            needed: size,
            available: image.len(),
        });
    }

    let image_base = image.as_mut_ptr() as usize;
    if image_base % IMAGE_ALIGNMENT != 0 {
        return Err(KexecError::ImageNotAligned {
            required: IMAGE_ALIGNMENT,
            actual: image_base,
        });
    }

    let delta = (image_base as u64).wrapping_sub(pe.image_base()) as i64;
    map_image_with_relocations(&pe, image, delta)?;

    if delta != 0 && !has_base_relocations(&pe) {
        verify_position_independent(&pe, image)?;
    }

    patch_imports(&pe, image, api)?;

    let entry = image_base
        .checked_add(pe.entry_point_rva() as usize)
        .ok_or(KexecError::EntryAddressOverflow)?;
    Ok(PreparedImage {
        image,
        image_base,
        entry,
    })
}

fn validate_pe(pe: &PeFile<'_>) -> Result<(), KexecError> {
    if !pe.is_pe32_plus() {
        return Err(KexecError::NotPe32Plus);
    }
    if pe.machine() != IMAGE_FILE_MACHINE_AMD64 {
        return Err(KexecError::UnsupportedMachine(pe.machine()));
    }
    let size = pe.size_of_image();
    if size == 0 {
        return Err(KexecError::InvalidImageSize);
    }
    let entry = pe.entry_point_rva();
    if entry == 0 || entry >= size {
        return Err(KexecError::InvalidEntryPoint(entry));
    }
    Ok(())
}

fn has_base_relocations(pe: &PeFile<'_>) -> bool {
    match pe.data_directory(DIRECTORY_BASE_RELOCATION) {
        Some(directory) => directory.virtual_address != 0 && directory.size >= 8,
        None => false,
    }
}

/// Without relocations, moving the image is only safe when no initialized
/// section contains an 8-byte absolute pointer into the preferred image range.
fn verify_position_independent(pe: &PeFile<'_>, image: &[u8]) -> Result<(), KexecError> {
    let low = pe.image_base();
    let size = u64::from(pe.size_of_image());
    let high = low.checked_add(size).ok_or(KexecError::InvalidImageSize)?;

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
            .ok_or(KexecError::Pe(PeError::IntegerOverflow))?;
        let data = image
            .get(start..end)
            .ok_or(KexecError::Pe(PeError::SectionOutOfImage))?;

        for offset in 0..=data.len() - 8 {
            let word: [u8; 8] = data[offset..offset + 8]
                .try_into()
                .map_err(|_| KexecError::Pe(PeError::Truncated))?;
            let value = u64::from_le_bytes(word);
            if value >= low && value < high {
                let offset = u32::try_from(offset).map_err(|_| KexecError::InvalidImageSize)?;
                let rva = section
                    .virtual_address
                    .checked_add(offset)
                    .ok_or(KexecError::InvalidImageSize)?;
                return Err(KexecError::ImageNotRelocatable { rva });
            }
        }
    }
    Ok(())
}

fn patch_imports<A: KexecApi>(
    pe: &PeFile<'_>,
    image: &mut [u8],
    api: &mut A,
) -> Result<(), KexecError> {
    for import in pe.imports() {
        let import = import.map_err(KexecError::ImportTable)?;
        let symbol = match (import.name, import.ordinal) {
            (Some(name), _) => ImportSymbol::Name(name),
            (None, Some(ordinal)) => ImportSymbol::Ordinal(ordinal),
            (None, None) => return Err(KexecError::ImportTable(PeError::MalformedImport)),
        };
        let address = api.resolve_import(import.dll_name, symbol)?;

        if import.iat_rva == 0 {
            return Err(KexecError::MissingImportAddressTable);
        }
        let start = import.iat_rva as usize;
        let end = start
            .checked_add(PE32_PLUS_THUNK_SIZE)
            .ok_or(KexecError::ImportSlotOutOfImage(import.iat_rva))?;
        let slot = image
            .get_mut(start..end)
            .ok_or(KexecError::ImportSlotOutOfImage(import.iat_rva))?;
        slot.copy_from_slice(&(address as u64).to_le_bytes());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ImportSymbol;

    const DEMO: &[u8] = include_bytes!("../../fixtures/demo.exe");

    #[repr(align(4096))]
    struct TestImage([u8; 0x4000]);

    static mut TEST_IMAGE: TestImage = TestImage([0; 0x4000]);

    struct TestApi {
        resolve_write_file: bool,
    }

    impl KexecApi for TestApi {
        fn allocate_image(
            &mut self,
            size: usize,
            _alignment: usize,
        ) -> Result<&'static mut [u8], KexecError> {
            if size > 0x4000 {
                return Err(KexecError::AllocationFailed);
            }
            // SAFETY: this host test is single-threaded and the slice is
            // dropped before the next test allocation. The region is static.
            let ptr = unsafe { core::ptr::addr_of_mut!(TEST_IMAGE.0) as *mut u8 };
            Ok(unsafe { core::slice::from_raw_parts_mut(ptr, size) })
        }

        fn write_output(&mut self, _bytes: &[u8]) {}

        fn resolve_import(
            &mut self,
            dll: &[u8],
            symbol: ImportSymbol<'_>,
        ) -> Result<usize, KexecError> {
            if !dll.eq_ignore_ascii_case(b"kernel32.dll") {
                return Err(KexecError::UnsupportedImportDll);
            }
            match symbol {
                ImportSymbol::Name(b"GetStdHandle") => Ok(0x1111),
                ImportSymbol::Name(b"WriteFile") if self.resolve_write_file => Ok(0x2222),
                ImportSymbol::Name(b"ExitProcess") => Ok(0x3333),
                ImportSymbol::Name(_) => Err(KexecError::UnresolvedImport),
                ImportSymbol::Ordinal(_) => Err(KexecError::OrdinalImportUnsupported),
            }
        }

        fn exit_process(&mut self, _exit_code: u32) -> ! {
            panic!("exit_process must not run in a preparation test")
        }
    }

    struct NeverApi;

    impl KexecApi for NeverApi {
        fn allocate_image(
            &mut self,
            _size: usize,
            _alignment: usize,
        ) -> Result<&'static mut [u8], KexecError> {
            panic!("invalid images must be rejected before allocation")
        }

        fn write_output(&mut self, _bytes: &[u8]) {}

        fn resolve_import(
            &mut self,
            _dll: &[u8],
            _symbol: ImportSymbol<'_>,
        ) -> Result<usize, KexecError> {
            panic!("invalid images must be rejected before import resolution")
        }

        fn exit_process(&mut self, _exit_code: u32) -> ! {
            panic!("invalid images must not run")
        }
    }

    #[test]
    fn malformed_and_wrong_arch_images_are_rejected() {
        let mut api = NeverApi;
        assert_eq!(
            run_pe(&[], &mut api),
            Err(KexecError::Pe(PeError::TooShort))
        );

        let mut wrong_machine = DEMO.to_vec();
        // e_lfanew = 0x78, PE signature 4 bytes, then COFF Machine.
        wrong_machine[0x7c..0x7e].copy_from_slice(&0x014cu16.to_le_bytes());
        assert_eq!(
            run_pe(&wrong_machine, &mut api),
            Err(KexecError::UnsupportedMachine(0x014c))
        );

        let mut bad_entry = DEMO.to_vec();
        // Optional header starts at 0x90; AddressOfEntryPoint is +16.
        bad_entry[0xa0..0xa4].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
        assert_eq!(
            run_pe(&bad_entry, &mut api),
            Err(KexecError::InvalidEntryPoint(0xffff_ffff))
        );
    }

    #[test]
    fn demo_imports_are_patched_into_the_iat() {
        {
            let mut api = TestApi {
                resolve_write_file: true,
            };
            let prepared = prepare_image(DEMO, &mut api).expect("demo must prepare");
            assert_eq!(prepared.entry, prepared.image_base + 0x1000);
            let iat = &prepared.image[0x20d0..0x20e8];
            assert_eq!(&iat[0..8], &0x3333u64.to_le_bytes());
            assert_eq!(&iat[8..16], &0x1111u64.to_le_bytes());
            assert_eq!(&iat[16..24], &0x2222u64.to_le_bytes());
        }

        let mut failing = TestApi {
            resolve_write_file: false,
        };
        assert!(matches!(
            prepare_image(DEMO, &mut failing),
            Err(KexecError::UnresolvedImport)
        ));
    }

    #[test]
    fn kernel32_resolver_covers_exactly_the_demo_surface() {
        assert!(crate::kernel32_stub(b"GetStdHandle").is_some());
        assert!(crate::kernel32_stub(b"WriteFile").is_some());
        assert!(crate::kernel32_stub(b"ExitProcess").is_some());
        assert!(crate::kernel32_stub(b"CreateFileW").is_none());
    }
}
