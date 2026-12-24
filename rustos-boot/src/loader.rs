//! Maps the parsed PE image into UEFI-allocated memory, applies base
//! relocations when needed, resolves imports against the Rust `kernel32`
//! shim, and transfers control to the PE entry point.

use core::ffi::c_void;
use core::fmt;

use crate::pe::{PeError, PeImage};
use crate::uefi::{
    BootServices, EFI_ALLOCATE_ADDRESS, EFI_ALLOCATE_ANY_PAGES, EFI_LOADER_DATA, EFI_SUCCESS,
};

const PAGE_SIZE: u64 = 4096;

const IMAGE_REL_BASED_HIGHLOW: u16 = 3;
const IMAGE_REL_BASED_DIR64: u16 = 10;

pub enum Outcome {
    /// The PE entry point returned instead of calling ExitProcess.
    EntryReturned(u32),
}

pub enum LoadError<'a> {
    Pe(PeError),
    AllocateFailed(usize),
    SectionOutOfBounds { rva: u32 },
    AbsoluteReference { rva: u32, value: u64 },
    RelocationOutOfBounds { rva: u32 },
    UnsupportedRelocation { kind: u16, rva: u32 },
    HigHlowInPe32Plus { rva: u32 },
    ImportSlotOutOfBounds { rva: u32 },
    UnknownDll { dll: &'a str },
    UnknownFunction { dll: &'a str, name: &'a str },
    OrdinalImport { dll: &'a str, ordinal: u16 },
}

impl From<PeError> for LoadError<'_> {
    fn from(error: PeError) -> Self {
        LoadError::Pe(error)
    }
}

impl fmt::Display for LoadError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Pe(error) => write!(f, "invalid PE image: {error}"),
            LoadError::AllocateFailed(status) => {
                write!(f, "UEFI AllocatePages failed (status 0x{status:x})")
            }
            LoadError::SectionOutOfBounds { rva } => {
                write!(f, "section data at RVA 0x{rva:x} is outside the embedded file")
            }
            LoadError::AbsoluteReference { rva, value } => write!(
                f,
                "no base relocations, but an absolute reference 0x{value:x} was found at RVA 0x{rva:x}"
            ),
            LoadError::RelocationOutOfBounds { rva } => {
                write!(f, "base relocation at RVA 0x{rva:x} is outside the image")
            }
            LoadError::UnsupportedRelocation { kind, rva } => {
                write!(f, "unsupported base relocation type {kind} at RVA 0x{rva:x}")
            }
            LoadError::HigHlowInPe32Plus { rva } => write!(
                f,
                "IMAGE_REL_BASED_HIGHLOW at RVA 0x{rva:x} is not valid in a PE32+ image"
            ),
            LoadError::ImportSlotOutOfBounds { rva } => {
                write!(f, "import address table slot at RVA 0x{rva:x} is outside the image")
            }
            LoadError::UnknownDll { dll } => write!(f, "unsupported import DLL '{dll}'"),
            LoadError::UnknownFunction { dll, name } => {
                write!(f, "unresolved import '{dll}!{name}'")
            }
            LoadError::OrdinalImport { dll, ordinal } => {
                write!(f, "ordinal import '{dll}'#{ordinal} is not supported")
            }
        }
    }
}

/// Load the image at (preferably) its preferred base, fix it up and call its
/// entry point. Only returns if the entry point returns.
pub fn run<'a>(pe: &PeImage<'a>, boot: &BootServices) -> Result<Outcome, LoadError<'a>> {
    let size = pe.size_of_image as usize;
    let pages = size.div_ceil(PAGE_SIZE as usize);
    sprintln!(
        "[rustos-boot] SizeOfImage 0x{:x} -> {pages} page(s)",
        size
    );

    // Try the preferred base first: with it, no relocation processing is
    // needed at all. With a small QEMU RAM size the preferred base (often
    // 0x140000000, i.e. 5 GiB) is usually not backed by RAM, so this is
    // expected to fail and the image is placed anywhere instead.
    let mut preferred = pe.image_base;
    let status = (boot.allocate_pages)(
        EFI_ALLOCATE_ADDRESS,
        EFI_LOADER_DATA,
        pages,
        &mut preferred,
    );
    let at_preferred = status == EFI_SUCCESS && preferred == pe.image_base;
    if status == EFI_SUCCESS && !at_preferred {
        // Never trust an address we did not ask for.
        let _ = (boot.free_pages)(preferred, pages);
    }

    let base = if at_preferred {
        sprintln!(
            "[rustos-boot] AllocatePages: {pages} page(s) at preferred base 0x{:x}",
            preferred
        );
        preferred
    } else {
        sprintln!(
            "[rustos-boot] preferred base 0x{:x} unavailable (AllocateAddress status 0x{:x}); allocating anywhere",
            pe.image_base,
            status
        );
        let mut anywhere = 0u64;
        let status = (boot.allocate_pages)(
            EFI_ALLOCATE_ANY_PAGES,
            EFI_LOADER_DATA,
            pages,
            &mut anywhere,
        );
        if status != EFI_SUCCESS {
            return Err(LoadError::AllocateFailed(status));
        }
        sprintln!("[rustos-boot] AllocatePages: {pages} page(s) at 0x{anywhere:x}");
        anywhere
    };

    // Headers and sections.
    let headers_len = (pe.size_of_headers as usize).min(pe.data.len());
    // SAFETY: AllocatePages returned `pages` contiguous 4 KiB pages at
    // `base` and they stay ours for the rest of the run; UEFI memory is
    // identity-mapped and writable, so `size` bytes at `base` are valid.
    unsafe {
        core::ptr::write_bytes(base as *mut u8, 0, size);
        core::ptr::copy_nonoverlapping(pe.data.as_ptr(), base as *mut u8, headers_len);
    }
    sprintln!(
        "[rustos-boot] zeroed 0x{:x} bytes, copied 0x{:x} header bytes",
        size,
        headers_len
    );

    for section in pe.sections() {
        let len = section.copy_len() as usize;
        if len == 0 {
            continue;
        }
        let start = section.pointer_to_raw_data as usize;
        let source = pe
            .data
            .get(start..start + len)
            .ok_or(LoadError::SectionOutOfBounds {
                rva: section.virtual_address,
            })?;
        let destination = (base + section.virtual_address as u64) as *mut u8;
        // SAFETY: the destination is inside the zeroed allocation (parse
        // checked VA + span <= SizeOfImage) and the source range was just
        // validated against the embedded file.
        unsafe {
            core::ptr::copy_nonoverlapping(source.as_ptr(), destination, len);
        }
        sprintln!(
            "[rustos-boot]   {:<8} VA 0x{:06x} copy 0x{:x} bytes (VirtualSize 0x{:x}, raw 0x{:x})",
            section.name_str(),
            section.virtual_address,
            len,
            section.virtual_size,
            section.size_of_raw_data
        );
    }

    // Base relocations, only when the image did not land where it wants to be.
    let delta = base.wrapping_sub(pe.image_base) as i64;
    if delta != 0 {
        let reloc_dir = pe.dir(crate::pe::DIR_BASERELOC);
        if reloc_dir.rva != 0 && reloc_dir.size >= 8 {
            apply_relocations(base, pe, delta)?;
        } else {
            // No relocation information: the image is only safe to move if it
            // contains no absolute references to its own preferred base.
            verify_position_independent(base, pe)?;
        }
    } else {
        sprintln!("[rustos-boot] image is at its preferred base; no relocations needed");
    }

    resolve_imports(base, pe)?;

    let entry_address = base + pe.entry_rva as u64;
    // The PE entry point takes (HINSTANCE, DWORD reason, LPVOID reserved) and
    // follows the Win64 ABI, which `extern "system"` is on this target.
    type EntryPoint = unsafe extern "system" fn(usize, u32, *mut c_void) -> u32;
    // SAFETY: `entry_rva` is inside an executable section (checked by
    // PeImage::parse) and `base` is the loaded image.
    let entry: EntryPoint = unsafe { core::mem::transmute(entry_address as usize) };
    sprintln!(
        "[rustos-boot] calling PE entry point at 0x{:x} (RVA 0x{:x})",
        entry_address,
        pe.entry_rva
    );
    // SAFETY: same as above; the arguments match the Windows x64 entry point
    // convention (image handle, process attach, reserved).
    let code = unsafe { entry(base as usize, 0, core::ptr::null_mut()) };
    Ok(Outcome::EntryReturned(code))
}

fn apply_relocations<'a>(
    base: u64,
    pe: &PeImage<'a>,
    delta: i64,
) -> Result<(), LoadError<'a>> {
    let mut applied = 0usize;
    for entry in pe.relocations() {
        let entry = entry?;
        match entry.kind {
            IMAGE_REL_BASED_DIR64 => {
                if entry.rva as u64 + 8 > pe.size_of_image as u64 {
                    return Err(LoadError::RelocationOutOfBounds { rva: entry.rva });
                }
                // SAFETY: the 8-byte slot is inside the allocated image and
                // may be unaligned; the relocation says it holds an absolute
                // address, so adding the load delta is the standard fixup.
                unsafe {
                    let slot = (base + entry.rva as u64) as *mut u64;
                    let old = slot.read_unaligned();
                    slot.write_unaligned(old.wrapping_add(delta as u64));
                }
                applied += 1;
            }
            IMAGE_REL_BASED_HIGHLOW => {
                return Err(LoadError::HigHlowInPe32Plus { rva: entry.rva })
            }
            kind => return Err(LoadError::UnsupportedRelocation { kind, rva: entry.rva }),
        }
    }
    sprintln!("[rustos-boot] applied {applied} DIR64 base relocation(s), delta {delta}");
    Ok(())
}

/// Without a relocation directory, moving the image is only safe if nothing in
/// it stores an absolute address into the image itself. Scan the initialized
/// section data for 8-byte values that fall into [ImageBase, ImageBase+SizeOfImage).
fn verify_position_independent<'a>(base: u64, pe: &PeImage<'a>) -> Result<(), LoadError<'a>> {
    let low = pe.image_base;
    let high = pe.image_base + pe.size_of_image as u64;
    for section in pe.sections() {
        let len = section.copy_len() as usize;
        if len == 0 {
            continue;
        }
        // SAFETY: this section was just copied into the allocation, so
        // `len` bytes at base+VA are valid to read.
        let memory =
            unsafe { core::slice::from_raw_parts((base + section.virtual_address as u64) as *const u8, len) };
        for offset in 0..len.saturating_sub(7) {
            if let Some(value) = read_u64_le(memory, offset)
                && value >= low
                && value < high
            {
                return Err(LoadError::AbsoluteReference {
                    rva: section.virtual_address + offset as u32,
                    value,
                });
            }
        }
    }
    sprintln!(
        "[rustos-boot] no base relocations in the image; scan found no absolute references to ImageBase 0x{:x} (position independent)",
        pe.image_base
    );
    Ok(())
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let raw = bytes.get(offset..offset.checked_add(8)?)?;
    let mut word = [0u8; 8];
    word.copy_from_slice(raw);
    Some(u64::from_le_bytes(word))
}

fn resolve_imports<'a>(base: u64, pe: &PeImage<'a>) -> Result<(), LoadError<'a>> {
    for descriptor in pe.import_descriptors() {
        let descriptor = descriptor?;
        let dll = pe.read_cstr(descriptor.dll_name_rva)?;
        sprintln!("[rustos-boot] imports from {dll}");
        if !dll.eq_ignore_ascii_case("kernel32.dll") {
            return Err(LoadError::UnknownDll { dll });
        }
        let thunk_rva = if descriptor.original_first_thunk != 0 {
            descriptor.original_first_thunk
        } else {
            descriptor.first_thunk
        };
        for (index, thunk) in pe.thunks(thunk_rva).enumerate() {
            let thunk = thunk?;
            let iat_rva = descriptor.first_thunk as u64 + index as u64 * 8;
            if iat_rva + 8 > pe.size_of_image as u64 {
                return Err(LoadError::ImportSlotOutOfBounds {
                    rva: iat_rva as u32,
                });
            }
            if thunk & (1 << 63) != 0 {
                return Err(LoadError::OrdinalImport {
                    dll,
                    ordinal: (thunk & 0xffff) as u16,
                });
            }
            let name = pe.import_name((thunk & 0x7fff_ffff) as u32)?;
            let stub = resolve_function(name).ok_or(LoadError::UnknownFunction { dll, name })?;
            // SAFETY: the IAT slot is inside the loaded image (checked above)
            // and 8-byte aligned because it is an entry of a thunk array.
            unsafe { ((base + iat_rva) as *mut u64).write(stub as u64) };
            sprintln!("[rustos-boot]   {dll}!{name} -> 0x{stub:x}");
        }
    }
    Ok(())
}

/// Map a kernel32 import name to the address of its Rust stub.
fn resolve_function(name: &str) -> Option<usize> {
    match name {
        "GetStdHandle" => Some(crate::win32::GetStdHandle as *const () as usize),
        "WriteFile" => Some(crate::win32::WriteFile as *const () as usize),
        "ExitProcess" => Some(crate::win32::ExitProcess as *const () as usize),
        _ => None,
    }
}
