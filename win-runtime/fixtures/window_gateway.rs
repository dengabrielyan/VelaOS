#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::null_mut;

type Handle = *mut c_void;
type Bool = i32;

const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const MB_OK: u32 = 0;
const IDOK: i32 = 1;

extern "win64" {
    #[link_name = "ExitProcess"]
    fn exit_process(code: u32) -> !;
    #[link_name = "GetLastError"]
    fn get_last_error() -> u32;
    #[link_name = "SetLastError"]
    fn set_last_error(code: u32);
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
    #[link_name = "GetSystemMetrics"]
    fn get_system_metrics(index: i32) -> i32;
    #[link_name = "MessageBoxW"]
    fn message_box_w(
        window: Handle,
        text: *const u16,
        caption: *const u16,
        kind: u32,
    ) -> i32;
    #[link_name = "PostQuitMessage"]
    fn post_quit_message(code: i32);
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

static TEXT: [u16; 17] = [
    b'H' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'o' as u16,
    b' ' as u16, b'f' as u16, b'r' as u16, b'o' as u16, b'm' as u16,
    b' ' as u16, b'W' as u16, b'i' as u16, b'n' as u16, b'6' as u16,
    b'4' as u16, 0,
];
static CAPTION: [u16; 7] = [
    b'R' as u16, b'u' as u16, b's' as u16, b't' as u16, b'O' as u16,
    b'S' as u16, 0,
];
static OK_MESSAGE: [u16; 20] = [
    b'W' as u16, b'I' as u16, b'N' as u16, b'D' as u16, b'O' as u16, b'W' as u16,
    b' ' as u16, b'G' as u16, b'A' as u16, b'T' as u16, b'E' as u16, b'W' as u16,
    b'A' as u16, b'Y' as u16, b' ' as u16, b'O' as u16, b'K' as u16,
    b'\r' as u16, b'\n' as u16, 0,
];

#[no_mangle]
pub unsafe extern "win64" fn rustos_window_gateway_entry() -> u32 {
    check(get_system_metrics(SM_CXSCREEN) == 640, 1);
    check(get_system_metrics(SM_CYSCREEN) == 480, 2);

    set_last_error(0x1234_5678);
    check(message_box_w(null_mut(), TEXT.as_ptr(), CAPTION.as_ptr(), MB_OK) == IDOK, 3);
    check(get_last_error() == 0x1234_5678, 4);
    post_quit_message(7);

    let stdout = get_std_handle(STD_OUTPUT_HANDLE);
    check(!stdout.is_null() && stdout != INVALID_HANDLE_VALUE, 5);
    let mut written = 0u32;
    check(
        write_console_w(stdout, OK_MESSAGE.as_ptr(), 19, &mut written, null_mut()) != 0,
        6,
    );
    check(written == 19, 7);
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    fail(99)
}
