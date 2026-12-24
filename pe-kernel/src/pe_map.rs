//! Mapping a PE32+ image into user pages and wiring its `kernel32` imports
//! to user-mode thunks.
//!
//! The image is mapped at a configured user address (not at its preferred
//! `ImageBase`). Base relocations are applied when the image has them; when
//! it has none, the mapped image is scanned for absolute pointers into the
//! preferred image range and loading is refused if one exists.
//!
//! Everything here works through [`PeKernelHost`]: the host supplies frames,
//! maps pages in its own page tables, and the service writes the image
//! through the translated physical addresses. No host memory is duplicated
//! in a heap buffer.

use rustos_pe_loader::{PeError, PeFile, RelocKind};

use crate::error::PeKernelError;
use crate::host::{PeKernelHost, UserAccess, UserPageFlags};
use crate::memory::{align_up, PageMap, UserRange, PAGE_ADDR_MASK, PAGE_SIZE};
use crate::syscall::{RegionTable, UserRegion};
use crate::thunks::{self, THUNK_COUNT};

/// `IMAGE_FILE_MACHINE_AMD64`.
pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
/// Data directory index of the base relocation table.
pub const DIRECTORY_BASE_RELOCATION: usize = 5;
/// `IMAGE_SCN_MEM_EXECUTE`.
pub const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;
/// A Win64 function sees a return address and four home slots on entry.
pub const ENTRY_STACK_BYTES: u64 = 8 + 32;
/// Size of an IAT slot in a PE32+ image.
pub const PE32_PLUS_THUNK_SIZE: usize = 8;

/// Where the service places the image, thunks and stack of one PE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeRunConfig {
    /// Base of the mapped PE image.
    pub image_base: u64,
    /// Maximum number of image pages reserved.
    pub image_max_pages: u64,
    /// Base of the thunk page.
    pub thunk_base: u64,
    /// Bottom of the user stack.
    pub stack_bottom: u64,
    /// Size of the user stack in 4 KiB pages.
    pub stack_pages: u64,
}

impl PeRunConfig {
    /// Default layout (same addresses the proven `pe-user` demo used).
    pub const DEFAULT: Self = Self {
        image_base: 0x0000_7FFF_0000_0000,
        image_max_pages: 16,
        thunk_base: 0x0000_7FFF_0001_0000,
        stack_bottom: 0x0000_7FFF_0010_0000,
        stack_pages: 16,
    };

    /// Exclusive top of the user stack.
    pub fn stack_top(&self) -> Result<u64, PeKernelError> {
        let bytes = self
            .stack_pages
            .checked_mul(PAGE_SIZE)
            .ok_or(PeKernelError::InvalidImageSize)?;
        self.stack_bottom
            .checked_add(bytes)
            .ok_or(PeKernelError::InvalidImageSize)
    }

    fn image_end(&self) -> Result<u64, PeKernelError> {
        let bytes = self
            .image_max_pages
            .checked_mul(PAGE_SIZE)
            .ok_or(PeKernelError::InvalidImageSize)?;
        self.image_base
            .checked_add(bytes)
            .ok_or(PeKernelError::InvalidImageSize)
    }

    fn thunk_end(&self) -> Result<u64, PeKernelError> {
        self.thunk_base
            .checked_add(PAGE_SIZE)
            .ok_or(PeKernelError::InvalidImageSize)
    }

    /// Check alignment, capacity and non-overlap of the configured regions.
    pub fn validate(&self) -> Result<(), PeKernelError> {
        if self.image_max_pages == 0 || self.stack_pages == 0 {
            return Err(PeKernelError::InvalidImageSize);
        }
        let total = self
            .image_max_pages
            .checked_add(1)
            .and_then(|value| value.checked_add(self.stack_pages))
            .ok_or(PeKernelError::InvalidImageSize)?;
        if total > crate::memory::MAX_USER_PAGES as u64 {
            return Err(PeKernelError::TooManyUserPages {
                needed: total,
                max: crate::memory::MAX_USER_PAGES as u64,
            });
        }
        let image_end = self.image_end()?;
        let thunk_end = self.thunk_end()?;
        let stack_end = self.stack_top()?;
        for (start, end) in [
            (self.image_base, image_end),
            (self.thunk_base, thunk_end),
            (self.stack_bottom, stack_end),
        ] {
            if start & !PAGE_ADDR_MASK != 0
                || !crate::memory::is_canonical(start)
                || !crate::memory::is_canonical(end - 1)
            {
                return Err(PeKernelError::InvalidLayoutAddress(start));
            }
        }
        let image = UserRange::new(self.image_base, image_end)
            .ok_or(PeKernelError::InvalidLayoutAddress(self.image_base))?;
        let thunk = UserRange::new(self.thunk_base, thunk_end)
            .ok_or(PeKernelError::InvalidLayoutAddress(self.thunk_base))?;
        let stack = UserRange::new(self.stack_bottom, stack_end)
            .ok_or(PeKernelError::InvalidLayoutAddress(self.stack_bottom))?;
        if image.overlaps(&thunk) || image.overlaps(&stack) || thunk.overlaps(&stack) {
            return Err(PeKernelError::OverlappingLayout);
        }
        Ok(())
    }
}

impl Default for PeRunConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What one successful PE setup produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparedImage {
    /// Ring 3 entry point (image base + entry RVA).
    pub entry: u64,
    /// `SizeOfImage` from the optional header.
    pub image_size: u32,
    /// `SizeOfImage` rounded up to a page.
    pub mapped_size: u64,
    /// Top of the user stack.
    pub stack_top: u64,
    /// Which thunks the import table referenced.
    pub thunks_used: [bool; THUNK_COUNT],
    /// True when base relocations were applied for the new load address.
    pub relocations_applied: bool,
}

/// The result of [`prepare_image`]: everything the syscall layer needs.
pub struct Prepared {
    /// High-level facts about the mapped image.
    pub info: PreparedImage,
    /// VA -> PA table of every mapped user page.
    pub pages: PageMap,
    /// User ranges registered with the host and used for validation.
    pub regions: RegionTable,
    /// Bit mask of built-in Win32 modules referenced by the import table.
    pub imported_modules: u32,
}

/// Parse, validate and map `image` into host user memory, install the thunks,
/// patch the IAT and register the user ranges.
///
/// Does not enter ring 3 and does not touch the service's global syscall
/// state, so it is directly testable on the host.
pub fn prepare_image(
    host: &mut dyn PeKernelHost,
    image: &[u8],
    config: &PeRunConfig,
) -> Result<Prepared, PeKernelError> {
    config.validate()?;
    let pe = PeFile::parse(image)?;
    validate(&pe)?;
    let image_pages = page_count(&pe)?;
    if image_pages == 0 || image_pages > config.image_max_pages {
        return Err(PeKernelError::ImageTooLarge {
            pages: image_pages,
            max: config.image_max_pages,
        });
    }
    let mapped_size = image_pages * PAGE_SIZE;
    let stack_top = config.stack_top()?;

    let mut pages = PageMap::new();

    // Image pages get their final W^X protection immediately: the service
    // populates them through the physical address, which the kernel mapping
    // allows regardless of the user PTE bits.
    let mut regions = RegionTable::new();
    let mut run_start = config.image_base;
    let mut run_access = UserAccess::ReadOnly;
    for index in 0..image_pages {
        let va = config.image_base + index * PAGE_SIZE;
        let writable = page_has_flag(&pe, index, IMAGE_SCN_MEM_WRITE);
        let flags = if image_page_is_executable(&pe, index) {
            if writable {
                return Err(PeKernelError::WritableCode);
            }
            UserPageFlags::READ_EXECUTE
        } else if writable {
            UserPageFlags::READ_WRITE
        } else {
            UserPageFlags::READ_ONLY
        };
        let pa = map_page(host, va, flags)?;
        pages.insert(va, pa, writable)?;
        let access = if writable {
            UserAccess::ReadWrite
        } else {
            UserAccess::ReadOnly
        };
        if access != run_access {
            if run_start != va {
                register_range(
                    host,
                    &mut regions,
                    UserRange::new(run_start, va).ok_or(PeKernelError::InvalidImageSize)?,
                    run_access,
                )?;
            }
            run_start = va;
            run_access = access;
        }
    }
    register_range(
        host,
        &mut regions,
        UserRange::new(run_start, config.image_base + mapped_size)
            .ok_or(PeKernelError::InvalidImageSize)?,
        run_access,
    )?;

    let thunk_flags = UserPageFlags::READ_EXECUTE;
    let thunk_pa = map_page(host, config.thunk_base, thunk_flags)?;
    pages.insert(config.thunk_base, thunk_pa, false)?;

    for index in 0..config.stack_pages {
        let va = config.stack_bottom + index * PAGE_SIZE;
        let pa = map_page(host, va, UserPageFlags::READ_WRITE)?;
        pages.insert(va, pa, true)?;
    }

    copy_image(&pe, &pages, config.image_base)?;

    let mut thunk_page = [0u8; PAGE_SIZE as usize];
    thunks::write_thunks(&mut thunk_page)?;
    // An entry point returning a DWORD in EAX terminates just as if the
    // application had called ExitProcess. The return target lives in RX
    // memory, never on the writable stack.
    let offset = THUNK_COUNT * thunks::THUNK_SLOT_SIZE;
    let return_code = [
        0x89,
        0xc7,
        0xb8,
        crate::syscall::SYS_EXIT_PROCESS as u8,
        0,
        0,
        0,
        0xcd,
        0x80,
        0x0f,
        0x0b,
    ]; // mov edi,eax; mov eax,nr; int 80h; ud2
    thunk_page[offset..offset + return_code.len()].copy_from_slice(&return_code);
    thunks::write_api_thunks(&mut thunk_page)?;
    pages.write(config.thunk_base, &thunk_page)?;
    pages.write_user(
        stack_top - ENTRY_STACK_BYTES,
        &(config.thunk_base + offset as u64).to_le_bytes(),
    )?;

    let (thunks_used, imported_modules) = patch_imports(&pe, &pages, config)?;

    register_range(
        host,
        &mut regions,
        UserRange::new(config.thunk_base, config.thunk_base + PAGE_SIZE)
            .ok_or(PeKernelError::InvalidImageSize)?,
        UserAccess::ReadOnly,
    )?;
    register_range(
        host,
        &mut regions,
        UserRange::new(config.stack_bottom, stack_top).ok_or(PeKernelError::InvalidImageSize)?,
        UserAccess::ReadWrite,
    )?;
    Ok(Prepared {
        info: PreparedImage {
            entry: config.image_base + u64::from(pe.entry_point_rva()),
            image_size: pe.size_of_image(),
            mapped_size,
            stack_top,
            thunks_used,
            relocations_applied: image_base_delta(&pe, config.image_base) != 0
                && has_base_relocations(&pe),
        },
        pages,
        regions,
        imported_modules,
    })
}

fn register_range(
    host: &mut dyn PeKernelHost,
    regions: &mut RegionTable,
    range: UserRange,
    access: UserAccess,
) -> Result<(), PeKernelError> {
    host.register_user_range(range, access)
        .map_err(|_| PeKernelError::RangeRejected)?;
    regions.push(UserRegion::new(range, access))
}

fn map_page(
    host: &mut dyn PeKernelHost,
    va: u64,
    flags: UserPageFlags,
) -> Result<u64, PeKernelError> {
    let pa = host.commit_user_page(va, flags)?;
    if pa & !PAGE_ADDR_MASK != 0 {
        return Err(PeKernelError::MisalignedFrame(pa));
    }
    match host.translate_user(va) {
        Some(mapped) if mapped & PAGE_ADDR_MASK == pa => Ok(pa),
        _ => Err(PeKernelError::TranslateFailed(va)),
    }
}

/// Validate that `pe` is a PE32+ x86-64 image with a usable entry point.
pub fn validate(pe: &PeFile<'_>) -> Result<(), PeKernelError> {
    pe.validate_sections()?;
    if !pe.is_pe32_plus() {
        return Err(PeKernelError::NotPe32Plus);
    }
    if pe.machine() != IMAGE_FILE_MACHINE_AMD64 {
        return Err(PeKernelError::UnsupportedMachine(pe.machine()));
    }
    let size = pe.size_of_image();
    let entry = pe.entry_point_rva();
    if pe.coff_header().characteristics & 0x2002 != 2
        || !matches!(pe.subsystem(), 2 | 3)
    {
        return Err(PeKernelError::NotConsoleExe);
    }
    if [9, 13, 14]
        .iter()
        .any(|&i| pe.data_directory(i).is_some_and(|d| d.size != 0))
    {
        // TLS callbacks, delay imports and managed runtimes are not initialized.
        return Err(PeKernelError::NotSupported);
    }
    if size == 0
        || entry == 0
        || entry >= size
        || !pe
            .sections()
            .any(|s| s.characteristics & IMAGE_SCN_MEM_EXECUTE != 0 && s.contains_rva(entry))
    {
        return Err(PeKernelError::InvalidEntryPoint(entry));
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
pub fn mapped_size(pe: &PeFile<'_>) -> Result<u64, PeKernelError> {
    align_up(u64::from(pe.size_of_image())).ok_or(PeKernelError::InvalidImageSize)
}

/// Number of 4 KiB pages the image occupies.
pub fn page_count(pe: &PeFile<'_>) -> Result<u64, PeKernelError> {
    Ok(mapped_size(pe)? / PAGE_SIZE)
}

fn image_base_delta(pe: &PeFile<'_>, load_base: u64) -> i64 {
    load_base.wrapping_sub(pe.image_base()) as i64
}

fn copy_image(pe: &PeFile<'_>, pages: &PageMap, image_base: u64) -> Result<(), PeKernelError> {
    let image_size = pe.size_of_image() as usize;
    let headers_len = core::cmp::min(pe.size_of_headers() as usize, pe.data().len());
    let headers_len = core::cmp::min(headers_len, image_size);
    pages.write(image_base, &pe.data()[..headers_len])?;

    for section in pe.sections() {
        let raw_size = section.size_of_raw_data as usize;
        if raw_size == 0 {
            continue;
        }
        let raw_start = section.pointer_to_raw_data as usize;
        let raw_end = raw_start
            .checked_add(raw_size)
            .ok_or(PeKernelError::Pe(PeError::IntegerOverflow))?;
        let raw = pe
            .data()
            .get(raw_start..raw_end)
            .ok_or(PeKernelError::Pe(PeError::SectionDataOutOfBounds))?;

        let virtual_size = section.virtual_size as usize;
        let copy_len = if virtual_size == 0 {
            raw_size
        } else {
            core::cmp::min(virtual_size, raw_size)
        };
        if copy_len == 0 {
            continue;
        }
        let target_start = u64::from(section.virtual_address);
        let target_end = target_start
            .checked_add(copy_len as u64)
            .ok_or(PeKernelError::InvalidImageSize)?;
        if target_end > image_size as u64 {
            return Err(PeKernelError::Pe(PeError::SectionOutOfImage));
        }
        pages.write(image_base + target_start, &raw[..copy_len])?;
    }

    let delta = image_base_delta(pe, image_base);
    if delta != 0 {
        if has_base_relocations(pe) {
            apply_relocations(pe, pages, image_base, delta)?;
        } else {
            verify_position_independent(pe)?;
        }
    }
    Ok(())
}

fn apply_relocations(
    pe: &PeFile<'_>,
    pages: &PageMap,
    image_base: u64,
    delta: i64,
) -> Result<(), PeKernelError> {
    for relocation in pe.relocations() {
        let relocation = relocation?;
        let width = match relocation.kind {
            RelocKind::Absolute => continue,
            RelocKind::Dir64 => 8,
            RelocKind::HighLow => 4,
            _ => return Err(PeKernelError::UnsupportedRelocation),
        };
        if u64::from(relocation.rva) + width > u64::from(pe.size_of_image()) {
            return Err(PeKernelError::InvalidImageSize);
        }
        let target = image_base + u64::from(relocation.rva);
        match relocation.kind {
            RelocKind::Absolute => {}
            RelocKind::Dir64 => {
                let value = pages.read_u64(target)?;
                pages.write(target, &value.wrapping_add(delta as u64).to_le_bytes())?;
            }
            RelocKind::HighLow => {
                let value = pages.read_u32(target)?;
                pages.write(target, &value.wrapping_add(delta as u32).to_le_bytes())?;
            }
            _ => return Err(PeKernelError::UnsupportedRelocation),
        }
    }
    Ok(())
}

/// Without relocations, moving the image is only safe when no initialized
/// section contains an 8-byte absolute pointer into the preferred range.
fn verify_position_independent(pe: &PeFile<'_>) -> Result<(), PeKernelError> {
    let low = pe.image_base();
    let size = u64::from(pe.size_of_image());
    let high = low
        .checked_add(size)
        .ok_or(PeKernelError::InvalidImageSize)?;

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
        let start = u64::from(section.virtual_address);
        // Scan the already bounds-checked source bytes. Translating each
        // overlapping 8-byte window through the page table is unnecessary.
        let raw = section.pointer_to_raw_data as usize;
        let bytes = pe
            .data()
            .get(raw..raw + copy_len)
            .ok_or(PeKernelError::Pe(PeError::SectionDataOutOfBounds))?;
        for (offset, window) in bytes.windows(8).enumerate() {
            let value = u64::from_le_bytes(window.try_into().unwrap());
            if value >= low && value < high {
                let rva = u32::try_from(start + offset as u64)
                    .map_err(|_| PeKernelError::InvalidImageSize)?;
                return Err(PeKernelError::ImageNotRelocatable { rva });
            }
        }
    }
    Ok(())
}

fn patch_imports(
    pe: &PeFile<'_>,
    pages: &PageMap,
    config: &PeRunConfig,
) -> Result<([bool; THUNK_COUNT], u32), PeKernelError> {
    let mut used = [false; THUNK_COUNT];
    let mut imported_modules = 0u32;
    for import in pe.imports() {
        let import = import?;
        let name = match import.name {
            Some(name) => name,
            None => return Err(PeKernelError::OrdinalImport),
        };
        let (address, legacy_slot) = match crate::imports::classify_import(import.dll_name, name) {
            Ok(crate::imports::ImportTarget::Legacy(thunk)) => {
                imported_modules |=
                    rustos_win_runtime::module_mask_for_dll(import.dll_name);
                (thunk.address(config.thunk_base), Some(thunk.slot()))
            }
            Ok(crate::imports::ImportTarget::Runtime(id)) => {
                imported_modules |=
                    rustos_win_runtime::module_mask_for_dll(import.dll_name);
                let address = if id
                    == rustos_win_runtime::ApiFunction::UserDispatchMessageW.id()
                {
                    thunks::dispatch_message_w_address(config.thunk_base)
                } else {
                    thunks::api_thunk_address(config.thunk_base, id)
                };
                (address, None)
            }
            Err(crate::imports::ImportIssueKind::UnsupportedFunction) => {
                return Err(PeKernelError::UnsupportedFunction);
            }
            Err(_) => return Err(PeKernelError::UnsupportedDll),
        };
        if import.iat_rva == 0 {
            return Err(PeKernelError::MissingIat);
        }
        let end = u64::from(import.iat_rva)
            .checked_add(PE32_PLUS_THUNK_SIZE as u64)
            .ok_or(PeKernelError::IatOutOfImage(import.iat_rva))?;
        if end > u64::from(pe.size_of_image()) {
            return Err(PeKernelError::IatOutOfImage(import.iat_rva));
        }
        pages.write(
            config.image_base + u64::from(import.iat_rva),
            &address.to_le_bytes(),
        )?;
        if let Some(slot) = legacy_slot {
            used[slot] = true;
        }
    }
    Ok((used, imported_modules))
}

/// True when the image page at `page_index` overlaps an executable section.
pub fn image_page_is_executable(pe: &PeFile<'_>, page_index: u64) -> bool {
    page_has_flag(pe, page_index, IMAGE_SCN_MEM_EXECUTE)
}

fn page_has_flag(pe: &PeFile<'_>, page_index: u64, flag: u32) -> bool {
    let page_start = page_index.saturating_mul(PAGE_SIZE);
    let page_end = page_start.saturating_add(PAGE_SIZE);
    for section in pe.sections() {
        if section.characteristics & flag == 0 {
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
    use crate::test_support::MockHost;
    use crate::thunks::Thunk;

    const DEMO: &[u8] = include_bytes!("../../fixtures/demo.exe");

    fn config() -> PeRunConfig {
        PeRunConfig::default()
    }

    #[test]
    fn default_config_is_well_formed() {
        let config = config();
        assert_eq!(config.validate(), Ok(()));
        assert_eq!(config.stack_top().unwrap(), 0x7FFF_0011_0000);
    }

    #[test]
    fn overlapping_or_misaligned_layout_is_rejected() {
        let mut host = MockHost::new();
        let mut bad = config();
        bad.thunk_base = bad.image_base;
        assert!(matches!(
            prepare_image(&mut host, DEMO, &bad),
            Err(PeKernelError::OverlappingLayout)
        ));
        let mut bad = config();
        bad.stack_bottom += 1;
        assert!(matches!(
            prepare_image(&mut host, DEMO, &bad),
            Err(PeKernelError::InvalidLayoutAddress(address))
                if address == bad.stack_bottom
        ));
        // Nothing was mapped for rejected layouts.
        assert!(host.mappings.is_empty());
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
        assert!(!has_base_relocations(&pe));
    }

    #[test]
    fn demo_maps_through_the_host_and_patches_the_iat() {
        let mut host = MockHost::new();
        let config = config();
        let prepared = prepare_image(&mut host, DEMO, &config).unwrap();

        assert_eq!(prepared.info.entry, config.image_base + 0x1000);
        assert_eq!(prepared.info.image_size, 0x4000);
        assert_eq!(prepared.info.mapped_size, 0x4000);
        assert_eq!(prepared.info.thunks_used[..3], [true, true, true]);
        assert!(prepared.info.thunks_used[3..].iter().all(|used| !used));
        let rsp = prepared.info.stack_top - ENTRY_STACK_BYTES;
        assert_eq!(rsp % 16, 8);
        assert_eq!(
            prepared.pages.read_u64(rsp).unwrap(),
            config.thunk_base + (THUNK_COUNT * thunks::THUNK_SLOT_SIZE) as u64
        );
        assert!(!prepared.info.relocations_applied);
        assert_eq!(prepared.info.stack_top, 0x7FFF_0011_0000);

        // The demo message lives at RVA 0x2000.
        let mut message = [0u8; 24];
        prepared
            .pages
            .read(config.image_base + 0x2000, &mut message)
            .unwrap();
        assert_eq!(&message[..23], &b"Hello from a real PE32+"[..]);

        // The IAT (RVA 0x20d0) holds the thunk addresses.
        assert_eq!(
            prepared.pages.read_u64(config.image_base + 0x20d0).unwrap(),
            Thunk::ExitProcess.address(config.thunk_base)
        );
        assert_eq!(
            prepared.pages.read_u64(config.image_base + 0x20d8).unwrap(),
            Thunk::GetStdHandle.address(config.thunk_base)
        );
        assert_eq!(
            prepared.pages.read_u64(config.image_base + 0x20e0).unwrap(),
            Thunk::WriteFile.address(config.thunk_base)
        );

        // Thunk code landed in the user page.
        let mut thunk_bytes = [0u8; 24];
        prepared
            .pages
            .read(config.thunk_base + 32, &mut thunk_bytes)
            .unwrap();
        assert_eq!(&thunk_bytes, Thunk::WriteFile.code());

        // Three regions were registered with the host: image, thunks, stack.
        assert_eq!(host.ranges.len(), 3);
        assert_eq!(host.ranges[0].1, UserAccess::ReadOnly);
        assert_eq!(host.ranges[1].1, UserAccess::ReadOnly);
        assert_eq!(host.ranges[2].1, UserAccess::ReadWrite);

        // W^X: only .text is executable; the stack is writable and NX.
        let flags = |va: u64| {
            host.mappings
                .iter()
                .find(|(mapped, _, _)| *mapped == va)
                .unwrap()
                .2
        };
        assert!(!flags(config.image_base).executable);
        assert!(flags(config.image_base + 0x1000).executable);
        assert!(!flags(config.image_base + 0x2000).executable);
        assert!(flags(config.thunk_base).executable);
        assert!(flags(config.stack_bottom).writable);
        assert!(!flags(config.stack_bottom).executable);
    }

    #[test]
    fn absolute_image_pointers_without_relocations_are_rejected() {
        // Copy demo and plant an absolute pointer into the preferred image
        // range in .text (RVA 0x1004 = file offset 0x404).
        let mut file = DEMO.to_vec();
        file[0x404..0x40c].copy_from_slice(&0x1400_01000u64.to_le_bytes());
        let mut host = MockHost::new();
        assert!(matches!(
            prepare_image(&mut host, &file, &config()),
            Err(PeKernelError::ImageNotRelocatable { rva: 0x1004 })
        ));
    }

    #[test]
    fn truncated_input_is_rejected_without_panicking() {
        let mut host = MockHost::new();
        let result = prepare_image(&mut host, &DEMO[..128], &config());
        assert!(matches!(result, Err(PeKernelError::Pe(_))));
    }
}
