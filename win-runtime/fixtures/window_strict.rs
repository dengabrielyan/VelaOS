#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::{null, null_mut};

type Handle = *mut c_void;
type Bool = i32;

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

extern "win64" {
    #[link_name = "ExitProcess"]
    fn exit_process(code: u32) -> !;
    #[link_name = "GetLastError"]
    fn get_last_error() -> u32;
    #[link_name = "GetStdHandle"]
    fn get_std_handle(which: u32) -> Handle;
    #[link_name = "WriteConsoleW"]
    fn write_console_w(
        handle: Handle,
        buffer: *const u16,
        units: u32,
        written: *mut u32,
        reserved: *mut c_void,
    ) -> Bool;
    #[link_name = "MessageBoxW"]
    fn message_box_w(
        window: Handle,
        text: *const u16,
        caption: *const u16,
        kind: u32,
    ) -> i32;
}

#[inline(never)]
fn fail(code: u32) -> ! {
    unsafe { exit_process(code) }
}

fn check(condition: bool, code: u32) {
    if !condition {
        fail(code);
    }
}

static OK_MESSAGE: [u16; 19] = [
    b'W' as u16, b'I' as u16, b'N' as u16, b'D' as u16, b'O' as u16, b'W' as u16,
    b' ' as u16, b'S' as u16, b'T' as u16, b'R' as u16, b'I' as u16, b'C' as u16,
    b'T' as u16, b' ' as u16, b'O' as u16, b'K' as u16, b'\r' as u16,
    b'\n' as u16, 0,
];

#[no_mangle]
pub unsafe extern "win64" fn rustos_window_strict_entry() -> u32 {
    let result = message_box_w(null_mut(), null(), null(), 0);
    check(result == 0, 1);
    check(get_last_error() == ERROR_CALL_NOT_IMPLEMENTED, 2);

    let stdout = get_std_handle(0xFFFF_FFF5);
    check(!stdout.is_null(), 3);
    let mut written = 0u32;
    check(
        write_console_w(stdout, OK_MESSAGE.as_ptr(), 18, &mut written, null_mut()) != 0,
        4,
    );
    check(written == 18, 5);
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    fail(99)
}
