//! Real PE32+ x86-64 console fixture larger than 64 KiB.
//!
//! Layout:
//! * `.text`  — entry stub (RX);
//! * `.rdata` — 96 KiB initialized blob (R), plus the 13-byte message;
//! * `.data`  — 4 KiB writable scratch page (RW).
//!
//! Entry checks every blob byte, writes and verifies the RW scratch page,
//! prints `Large PE OK\r\n` via `WriteFile`, and returns 0.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::{addr_of, addr_of_mut, null_mut, read_volatile, write_volatile};

type Handle = *mut c_void;
type Bool = i32;

const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const BLOB_LEN: usize = 96 * 1024;
const SCRATCH_LEN: usize = 4096;
const MESSAGE: [u8; 13] = *b"Large PE OK\r\n";

const fn pattern(index: usize) -> u8 {
    ((index.wrapping_mul(31)) ^ (index >> 8)) as u8
}

const fn make_blob() -> [u8; BLOB_LEN] {
    let mut blob = [0u8; BLOB_LEN];
    let mut index = 0usize;
    while index < BLOB_LEN {
        blob[index] = pattern(index);
        index += 1;
    }
    blob
}

static BLOB: [u8; BLOB_LEN] = make_blob();
/// Absolute pointer initialized by the linker; requires a DIR64 base
/// relocation when the image is mapped at a non-preferred base.
#[used]
static BLOB_PTR: &[u8; BLOB_LEN] = &BLOB;
static mut SCRATCH: [u8; SCRATCH_LEN] = [0x5A; SCRATCH_LEN];

extern "win64" {
    #[link_name = "GetStdHandle"]
    fn get_std_handle(n_std_handle: u32) -> Handle;

    #[link_name = "WriteFile"]
    fn write_file(
        handle: Handle,
        buffer: *const c_void,
        bytes: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> Bool;

    #[link_name = "ExitProcess"]
    fn exit_process(code: u32) -> !;
}

#[inline(never)]
unsafe fn fail(code: u32) -> ! {
    exit_process(code)
}

#[no_mangle]
pub unsafe extern "win64" fn rustos_large_entry() -> u32 {
    // The absolute pointer in `.rdata` must have been relocated to the actual
    // mapped BLOB address by the loader.
    let relocated = read_volatile(addr_of!(BLOB_PTR));
    if (*relocated).as_ptr() != BLOB.as_ptr() {
        fail(7);
    }

    // Verify the entire 96 KiB `.rdata` blob arrived intact across all pages.
    let mut index = 0usize;
    let mut sum = 0u32;
    while index < BLOB_LEN {
        let byte = read_volatile(BLOB.as_ptr().add(index));
        if byte != pattern(index) {
            fail(2);
        }
        sum = sum.wrapping_add(byte as u32);
        index += 1;
    }
    if sum == 0 {
        fail(3);
    }

    // Verify the separate writable `.data` section spans a full page.
    let scratch = addr_of_mut!(SCRATCH) as *mut u8;
    write_volatile(scratch, 0xA5);
    write_volatile(scratch.add(SCRATCH_LEN - 1), 0x5A);
    if read_volatile(scratch) != 0xA5
        || read_volatile(scratch.add(SCRATCH_LEN - 1)) != 0x5A
        || read_volatile(scratch.add(2048)) != 0x5A
    {
        fail(4);
    }

    let stdout = get_std_handle(STD_OUTPUT_HANDLE);
    if stdout.is_null() || stdout == INVALID_HANDLE_VALUE {
        fail(5);
    }
    let mut written = 0u32;
    let ok = write_file(
        stdout,
        MESSAGE.as_ptr() as *const c_void,
        MESSAGE.len() as u32,
        &mut written,
        null_mut(),
    );
    if ok == 0 || written as usize != MESSAGE.len() {
        fail(6);
    }
    0
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    unsafe { exit_process(1) }
}
