//! Windows PE32+ x86-64 console handles/console-mode fixture for RustOS.
//!
//! `no_std`, no CRT, imports only the six allowed `kernel32.dll` APIs:
//! `GetStdHandle`, `GetConsoleMode`, `GetFileType`, `GetLastError`,
//! `WriteConsoleW`, `ExitProcess`.
//!
//! The checks intentionally match the exact contract implemented by
//! `pe-kernel/src/syscall.rs` (and its `WriteConsoleW` thunk in `thunks.rs`):
//! console mode is `CONSOLE_OUTPUT_MODE` (`0x0003`), only stdout/stderr are
//! valid console handles, successful calls preserve `GetLastError`, invalid
//! handles set `ERROR_INVALID_HANDLE` (`6`), invalid pointers set
//! `ERROR_NOACCESS` (`998`), and a non-NULL `lpReserved` sets
//! `ERROR_INVALID_PARAMETER` (`87`) while clearing `lpNumberOfCharsWritten`.
//!
//! On success prints `Handles OK\r\n` via `WriteConsoleW` on stdout and returns
//! 0 with a normal `ret`. Failures call `ExitProcess(code)` with the nonzero
//! category codes documented in `README.md`.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::{addr_of, null, null_mut, read_unaligned};

type Handle = *mut c_void;
type Bool = i32;

const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const BOGUS_HANDLE: Handle = 0x1234usize as Handle;

const FILE_TYPE_CHAR: u32 = 2;
const FILE_TYPE_UNKNOWN: u32 = 0;

/// `pe-kernel`'s `CONSOLE_OUTPUT_MODE`:
/// `ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT`.
const CONSOLE_OUTPUT_MODE: u32 = 0x0003;
const SENTINEL_MODE: u32 = 0xAAAA_AAAA;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOACCESS: u32 = 998;

/// Number of UTF-16 code units in `"Handles OK\r\n"`.
const MESSAGE_UNITS: u32 = 12;
/// `"Handles OK\r\n"` in UTF-16LE.
static MESSAGE: [u16; 12] = [
    0x0048, 0x0061, 0x006E, 0x0064, 0x006C, 0x0065, 0x0073, // Handles
    0x0020, // space
    0x004F, 0x004B, // OK
    0x000D, 0x000A, // CRLF
];

/// Immutable value in `.rdata`, passed as an invalid (read-only) output pointer
/// to verify that both APIs reject a non-writable user pointer without
/// touching it (pe-kernel returns `ERROR_NOACCESS`).
#[repr(align(4))]
struct ReadOnlyMode(u32);
static READ_ONLY_MODE: ReadOnlyMode = ReadOnlyMode(0x1122_3344);

// Microsoft x64 (Win64) ABI for all imports.
extern "win64" {
    #[link_name = "GetStdHandle"]
    fn get_std_handle(n_std_handle: u32) -> Handle;

    #[link_name = "GetConsoleMode"]
    fn get_console_mode(console_handle: Handle, mode: *mut u32) -> Bool;

    #[link_name = "GetFileType"]
    fn get_file_type(file_handle: Handle) -> u32;

    #[link_name = "GetLastError"]
    fn get_last_error() -> u32;

    #[link_name = "WriteConsoleW"]
    fn write_console_w(
        console_output: Handle,
        buffer: *const u16,
        chars_to_write: u32,
        chars_written: *mut u32,
        reserved: *mut c_void,
    ) -> Bool;

    #[link_name = "ExitProcess"]
    fn exit_process(exit_code: u32) -> !;
}

/// Failure categories (nonzero, meaningful; see README.md).
const ERR_HANDLES: u32 = 1;
const ERR_MODE_STDOUT: u32 = 2;
const ERR_MODE_UNALIGNED: u32 = 3;
const ERR_FILETYPE_VALID: u32 = 4;
const ERR_FILETYPE_INVALID: u32 = 5;
const ERR_MODE_STDERR: u32 = 6;
const ERR_MODE_INVALID_HANDLE: u32 = 7;
const ERR_MODE_INVALID_PTR: u32 = 8;
const ERR_MODE_RECOVERY: u32 = 9;
const ERR_WCW_INVALID_HANDLE: u32 = 10;
const ERR_WCW_RESERVED: u32 = 11;
const ERR_WCW_NULL_BUFFER: u32 = 12;
const ERR_WCW_BAD_OUT: u32 = 13;
const ERR_WCW_ZERO_STDERR: u32 = 14;
const ERR_WCW_FINAL: u32 = 15;
const ERR_PANIC: u32 = 99;

#[inline(never)]
unsafe fn fail(code: u32) -> ! {
    exit_process(code)
}

/// Invalid handle must yield FILE_TYPE_UNKNOWN and set ERROR_INVALID_HANDLE.
unsafe fn expect_file_type_invalid(handle: Handle) {
    if get_file_type(handle) != FILE_TYPE_UNKNOWN {
        fail(ERR_FILETYPE_INVALID);
    }
    if get_last_error() != ERROR_INVALID_HANDLE {
        fail(ERR_FILETYPE_INVALID);
    }
}

/// Invalid handle must fail GetConsoleMode with ERROR_INVALID_HANDLE and must
/// not modify the mode output slot.
unsafe fn expect_mode_invalid_handle(handle: Handle) {
    let mut mode: u32 = SENTINEL_MODE;
    if get_console_mode(handle, &mut mode) != 0 {
        fail(ERR_MODE_INVALID_HANDLE);
    }
    if get_last_error() != ERROR_INVALID_HANDLE {
        fail(ERR_MODE_INVALID_HANDLE);
    }
    if mode != SENTINEL_MODE {
        fail(ERR_MODE_INVALID_HANDLE);
    }
}

/// PE entry point (`AddressOfEntryPoint` -> `rustos_handles_entry`).
#[no_mangle]
pub unsafe extern "win64" fn rustos_handles_entry() -> u32 {
    // Remember whatever last-error value the loader starts us with; successful
    // calls must preserve it (pe-kernel starts it at 0 and never clears it on
    // success).
    let initial_last_error = get_last_error();

    let stdout = get_std_handle(STD_OUTPUT_HANDLE);
    if stdout.is_null() || stdout == INVALID_HANDLE_VALUE {
        fail(ERR_HANDLES);
    }
    let stderr = get_std_handle(STD_ERROR_HANDLE);
    if stderr.is_null() || stderr == INVALID_HANDLE_VALUE || stderr == stdout {
        fail(ERR_HANDLES);
    }
    if get_last_error() != initial_last_error {
        fail(ERR_HANDLES);
    }

    // GetConsoleMode on stdout: succeeds, returns CONSOLE_OUTPUT_MODE, and
    // preserves the previous last-error value.
    let mut mode_stdout: u32 = SENTINEL_MODE;
    if get_console_mode(stdout, &mut mode_stdout) == 0 {
        fail(ERR_MODE_STDOUT);
    }
    if mode_stdout != CONSOLE_OUTPUT_MODE {
        fail(ERR_MODE_STDOUT);
    }
    if get_last_error() != initial_last_error {
        fail(ERR_MODE_STDOUT);
    }

    // Unaligned 4-byte mode pointer inside a byte buffer: pe-kernel writes the
    // DWORD byte-by-byte and leaves the surrounding guard bytes untouched.
    let mut raw_mode = [0xCCu8; 8];
    let raw_ptr = raw_mode.as_mut_ptr();
    let unaligned_mode_ptr = raw_ptr.add(1) as *mut u32;
    if get_console_mode(stdout, unaligned_mode_ptr) == 0 {
        fail(ERR_MODE_UNALIGNED);
    }
    if read_unaligned(unaligned_mode_ptr as *const u32) != CONSOLE_OUTPUT_MODE {
        fail(ERR_MODE_UNALIGNED);
    }
    if *raw_ptr.add(0) != 0xCC
        || *raw_ptr.add(5) != 0xCC
        || *raw_ptr.add(6) != 0xCC
        || *raw_ptr.add(7) != 0xCC
    {
        fail(ERR_MODE_UNALIGNED);
    }
    if get_last_error() != initial_last_error {
        fail(ERR_MODE_UNALIGNED);
    }

    // GetFileType on stdout and stderr: FILE_TYPE_CHAR, last error preserved.
    if get_file_type(stdout) != FILE_TYPE_CHAR {
        fail(ERR_FILETYPE_VALID);
    }
    if get_last_error() != initial_last_error {
        fail(ERR_FILETYPE_VALID);
    }
    if get_file_type(stderr) != FILE_TYPE_CHAR {
        fail(ERR_FILETYPE_VALID);
    }
    if get_last_error() != initial_last_error {
        fail(ERR_FILETYPE_VALID);
    }

    // Invalid handles for GetFileType: the stdin pseudo-handle, NULL and a
    // bogus non-standard value. Each yields FILE_TYPE_UNKNOWN (0) and sets
    // ERROR_INVALID_HANDLE (6).
    expect_file_type_invalid((STD_INPUT_HANDLE as usize) as Handle);
    expect_file_type_invalid(null_mut());
    expect_file_type_invalid(BOGUS_HANDLE);

    // A successful GetFileType must preserve the error value (6) set above.
    if get_file_type(stdout) != FILE_TYPE_CHAR {
        fail(ERR_FILETYPE_INVALID);
    }
    if get_last_error() != ERROR_INVALID_HANDLE {
        fail(ERR_FILETYPE_INVALID);
    }
    if get_file_type(stderr) != FILE_TYPE_CHAR {
        fail(ERR_FILETYPE_INVALID);
    }
    if get_last_error() != ERROR_INVALID_HANDLE {
        fail(ERR_FILETYPE_INVALID);
    }

    // GetConsoleMode on stderr succeeds with the same mode and preserves 6.
    let mut mode_stderr: u32 = SENTINEL_MODE;
    if get_console_mode(stderr, &mut mode_stderr) == 0 {
        fail(ERR_MODE_STDERR);
    }
    if mode_stderr != CONSOLE_OUTPUT_MODE {
        fail(ERR_MODE_STDERR);
    }
    if get_last_error() != ERROR_INVALID_HANDLE {
        fail(ERR_MODE_STDERR);
    }

    // Invalid handles for GetConsoleMode fail with ERROR_INVALID_HANDLE (6)
    // and leave the mode output slot unchanged.
    expect_mode_invalid_handle((STD_INPUT_HANDLE as usize) as Handle);
    expect_mode_invalid_handle(null_mut());
    expect_mode_invalid_handle(BOGUS_HANDLE);

    // Invalid mode pointers with a valid stdout handle fail with
    // ERROR_NOACCESS (998): NULL and a read-only `.rdata` pointer.
    if get_console_mode(stdout, null_mut()) != 0 {
        fail(ERR_MODE_INVALID_PTR);
    }
    if get_last_error() != ERROR_NOACCESS {
        fail(ERR_MODE_INVALID_PTR);
    }
    let read_only_mode_ptr = addr_of!(READ_ONLY_MODE.0) as *mut u32;
    if get_console_mode(stdout, read_only_mode_ptr) != 0 {
        fail(ERR_MODE_INVALID_PTR);
    }
    if get_last_error() != ERROR_NOACCESS {
        fail(ERR_MODE_INVALID_PTR);
    }

    // Recovery after the pointer faults: valid mode again, last error 998
    // remains preserved across the successful call.
    let mut mode_recover: u32 = SENTINEL_MODE;
    if get_console_mode(stdout, &mut mode_recover) == 0 {
        fail(ERR_MODE_RECOVERY);
    }
    if mode_recover != CONSOLE_OUTPUT_MODE {
        fail(ERR_MODE_RECOVERY);
    }
    if get_last_error() != ERROR_NOACCESS {
        fail(ERR_MODE_RECOVERY);
    }

    // WriteConsoleW with an invalid handle: returns 0, clears the writable
    // chars-written out slot to 0, sets ERROR_INVALID_HANDLE.
    let mut written: u32 = 0xAAAA_AAAA;
    if write_console_w(BOGUS_HANDLE, MESSAGE.as_ptr(), 1, &mut written, null_mut()) != 0 {
        fail(ERR_WCW_INVALID_HANDLE);
    }
    if written != 0 {
        fail(ERR_WCW_INVALID_HANDLE);
    }
    if get_last_error() != ERROR_INVALID_HANDLE {
        fail(ERR_WCW_INVALID_HANDLE);
    }

    // Non-NULL lpReserved: the pe-kernel thunk routes to
    // SYS_WRITE_CONSOLE_INVALID_RESERVED, returns 0, clears the out slot and
    // sets ERROR_INVALID_PARAMETER (87).
    written = 0xBBBB_BBBB;
    if write_console_w(stdout, MESSAGE.as_ptr(), 1, &mut written, 1usize as *mut c_void) != 0 {
        fail(ERR_WCW_RESERVED);
    }
    if written != 0 {
        fail(ERR_WCW_RESERVED);
    }
    if get_last_error() != ERROR_INVALID_PARAMETER {
        fail(ERR_WCW_RESERVED);
    }

    // Non-empty write with a NULL buffer: returns 0, clears out slot, sets
    // ERROR_NOACCESS (998).
    written = 0xCCCC_CCCC;
    if write_console_w(stdout, null(), 1, &mut written, null_mut()) != 0 {
        fail(ERR_WCW_NULL_BUFFER);
    }
    if written != 0 {
        fail(ERR_WCW_NULL_BUFFER);
    }
    if get_last_error() != ERROR_NOACCESS {
        fail(ERR_WCW_NULL_BUFFER);
    }

    // Read-only (non-writable) chars-written pointer: rejected before any
    // output with ERROR_NOACCESS (998).
    if write_console_w(stdout, MESSAGE.as_ptr(), 1, read_only_mode_ptr, null_mut()) != 0 {
        fail(ERR_WCW_BAD_OUT);
    }
    if get_last_error() != ERROR_NOACCESS {
        fail(ERR_WCW_BAD_OUT);
    }

    // Zero-length write on stderr succeeds, writes zero chars and preserves
    // the previous last error (998).
    written = 0xDDDD_DDDD;
    if write_console_w(stderr, MESSAGE.as_ptr(), 0, &mut written, null_mut()) == 0 {
        fail(ERR_WCW_ZERO_STDERR);
    }
    if written != 0 {
        fail(ERR_WCW_ZERO_STDERR);
    }
    if get_last_error() != ERROR_NOACCESS {
        fail(ERR_WCW_ZERO_STDERR);
    }

    // Success output: exactly 12 UTF-16 code units ("Handles OK\r\n"),
    // nonzero BOOL, and GetLastError still preserved (998).
    written = 0;
    if write_console_w(
        stdout,
        MESSAGE.as_ptr(),
        MESSAGE_UNITS,
        &mut written,
        null_mut(),
    ) == 0
    {
        fail(ERR_WCW_FINAL);
    }
    if written != MESSAGE_UNITS {
        fail(ERR_WCW_FINAL);
    }
    if get_last_error() != ERROR_NOACCESS {
        fail(ERR_WCW_FINAL);
    }

    0
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    unsafe { fail(ERR_PANIC) }
}
