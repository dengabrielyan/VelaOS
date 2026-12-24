//! Base UEFI types, GUIDs, memory descriptors and ABI constants (x86_64).

use core::ffi::c_void;

/// UEFI `HANDLE` (`void *`).
pub type Handle = *mut c_void;
/// UEFI `EFI_PHYSICAL_ADDRESS` (`UINT64`).
pub type PhysAddr = u64;
/// UEFI `EFI_VIRTUAL_ADDRESS` (`UINT64`).
pub type VirtualAddr = u64;
/// UEFI `UINTN` on x86_64.
pub type Uintn = usize;
/// UEFI `BOOLEAN` (`UINT8`).
pub type Boolean = u8;
/// UEFI `CHAR16`.
pub type Char16 = u16;
/// UEFI `EFI_TPL`.
pub type Tpl = usize;
/// UEFI `EFI_MEMORY_TYPE`.
pub type MemoryType = u32;
/// UEFI `EFI_ALLOCATE_TYPE`.
pub type AllocateType = u32;
/// UEFI `EFI_RESET_TYPE`.
pub type ResetType = u32;

/// UEFI page size.
pub const EFI_PAGE_SIZE: usize = 4096;

// --- EFI_MEMORY_TYPE -------------------------------------------------------
pub const EFI_RESERVED_MEMORY_TYPE: MemoryType = 0;
pub const EFI_LOADER_CODE: MemoryType = 1;
pub const EFI_LOADER_DATA: MemoryType = 2;
pub const EFI_BOOT_SERVICES_CODE: MemoryType = 3;
pub const EFI_BOOT_SERVICES_DATA: MemoryType = 4;
pub const EFI_RUNTIME_SERVICES_CODE: MemoryType = 5;
pub const EFI_RUNTIME_SERVICES_DATA: MemoryType = 6;
pub const EFI_CONVENTIONAL_MEMORY: MemoryType = 7;
pub const EFI_UNUSABLE_MEMORY: MemoryType = 8;
pub const EFI_ACPI_RECLAIM_MEMORY: MemoryType = 9;
pub const EFI_ACPI_MEMORY_NVS: MemoryType = 10;
pub const EFI_MEMORY_MAPPED_IO: MemoryType = 11;
pub const EFI_MEMORY_MAPPED_IO_PORT_SPACE: MemoryType = 12;
pub const EFI_PAL_CODE: MemoryType = 13;
pub const EFI_PERSISTENT_MEMORY: MemoryType = 14;
pub const EFI_UNACCEPTED_MEMORY_TYPE: MemoryType = 15;
pub const EFI_MAX_MEMORY_TYPE: MemoryType = 16;

// --- EFI_ALLOCATE_TYPE -----------------------------------------------------
pub const EFI_ALLOCATE_ANY_PAGES: AllocateType = 0;
pub const EFI_ALLOCATE_MAX_ADDRESS: AllocateType = 1;
pub const EFI_ALLOCATE_ADDRESS: AllocateType = 2;

// --- EFI_RESET_TYPE --------------------------------------------------------
pub const EFI_RESET_COLD: ResetType = 0;
pub const EFI_RESET_WARM: ResetType = 1;
pub const EFI_RESET_SHUTDOWN: ResetType = 2;
pub const EFI_RESET_PLATFORM_SPECIFIC: ResetType = 3;

// --- EFI_LOCATE_SEARCH_TYPE (used by LocateHandleBuffer) --------------------
pub const ALL_HANDLES: u32 = 0;
pub const BY_REGISTER_NOTIFY: u32 = 1;
pub const BY_PROTOCOL: u32 = 2;

/// UEFI `EFI_GUID`.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    /// Build a GUID from its five UEFI fields.
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self {
            data1,
            data2,
            data3,
            data4,
        }
    }
}

/// UEFI `EFI_MEMORY_DESCRIPTOR` as returned by `GetMemoryMap`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub memory_type: MemoryType,
    /// Padding present in the UEFI ABI (descriptor is 8-byte aligned).
    pub pad: u32,
    pub physical_start: PhysAddr,
    pub virtual_start: VirtualAddr,
    pub number_of_pages: u64,
    pub attribute: u64,
}

// ABI shape checks for the x86_64 UEFI target.
const _: () = assert!(core::mem::size_of::<Guid>() == 16);
const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);
const _: () = assert!(core::mem::offset_of!(MemoryDescriptor, physical_start) == 8);
const _: () = assert!(core::mem::offset_of!(MemoryDescriptor, number_of_pages) == 24);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_sizes() {
        assert_eq!(core::mem::size_of::<Guid>(), 16);
        assert_eq!(core::mem::size_of::<MemoryDescriptor>(), 40);
        assert_eq!(EFI_PAGE_SIZE, 4096);
    }
}
