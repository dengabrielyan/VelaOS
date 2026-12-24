//! Host-side unit tests (`cargo test` on x86_64-unknown-linux-gnu).
//!
//! `extern "system"` is the SysV ABI on Linux, so the exported functions can
//! be called directly.

use core::ffi::c_void;

use std::sync::{Mutex, MutexGuard};
use std::vec::Vec;

use crate::{
    ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ExitProcess, FALSE,
    GetLastError, GetStdHandle, INVALID_HANDLE_VALUE, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE, SetLastError, TRUE, WriteFile, resolve_export, resolve_import,
    set_exit_handler, set_last_error, set_output_writer,
};

/// Serializes tests that touch the process-wide shim state.
static TEST_LOCK: Mutex<()> = Mutex::new(());
/// Bytes captured by [`capture_writer`].
static CAPTURED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Takes the state lock and resets all global configuration.
fn guard() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    set_output_writer(None);
    set_exit_handler(None);
    set_last_error(0);
    CAPTURED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    guard
}

/// Test output writer: appends everything it receives to [`CAPTURED`].
unsafe fn capture_writer(bytes: *const u8, len: usize) {
    // SAFETY: the shim passes a pointer valid for `len` bytes.
    let bytes = unsafe { core::slice::from_raw_parts(bytes, len) };
    CAPTURED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .extend_from_slice(bytes);
}

fn captured() -> Vec<u8> {
    CAPTURED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn stdout_handle() -> *mut c_void {
    GetStdHandle(STD_OUTPUT_HANDLE)
}

#[test]
fn get_std_handle_returns_windows_pseudo_handles() {
    let _guard = guard();

    let input = GetStdHandle(STD_INPUT_HANDLE);
    let output = GetStdHandle(STD_OUTPUT_HANDLE);
    let error = GetStdHandle(STD_ERROR_HANDLE);

    assert_eq!(input as usize as u32, STD_INPUT_HANDLE);
    assert_eq!(output as usize as u32, STD_OUTPUT_HANDLE);
    assert_eq!(error as usize as u32, STD_ERROR_HANDLE);
    assert_eq!(output as isize, -11);
    assert_eq!(INVALID_HANDLE_VALUE as isize, -1);

    let invalid = GetStdHandle(1234);
    assert_eq!(invalid, INVALID_HANDLE_VALUE);
    assert_eq!(GetLastError(), ERROR_INVALID_PARAMETER);
}

#[test]
fn write_file_writes_through_registered_writer() {
    let _guard = guard();
    set_output_writer(Some(capture_writer));

    let message = b"Hello from the shim!\r\n";
    let mut written = 0u32;
    // SAFETY: valid buffer and writable byte-count pointer.
    let result = unsafe {
        WriteFile(
            stdout_handle(),
            message.as_ptr(),
            message.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        )
    };
    assert_eq!(result, TRUE);
    assert_eq!(written, message.len() as u32);
    assert_eq!(captured(), message);

    // stderr goes through the same writer.
    let mut written = 0u32;
    // SAFETY: valid buffer and writable byte-count pointer.
    let result = unsafe {
        WriteFile(
            GetStdHandle(STD_ERROR_HANDLE),
            b"ERR".as_ptr(),
            3,
            &mut written,
            core::ptr::null_mut(),
        )
    };
    assert_eq!(result, TRUE);
    assert_eq!(written, 3);
    assert_eq!(captured(), b"Hello from the shim!\r\nERR");
}

#[test]
fn write_file_rejects_invalid_arguments() {
    let _guard = guard();
    set_output_writer(Some(capture_writer));
    let handle = stdout_handle();
    let null = core::ptr::null_mut();

    // Null buffer with a non-zero length.
    let mut written = 123u32;
    // SAFETY: intentionally invalid buffer, valid byte-count pointer.
    let result = unsafe { WriteFile(handle, core::ptr::null(), 4, &mut written, null) };
    assert_eq!(result, FALSE);
    assert_eq!(written, 0);
    assert_eq!(GetLastError(), ERROR_INVALID_PARAMETER);

    // Null byte-count pointer.
    // SAFETY: valid buffer, null byte-count pointer (rejected).
    let result = unsafe { WriteFile(handle, b"x".as_ptr(), 1, null.cast::<u32>(), null) };
    assert_eq!(result, FALSE);
    assert_eq!(GetLastError(), ERROR_INVALID_PARAMETER);

    // Unsupported handle.
    let mut written = 0u32;
    // SAFETY: null handle is rejected before the buffer is touched.
    let result = unsafe { WriteFile(null, b"x".as_ptr(), 1, &mut written, null) };
    assert_eq!(result, FALSE);
    assert_eq!(written, 0);
    assert_eq!(GetLastError(), ERROR_INVALID_HANDLE);

    // Non-null OVERLAPPED is not supported.
    let mut written = 0u32;
    let mut overlapped = 0u64;
    // SAFETY: `overlapped` is a valid (if empty) OVERLAPPED stand-in.
    let result = unsafe {
        WriteFile(
            handle,
            b"x".as_ptr(),
            1,
            &mut written,
            (&mut overlapped as *mut u64).cast::<c_void>(),
        )
    };
    assert_eq!(result, FALSE);
    assert_eq!(written, 0);
    assert_eq!(GetLastError(), ERROR_INVALID_PARAMETER);

    // No writer registered.
    set_output_writer(None);
    let mut written = 0u32;
    // SAFETY: valid buffer and byte-count pointer.
    let result = unsafe { WriteFile(handle, b"x".as_ptr(), 1, &mut written, null) };
    assert_eq!(result, FALSE);
    assert_eq!(written, 0);
    assert_eq!(GetLastError(), ERROR_NOT_SUPPORTED);

    // Zero-length write succeeds even with a null buffer and no writer.
    let mut written = 7u32;
    // SAFETY: a null buffer is allowed when the length is zero.
    let result = unsafe { WriteFile(handle, core::ptr::null(), 0, &mut written, null) };
    assert_eq!(result, TRUE);
    assert_eq!(written, 0);
    assert!(captured().is_empty());
}

#[test]
fn last_error_round_trips() {
    let _guard = guard();
    SetLastError(1234);
    assert_eq!(GetLastError(), 1234);
    SetLastError(0);
    assert_eq!(GetLastError(), 0);
}

#[test]
fn resolve_import_is_case_insensitive_for_the_dll_only() {
    for dll in [
        &b"kernel32.dll"[..],
        &b"KERNEL32.DLL"[..],
        &b"Kernel32"[..],
        &b"kErNeL32.DlL"[..],
    ] {
        assert_eq!(
            resolve_import(dll, b"GetStdHandle"),
            Some(GetStdHandle as *const ())
        );
        assert_eq!(
            resolve_import(dll, b"WriteFile"),
            Some(WriteFile as *const ())
        );
        assert_eq!(
            resolve_import(dll, b"ExitProcess"),
            Some(ExitProcess as *const ())
        );
    }

    // Function names remain case-sensitive.
    assert_eq!(resolve_import(b"kernel32.dll", b"getstdhandle"), None);

    // Unknown DLL and unknown function.
    assert_eq!(resolve_import(b"user32.dll", b"MessageBoxA"), None);
    assert_eq!(resolve_import(b"kernel32.dll", b"CreateFileW"), None);
    assert_eq!(resolve_import(b"kernel32.dll", b""), None);

    // Trailing NULs from a PE string table are tolerated.
    assert_eq!(
        resolve_import(b"kernel32.dll\0", b"WriteFile\0"),
        Some(WriteFile as *const ())
    );
}

#[test]
fn resolve_export_matches_exact_names() {
    assert_eq!(
        resolve_export(b"GetStdHandle"),
        Some(GetStdHandle as *const ())
    );
    assert_eq!(resolve_export(b"WriteFile"), Some(WriteFile as *const ()));
    assert_eq!(
        resolve_export(b"ExitProcess"),
        Some(ExitProcess as *const ())
    );
    assert_eq!(
        resolve_export(b"GetLastError"),
        Some(GetLastError as *const ())
    );
    assert_eq!(
        resolve_export(b"SetLastError"),
        Some(SetLastError as *const ())
    );
    assert_eq!(resolve_export(b"writefile"), None);
    assert_eq!(resolve_export(b""), None);
}

/// Exit handler for the child process: terminates with the Win32 exit code.
unsafe fn exit_with_process_code(exit_code: u32) -> ! {
    std::process::exit(exit_code as i32)
}

/// `ExitProcess` never returns, so it is exercised in a child process: the
/// child registers a handler that exits with the code, and the parent checks
/// the child's status.
#[test]
fn exit_process_invokes_registered_handler() {
    let _guard = guard();
    const CHILD_ENV: &str = "RUSTOS_WIN32_SHIM_EXIT_CHILD";

    if std::env::var_os(CHILD_ENV).is_some() {
        // SAFETY: the handler never returns; this branch runs in a child
        // process whose only purpose is to observe the exit code.
        unsafe {
            set_exit_handler(Some(exit_with_process_code));
            ExitProcess(42);
        }
    }

    let exe = std::env::current_exe().expect("current test executable");
    let status = std::process::Command::new(exe)
        .arg("exit_process_invokes_registered_handler")
        .env(CHILD_ENV, "1")
        .status()
        .expect("spawn child test process");
    assert_eq!(status.code(), Some(42));
}
