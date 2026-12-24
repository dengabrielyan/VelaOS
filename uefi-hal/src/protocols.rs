//! Minimal UEFI protocol definitions used by the HAL.
//!
//! Each struct starts with the fields the HAL actually uses; the remaining
//! members are declared in their exact UEFI order so field offsets stay
//! correct.

use core::ffi::c_void;

use crate::status::Status;
use crate::tables::SystemTable;
use crate::types::{Boolean, Char16, Guid, Handle, Uintn};

// --- Protocol GUIDs --------------------------------------------------------

/// `EFI_LOADED_IMAGE_PROTOCOL_GUID` (5B1B31A1-9562-11D2-8E3F-00A0C969723B).
pub const LOADED_IMAGE_PROTOCOL_GUID: Guid = Guid::new(
    0x5B1B_31A1,
    0x9562,
    0x11D2,
    [0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);

/// `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL_GUID` (964E5B21-6459-11D2-8E39-00A0C969723B).
pub const SIMPLE_FILE_SYSTEM_PROTOCOL_GUID: Guid = Guid::new(
    0x964E_5B21,
    0x6459,
    0x11D2,
    [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);

/// `EFI_SIMPLE_TEXT_INPUT_PROTOCOL_GUID` (387477C1-69C7-11D2-8E39-00A0C969723B).
pub const SIMPLE_TEXT_INPUT_PROTOCOL_GUID: Guid = Guid::new(
    0x3874_77C1,
    0x69C7,
    0x11D2,
    [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);

/// `EFI_SIMPLE_TEXT_OUTPUT_PROTOCOL_GUID` (387477C2-69C7-11D2-8E39-00A0C969723B).
pub const SIMPLE_TEXT_OUTPUT_PROTOCOL_GUID: Guid = Guid::new(
    0x3874_77C2,
    0x69C7,
    0x11D2,
    [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
);

// --- Simple text input -----------------------------------------------------

/// UEFI `EFI_INPUT_KEY`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputKey {
    pub scan_code: u16,
    pub unicode_char: Char16,
}

/// UEFI `EFI_SIMPLE_TEXT_INPUT_PROTOCOL`.
#[repr(C)]
pub struct SimpleTextInput {
    pub reset: extern "efiapi" fn(*mut SimpleTextInput, Boolean) -> Status,
    pub read_key_stroke: extern "efiapi" fn(*mut SimpleTextInput, *mut InputKey) -> Status,
    pub wait_for_key: *mut c_void,
}

// --- Simple text output ----------------------------------------------------

/// UEFI `EFI_SIMPLE_TEXT_OUTPUT_MODE`.
#[repr(C)]
pub struct SimpleTextOutputMode {
    pub max_mode: i32,
    pub mode: i32,
    pub attribute: i32,
    pub cursor_column: i32,
    pub cursor_row: i32,
    pub cursor_visible: Boolean,
}

/// UEFI `EFI_SIMPLE_TEXT_OUTPUT_PROTOCOL`.
#[repr(C)]
pub struct SimpleTextOutput {
    pub reset: extern "efiapi" fn(*mut SimpleTextOutput, Boolean) -> Status,
    pub output_string: extern "efiapi" fn(*mut SimpleTextOutput, *const Char16) -> Status,
    pub test_string: extern "efiapi" fn(*mut SimpleTextOutput, *const Char16) -> Status,
    pub query_mode:
        extern "efiapi" fn(*mut SimpleTextOutput, Uintn, *mut Uintn, *mut Uintn) -> Status,
    pub set_mode: extern "efiapi" fn(*mut SimpleTextOutput, Uintn) -> Status,
    pub set_attribute: extern "efiapi" fn(*mut SimpleTextOutput, Uintn) -> Status,
    pub clear_screen: extern "efiapi" fn(*mut SimpleTextOutput) -> Status,
    pub set_cursor_position: extern "efiapi" fn(*mut SimpleTextOutput, Uintn, Uintn) -> Status,
    pub enable_cursor: extern "efiapi" fn(*mut SimpleTextOutput, Boolean) -> Status,
    pub mode: *mut SimpleTextOutputMode,
}

// --- Loaded image ----------------------------------------------------------

/// UEFI `EFI_LOADED_IMAGE_PROTOCOL`.
#[repr(C)]
pub struct LoadedImage {
    pub revision: u32,
    pub parent_handle: Handle,
    pub system_table: *mut SystemTable,
    pub device_handle: Handle,
    pub file_path: *mut c_void,
    pub reserved: *mut c_void,
    pub load_options_size: u32,
    pub load_options: *mut c_void,
    pub image_base: *mut c_void,
    pub image_size: u64,
    pub image_code_type: u32,
    pub image_data_type: u32,
    pub unload: extern "efiapi" fn(Handle) -> Status,
}

// --- Simple file system / file protocol ------------------------------------

/// `EFI_FILE_MODE_READ` for [`FileProtocol::open`].
pub const EFI_FILE_MODE_READ: u64 = 0x0000_0000_0000_0001;
/// `EFI_FILE_MODE_WRITE` for [`FileProtocol::open`].
pub const EFI_FILE_MODE_WRITE: u64 = 0x0000_0000_0000_0002;
/// `EFI_FILE_MODE_CREATE` for [`FileProtocol::open`].
pub const EFI_FILE_MODE_CREATE: u64 = 0x8000_0000_0000_0000;

/// UEFI `EFI_FILE_PROTOCOL`.
#[repr(C)]
pub struct FileProtocol {
    pub revision: u64,
    pub open: extern "efiapi" fn(
        *mut FileProtocol,
        *mut *mut FileProtocol,
        *const Char16,
        u64,
        u64,
    ) -> Status,
    pub close: extern "efiapi" fn(*mut FileProtocol) -> Status,
    pub delete: extern "efiapi" fn(*mut FileProtocol) -> Status,
    pub read: extern "efiapi" fn(*mut FileProtocol, *mut Uintn, *mut c_void) -> Status,
    pub write: extern "efiapi" fn(*mut FileProtocol, *mut Uintn, *mut c_void) -> Status,
    pub get_position: extern "efiapi" fn(*mut FileProtocol, *mut u64) -> Status,
    pub set_position: extern "efiapi" fn(*mut FileProtocol, u64) -> Status,
    pub get_info:
        extern "efiapi" fn(*mut FileProtocol, *const Guid, *mut Uintn, *mut c_void) -> Status,
    pub set_info: extern "efiapi" fn(*mut FileProtocol, *const Guid, Uintn, *mut c_void) -> Status,
    pub flush: extern "efiapi" fn(*mut FileProtocol) -> Status,
}

/// UEFI `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL`.
#[repr(C)]
pub struct SimpleFileSystem {
    pub revision: u64,
    pub open_volume: extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut FileProtocol) -> Status,
}

/// `EFI_SIMPLE_FILE_SYSTEM_PROTOCOL` revision (`0x00010000`).
pub const SIMPLE_FILE_SYSTEM_PROTOCOL_REVISION: u64 = 0x0001_0000;

// ABI shape checks.
const _: () = assert!(core::mem::offset_of!(LoadedImage, system_table) == 16);
const _: () = assert!(core::mem::offset_of!(LoadedImage, image_base) == 64);
const _: () = assert!(core::mem::offset_of!(LoadedImage, unload) == 88);
const _: () = assert!(core::mem::offset_of!(SimpleTextOutput, output_string) == 8);
const _: () = assert!(core::mem::offset_of!(SimpleTextOutput, mode) == 72);
const _: () = assert!(core::mem::offset_of!(FileProtocol, read) == 32);
const _: () = assert!(core::mem::offset_of!(SimpleFileSystem, open_volume) == 8);
