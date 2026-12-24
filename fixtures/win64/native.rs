//! Minimal Windows PE32+ x86-64 console fixture for RustOS.
//!
//! Built as `no_std` / no CRT and linked only against `kernel32.dll`:
//! `GetStdHandle`, `WriteConsoleW`, `GetLastError`, `SetLastError`,
//! `ExitProcess`.
//!
//! Entry contract:
//! * returns 42 in EAX via a normal `ret` on success;
//! * calls `ExitProcess(1)` and never returns on any failed check.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::{addr_of_mut, null_mut, read_volatile};

type Handle = *mut c_void;
type Bool = i32;

/// `STD_OUTPUT_HANDLE` as a 32-bit `DWORD`: `(DWORD)-11`.
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
/// Invalid handle value returned by some Win32 APIs.
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;

/// Value written by `SetLastError` and read back by `GetLastError`.
const LAST_ERROR_SENTINEL: u32 = 0x5A5A_C0DE;
/// Preloaded into the `.data` output DWORD so a successful call must replace it.
const CHARS_WRITTEN_SENTINEL: u32 = 0xBADC_0DE0;

/// Number of UTF-16 code units in `"Win64 native OK\r\n"`.
const MESSAGE_LEN: u32 = 17;
/// Expected return value observed by the loader after `ret` from the entry.
const SUCCESS_RETURN: u32 = 42;

/// `"Win64 native OK\r\n"` in UTF-16LE: 5 + 1 + 6 + 1 + 2 + 2 = 17 code units.
static MESSAGE: [u16; 17] = [
    0x0057, 0x0069, 0x006E, 0x0036, 0x0034, // Win64
    0x0020, // space
    0x006E, 0x0061, 0x0074, 0x0069, 0x0076, 0x0065, // native
    0x0020, // space
    0x004F, 0x004B, // OK
    0x000D, 0x000A, // CR LF
];

/// Mutable output DWORD in `.data`, passed to `WriteConsoleW` as
/// `lpNumberOfCharsWritten`. Preloaded with a non-zero sentinel.
#[no_mangle]
pub static mut g_chars_written: u32 = CHARS_WRITTEN_SENTINEL;

// Microsoft x64 (Win64) ABI for all imports.
extern "win64" {
    #[link_name = "GetStdHandle"]
    fn get_std_handle(n_std_handle: u32) -> Handle;

    #[link_name = "WriteConsoleW"]
    fn write_console_w(
        console_output: Handle,
        buffer: *const u16,
        chars_to_write: u32,
        chars_written: *mut u32,
        reserved: *mut c_void,
    ) -> Bool;

    #[link_name = "GetLastError"]
    fn get_last_error() -> u32;

    #[link_name = "SetLastError"]
    fn set_last_error(error_code: u32);

    #[link_name = "ExitProcess"]
    fn exit_process(exit_code: u32) -> !;
}

/// Every failed check exits the process with code 1.
#[inline(never)]
unsafe fn fail() -> ! {
    exit_process(1)
}

/// PE entry point (`AddressOfEntryPoint` -> `rustos_entry`).
///
/// Takes no arguments and mirrors the Win64 ABI, including stack alignment
/// and the 32-byte shadow space handled by the compiler.
#[no_mangle]
pub unsafe extern "win64" fn rustos_entry() -> u32 {
    // 1. SetLastError / GetLastError must round-trip the sentinel value.
    set_last_error(LAST_ERROR_SENTINEL);
    if get_last_error() != LAST_ERROR_SENTINEL {
        fail();
    }

    // 2. Ask for the standard output handle and reject failure values.
    let stdout = get_std_handle(STD_OUTPUT_HANDLE);
    if stdout.is_null() || stdout == INVALID_HANDLE_VALUE {
        fail();
    }

    // 3. Write the UTF-16 message; the count goes through the `.data` global.
    let written_ptr = addr_of_mut!(g_chars_written);
    let success = write_console_w(
        stdout,
        MESSAGE.as_ptr(),
        MESSAGE_LEN,
        written_ptr,
        null_mut(),
    );
    if success == 0 {
        fail();
    }

    // 4. The output DWORD must report the exact number of code units written.
    if read_volatile(written_ptr) != MESSAGE_LEN {
        fail();
    }

    SUCCESS_RETURN
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    // The fixture is panic-free in normal operation; treating an unexpected
    // panic as a failed check keeps the "failure => ExitProcess(1)" contract.
    unsafe { exit_process(1) }
}
