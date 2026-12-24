//! The minimal subset of the UEFI ABI the selftest needs: the system table,
//! Boot Services (up to `ExitBootServices`) and the memory descriptor.
//!
//! Layouts follow the UEFI specification for x86_64; offsets are asserted at
//! compile time.

use core::ffi::c_void;

/// UEFI `HANDLE`.
pub type Handle = *mut c_void;
/// UEFI `EFI_STATUS` (`UINTN` on x86_64).
pub type Status = usize;
/// UEFI `CHAR16`.
pub type Char16 = u16;
/// UEFI `UINTN`.
pub type Uintn = usize;

/// `EFI_SUCCESS`.
pub const EFI_SUCCESS: Status = 0;
/// The error bit of an `EFI_STATUS`.
pub const EFI_ERROR_BIT: Status = 1 << 63;
/// `EFI_BUFFER_TOO_SMALL`.
pub const EFI_BUFFER_TOO_SMALL: Status = EFI_ERROR_BIT | 5;
/// `EFI_ABORTED`.
pub const EFI_ABORTED: Status = EFI_ERROR_BIT | 21;

/// UEFI `EFI_TABLE_HEADER`.
#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

/// UEFI `EFI_MEMORY_DESCRIPTOR`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub memory_type: u32,
    pub pad: u32,
    pub physical_start: u64,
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
pub type ExitBootServicesFn = extern "efiapi" fn(image_handle: Handle, map_key: Uintn) -> Status;
pub type SetWatchdogTimerFn =
    extern "efiapi" fn(timeout: Uintn, code: u64, data_size: Uintn, data: *mut Char16) -> Status;

/// UEFI `EFI_BOOT_SERVICES` up to `ExitBootServices`.
///
/// Unused slots are `*mut c_void` so their size and position match the
/// specification.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: *mut c_void,
    pub restore_tpl: *mut c_void,
    pub allocate_pages: *mut c_void,
    pub free_pages: *mut c_void,
    pub get_memory_map: GetMemoryMapFn,
    pub allocate_pool: *mut c_void,
    pub free_pool: *mut c_void,
    pub create_event: *mut c_void,
    pub set_timer: *mut c_void,
    pub wait_for_event: *mut c_void,
    pub signal_event: *mut c_void,
    pub close_event: *mut c_void,
    pub check_event: *mut c_void,
    pub install_protocol_interface: *mut c_void,
    pub reinstall_protocol_interface: *mut c_void,
    pub uninstall_protocol_interface: *mut c_void,
    pub handle_protocol: *mut c_void,
    pub reserved: *mut c_void,
    pub register_protocol_notify: *mut c_void,
    pub locate_handle: *mut c_void,
    pub locate_device_path: *mut c_void,
    pub install_configuration_table: *mut c_void,
    pub load_image: *mut c_void,
    pub start_image: *mut c_void,
    pub exit: *mut c_void,
    pub unload_image: *mut c_void,
    pub exit_boot_services: ExitBootServicesFn,
    pub get_next_monotonic_count: *mut c_void,
    pub stall: *mut c_void,
    pub set_watchdog_timer: SetWatchdogTimerFn,
}

/// UEFI `EFI_SYSTEM_TABLE` (only the leading fields are used).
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
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: Uintn,
    pub configuration_table: *mut c_void,
}

const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);
const _: () = assert!(core::mem::offset_of!(SystemTable, runtime_services) == 88);
const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
