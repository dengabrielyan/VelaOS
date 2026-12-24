//! The slice of the UEFI ABI this crate needs.
//!
//! Only table layout matters here. Every structure is `#[repr(C)]` and the
//! `offset_of!` assertions at the bottom turn a layout mistake into a compile
//! error instead of a mysterious crash. Nothing in this module is used after
//! `ExitBootServices` except [`RuntimeServices::reset_system`].

use core::ffi::c_void;

/// UEFI `EFI_HANDLE`.
pub type Handle = *mut c_void;
/// UEFI `EFI_STATUS` on x86_64.
pub type Status = usize;
/// UEFI `CHAR16`.
pub type Char16 = u16;
/// UEFI `UINTN` on x86_64.
pub type Uintn = usize;
/// UEFI `EFI_PHYSICAL_ADDRESS`.
pub type PhysAddr = u64;
/// UEFI `EFI_MEMORY_TYPE`.
pub type MemoryType = u32;

/// `EFI_SUCCESS`.
pub const EFI_SUCCESS: Status = 0;
/// `EFI_LOAD_ERROR`.
pub const EFI_LOAD_ERROR: Status = 0x8000_0000_0000_0001;
/// `EFI_INVALID_PARAMETER`.
pub const EFI_INVALID_PARAMETER: Status = 0x8000_0000_0000_0002;
/// `EFI_NOT_FOUND`.
pub const EFI_NOT_FOUND: Status = 0x8000_0000_0000_000E;
/// `EFI_BUFFER_TOO_SMALL` (error bit set, code 5).
pub const EFI_BUFFER_TOO_SMALL: Status = 0x8000_0000_0000_0005;

/// `EFI_SYSTEM_TABLE_SIGNATURE`, the bytes "IBI SYST".
pub const SYSTEM_TABLE_SIGNATURE: u64 = 0x5453_5953_2049_4249;

// EFI_MEMORY_TYPE
/// `EfiLoaderData`.
pub const EFI_LOADER_DATA: MemoryType = 2;

// EFI_RESET_TYPE
/// `EfiResetShutdown`.
pub const EFI_RESET_SHUTDOWN: u32 = 2;

/// True when the high bit of an `EFI_STATUS` is set (an error).
#[inline]
pub const fn is_error(status: Status) -> bool {
    status & (1 << 63) != 0
}

/// UEFI `EFI_GUID`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// UEFI `EFI_TABLE_HEADER`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

/// UEFI `EFI_MEMORY_DESCRIPTOR` (fixed 40-byte prefix; firmware may report a
/// larger `descriptor_size`, in which case descriptors are strided).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryDescriptor {
    pub memory_type: MemoryType,
    pub pad: u32,
    pub physical_start: PhysAddr,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

pub type GetMemoryMapFn = extern "efiapi" fn(
    memory_map_size: *mut Uintn,
    memory_map: *mut MemoryDescriptor,
    map_key: *mut Uintn,
    descriptor_size: *mut Uintn,
    descriptor_version: *mut u32,
) -> Status;
pub type AllocatePoolFn =
    extern "efiapi" fn(MemoryType, Uintn, *mut *mut c_void) -> Status;
pub type FreePoolFn = extern "efiapi" fn(*mut c_void) -> Status;
pub type ExitBootServicesFn = extern "efiapi" fn(Handle, Uintn) -> Status;
pub type SetWatchdogTimerFn =
    extern "efiapi" fn(Uintn, u64, Uintn, *mut Char16) -> Status;
pub type LocateProtocolFn =
    extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status;
pub type ResetSystemFn = extern "efiapi" fn(u32, Status, Uintn, *mut c_void);

/// UEFI `EFI_BOOT_SERVICES`.
///
/// Slots this crate does not call are kept as `usize` so their size and
/// position (and therefore every following offset) match the specification.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: usize,
    pub restore_tpl: usize,
    pub allocate_pages: usize,
    pub free_pages: usize,
    pub get_memory_map: GetMemoryMapFn,
    pub allocate_pool: AllocatePoolFn,
    pub free_pool: FreePoolFn,
    pub create_event: usize,
    pub set_timer: usize,
    pub wait_for_event: usize,
    pub signal_event: usize,
    pub close_event: usize,
    pub check_event: usize,
    pub install_protocol_interface: usize,
    pub reinstall_protocol_interface: usize,
    pub uninstall_protocol_interface: usize,
    pub handle_protocol: usize,
    pub reserved: usize,
    pub register_protocol_notify: usize,
    pub locate_handle: usize,
    pub locate_device_path: usize,
    pub install_configuration_table: usize,
    pub load_image: usize,
    pub start_image: usize,
    pub exit: usize,
    pub unload_image: usize,
    pub exit_boot_services: ExitBootServicesFn,
    pub get_next_monotonic_count: usize,
    pub stall: usize,
    pub set_watchdog_timer: SetWatchdogTimerFn,
    pub connect_controller: usize,
    pub disconnect_controller: usize,
    pub open_protocol: usize,
    pub close_protocol: usize,
    pub open_protocol_information: usize,
    pub protocols_per_handle: usize,
    pub locate_handle_buffer: usize,
    pub locate_protocol: LocateProtocolFn,
    pub install_multiple_protocol_interfaces: usize,
    pub uninstall_multiple_protocol_interfaces: usize,
    pub calculate_crc32: usize,
    pub copy_mem: usize,
    pub set_mem: usize,
    pub create_event_ex: usize,
}

/// UEFI `EFI_RUNTIME_SERVICES`.
#[repr(C)]
pub struct RuntimeServices {
    pub hdr: TableHeader,
    pub get_time: usize,
    pub set_time: usize,
    pub get_wakeup_time: usize,
    pub set_wakeup_time: usize,
    pub set_virtual_address_map: usize,
    pub convert_pointer: usize,
    pub get_variable: usize,
    pub get_next_variable_name: usize,
    pub set_variable: usize,
    pub get_next_high_monotonic_count: usize,
    pub reset_system: ResetSystemFn,
    pub update_capsule: usize,
    pub query_capsule_capabilities: usize,
    pub query_variable_info: usize,
}

/// UEFI `EFI_SYSTEM_TABLE` (the fields RustOS uses).
#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *mut Char16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut c_void,
    pub console_out_handle: Handle,
    pub con_out: *mut c_void,
    pub standard_error_handle: Handle,
    pub std_err: *mut c_void,
    pub runtime_services: *mut RuntimeServices,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: Uintn,
    pub configuration_table: *mut c_void,
}

// Layout checks fixed by the UEFI specification for x86_64.
const _: () = assert!(core::mem::size_of::<Guid>() == 16);
const _: () = assert!(core::mem::size_of::<TableHeader>() == 24);
const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);
const _: () = assert!(core::mem::offset_of!(SystemTable, firmware_vendor) == 24);
const _: () = assert!(core::mem::offset_of!(SystemTable, con_out) == 64);
const _: () = assert!(core::mem::offset_of!(SystemTable, runtime_services) == 88);
const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
const _: () = assert!(core::mem::offset_of!(SystemTable, configuration_table) == 112);
const _: () = assert!(core::mem::offset_of!(RuntimeServices, reset_system) == 104);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);
const _: () = assert!(core::mem::offset_of!(BootServices, locate_protocol) == 320);
const _: () = assert!(core::mem::size_of::<BootServices>() == 376);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_helpers() {
        assert!(!is_error(EFI_SUCCESS));
        assert!(is_error(EFI_BUFFER_TOO_SMALL));
        assert!(is_error(EFI_NOT_FOUND));
    }

    #[test]
    fn guid_layout() {
        let g = Guid::new(0x9042_a9de, 0x23dc, 0x4a38, [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a]);
        assert_eq!(g.data1, 0x9042_a9de);
        assert_eq!(core::mem::size_of_val(&g), 16);
    }
}
