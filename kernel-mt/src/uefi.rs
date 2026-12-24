//! The slice of the UEFI ABI the kernel stub uses.
//!
//! Only table layout matters here. Every structure is `#[repr(C)]` and the
//! `offset_of!` assertions at the bottom turn a layout mistake into a compile
//! error instead of a mysterious crash. Nothing in this module is used after
//! `ExitBootServices`.

use core::ffi::c_void;

pub type EfiHandle = *mut c_void;
pub type EfiStatus = usize;

pub const EFI_SUCCESS: EfiStatus = 0;
/// `EFI_BUFFER_TOO_SMALL` (error bit 3 set, code 5).
pub const EFI_BUFFER_TOO_SMALL: EfiStatus = 0x8000_0000_0000_0005;

/// `EFI_SYSTEM_TABLE_SIGNATURE`, the bytes "IBI SYST".
pub const SYSTEM_TABLE_SIGNATURE: u64 = 0x5453_5953_2049_4249;

// EFI_MEMORY_TYPE
pub const EFI_CONVENTIONAL_MEMORY: u32 = 7;
pub const EFI_MEMORY_MAPPED_IO: u32 = 11;
pub const EFI_MEMORY_MAPPED_IO_PORT_SPACE: u32 = 12;

/// `EFI_MEMORY_DESCRIPTOR`, the fixed 48-byte prefix of every descriptor
/// (the firmware may use a larger `descriptor_size`; we only read this part).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryDescriptor {
    pub type_: u32,
    pub pad: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *mut u16,
    pub firmware_revision: u32,
    pub console_in_handle: EfiHandle,
    pub con_in: *mut c_void,
    pub console_out_handle: EfiHandle,
    pub con_out: *mut c_void,
    pub standard_error_handle: EfiHandle,
    pub std_err: *mut c_void,
    pub runtime_services: *mut RuntimeServices,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *mut c_void,
}

pub type ResetSystemFn =
    extern "efiapi" fn(reset_type: u32, reset_status: EfiStatus, data_size: usize, data: *mut c_void);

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

pub type GetMemoryMapFn = extern "efiapi" fn(
    memory_map_size: *mut usize,
    memory_map: *mut MemoryDescriptor,
    map_key: *mut usize,
    descriptor_size: *mut usize,
    descriptor_version: *mut u32,
) -> EfiStatus;
pub type ExitBootServicesFn = extern "efiapi" fn(image_handle: EfiHandle, map_key: usize) -> EfiStatus;
pub type SetWatchdogTimerFn =
    extern "efiapi" fn(timeout: usize, code: u64, data_size: usize, data: *const u16) -> EfiStatus;

#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: usize,
    pub restore_tpl: usize,
    pub allocate_pages: usize,
    pub free_pages: usize,
    pub get_memory_map: GetMemoryMapFn,
    pub allocate_pool: usize,
    pub free_pool: usize,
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
    pub locate_protocol: usize,
    pub install_multiple_protocol_interfaces: usize,
    pub uninstall_multiple_protocol_interfaces: usize,
    pub calculate_crc32: usize,
    pub copy_mem: usize,
    pub set_mem: usize,
    pub create_event_ex: usize,
}

// Fixed by the UEFI specification for x86_64.
const _: () = assert!(core::mem::size_of::<TableHeader>() == 24);
const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);
const _: () = assert!(core::mem::offset_of!(MemoryDescriptor, physical_start) == 8);
const _: () = assert!(core::mem::offset_of!(MemoryDescriptor, number_of_pages) == 24);
const _: () = assert!(core::mem::offset_of!(SystemTable, firmware_vendor) == 24);
const _: () = assert!(core::mem::offset_of!(SystemTable, con_out) == 64);
const _: () = assert!(core::mem::offset_of!(SystemTable, runtime_services) == 88);
const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
const _: () = assert!(core::mem::offset_of!(SystemTable, configuration_table) == 112);
const _: () = assert!(core::mem::offset_of!(RuntimeServices, reset_system) == 104);
const _: () = assert!(core::mem::offset_of!(BootServices, allocate_pages) == 40);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);
const _: () = assert!(core::mem::size_of::<BootServices>() == 376);
