//! Minimal UEFI bindings for the selftest, written from the UEFI
//! specification without external crates.

use core::ffi::c_void;

/// `EFI_STATUS` (`UINTN`).
pub type Status = usize;
/// `EFI_HANDLE`.
pub type Handle = *mut c_void;
/// `UINTN`.
pub type Uintn = usize;
/// `EFI_PHYSICAL_ADDRESS`.
pub type PhysAddr = u64;
/// `EFI_MEMORY_TYPE`.
pub type MemoryType = u32;
/// `EFI_ALLOCATE_TYPE`.
pub type AllocateType = u32;

/// UEFI page size.
pub const EFI_PAGE_SIZE: u64 = 4096;
/// `EfiLoaderData`.
pub const EFI_LOADER_DATA: MemoryType = 2;
/// `EfiConventionalMemory`.
pub const EFI_CONVENTIONAL_MEMORY: MemoryType = 7;
/// `AllocateAnyPages`.
pub const EFI_ALLOCATE_ANY_PAGES: AllocateType = 0;

/// Whether a status code reports an error.
pub const fn is_error(status: Status) -> bool {
    status & (1 << 63) != 0
}

/// `EFI_TABLE_HEADER`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

/// `EFI_MEMORY_DESCRIPTOR` (the common 40-byte flavour; always iterate with
/// the `DescriptorSize` returned by `GetMemoryMap`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub memory_type: MemoryType,
    pub pad: u32,
    pub physical_start: PhysAddr,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

pub type GetMemoryMapFn = extern "efiapi" fn(
    *mut Uintn,
    *mut MemoryDescriptor,
    *mut Uintn,
    *mut Uintn,
    *mut u32,
) -> Status;
pub type AllocatePagesFn =
    extern "efiapi" fn(AllocateType, MemoryType, Uintn, *mut PhysAddr) -> Status;
pub type AllocatePoolFn = extern "efiapi" fn(MemoryType, Uintn, *mut *mut c_void) -> Status;
pub type ExitBootServicesFn = extern "efiapi" fn(Handle, Uintn) -> Status;
pub type SetWatchdogTimerFn = extern "efiapi" fn(Uintn, u64, Uintn, *mut u16) -> Status;

/// `EFI_BOOT_SERVICES`.
///
/// Every slot is present so that the offsets of the functions we use match
/// the specification; unused slots are kept as raw pointers.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: *mut c_void,
    pub restore_tpl: *mut c_void,
    pub allocate_pages: AllocatePagesFn,
    pub free_pages: *mut c_void,
    pub get_memory_map: GetMemoryMapFn,
    pub allocate_pool: AllocatePoolFn,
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
    pub connect_controller: *mut c_void,
    pub disconnect_controller: *mut c_void,
    pub open_protocol: *mut c_void,
    pub close_protocol: *mut c_void,
    pub open_protocol_information: *mut c_void,
    pub protocols_per_handle: *mut c_void,
    pub locate_handle_buffer: *mut c_void,
    pub locate_protocol: *mut c_void,
    pub install_multiple_protocol_interfaces: *mut c_void,
    pub uninstall_multiple_protocol_interfaces: *mut c_void,
    pub calculate_crc32: *mut c_void,
    pub copy_mem: *mut c_void,
    pub set_mem: *mut c_void,
    pub create_event_ex: *mut c_void,
}

/// `EFI_SYSTEM_TABLE` (only the fields the selftest reads are named).
#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *mut u16,
    pub firmware_revision: u32,
    pub pad0: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut c_void,
    pub console_out_handle: Handle,
    pub con_out: *mut c_void,
    pub std_err_handle: Handle,
    pub std_err: *mut c_void,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: Uintn,
    pub configuration_table: *mut c_void,
}

// ABI layout checks: these make the raw struct definitions trustworthy.
const _: () = assert!(core::mem::size_of::<TableHeader>() == 24);
const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);
const _: () = assert!(core::mem::offset_of!(SystemTable, firmware_revision) == 32);
const _: () = assert!(core::mem::offset_of!(SystemTable, console_in_handle) == 40);
const _: () = assert!(core::mem::offset_of!(SystemTable, con_in) == 48);
const _: () = assert!(core::mem::offset_of!(SystemTable, con_out) == 64);
const _: () = assert!(core::mem::offset_of!(SystemTable, runtime_services) == 88);
const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
const _: () = assert!(core::mem::offset_of!(BootServices, allocate_pages) == 40);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, allocate_pool) == 64);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);
const _: () = assert!(core::mem::size_of::<BootServices>() == 376);

impl BootServices {
    /// `GetMemoryMap`.
    pub fn get_memory_map(
        &self,
        size: &mut Uintn,
        map: *mut MemoryDescriptor,
        key: &mut Uintn,
        descriptor_size: &mut Uintn,
        descriptor_version: &mut u32,
    ) -> Status {
        (self.get_memory_map)(size, map, key, descriptor_size, descriptor_version)
    }

    /// `AllocatePages(AllocateAnyPages, ...)`.
    pub fn allocate_pages(
        &self,
        memory_type: MemoryType,
        pages: Uintn,
        address: &mut PhysAddr,
    ) -> Status {
        (self.allocate_pages)(EFI_ALLOCATE_ANY_PAGES, memory_type, pages, address)
    }

    /// `AllocatePool`.
    pub fn allocate_pool(&self, memory_type: MemoryType, size: Uintn) -> Option<*mut c_void> {
        let mut buffer: *mut c_void = core::ptr::null_mut();
        let status = (self.allocate_pool)(memory_type, size, &mut buffer);
        if is_error(status) {
            None
        } else {
            Some(buffer)
        }
    }

    /// `ExitBootServices`.
    pub fn exit_boot_services(&self, image: Handle, key: Uintn) -> Status {
        (self.exit_boot_services)(image, key)
    }

    /// `SetWatchdogTimer(0, 0, 0, NULL)`.
    pub fn disable_watchdog(&self) {
        let _ = (self.set_watchdog_timer)(0, 0, 0, core::ptr::null_mut());
    }
}

/// Read one descriptor out of the raw memory-map buffer.
///
/// # Safety
///
/// `map` must point to `size` valid bytes and `index * descriptor_size` must
/// stay inside them.
pub unsafe fn descriptor_at(
    map: *const u8,
    descriptor_size: usize,
    index: usize,
) -> MemoryDescriptor {
    // SAFETY: the caller guarantees the requested descriptor is in bounds.
    unsafe { (map.add(index * descriptor_size) as *const MemoryDescriptor).read_unaligned() }
}
