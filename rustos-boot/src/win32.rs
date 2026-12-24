//! The minimal `kernel32.dll` surface needed by the demo PE: `GetStdHandle`,
//! `WriteFile` and `ExitProcess`.
//!
//! The stubs use the `extern "system"` ABI, which on the x86_64 UEFI target is
//! the Windows x64 ABI the PE was compiled for. `WriteFile` sends the bytes to
//! COM1; `ExitProcess` powers the machine off through UEFI runtime services.

#![allow(non_snake_case)] // these are Win32 API names

use core::arch::asm;
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::serial;
use crate::uefi::EFI_RESET_SHUTDOWN;

/// `RuntimeServices::ResetSystem`, stored as an address because it is captured
/// in `efi_main` but called much later, from inside the PE program.
static RESET_SYSTEM: AtomicUsize = AtomicUsize::new(0);

// Pseudo handles returned by GetStdHandle (any non-null value would work for
// the demo; these mirror the usual Windows values).
const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
const STD_ERROR_HANDLE: u32 = (-12i32) as u32;

pub fn init(reset_system: usize) {
    RESET_SYSTEM.store(reset_system, Ordering::SeqCst);
}

/// Shut the machine down via UEFI, or halt forever if that is not possible.
pub fn shutdown() -> ! {
    serial::flush();
    let reset_system = RESET_SYSTEM.load(Ordering::SeqCst);
    if reset_system != 0 {
        // SAFETY: `reset_system` is the address of the firmware's
        // `EFI_RUNTIME_SERVICES::ResetSystem`, stored by `init` from the
        // SystemTable given to `efi_main`; that table outlives the app.
        let reset: extern "efiapi" fn(u32, usize, usize, *const c_void) =
            unsafe { core::mem::transmute(reset_system) };
        reset(EFI_RESET_SHUTDOWN, 0, 0, core::ptr::null());
    }
    serial::write_str("[rustos-boot] ResetSystem did not power off; halting\r\n");
    serial::flush();
    halt()
}

/// Stop the CPU forever (fallback when the firmware cannot shut down).
pub fn halt() -> ! {
    loop {
        // SAFETY: `cli`/`hlt` are privileged instructions, valid in ring 0,
        // where a UEFI application runs; `hlt` waits for the next interrupt.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

pub extern "system" fn GetStdHandle(handle: u32) -> *mut c_void {
    let pseudo = match handle {
        STD_INPUT_HANDLE => 0x11u32,
        STD_OUTPUT_HANDLE => 0x12u32,
        STD_ERROR_HANDLE => 0x13u32,
        _ => return core::ptr::null_mut(),
    };
    pseudo as usize as *mut c_void
}

pub extern "system" fn WriteFile(
    file: *mut c_void,
    buffer: *const u8,
    bytes_to_write: u32,
    bytes_written: *mut u32,
    _overlapped: *mut c_void,
) -> i32 {
    if file.is_null() || (buffer.is_null() && bytes_to_write != 0) {
        if !bytes_written.is_null() {
            // SAFETY: the caller (the PE) passed a non-null pointer to a u32.
            unsafe { *bytes_written = 0 };
        }
        return 0; // FALSE
    }
    if bytes_to_write != 0 {
        // SAFETY: the PE's ABI contract says `buffer` points to
        // `bytes_to_write` readable bytes; we only read them.
        let data = unsafe { core::slice::from_raw_parts(buffer, bytes_to_write as usize) };
        serial::write_bytes(data);
    }
    if !bytes_written.is_null() {
        // SAFETY: as above, `bytes_written` is a valid out pointer.
        unsafe { *bytes_written = bytes_to_write };
    }
    1 // TRUE
}

pub extern "system" fn ExitProcess(exit_code: u32) -> ! {
    sprintln!("[rustos-boot] ExitProcess({exit_code})");
    shutdown()
}
