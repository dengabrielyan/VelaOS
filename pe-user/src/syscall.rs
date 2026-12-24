//! `int 0x80` syscall ABI and the three `kernel32` handlers.
//!
//! # ABI
//!
//! The kernel exposes a single DPL 3 interrupt gate on vector `0x80`:
//!
//! | register | meaning                                              |
//! |----------|------------------------------------------------------|
//! | `rax`    | syscall number (in), return value (out)              |
//! | `rdi`    | argument 1                                           |
//! | `rsi`    | argument 2                                           |
//! | `rdx`    | argument 3                                           |
//! | `r10`    | argument 4                                           |
//!
//! The stub clobbers `rcx`, `r8`, `r9`, `r10`, `r11`, `rdi`, `rsi` and `rdx`
//! (all volatile in the Win64 ABI); `rbx`, `rbp`, `r12`-`r15` are preserved.
//! `rip`, `rsp`, `rflags`, `cs` and `ss` are restored by `iretq`.
//!
//! Return values are non-negative on success and small negative error codes
//! in `rax` (two's complement): `-1` bad handle, `-2` bad user pointer,
//! `-3` invalid argument, `-38` unknown syscall.
//!
//! | nr | name             | arguments                             | returns        |
//! |----|------------------|---------------------------------------|----------------|
//! | 1  | `write_file`     | handle, buf, count, out_ptr           | BOOL           |
//! | 2  | `exit_process`   | code                                  | never returns  |
//! | 3  | `get_std_handle` | nStdHandle                            | pseudo handle  |

use crate::paging::UserRange;
use crate::serial_println;
use crate::usermode;

/// `write_file(handle, buf, count, out_ptr)`.
pub const SYS_WRITE_FILE: u64 = 1;
/// `exit_process(code)`.
pub const SYS_EXIT_PROCESS: u64 = 2;
/// `get_std_handle(nStdHandle)`.
pub const SYS_GET_STD_HANDLE: u64 = 3;

/// `STD_INPUT_HANDLE` (`(DWORD)-10`).
pub const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
/// `STD_OUTPUT_HANDLE` (`(DWORD)-11`).
pub const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
/// `STD_ERROR_HANDLE` (`(DWORD)-12`).
pub const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;

/// Bad file handle.
pub const ERR_BAD_HANDLE: i64 = -1;
/// User pointer outside the registered user ranges.
pub const ERR_FAULT: i64 = -2;
/// Invalid argument.
pub const ERR_INVAL: i64 = -3;
/// Unknown syscall number.
pub const ERR_NOSYS: i64 = -38;

/// Serial writer callback used by `write_file`.
pub type WriteCallback = fn(&[u8]);

/// Size of the kernel bounce buffer used to copy user memory.
pub const COPY_CHUNK: usize = 256;

/// Maximum number of user ranges the syscall layer validates against.
pub const MAX_USER_REGIONS: usize = 4;

/// A registered user mapping and whether the kernel may write to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserRegion {
    /// The mapped address range.
    pub range: UserRange,
    /// True when the PE may pass pointers into this range as write targets
    /// (the loader marks read-only image/thunk pages as not writable).
    pub writable: bool,
}

impl UserRegion {
    /// A range the PE may read from but not write to.
    pub const fn read_only(range: UserRange) -> Self {
        Self {
            range,
            writable: false,
        }
    }

    /// A range the PE may read from and write to.
    pub const fn writable(range: UserRange) -> Self {
        Self {
            range,
            writable: true,
        }
    }
}

static mut WRITE_CALLBACK: Option<WriteCallback> = None;
static mut EXIT_CODE: i32 = 0;
static mut USER_REGIONS: [Option<UserRegion>; MAX_USER_REGIONS] = [None; MAX_USER_REGIONS];

/// Register the serial writer used by `write_file`.
///
/// # Safety
///
/// Single-threaded kernel; must be called before entering ring 3.
pub unsafe fn set_writer(writer: WriteCallback) {
    // SAFETY: exclusive access in the single-threaded kernel.
    unsafe { core::ptr::write(core::ptr::addr_of_mut!(WRITE_CALLBACK), Some(writer)) };
}

/// Register the mapped user ranges that syscall pointers may reference.
///
/// # Safety
///
/// Single-threaded kernel; must be called before entering ring 3.
pub unsafe fn set_user_regions(regions: &[UserRegion]) {
    let mut slots = [None; MAX_USER_REGIONS];
    for (slot, range) in slots.iter_mut().zip(regions.iter()) {
        *slot = Some(*range);
    }
    // SAFETY: exclusive access in the single-threaded kernel.
    unsafe { core::ptr::write(core::ptr::addr_of_mut!(USER_REGIONS), slots) };
}

fn user_regions() -> [Option<UserRegion>; MAX_USER_REGIONS] {
    // SAFETY: plain values written before ring 3 entry, read-only afterwards.
    unsafe { core::ptr::read(core::ptr::addr_of!(USER_REGIONS)) }
}

/// Exit code saved by `exit_process`.
pub fn exit_code() -> i32 {
    // SAFETY: plain value written once by the exit handler.
    unsafe { core::ptr::read(core::ptr::addr_of!(EXIT_CODE)) }
}

/// Classification of a Win32 standard handle value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKind {
    /// `STD_INPUT_HANDLE`.
    Input,
    /// `STD_OUTPUT_HANDLE`.
    Output,
    /// `STD_ERROR_HANDLE`.
    Error,
    /// Anything else.
    Invalid,
}

/// Classify the low 32 bits of a handle (the PE passes `DWORD`s).
pub fn handle_kind(handle: u64) -> HandleKind {
    match handle as u32 {
        STD_INPUT_HANDLE => HandleKind::Input,
        STD_OUTPUT_HANDLE => HandleKind::Output,
        STD_ERROR_HANDLE => HandleKind::Error,
        _ => HandleKind::Invalid,
    }
}

/// Value returned by `GetStdHandle` for a requested standard handle.
/// The pseudo handles are the Windows `(DWORD)-10/-11/-12` values,
/// zero-extended; unknown requests return 0 (an invalid handle).
pub fn std_handle_value(request: u32) -> u64 {
    match request {
        STD_INPUT_HANDLE | STD_OUTPUT_HANDLE | STD_ERROR_HANDLE => request as u64,
        _ => 0,
    }
}

/// True when `[addr, addr + len)` lies inside one of `regions`. Pure logic,
/// covered by host tests.
pub fn buffer_is_user_accessible(
    regions: &[Option<UserRegion>],
    addr: u64,
    len: u64,
) -> bool {
    regions
        .iter()
        .flatten()
        .any(|region| region.range.contains(addr, len))
}

/// True when `[addr, addr + len)` lies inside a registered range the kernel
/// may write to. Pure logic, covered by host tests.
pub fn buffer_is_user_writable(
    regions: &[Option<UserRegion>],
    addr: u64,
    len: u64,
) -> bool {
    regions
        .iter()
        .flatten()
        .any(|region| region.writable && region.range.contains(addr, len))
}

/// Copy `len` bytes from `src` to `writer` through a kernel bounce buffer.
///
/// # Safety
///
/// `src` must be readable for `len` bytes (the caller validates user pointers
/// against the user ranges first).
pub unsafe fn copy_user_bytes<F: FnMut(&[u8])>(src: *const u8, len: u64, mut writer: F) -> u64 {
    let mut copied = 0u64;
    let mut buffer = [0u8; COPY_CHUNK];
    while copied < len {
        let chunk = core::cmp::min(COPY_CHUNK as u64, len - copied) as usize;
        // SAFETY: the caller guarantees `src` is readable for `len` bytes and
        // `buffer` has room for `chunk <= COPY_CHUNK` bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(src.add(copied as usize), buffer.as_mut_ptr(), chunk);
        }
        writer(&buffer[..chunk]);
        copied += chunk as u64;
    }
    copied
}

fn write_user_u32(addr: u64, value: u32) {
    if addr == 0 {
        return;
    }
    // SAFETY: the caller validated `addr` as 4 writable bytes inside a
    // registered user range; the kernel can write user memory (SMAP is off).
    unsafe { core::ptr::write_unaligned(addr as *mut u32, value) };
}

fn sys_get_std_handle(request: u64) -> i64 {
    std_handle_value(request as u32) as i64
}

fn sys_write_file(handle: u64, buf: u64, count: u64, out_ptr: u64) -> i64 {
    let regions = user_regions();
    if out_ptr != 0 && !buffer_is_user_writable(&regions, out_ptr, 4) {
        return ERR_FAULT;
    }
    if count != 0 && !buffer_is_user_accessible(&regions, buf, count) {
        write_user_u32(out_ptr, 0);
        return ERR_FAULT;
    }
    let kind = handle_kind(handle);
    if kind == HandleKind::Invalid {
        write_user_u32(out_ptr, 0);
        return ERR_BAD_HANDLE;
    }
    if kind == HandleKind::Input {
        // No console input is implemented.
        write_user_u32(out_ptr, 0);
        return 0;
    }
    // SAFETY: plain value written before ring 3 entry.
    let writer = unsafe { core::ptr::read(core::ptr::addr_of!(WRITE_CALLBACK)) };
    let Some(writer) = writer else {
        write_user_u32(out_ptr, 0);
        return ERR_INVAL;
    };
    // SAFETY: the buffer was validated against the mapped user ranges above.
    unsafe { copy_user_bytes(buf as *const u8, count, writer) };
    write_user_u32(out_ptr, count as u32);
    1
}

/// The C entry point called by the `int 0x80` stub.
///
/// `user_cs` is the CS saved by the CPU in the interrupt frame (the ring 3
/// selector, 0x23, when the syscall came from user mode).
#[no_mangle]
pub extern "sysv64" fn rustos_syscall_dispatch(
    nr: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    user_cs: u64,
) -> u64 {
    let cpl = user_cs & 3;
    serial_println!(
        "[kernel] int 0x80: syscall {} from CPL={} (CS={:#x})",
        nr,
        cpl,
        user_cs
    );
    if cpl != 3 {
        // The gate is DPL 3, but a ring 0 caller could still use it; refuse
        // rather than trusting ring 0 supplied "user" pointers.
        serial_println!("[kernel] syscall not issued from ring 3: refused");
        return ERR_INVAL as u64;
    }
    let result: i64 = match nr {
        SYS_GET_STD_HANDLE => sys_get_std_handle(a1),
        SYS_WRITE_FILE => sys_write_file(a1, a2, a3, a4),
        SYS_EXIT_PROCESS => {
            let code = a1 as i32;
            // SAFETY: plain value, single-threaded kernel.
            unsafe { core::ptr::write(core::ptr::addr_of_mut!(EXIT_CODE), code) };
            serial_println!("[kernel] ExitProcess({}) requested from ring 3", code);
            // SAFETY: we are on the TSS stack of a ring 3 -> ring 0
            // transition; the ring 0 continuation was saved by run_user.
            // This never returns to user mode: it restores the kernel stack
            // and returns from run_user instead of executing iretq.
            unsafe { usermode::exit_to_kernel(code) }
        }
        _ => {
            serial_println!("[kernel] unknown syscall {}", nr);
            ERR_NOSYS
        }
    };
    result as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regions() -> [Option<UserRegion>; 3] {
        [
            Some(UserRegion::read_only(
                UserRange::new(0x7FFF_0000_0000, 0x7FFF_0000_4000).unwrap(),
            )),
            Some(UserRegion::read_only(
                UserRange::new(0x7FFF_0001_0000, 0x7FFF_0001_1000).unwrap(),
            )),
            Some(UserRegion::writable(
                UserRange::new(0x7FFF_0010_0000, 0x7FFF_0011_0000).unwrap(),
            )),
        ]
    }

    #[test]
    fn buffer_validation() {
        let regions = regions();
        assert!(buffer_is_user_accessible(&regions, 0x7FFF_0000_0000, 0x4000));
        assert!(buffer_is_user_accessible(&regions, 0x7FFF_0000_0FFF, 1));
        assert!(buffer_is_user_accessible(&regions, 0x7FFF_0010_0000, 0x1_0000));
        assert!(buffer_is_user_accessible(&regions, 0x7FFF_0010_FFFC, 4));
        assert!(!buffer_is_user_accessible(&regions, 0x7FFF_0000_0000, 0x4001));
        assert!(!buffer_is_user_accessible(&regions, 0x7FFF_0000_4000, 1));
        assert!(!buffer_is_user_accessible(&regions, 0x7FFF_0005_0000, 8));
        assert!(!buffer_is_user_accessible(&regions, 0x7FFF_0011_0000, 1));
        assert!(!buffer_is_user_accessible(&regions, u64::MAX, 2));
        assert!(!buffer_is_user_accessible(&[None, None], 0x7FFF_0000_0000, 1));
    }

    #[test]
    fn only_the_stack_is_writable() {
        let regions = regions();
        assert!(!buffer_is_user_writable(&regions, 0x7FFF_0000_2000, 0x42));
        assert!(!buffer_is_user_writable(&regions, 0x7FFF_0001_0000, 4));
        assert!(buffer_is_user_writable(&regions, 0x7FFF_0010_FFFC, 4));
        assert!(!buffer_is_user_writable(&regions, 0x7FFF_0011_0000, 4));
        // Readable is a superset of writable.
        assert!(buffer_is_user_accessible(&regions, 0x7FFF_0000_2000, 0x42));
    }

    #[test]
    fn handle_classification_uses_the_low_dword() {
        assert_eq!(handle_kind(0xFFFF_FFF6), HandleKind::Input);
        assert_eq!(handle_kind(0xFFFF_FFF5), HandleKind::Output);
        assert_eq!(handle_kind(0xFFFF_FFF4), HandleKind::Error);
        assert_eq!(handle_kind(0x0000_0000_FFFF_FFF5), HandleKind::Output);
        assert_eq!(handle_kind(0), HandleKind::Invalid);
        assert_eq!(handle_kind(0x12), HandleKind::Invalid);
    }

    #[test]
    fn std_handle_values_are_the_windows_pseudo_handles() {
        assert_eq!(std_handle_value(STD_INPUT_HANDLE), 0xFFFF_FFF6);
        assert_eq!(std_handle_value(STD_OUTPUT_HANDLE), 0xFFFF_FFF5);
        assert_eq!(std_handle_value(STD_ERROR_HANDLE), 0xFFFF_FFF4);
        assert_eq!(std_handle_value(1234), 0);
    }

    #[test]
    fn copy_chunks_long_buffers() {
        let data: [u8; 600] = core::array::from_fn(|i| (i % 251) as u8);
        let mut collected = std::vec::Vec::new();
        // SAFETY: `data` is a valid 600-byte buffer.
        let copied = unsafe {
            copy_user_bytes(data.as_ptr(), data.len() as u64, |chunk| {
                collected.extend_from_slice(chunk)
            })
        };
        assert_eq!(copied, 600);
        assert_eq!(collected, data);
    }

    #[test]
    fn copy_zero_length() {
        let mut calls = 0;
        // SAFETY: zero bytes are read.
        let copied = unsafe {
            copy_user_bytes(core::ptr::null(), 0, |_| {
                calls += 1;
            })
        };
        assert_eq!(copied, 0);
        assert_eq!(calls, 0);
    }
}
