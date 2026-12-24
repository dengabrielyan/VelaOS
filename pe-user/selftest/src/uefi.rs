//! Minimal UEFI definitions for the selftest: just enough of the system table
//! and boot services to allocate memory, read the memory map and call
//! `ExitBootServices`. Layouts follow the UEFI 2.x specification for x86_64
//! and are guarded by compile-time offset assertions.

use core::ffi::c_void;

/// `EFI_HANDLE`.
pub type Handle = *mut c_void;
/// `EFI_STATUS` (`UINTN`).
pub type Status = usize;

/// `EFI_ERROR` bit.
pub const EFI_ERROR_BIT: Status = 1 << 63;
/// `EFI_LOADER_DATA`.
pub const EFI_LOADER_DATA: u32 = 2;
/// `EFI_ALLOCATE_MAX_ADDRESS`.
pub const EFI_ALLOCATE_MAX_ADDRESS: u32 = 1;

/// `EFI_ERROR(Status)`.
pub const fn efi_error(status: Status) -> bool {
    status & EFI_ERROR_BIT != 0
}

/// `EFI_TABLE_HEADER`.
#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

/// `EFI_MEMORY_DESCRIPTOR`.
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

type AllocatePagesFn = extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status;
type GetMemoryMapFn = extern "efiapi" fn(
    *mut usize,
    *mut MemoryDescriptor,
    *mut usize,
    *mut usize,
    *mut u32,
) -> Status;
type ExitBootServicesFn = extern "efiapi" fn(Handle, usize) -> Status;
type SetWatchdogTimerFn = extern "efiapi" fn(usize, u64, usize, *mut u16) -> Status;

/// `EFI_BOOT_SERVICES` up to `SetWatchdogTimer`; later slots are omitted.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: usize,
    pub restore_tpl: usize,
    pub allocate_pages: AllocatePagesFn,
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
}

/// `EFI_SYSTEM_TABLE`.
#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *mut u16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut c_void,
    pub console_out_handle: Handle,
    pub con_out: *mut c_void,
    pub standard_error_handle: Handle,
    pub std_err: *mut c_void,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *mut c_void,
}

const _: () = assert!(core::mem::size_of::<TableHeader>() == 24);
const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);
const _: () = assert!(core::mem::offset_of!(SystemTable, console_in_handle) == 40);
const _: () = assert!(core::mem::offset_of!(SystemTable, con_out) == 64);
const _: () = assert!(core::mem::offset_of!(SystemTable, std_err) == 80);
const _: () = assert!(core::mem::offset_of!(SystemTable, runtime_services) == 88);
const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
const _: () = assert!(core::mem::offset_of!(BootServices, allocate_pages) == 40);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);

/// Thin wrapper around the firmware boot services.
pub struct Boot {
    services: *mut BootServices,
}

impl Boot {
    /// Wrap the boot services of `system_table`.
    ///
    /// # Safety
    ///
    /// `system_table` must be the valid table passed to `efi_main`.
    pub unsafe fn new(system_table: *mut SystemTable) -> Self {
        // SAFETY: the firmware passes a valid system table.
        let services = unsafe { (*system_table).boot_services };
        Self { services }
    }

    /// `BootServices->SetWatchdogTimer(0, 0, 0, NULL)`.
    ///
    /// # Safety
    ///
    /// Boot services must still be active.
    pub unsafe fn disable_watchdog(&self) {
        // SAFETY: the table is valid while boot services are active.
        unsafe { ((*self.services).set_watchdog_timer)(0, 0, 0, core::ptr::null_mut()) };
    }

    /// Allocate `pages` 4 KiB pages below 4 GiB, returning their physical
    /// (identity-mapped) address. The memory is not zeroed.
    ///
    /// # Safety
    ///
    /// Boot services must still be active.
    pub unsafe fn allocate_pages(&self, pages: usize) -> Option<u64> {
        // For EFI_ALLOCATE_MAX_ADDRESS this is in/out: the highest acceptable
        // address on input, the allocated address on output.
        let mut address: u64 = 0xFFFF_FFFF;
        // Stay below 4 GiB so the kernel's identity mapping reaches it.
        let status = unsafe {
            ((*self.services).allocate_pages)(
                EFI_ALLOCATE_MAX_ADDRESS,
                EFI_LOADER_DATA,
                pages,
                &mut address,
            )
        };
        if efi_error(status) {
            None
        } else {
            Some(address)
        }
    }

    /// Fill `buffer` with the current memory map and return
    /// `(map_key, descriptor_size, map_size)`.
    ///
    /// # Safety
    ///
    /// Boot services must still be active.
    pub unsafe fn memory_map(&self, buffer: &mut [u8]) -> Option<(usize, usize, usize)> {
        let mut size = buffer.len();
        let mut map_key = 0usize;
        let mut descriptor_size = 0usize;
        let mut descriptor_version = 0u32;
        let status = unsafe {
            ((*self.services).get_memory_map)(
                &mut size,
                buffer.as_mut_ptr() as *mut MemoryDescriptor,
                &mut map_key,
                &mut descriptor_size,
                &mut descriptor_version,
            )
        };
        if efi_error(status) {
            None
        } else {
            Some((map_key, descriptor_size, size))
        }
    }

    /// `BootServices->ExitBootServices(ImageHandle, MapKey)`.
    ///
    /// # Safety
    ///
    /// After a successful call no boot services may be used and the firmware
    /// memory map must not have changed since `MapKey` was obtained.
    pub unsafe fn exit_boot_services(&self, image: Handle, map_key: usize) -> Status {
        unsafe { ((*self.services).exit_boot_services)(image, map_key) }
    }
}
