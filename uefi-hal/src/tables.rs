//! UEFI system table, Boot Services and Runtime Services.
//!
//! Layouts follow the UEFI specification for x86_64. Offsets of the fields
//! exposed by this HAL are enforced with compile-time assertions.

use core::ffi::c_void;

use crate::protocols::{SimpleTextInput, SimpleTextOutput};
use crate::status::Status;
use crate::types::{
    AllocateType, Boolean, Char16, Guid, Handle, MemoryDescriptor, MemoryType, PhysAddr, ResetType,
    Tpl, Uintn,
};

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

/// UEFI `EFI_CONFIGURATION_TABLE` entry.
#[repr(C)]
pub struct ConfigurationTable {
    pub vendor_guid: Guid,
    pub vendor_table: *mut c_void,
}

// --- Boot Services function pointer types ----------------------------------

pub type AllocatePagesFn =
    extern "efiapi" fn(AllocateType, MemoryType, Uintn, *mut PhysAddr) -> Status;
pub type FreePagesFn = extern "efiapi" fn(PhysAddr, Uintn) -> Status;
pub type GetMemoryMapFn = extern "efiapi" fn(
    *mut Uintn,
    *mut MemoryDescriptor,
    *mut Uintn,
    *mut Uintn,
    *mut u32,
) -> Status;
pub type AllocatePoolFn = extern "efiapi" fn(MemoryType, Uintn, *mut *mut c_void) -> Status;
pub type FreePoolFn = extern "efiapi" fn(*mut c_void) -> Status;
pub type HandleProtocolFn = extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status;
pub type LocateHandleBufferFn =
    extern "efiapi" fn(u32, *const Guid, *mut Uintn, *mut *mut Handle) -> Status;
pub type LocateProtocolFn =
    extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status;
pub type LoadImageFn =
    extern "efiapi" fn(Boolean, Handle, *mut c_void, *mut c_void, Uintn, *mut Handle) -> Status;
pub type StartImageFn = extern "efiapi" fn(Handle, *mut Uintn, *mut *mut Char16) -> Status;
pub type ExitFn = extern "efiapi" fn(Handle, Status, Uintn, *mut Char16) -> Status;
pub type ExitBootServicesFn = extern "efiapi" fn(Handle, Uintn) -> Status;
pub type StallFn = extern "efiapi" fn(Uintn) -> Status;
pub type SetWatchdogTimerFn = extern "efiapi" fn(Uintn, u64, Uintn, *mut Char16) -> Status;
pub type CopyMemFn = extern "efiapi" fn(*mut c_void, *const c_void, Uintn);
pub type SetMemFn = extern "efiapi" fn(*mut c_void, Uintn, u8);

/// UEFI `EFI_BOOT_SERVICES`.
///
/// Slots not used by this HAL are kept as `*mut c_void` so their size and
/// position (and therefore every following offset) match the specification.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: extern "efiapi" fn(Tpl) -> Tpl,
    pub restore_tpl: extern "efiapi" fn(Tpl),
    pub allocate_pages: AllocatePagesFn,
    pub free_pages: FreePagesFn,
    pub get_memory_map: GetMemoryMapFn,
    pub allocate_pool: AllocatePoolFn,
    pub free_pool: FreePoolFn,
    pub create_event: *mut c_void,
    pub set_timer: *mut c_void,
    pub wait_for_event: *mut c_void,
    pub signal_event: *mut c_void,
    pub close_event: *mut c_void,
    pub check_event: *mut c_void,
    pub install_protocol_interface: *mut c_void,
    pub reinstall_protocol_interface: *mut c_void,
    pub uninstall_protocol_interface: *mut c_void,
    pub handle_protocol: HandleProtocolFn,
    pub reserved: *mut c_void,
    pub register_protocol_notify: *mut c_void,
    pub locate_handle: *mut c_void,
    pub locate_device_path: *mut c_void,
    pub install_configuration_table: *mut c_void,
    pub load_image: LoadImageFn,
    pub start_image: StartImageFn,
    pub exit: ExitFn,
    pub unload_image: *mut c_void,
    pub exit_boot_services: ExitBootServicesFn,
    pub get_next_monotonic_count: *mut c_void,
    pub stall: StallFn,
    pub set_watchdog_timer: SetWatchdogTimerFn,
    pub connect_controller: *mut c_void,
    pub disconnect_controller: *mut c_void,
    pub open_protocol: *mut c_void,
    pub close_protocol: *mut c_void,
    pub open_protocol_information: *mut c_void,
    pub protocols_per_handle: *mut c_void,
    pub locate_handle_buffer: LocateHandleBufferFn,
    pub locate_protocol: LocateProtocolFn,
    pub install_multiple_protocol_interfaces: *mut c_void,
    pub uninstall_multiple_protocol_interfaces: *mut c_void,
    pub calculate_crc32: *mut c_void,
    pub copy_mem: CopyMemFn,
    pub set_mem: SetMemFn,
    pub create_event_ex: *mut c_void,
}

// --- Runtime Services ------------------------------------------------------

pub type ResetSystemFn = extern "efiapi" fn(ResetType, Status, Uintn, *mut c_void);

/// UEFI `EFI_RUNTIME_SERVICES`.
#[repr(C)]
pub struct RuntimeServices {
    pub hdr: TableHeader,
    pub get_time: *mut c_void,
    pub set_time: *mut c_void,
    pub get_wakeup_time: *mut c_void,
    pub set_wakeup_time: *mut c_void,
    pub set_virtual_address_map: *mut c_void,
    pub convert_pointer: *mut c_void,
    pub get_variable: *mut c_void,
    pub get_next_variable_name: *mut c_void,
    pub set_variable: *mut c_void,
    pub get_next_high_monotonic_count: *mut c_void,
    pub reset_system: ResetSystemFn,
    pub update_capsule: *mut c_void,
    pub query_capsule_capabilities: *mut c_void,
    pub query_variable_info: *mut c_void,
}

// --- System table ----------------------------------------------------------

/// UEFI `EFI_SYSTEM_TABLE`.
#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *mut Char16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut SimpleTextInput,
    pub console_out_handle: Handle,
    pub con_out: *mut SimpleTextOutput,
    pub standard_error_handle: Handle,
    pub std_err: *mut SimpleTextOutput,
    pub runtime_services: *mut RuntimeServices,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: Uintn,
    pub configuration_table: *mut ConfigurationTable,
}

// --- ABI offset checks -----------------------------------------------------

const _: () = assert!(core::mem::size_of::<TableHeader>() == 24);
const _: () = assert!(core::mem::offset_of!(SystemTable, firmware_vendor) == 24);
const _: () = assert!(core::mem::offset_of!(SystemTable, firmware_revision) == 32);
const _: () = assert!(core::mem::offset_of!(SystemTable, console_in_handle) == 40);
const _: () = assert!(core::mem::offset_of!(SystemTable, con_in) == 48);
const _: () = assert!(core::mem::offset_of!(SystemTable, con_out) == 64);
const _: () = assert!(core::mem::offset_of!(SystemTable, std_err) == 80);
const _: () = assert!(core::mem::offset_of!(SystemTable, runtime_services) == 88);
const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
const _: () = assert!(core::mem::offset_of!(SystemTable, number_of_table_entries) == 104);
const _: () = assert!(core::mem::offset_of!(SystemTable, configuration_table) == 112);

const _: () = assert!(core::mem::offset_of!(BootServices, allocate_pages) == 40);
const _: () = assert!(core::mem::offset_of!(BootServices, free_pages) == 48);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, allocate_pool) == 64);
const _: () = assert!(core::mem::offset_of!(BootServices, free_pool) == 72);
const _: () = assert!(core::mem::offset_of!(BootServices, handle_protocol) == 152);
const _: () = assert!(core::mem::offset_of!(BootServices, load_image) == 200);
const _: () = assert!(core::mem::offset_of!(BootServices, start_image) == 208);
const _: () = assert!(core::mem::offset_of!(BootServices, exit) == 216);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, stall) == 248);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);
const _: () = assert!(core::mem::offset_of!(BootServices, locate_handle_buffer) == 312);
const _: () = assert!(core::mem::offset_of!(BootServices, locate_protocol) == 320);
const _: () = assert!(core::mem::offset_of!(BootServices, copy_mem) == 352);
const _: () = assert!(core::mem::offset_of!(BootServices, set_mem) == 360);
const _: () = assert!(core::mem::size_of::<BootServices>() == 376);

const _: () = assert!(core::mem::offset_of!(RuntimeServices, reset_system) == 104);
const _: () = assert!(core::mem::size_of::<RuntimeServices>() == 136);
