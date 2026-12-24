//! Minimal raw UEFI bindings for x86_64, written by hand against the UEFI 2.x
//! specification (no external crates).
//!
//! Every structure is `#[repr(C)]` and each field carries its byte offset in a
//! comment so the layout can be checked against the specification directly.
//! Only the fields this application uses are given real function-pointer
//! types; the remaining slots are `usize` placeholders that keep the offsets
//! exact without pulling in signatures we never call.

#![allow(dead_code)]

use core::ffi::c_void;

pub type EfiStatus = usize;
pub type EfiHandle = *mut c_void;
pub type EfiPhysicalAddress = u64;
pub type Char16 = u16;
/// UEFI `BOOLEAN` is a `UINT8`.
pub type Boolean = u8;

pub const EFI_SUCCESS: EfiStatus = 0;
/// The UEFI error bit is the most significant bit of `EFI_STATUS`.
pub const EFI_ERROR_BIT: usize = 1usize << (usize::BITS - 1);
pub const EFI_LOAD_ERROR: EfiStatus = EFI_ERROR_BIT | 1;

pub const EFI_FALSE: Boolean = 0;

/// `EFI_RESET_TYPE` values (UEFI spec, Runtime Services ResetSystem).
pub const EFI_RESET_COLD: u32 = 0;
pub const EFI_RESET_WARM: u32 = 1;
pub const EFI_RESET_SHUTDOWN: u32 = 2;

pub const EFI_ALLOCATE_ANY_PAGES: u32 = 0;

/// `EFI_MEMORY_TYPE` values.
pub const EFI_LOADER_DATA: u32 = 2;

/// `EFI_FILE_MODE_READ`.
pub const EFI_FILE_MODE_READ: u64 = 0x0000_0000_0000_0001;

pub const DEVICE_PATH_END: u8 = 0x7f;
pub const DEVICE_PATH_END_ENTIRE: u8 = 0xff;
pub const DEVICE_PATH_MEDIA: u8 = 0x04;
pub const MEDIA_FILEPATH: u8 = 0x04;

#[inline]
pub const fn is_error(status: EfiStatus) -> bool {
    status & EFI_ERROR_BIT != 0
}

/// `EFI_GUID`: UINT32, UINT16, UINT16, UINT8[8] (16 bytes, align 4).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

/// EFI_LOADED_IMAGE_PROTOCOL, from the UEFI spec:
/// `5B1B31A1-9562-11d2-8E3F-00A0C969723B`.
pub const LOADED_IMAGE_PROTOCOL_GUID: Guid = Guid {
    data1: 0x5b1b31a1,
    data2: 0x9562,
    data3: 0x11d2,
    data4: [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

/// EFI_SIMPLE_FILE_SYSTEM_PROTOCOL: `964e5b22-6459-11d2-8e39-00a0c969723B`.
pub const SIMPLE_FILE_SYSTEM_PROTOCOL_GUID: Guid = Guid {
    data1: 0x964e5b22,
    data2: 0x6459,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

/// EFI_DEVICE_PATH_PROTOCOL: `09576e91-6d3f-11d2-8e39-00a0c969723B`.
pub const DEVICE_PATH_PROTOCOL_GUID: Guid = Guid {
    data1: 0x0957_6e91,
    data2: 0x6d3f,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

/// `EFI_TABLE_HEADER` (24 bytes).
#[repr(C)]
pub struct TableHeader {
    pub signature: u64,   // 0x00
    pub revision: u32,    // 0x08
    pub header_size: u32, // 0x0c
    pub crc32: u32,       // 0x10
    pub reserved: u32,    // 0x14
}

// ---------------------------------------------------------------------------
// Simple Text Output
// ---------------------------------------------------------------------------

pub type EfiTextOutputString =
    unsafe extern "efiapi" fn(*mut SimpleTextOutputProtocol, *const Char16) -> EfiStatus;

/// `EFI_SIMPLE_TEXT_OUTPUT_PROTOCOL`. `OutputString` is the second function
/// pointer, right after `Reset` (offset 0x08).
#[repr(C)]
pub struct SimpleTextOutputProtocol {
    pub reset: usize,                       // 0x00 EFI_TEXT_RESET
    pub output_string: EfiTextOutputString, // 0x08 EFI_TEXT_STRING
    pub test_string: usize,                 // 0x10 EFI_TEXT_TEST_STRING
    pub query_mode: usize,                  // 0x18 EFI_TEXT_QUERY_MODE
    pub set_mode: usize,                    // 0x20 EFI_TEXT_SET_MODE
    pub set_attribute: usize,               // 0x28 EFI_TEXT_SET_ATTRIBUTE
    pub clear_screen: usize,                // 0x30 EFI_TEXT_CLEAR_SCREEN
    pub set_cursor_position: usize,         // 0x38 EFI_TEXT_SET_CURSOR_POSITION
    pub enable_cursor: usize,               // 0x40 EFI_TEXT_ENABLE_CURSOR
    pub mode: usize,                        // 0x48 EFI_SIMPLE_TEXT_OUTPUT_MODE *
}

// ---------------------------------------------------------------------------
// Simple Text Input
// ---------------------------------------------------------------------------

/// `EFI_INPUT_KEY`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputKey {
    pub scan_code: u16,
    pub unicode_char: Char16,
}

pub type EfiReadKeyStroke =
    unsafe extern "efiapi" fn(*mut SimpleTextInputProtocol, *mut InputKey) -> EfiStatus;

/// `EFI_SIMPLE_TEXT_INPUT_PROTOCOL`.
#[repr(C)]
pub struct SimpleTextInputProtocol {
    pub reset: usize,                      // 0x00 EFI_INPUT_RESET
    pub read_key_stroke: EfiReadKeyStroke, // 0x08 EFI_INPUT_READ_KEY
    pub wait_for_key: usize,               // 0x10 EFI_EVENT
}

// ---------------------------------------------------------------------------
// Boot Services
// ---------------------------------------------------------------------------

pub type EfiAllocatePages =
    unsafe extern "efiapi" fn(u32, u32, usize, *mut EfiPhysicalAddress) -> EfiStatus;
pub type EfiFreePages = unsafe extern "efiapi" fn(EfiPhysicalAddress, usize) -> EfiStatus;
pub type EfiAllocatePool = unsafe extern "efiapi" fn(u32, usize, *mut *mut c_void) -> EfiStatus;
pub type EfiFreePool = unsafe extern "efiapi" fn(*mut c_void) -> EfiStatus;
pub type EfiHandleProtocol =
    unsafe extern "efiapi" fn(EfiHandle, *const Guid, *mut *mut c_void) -> EfiStatus;
pub type EfiLoadImage = unsafe extern "efiapi" fn(
    Boolean,
    EfiHandle,
    *mut c_void,
    *mut c_void,
    usize,
    *mut EfiHandle,
) -> EfiStatus;
pub type EfiStartImage =
    unsafe extern "efiapi" fn(EfiHandle, *mut usize, *mut *mut Char16) -> EfiStatus;
pub type EfiStall = unsafe extern "efiapi" fn(usize) -> EfiStatus;

/// `EFI_BOOT_SERVICES`. Field order and offsets come from the UEFI 2.x spec
/// (all table entries are `UINTN`-sized on x86_64).
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,                              // 0x000
    pub raise_tpl: usize,                              // 0x018
    pub restore_tpl: usize,                            // 0x020
    pub allocate_pages: EfiAllocatePages,              // 0x028
    pub free_pages: EfiFreePages,                      // 0x030
    pub get_memory_map: usize,                         // 0x038
    pub allocate_pool: EfiAllocatePool,                // 0x040
    pub free_pool: EfiFreePool,                        // 0x048
    pub create_event: usize,                           // 0x050
    pub set_timer: usize,                              // 0x058
    pub wait_for_event: usize,                         // 0x060
    pub signal_event: usize,                           // 0x068
    pub close_event: usize,                            // 0x070
    pub check_event: usize,                            // 0x078
    pub install_protocol_interface: usize,             // 0x080
    pub reinstall_protocol_interface: usize,           // 0x088
    pub uninstall_protocol_interface: usize,           // 0x090
    pub handle_protocol: EfiHandleProtocol,            // 0x098
    pub reserved: usize,                               // 0x0a0
    pub register_protocol_notify: usize,               // 0x0a8
    pub locate_handle: usize,                          // 0x0b0
    pub locate_device_path: usize,                     // 0x0b8
    pub install_configuration_table: usize,            // 0x0c0
    pub load_image: EfiLoadImage,                      // 0x0c8
    pub start_image: EfiStartImage,                    // 0x0d0
    pub exit: usize,                                   // 0x0d8
    pub unload_image: usize,                           // 0x0e0
    pub exit_boot_services: usize,                     // 0x0e8
    pub get_next_monotonic_count: usize,               // 0x0f0
    pub stall: EfiStall,                               // 0x0f8
    pub set_watchdog_timer: usize,                     // 0x100
    pub connect_controller: usize,                     // 0x108
    pub disconnect_controller: usize,                  // 0x110
    pub open_protocol: usize,                          // 0x118
    pub close_protocol: usize,                         // 0x120
    pub open_protocol_information: usize,              // 0x128
    pub protocols_per_handle: usize,                   // 0x130
    pub locate_handle_buffer: usize,                   // 0x138
    pub locate_protocol: usize,                        // 0x140
    pub install_multiple_protocol_interfaces: usize,   // 0x148
    pub uninstall_multiple_protocol_interfaces: usize, // 0x150
    pub calculate_crc32: usize,                        // 0x158
    pub copy_mem: usize,                               // 0x160
    pub set_mem: usize,                                // 0x168
    pub create_event_ex: usize,                        // 0x170
}

// ---------------------------------------------------------------------------
// Runtime Services
// ---------------------------------------------------------------------------

pub type EfiResetSystem = unsafe extern "efiapi" fn(u32, EfiStatus, usize, *mut c_void);

/// `EFI_RUNTIME_SERVICES`; `ResetSystem` is at offset 0x68 on x86_64.
#[repr(C)]
pub struct RuntimeServices {
    pub hdr: TableHeader,                     // 0x00
    pub get_time: usize,                      // 0x18
    pub set_time: usize,                      // 0x20
    pub get_wakeup_time: usize,               // 0x28
    pub set_wakeup_time: usize,               // 0x30
    pub set_virtual_address_map: usize,       // 0x38
    pub convert_pointer: usize,               // 0x40
    pub get_variable: usize,                  // 0x48
    pub get_next_variable_name: usize,        // 0x50
    pub set_variable: usize,                  // 0x58
    pub get_next_high_monotonic_count: usize, // 0x60
    pub reset_system: EfiResetSystem,         // 0x68
    pub update_capsule: usize,                // 0x70
    pub query_capsule_capabilities: usize,    // 0x78
    pub query_variable_info: usize,           // 0x80
}

// ---------------------------------------------------------------------------
// System Table
// ---------------------------------------------------------------------------

/// `EFI_SYSTEM_TABLE`. On x86_64: ConOut at 0x40, RuntimeServices at 0x58,
/// BootServices at 0x60.
#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,                       // 0x00
    pub firmware_vendor: *const Char16,         // 0x18
    pub firmware_revision: u32,                 // 0x20
    pub _pad0: u32,                             // 0x24
    pub console_in_handle: EfiHandle,           // 0x28
    pub con_in: *mut SimpleTextInputProtocol,   // 0x30
    pub console_out_handle: EfiHandle,          // 0x38
    pub con_out: *mut SimpleTextOutputProtocol, // 0x40
    pub standard_error_handle: EfiHandle,       // 0x48
    pub std_err: *mut SimpleTextOutputProtocol, // 0x50
    pub runtime_services: *mut RuntimeServices, // 0x58
    pub boot_services: *mut BootServices,       // 0x60
    pub number_of_table_entries: usize,         // 0x68
    pub configuration_table: *mut c_void,       // 0x70
}

// ---------------------------------------------------------------------------
// Loaded Image
// ---------------------------------------------------------------------------

/// `EFI_LOADED_IMAGE_PROTOCOL`; `DeviceHandle` is at offset 0x18 and
/// `FilePath` (a device path) at 0x20.
#[repr(C)]
pub struct LoadedImageProtocol {
    pub revision: u32,                  // 0x00
    pub _pad0: u32,                     // 0x04
    pub parent_handle: EfiHandle,       // 0x08
    pub system_table: *mut SystemTable, // 0x10
    pub device_handle: EfiHandle,       // 0x18
    pub file_path: *mut c_void,         // 0x20
    pub reserved: *mut c_void,          // 0x28
    pub load_options_size: u32,         // 0x30
    pub _pad1: u32,                     // 0x34
    pub load_options: *mut c_void,      // 0x38
    pub image_base: *mut c_void,        // 0x40
    pub image_size: u64,                // 0x48
    pub image_code_type: u32,           // 0x50
    pub image_data_type: u32,           // 0x54
    pub unload: usize,                  // 0x58
}

// ---------------------------------------------------------------------------
// Simple File System / File Protocol
// ---------------------------------------------------------------------------

pub type EfiOpenVolume =
    unsafe extern "efiapi" fn(*mut SimpleFileSystemProtocol, *mut *mut FileProtocol) -> EfiStatus;

/// `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL`.
#[repr(C)]
pub struct SimpleFileSystemProtocol {
    pub revision: u64,              // 0x00
    pub open_volume: EfiOpenVolume, // 0x08
}

pub type EfiFileOpen = unsafe extern "efiapi" fn(
    *mut FileProtocol,
    *mut *mut FileProtocol,
    *const Char16,
    u64,
    u64,
) -> EfiStatus;
pub type EfiFileClose = unsafe extern "efiapi" fn(*mut FileProtocol) -> EfiStatus;
pub type EfiFileRead =
    unsafe extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut c_void) -> EfiStatus;

/// `EFI_FILE_PROTOCOL` (Revision 0x00010000 and later layout).
#[repr(C)]
pub struct FileProtocol {
    pub revision: u64,       // 0x00
    pub open: EfiFileOpen,   // 0x08
    pub close: EfiFileClose, // 0x10
    pub delete: usize,       // 0x18
    pub read: EfiFileRead,   // 0x20
    pub write: usize,        // 0x28
    pub get_position: usize, // 0x30
    pub set_position: usize, // 0x38
    pub get_info: usize,     // 0x40
    pub set_info: usize,     // 0x48
    pub flush: usize,        // 0x50
    pub open_ex: usize,      // 0x58
    pub read_ex: usize,      // 0x60
    pub write_ex: usize,     // 0x68
    pub flush_ex: usize,     // 0x70
}

// ---------------------------------------------------------------------------
// Device Path
// ---------------------------------------------------------------------------

/// Common header of every device path node.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DevicePathProtocol {
    pub device_type: u8,
    pub sub_type: u8,
    pub length: u16,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Write `text` through ConOut as a null-terminated UTF-16 string.
///
/// Only ASCII is expected here (menu text and error stages); non-ASCII bytes
/// become `?`. `\n` is expanded to `\r\n` because Simple Text Output treats a
/// bare line feed inconsistently across firmware implementations.
///
/// # Safety
/// `conout` must be null or a valid `EFI_SIMPLE_TEXT_OUTPUT_PROTOCOL`.
pub unsafe fn conout_write(conout: *mut SimpleTextOutputProtocol, text: &str) {
    if conout.is_null() {
        return;
    }

    let bytes = text.as_bytes();
    let mut index = 0usize;
    let mut buf = [0u16; 128];

    while index < bytes.len() {
        let mut len = 0usize;
        // Leave room for a possible CRLF and the terminating NUL.
        while index < bytes.len() && len + 2 < buf.len() {
            let byte = bytes[index];
            index += 1;
            if byte == b'\n' {
                buf[len] = b'\r' as u16;
                len += 1;
                buf[len] = b'\n' as u16;
                len += 1;
            } else if byte < 0x80 {
                buf[len] = byte as u16;
                len += 1;
            } else {
                buf[len] = b'?' as u16;
                len += 1;
            }
        }
        buf[len] = 0;
        // SAFETY: conout is non-null and valid per this function's contract;
        // buf is a null-terminated UTF-16 string that outlives the call.
        let status = unsafe { ((*conout).output_string)(conout, buf.as_ptr()) };
        if is_error(status) {
            return;
        }
    }
}

/// Convert an ASCII string to a fixed-size null-terminated UTF-16 buffer.
/// Returns `None` when the string does not fit.
pub fn to_utf16<const N: usize>(text: &str) -> Option<[u16; N]> {
    let mut out = [0u16; N];
    let mut len = 0usize;
    for byte in text.bytes() {
        if len + 1 >= N {
            return None;
        }
        out[len] = if byte < 0x80 {
            byte as u16
        } else {
            b'?' as u16
        };
        len += 1;
    }
    Some(out)
}
