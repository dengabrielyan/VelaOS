#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::null_mut;

type Handle = *mut c_void;
type Bool = i32;

const GENERIC_READ: u32 = 0x8000_0000;
const OPEN_EXISTING: u32 = 3;
const FILE_BEGIN: u32 = 0;
const FILE_TYPE_DISK: u32 = 1;
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_PROC_NOT_FOUND: u32 = 127;
const ERROR_ENVVAR_NOT_FOUND: u32 = 203;

const PROCESS_HEAP_HANDLE: Handle = 0x0000_7FFE_0000_0100usize as Handle;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
const MEM_COMMIT: u32 = 0x0000_1000;
const MEM_RESERVE: u32 = 0x0000_2000;
const MEM_RELEASE: u32 = 0x0000_8000;
const PAGE_READWRITE: u32 = 0x04;

#[repr(C)]
struct StartupInfoW {
    bytes: [u8; 104],
}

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
    #[link_name = "GetCommandLineW"]
    fn get_command_line_w() -> *const u16;
    #[link_name = "GetEnvironmentVariableW"]
    fn get_environment_variable_w(
        name: *const u16,
        buffer: *mut u16,
        size: u32,
    ) -> u32;
    #[link_name = "GetCurrentDirectoryW"]
    fn get_current_directory_w(size: u32, buffer: *mut u16) -> u32;
    #[link_name = "CreateFileW"]
    fn create_file_w(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    #[link_name = "ReadFile"]
    fn read_file(
        handle: Handle,
        buffer: *mut u8,
        count: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> Bool;
    #[link_name = "WriteFile"]
    fn write_file(
        handle: Handle,
        buffer: *const u8,
        count: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> Bool;
    #[link_name = "GetFileSizeEx"]
    fn get_file_size_ex(handle: Handle, size: *mut i64) -> Bool;
    #[link_name = "SetFilePointerEx"]
    fn set_file_pointer_ex(
        handle: Handle,
        distance: i64,
        new_position: *mut i64,
        method: u32,
    ) -> Bool;
    #[link_name = "GetFileType"]
    fn get_file_type(handle: Handle) -> u32;
    #[link_name = "CloseHandle"]
    fn close_handle(handle: Handle) -> Bool;
    #[link_name = "GetProcessHeap"]
    fn get_process_heap() -> Handle;
    #[link_name = "HeapAlloc"]
    fn heap_alloc(heap: Handle, flags: u32, bytes: usize) -> *mut u8;
    #[link_name = "HeapReAlloc"]
    fn heap_realloc(heap: Handle, flags: u32, ptr: *mut u8, bytes: usize) -> *mut u8;
    #[link_name = "HeapFree"]
    fn heap_free(heap: Handle, flags: u32, ptr: *mut u8) -> Bool;
    #[link_name = "VirtualAlloc"]
    fn virtual_alloc(address: *mut c_void, size: usize, kind: u32, protect: u32)
        -> *mut u8;
    #[link_name = "VirtualFree"]
    fn virtual_free(address: *mut c_void, size: usize, kind: u32) -> Bool;
    #[link_name = "GetModuleHandleW"]
    fn get_module_handle_w(name: *const u16) -> Handle;
    #[link_name = "LoadLibraryW"]
    fn load_library_w(name: *const u16) -> Handle;
    #[link_name = "FreeLibrary"]
    fn free_library(module: Handle) -> Bool;
    #[link_name = "GetProcAddress"]
    fn get_proc_address(module: Handle, name: *const u8) -> *mut c_void;
    #[link_name = "GetStartupInfoW"]
    fn get_startup_info_w(info: *mut StartupInfoW);
    #[link_name = "IsBadStringPtrA"]
    fn is_bad_string_ptr_a(ptr: *const u8, max_chars: usize) -> Bool;
    #[link_name = "IsBadStringPtrW"]
    fn is_bad_string_ptr_w(ptr: *const u16, max_chars: usize) -> Bool;
    #[link_name = "lstrcmpA"]
    fn lstrcmp_a(a: *const u8, b: *const u8) -> i32;
    #[link_name = "lstrcmpW"]
    fn lstrcmp_w(a: *const u16, b: *const u16) -> i32;
    #[link_name = "lstrcmpiA"]
    fn lstrcmpi_a(a: *const u8, b: *const u8) -> i32;
    #[link_name = "lstrcmpiW"]
    fn lstrcmpi_w(a: *const u16, b: *const u16) -> i32;
    #[link_name = "wcschr"]
    fn wcschr(s: *const u16, ch: u32) -> *const u16;
    #[link_name = "wcsrchr"]
    fn wcsrchr(s: *const u16, ch: u32) -> *const u16;
    #[link_name = "wcscpy"]
    fn wcscpy(dst: *mut u16, src: *const u16) -> *mut u16;
    #[link_name = "wcscat"]
    fn wcscat(dst: *mut u16, src: *const u16) -> *mut u16;
    #[link_name = "wcsncmp"]
    fn wcsncmp(a: *const u16, b: *const u16, count: usize) -> i32;
    #[link_name = "_wcsnicmp"]
    fn wcsnicmp(a: *const u16, b: *const u16, count: usize) -> i32;

}

// UEFI uses the Windows x64 ABI; `extern "C"` is used here because rustc
// recognises these standard symbol names as runtime definitions.
extern "C" {
    #[link_name = "malloc"]
    fn crt_malloc(bytes: usize) -> *mut c_void;
    #[link_name = "free"]
    fn crt_free(ptr: *mut c_void);
    #[link_name = "memcpy"]
    fn crt_memcpy(dst: *mut c_void, src: *const c_void, bytes: usize) -> *mut c_void;
    #[link_name = "memset"]
    fn crt_memset(dst: *mut c_void, value: i32, bytes: usize) -> *mut c_void;
    #[link_name = "memcmp"]
    fn crt_memcmp(a: *const c_void, b: *const c_void, bytes: usize) -> i32;
    #[link_name = "strlen"]
    fn crt_strlen(text: *const i8) -> usize;
    #[link_name = "wcslen"]
    fn crt_wcslen(text: *const u16) -> usize;
}

#[inline(never)]
fn fail(code: u32) -> ! {
    unsafe { exit_process(code) }
}

fn wide_eq(a: *const u16, b: &[u16]) -> bool {
    for (index, expected) in b.iter().enumerate() {
        let unit = unsafe { core::ptr::read_volatile(a.add(index)) };
        if unit != *expected {
            return false;
        }
    }
    let terminator = unsafe { core::ptr::read_volatile(a.add(b.len())) };
    terminator == 0
}

fn check(condition: bool, code: u32) {
    if !condition {
        fail(code);
    }
}

static CMD_EXPECTED: [u16; 34] = [
    b'"' as u16, b'w' as u16, b'i' as u16, b'n' as u16, b'a' as u16, b'p' as u16,
    b'i' as u16, b'_' as u16, b's' as u16, b'u' as u16, b'i' as u16, b't' as u16,
    b'e' as u16, b'.' as u16, b'e' as u16, b'x' as u16, b'e' as u16, b'"' as u16,
    b' ' as u16, b'"' as u16, b'a' as u16, b'l' as u16, b'p' as u16, b'h' as u16,
    b'a' as u16, b' ' as u16, b'b' as u16, b'e' as u16, b't' as u16, b'a' as u16,
    b'"' as u16, b' ' as u16, b'4' as u16, b'2' as u16,
];

static ENV_NAME: [u16; 12] = [
    b'R' as u16, b'U' as u16, b'S' as u16, b'T' as u16, b'O' as u16, b'S' as u16,
    b'_' as u16, b'M' as u16, b'O' as u16, b'D' as u16, b'E' as u16, 0,
];
static ENV_MISSING: [u16; 9] = [
    b'D' as u16, b'O' as u16, b'E' as u16, b'S' as u16, b'_' as u16, b'N' as u16,
    b'O' as u16, b'T' as u16, 0,
];
static ENV_EXPECTED: [u16; 5] = [
    b't' as u16, b'e' as u16, b's' as u16, b't' as u16, 0,
];
static CWD_EXPECTED: [u16; 12] = [
    b'\\' as u16, b'E' as u16, b'F' as u16, b'I' as u16, b'\\' as u16,
    b'R' as u16, b'U' as u16, b'S' as u16, b'T' as u16, b'O' as u16,
    b'S' as u16, 0,
];
static FILE_PATH: [u16; 18] = [
    b'C' as u16, b':' as u16, b'\\' as u16, b'D' as u16, b'A' as u16, b'T' as u16,
    b'A' as u16, b'\\' as u16, b'H' as u16, b'E' as u16, b'L' as u16, b'L' as u16,
    b'O' as u16, b'.' as u16, b'T' as u16, b'X' as u16, b'T' as u16, 0,
];
static K32_NAME: [u16; 13] = [
    b'k' as u16, b'e' as u16, b'r' as u16, b'n' as u16, b'e' as u16, b'l' as u16,
    b'3' as u16, b'2' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0,
];
static UCRT_NAME_Z: [u16; 13] = [
    b'u' as u16, b'c' as u16, b'r' as u16, b't' as u16, b'b' as u16, b'a' as u16,
    b's' as u16, b'e' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0,
];
static MISSING_DLL: [u16; 13] = [
    b'm' as u16, b'i' as u16, b's' as u16, b's' as u16, b'i' as u16, b'n' as u16,
    b'g' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, b'!' as u16, 0,
];
static PROC_STRLEN: [u8; 7] = *b"strlen\0";
static PROC_TICK: [u8; 13] = *b"GetTickCount\0";
static PROC_MISSING: [u8; 8] = *b"Missing\0";
static HELLO: [u16; 12] = [
    b'H' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'o' as u16,
    b' ' as u16, b'w' as u16, b'o' as u16, b'r' as u16, b'l' as u16,
    b'd' as u16, 0,
];
static HELLO_SHORT: [u16; 6] = [
    b'H' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'o' as u16, 0,
];
static HELLO_LOWER: [u16; 6] = [
    b'h' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'o' as u16, 0,
];
static WORLD_SPACE: [u16; 7] = [
    b' ' as u16, b'w' as u16, b'o' as u16, b'r' as u16, b'l' as u16,
    b'd' as u16, 0,
];
static ANSI_LOWER: [u8; 4] = *b"abc\0";
static ANSI_UPPER: [u8; 4] = *b"ABC\0";
static OK_MESSAGE: [u16; 18] = [
    b'W' as u16, b'I' as u16, b'N' as u16, b'A' as u16, b'P' as u16, b'I' as u16,
    b' ' as u16, b'S' as u16, b'U' as u16, b'I' as u16, b'T' as u16, b'E' as u16,
    b' ' as u16, b'O' as u16, b'K' as u16, b'\r' as u16, b'\n' as u16, 0,
];

#[no_mangle]
pub unsafe extern "win64" fn rustos_winapi_suite_entry() -> u32 {
    // --- arguments and environment -------------------------------------
    let command_line = get_command_line_w();
    check(!command_line.is_null(), 1);
    check(wide_eq(command_line, &CMD_EXPECTED), 2);

    let mut env_buf = [0u16; 32];
    let env_len = get_environment_variable_w(ENV_NAME.as_ptr(), env_buf.as_mut_ptr(), 32);
    check(env_len == 4, 4);
    check(wide_eq(env_buf.as_ptr(), &ENV_EXPECTED), 5);
    let missing_env =
        get_environment_variable_w(ENV_MISSING.as_ptr(), env_buf.as_mut_ptr(), 32);
    check(missing_env == 0, 6);
    check(get_last_error() == ERROR_ENVVAR_NOT_FOUND, 7);

    let mut cwd = [0u16; 64];
    let cwd_len = get_current_directory_w(64, cwd.as_mut_ptr());
    check(cwd_len == 11, 8);
    check(wide_eq(cwd.as_ptr(), &CWD_EXPECTED), 9);

    // --- guest file descriptor I/O -------------------------------------
    let file = create_file_w(
        FILE_PATH.as_ptr(),
        GENERIC_READ,
        0,
        null_mut(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    check(file != INVALID_HANDLE_VALUE && !file.is_null(), 10);
    check(get_file_type(file) == FILE_TYPE_DISK, 11);

    let mut size = 0i64;
    check(get_file_size_ex(file, &mut size) != 0, 12);
    check(size == 11, 13);
    let mut new_pos = 0i64;
    check(
        set_file_pointer_ex(file, 2, &mut new_pos, FILE_BEGIN) != 0,
        14,
    );
    check(new_pos == 2, 15);
    let mut read = [0u8; 5];
    let mut read_count = 0u32;
    check(
        read_file(
            file,
            read.as_mut_ptr(),
            read.len() as u32,
            &mut read_count,
            null_mut(),
        ) != 0,
        16,
    );
    check(read_count == 5 && &read == b"llo w", 17);

    let mut written = 0xAAAA_AAAAu32;
    let denied = write_file(
        file,
        b"x".as_ptr(),
        1,
        &mut written,
        null_mut(),
    );
    check(denied == 0, 18);
    check(written == 0, 19);
    check(get_last_error() == ERROR_ACCESS_DENIED, 20);
    check(close_handle(file) != 0, 21);
    let stale = get_file_type(file);
    check(stale == 0 && get_last_error() == ERROR_INVALID_HANDLE, 22);

    // --- guest heap and virtual memory ---------------------------------
    let heap = get_process_heap();
    check(heap == PROCESS_HEAP_HANDLE, 23);
    let block = heap_alloc(heap, HEAP_ZERO_MEMORY, 32);
    check(!block.is_null(), 24);
    for index in 0..32 {
        check(*block.add(index) == 0, 25);
    }
    core::ptr::copy_nonoverlapping(b"guest-heap".as_ptr(), block, 10);
    let grown = heap_realloc(heap, HEAP_ZERO_MEMORY, block, 96);
    check(!grown.is_null(), 26);
    check(&core::slice::from_raw_parts(grown, 10) == b"guest-heap", 27);
    check(*grown.add(80) == 0, 28);
    check(heap_free(heap, 0, grown) != 0, 29);

    let virt = virtual_alloc(
        null_mut(),
        8192,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_READWRITE,
    );
    check(!virt.is_null() && (virt as usize & 0xFFF) == 0, 30);
    check(*virt == 0 && *virt.add(4096) == 0, 31);
    *virt.add(100) = 0x5A;
    check(*virt.add(100) == 0x5A, 32);
    check(virtual_free(virt.cast(), 0, MEM_RELEASE) != 0, 33);

    // --- CRT basics -----------------------------------------------------
    let heap_copy = crt_malloc(16).cast::<u8>();
    check(!heap_copy.is_null(), 34);
    crt_memcpy(
        heap_copy.cast(),
        b"Hello world\0".as_ptr().cast(),
        12,
    );
    check(
        crt_memcmp(heap_copy.cast(), b"Hello world\0".as_ptr().cast(), 12) == 0,
        35,
    );
    check(crt_strlen(heap_copy.cast::<i8>()) == 11, 36);
    check(crt_wcslen(HELLO.as_ptr()) == 11, 37);
    crt_free(heap_copy.cast());

    // --- built-in DLLs / GetProcAddress ---------------------------------
    let k32 = get_module_handle_w(K32_NAME.as_ptr());
    check(!k32.is_null(), 38);
    let tick_addr = get_proc_address(k32, PROC_TICK.as_ptr());
    check(!tick_addr.is_null(), 39);
    let ucrt = load_library_w(UCRT_NAME_Z.as_ptr());
    check(!ucrt.is_null(), 40);
    let strlen_addr = get_proc_address(ucrt, PROC_STRLEN.as_ptr());
    check(!strlen_addr.is_null(), 41);
    let dynamic_strlen: unsafe extern "win64" fn(*const u8) -> usize =
        core::mem::transmute(strlen_addr);
    check(dynamic_strlen(b"dynamic\0".as_ptr()) == 7, 42);
    let missing_proc = get_proc_address(ucrt, PROC_MISSING.as_ptr());
    check(missing_proc.is_null(), 43);
    check(get_last_error() == ERROR_PROC_NOT_FOUND, 44);
    check(free_library(ucrt) != 0, 45);
    let missing_module = load_library_w(MISSING_DLL.as_ptr());
    check(missing_module.is_null(), 46);
    check(get_last_error() == ERROR_MOD_NOT_FOUND, 47);

    // --- startup info and final console output --------------------------
    let mut startup = StartupInfoW { bytes: [0; 104] };
    get_startup_info_w(&mut startup);
    let mut cb = 0u32;
    let mut flags = 0u32;
    for index in 0..4 {
        cb |= (startup.bytes[index] as u32) << (index * 8);
        flags |= (startup.bytes[60 + index] as u32) << (index * 8);
    }
    check(cb == 104, 48);
    check(flags == 0x100, 49);

    // --- classic kernel32 and UCRT string helpers ----------------------
    check(lstrcmp_w(HELLO_SHORT.as_ptr(), HELLO_LOWER.as_ptr()) < 0, 53);
    check(lstrcmpi_w(HELLO_SHORT.as_ptr(), HELLO_LOWER.as_ptr()) == 0, 54);
    check(lstrcmp_a(ANSI_LOWER.as_ptr(), ANSI_UPPER.as_ptr()) > 0, 55);
    check(lstrcmpi_a(ANSI_LOWER.as_ptr(), ANSI_UPPER.as_ptr()) == 0, 56);
    check(is_bad_string_ptr_w(HELLO_SHORT.as_ptr(), 32) == 0, 57);
    check(
        is_bad_string_ptr_a(0x4000_0000usize as *const u8, 32) != 0,
        58,
    );
    check(
        wcschr(HELLO_SHORT.as_ptr(), b'l' as u32) == HELLO_SHORT.as_ptr().add(2),
        59,
    );
    check(
        wcsrchr(HELLO_SHORT.as_ptr(), b'l' as u32) == HELLO_SHORT.as_ptr().add(3),
        60,
    );
    let mut wide_buf = [0u16; 32];
    check(
        wcscpy(wide_buf.as_mut_ptr(), HELLO_SHORT.as_ptr()) == wide_buf.as_mut_ptr(),
        61,
    );
    check(
        wcscat(wide_buf.as_mut_ptr(), WORLD_SPACE.as_ptr()) == wide_buf.as_mut_ptr(),
        62,
    );
    check(crt_wcslen(wide_buf.as_ptr()) == 11, 63);
    check(wcsncmp(HELLO_SHORT.as_ptr(), HELLO_LOWER.as_ptr(), 5) != 0, 64);
    check(wcsnicmp(HELLO_SHORT.as_ptr(), HELLO_LOWER.as_ptr(), 5) == 0, 65);

    let stdout = get_std_handle(0xFFFF_FFF5);
    check(!stdout.is_null() && stdout != INVALID_HANDLE_VALUE, 50);
    let mut units_written = 0u32;
    check(
        write_console_w(
            stdout,
            OK_MESSAGE.as_ptr(),
            17,
            &mut units_written,
            null_mut(),
        ) != 0,
        51,
    );
    check(units_written == 17, 52);
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    fail(99)
}
