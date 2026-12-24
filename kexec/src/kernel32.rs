//! The three `kernel32.dll` functions used by the demo PE.
//!
//! These are real `extern "system"` functions (Win64 ABI on x86-64 UEFI and
//! kernel targets). They forward to the [`KexecApi`] installed by
//! [`crate::run_pe`].

#![allow(non_snake_case)] // Win32 API names

use core::arch::asm;
use core::ffi::c_void;

use crate::api::{exit_active, write_active};

const STD_INPUT_HANDLE: u32 = -10i32 as u32;
const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const STD_ERROR_HANDLE: u32 = -12i32 as u32;

/// Resolve one of the kernel32 functions implemented by this crate.
///
/// Returns `None` for every other function. The returned address is suitable
/// for a PE32+ IAT slot.
pub fn kernel32_stub(name: &[u8]) -> Option<usize> {
    match name {
        b"GetStdHandle" => Some(GetStdHandle as *const () as usize),
        b"WriteFile" => Some(WriteFile as *const () as usize),
        b"ExitProcess" => Some(ExitProcess as *const () as usize),
        _ => None,
    }
}

/// Minimal `kernel32!GetStdHandle`.
pub extern "system" fn GetStdHandle(handle: u32) -> *mut c_void {
    let pseudo = match handle {
        STD_INPUT_HANDLE => 0x11usize,
        STD_OUTPUT_HANDLE => 0x12usize,
        STD_ERROR_HANDLE => 0x13usize,
        _ => return core::ptr::null_mut(),
    };
    pseudo as *mut c_void
}

/// Minimal `kernel32!WriteFile`: sends the buffer to the API output sink.
pub extern "system" fn WriteFile(
    file: *mut c_void,
    buffer: *const u8,
    bytes_to_write: u32,
    bytes_written: *mut u32,
    _overlapped: *mut c_void,
) -> i32 {
    if file.is_null()
        || (buffer.is_null() && bytes_to_write != 0)
        || bytes_to_write as usize > isize::MAX as usize
    {
        if !bytes_written.is_null() {
            // SAFETY: the Win64 ABI contract says a non-null out pointer is
            // writable for one u32.
            unsafe { *bytes_written = 0 };
        }
        return 0;
    }

    if bytes_to_write != 0 {
        // SAFETY: the PE follows the Win64 ABI, so `buffer` points to
        // `bytes_to_write` readable bytes. We only read them and do not retain
        // the slice.
        let data = unsafe { core::slice::from_raw_parts(buffer, bytes_to_write as usize) };
        write_active(data);
    }
    if !bytes_written.is_null() {
        // SAFETY: as above, the out pointer is valid for one u32.
        unsafe { *bytes_written = bytes_to_write };
    }
    1
}

/// Minimal `kernel32!ExitProcess`.
///
/// Calls the host exit handler, which normally returns to `run_pe` through
/// [`crate::exit_current_image`].
pub extern "system" fn ExitProcess(exit_code: u32) -> ! {
    exit_active(exit_code)
}

pub(crate) fn halt_forever() -> ! {
    loop {
        // SAFETY: HLT is privileged but this crate runs in ring 0 (UEFI or a
        // kernel). If an interrupt wakes the CPU, the loop halts again.
        unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
    }
}
