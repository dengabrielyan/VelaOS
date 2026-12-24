//! Win32 status codes used by the runtime.

/// Win32 status / error code.
pub type WinError = u32;
/// Result carrying a Win32 error code.
pub type WinResult<T> = Result<T, WinError>;

pub const ERROR_SUCCESS: WinError = 0;
pub const ERROR_INVALID_FUNCTION: WinError = 1;
pub const ERROR_FILE_NOT_FOUND: WinError = 2;
pub const ERROR_PATH_NOT_FOUND: WinError = 3;
pub const ERROR_TOO_MANY_OPEN_FILES: WinError = 4;
pub const ERROR_ACCESS_DENIED: WinError = 5;
pub const ERROR_INVALID_HANDLE: WinError = 6;
pub const ERROR_NOT_ENOUGH_MEMORY: WinError = 8;
pub const ERROR_BAD_FORMAT: WinError = 11;
pub const ERROR_INVALID_ACCESS: WinError = 12;
pub const ERROR_INVALID_DATA: WinError = 13;
pub const ERROR_OUTOFMEMORY: WinError = 14;
pub const ERROR_WRITE_PROTECT: WinError = 19;
pub const ERROR_NOT_READY: WinError = 21;
pub const ERROR_WRITE_FAULT: WinError = 29;
pub const ERROR_READ_FAULT: WinError = 30;
pub const ERROR_GEN_FAILURE: WinError = 31;
pub const ERROR_HANDLE_EOF: WinError = 38;
pub const ERROR_NOT_SUPPORTED: WinError = 50;
pub const ERROR_FILE_EXISTS: WinError = 80;
pub const ERROR_INVALID_PARAMETER: WinError = 87;
pub const ERROR_DISK_FULL: WinError = 112;
pub const ERROR_CALL_NOT_IMPLEMENTED: WinError = 120;
pub const ERROR_INSUFFICIENT_BUFFER: WinError = 122;
pub const ERROR_INVALID_NAME: WinError = 123;
pub const ERROR_MOD_NOT_FOUND: WinError = 126;
pub const ERROR_PROC_NOT_FOUND: WinError = 127;
pub const ERROR_ALREADY_EXISTS: WinError = 183;
pub const ERROR_ENVVAR_NOT_FOUND: WinError = 203;
pub const ERROR_FILE_TOO_LARGE: WinError = 223;
pub const ERROR_FILENAME_EXCED_RANGE: WinError = 206;
pub const ERROR_BAD_EXE_FORMAT: WinError = 193;
pub const ERROR_INVALID_ADDRESS: WinError = 487;
pub const ERROR_NOACCESS: WinError = 998;
pub const ERROR_NO_UNICODE_TRANSLATION: WinError = 1113;

pub const INVALID_HANDLE_VALUE_U64: u64 = u64::MAX;
pub const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
pub const INVALID_FILE_SIZE: u32 = 0xFFFF_FFFF;
pub const INVALID_SET_FILE_POINTER: u32 = 0xFFFF_FFFF;

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const FILE_READ_DATA: u32 = 0x0001;
pub const FILE_WRITE_DATA: u32 = 0x0002;
pub const FILE_APPEND_DATA: u32 = 0x0004;

pub const CREATE_NEW: u32 = 1;
pub const CREATE_ALWAYS: u32 = 2;
pub const OPEN_EXISTING: u32 = 3;
pub const OPEN_ALWAYS: u32 = 4;
pub const TRUNCATE_EXISTING: u32 = 5;

pub const FILE_BEGIN: u32 = 0;
pub const FILE_CURRENT: u32 = 1;
pub const FILE_END: u32 = 2;

pub const FILE_TYPE_UNKNOWN: u32 = 0;
pub const FILE_TYPE_DISK: u32 = 1;
pub const FILE_TYPE_CHAR: u32 = 2;

pub const CP_UTF8: u32 = 65001;

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x0001;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x0080;

pub const MEM_COMMIT: u32 = 0x0000_1000;
pub const MEM_RESERVE: u32 = 0x0000_2000;
pub const MEM_DECOMMIT: u32 = 0x0000_4000;
pub const MEM_RELEASE: u32 = 0x0000_8000;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;

pub const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
pub const LMEM_ZEROINIT: u32 = 0x0040;
pub const GMEM_ZEROINIT: u32 = 0x0040;
