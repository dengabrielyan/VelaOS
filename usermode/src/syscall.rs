//! `int 0x80` syscall ABI and handlers.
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
//!
//! Return values are non-negative on success and small negative error codes
//! (`-1` bad file descriptor, `-2` bad user pointer, `-3` invalid argument,
//! `-38` unknown syscall) in `rax`, two's complement.
//!
//! The stub clobbers `rcx`, `r8`, `rdi`, `rsi` and `rdx`; `rbx`, `rbp` and
//! `r12`-`r15` are preserved. `rip`, `rsp`, `rflags`, `cs` and `ss` are
//! restored by `iretq`.
//!
//! | nr | name      | arguments                  | returns            |
//! |----|-----------|----------------------------|--------------------|
//! | 1  | `write`   | fd, buf, len               | bytes written      |
//! | 2  | `exit`    | code                       | does not return    |
//! | 3  | `getpid`  | -                          | 1                  |
//! | 4  | `yield`   | -                          | 0                  |
//!
//! `write` accepts fd 1 (stdout) and 2 (stderr), both routed to the serial
//! writer callback registered with [`set_writer`]. Buffers are validated
//! against the user-memory ranges registered with [`set_user_memory`] before
//! the kernel dereferences them.

use crate::paging::UserRange;
use crate::serial_println;
use crate::usermode;

/// `write(fd, buf, len)`.
pub const SYS_WRITE: u64 = 1;
/// `exit(code)`.
pub const SYS_EXIT: u64 = 2;
/// `getpid()`.
pub const SYS_GETPID: u64 = 3;
/// `yield()`.
pub const SYS_YIELD: u64 = 4;

/// Bad file descriptor.
pub const ERR_BAD_FD: i64 = -1;
/// User pointer outside the registered user ranges.
pub const ERR_FAULT: i64 = -2;
/// Invalid argument.
pub const ERR_INVAL: i64 = -3;
/// Unknown syscall number.
pub const ERR_NOSYS: i64 = -38;

/// Serial writer callback used by `write`.
pub type WriteCallback = fn(&[u8]);

/// Size of the kernel bounce buffer used to copy user memory.
pub const COPY_CHUNK: usize = 256;

static mut WRITE_CALLBACK: Option<WriteCallback> = None;
static mut EXIT_CODE: i32 = 0;
static mut CODE_RANGE: Option<UserRange> = None;
static mut STACK_RANGE: Option<UserRange> = None;

/// Register the serial writer used by the `write` syscall.
///
/// # Safety
///
/// Single-threaded kernel; must be called before entering ring 3.
pub unsafe fn set_writer(writer: WriteCallback) {
    // SAFETY: exclusive access in the single-threaded kernel.
    unsafe { core::ptr::write(core::ptr::addr_of_mut!(WRITE_CALLBACK), Some(writer)) };
}

/// Register the user code/stack ranges that syscall pointers may reference.
///
/// # Safety
///
/// Single-threaded kernel; must be called before entering ring 3.
pub unsafe fn set_user_memory(code: UserRange, stack: UserRange) {
    // SAFETY: exclusive access in the single-threaded kernel.
    unsafe {
        core::ptr::write(core::ptr::addr_of_mut!(CODE_RANGE), Some(code));
        core::ptr::write(core::ptr::addr_of_mut!(STACK_RANGE), Some(stack));
    }
}

/// Exit code saved by the last `exit` syscall.
pub fn exit_code() -> i32 {
    // SAFETY: plain value written once by the exit handler.
    unsafe { core::ptr::read(core::ptr::addr_of!(EXIT_CODE)) }
}

fn current_ranges() -> (Option<UserRange>, Option<UserRange>) {
    // SAFETY: plain values written before ring 3 entry.
    unsafe {
        (
            core::ptr::read(core::ptr::addr_of!(CODE_RANGE)),
            core::ptr::read(core::ptr::addr_of!(STACK_RANGE)),
        )
    }
}

/// True when `[addr, addr + len)` lies inside one of the registered user
/// ranges. Pure logic, covered by host tests.
pub fn buffer_is_user_accessible(
    code: Option<UserRange>,
    stack: Option<UserRange>,
    addr: u64,
    len: u64,
) -> bool {
    let inside = |range: Option<UserRange>| match range {
        Some(range) => range.contains(addr, len),
        None => false,
    };
    inside(code) || inside(stack)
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

fn sys_write(fd: u64, buf: u64, len: u64) -> i64 {
    if fd != 1 && fd != 2 {
        return ERR_BAD_FD;
    }
    let (code, stack) = current_ranges();
    if !buffer_is_user_accessible(code, stack, buf, len) {
        return ERR_FAULT;
    }
    // SAFETY: plain value written before ring 3 entry.
    let writer = unsafe { core::ptr::read(core::ptr::addr_of!(WRITE_CALLBACK)) };
    let Some(writer) = writer else {
        return ERR_INVAL;
    };
    // SAFETY: the buffer was validated against the mapped user ranges above.
    unsafe { copy_user_bytes(buf as *const u8, len, writer) };
    len as i64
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
        SYS_WRITE => sys_write(a1, a2, a3),
        SYS_EXIT => {
            let code = a1 as i32;
            // SAFETY: plain value, single-threaded kernel.
            unsafe { core::ptr::write(core::ptr::addr_of_mut!(EXIT_CODE), code) };
            serial_println!("[kernel] exit({}) requested from ring 3", code);
            // SAFETY: we are on the TSS stack of a ring 3 -> ring 0
            // transition; the ring 0 continuation was saved by run_user.
            unsafe { usermode::exit_to_kernel(code) }
        }
        SYS_GETPID => 1,
        SYS_YIELD => 0,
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

    fn ranges() -> (Option<UserRange>, Option<UserRange>) {
        (
            UserRange::new(0x7FFF_0000_0000, 0x7FFF_0000_1000),
            UserRange::new(0x7FFF_0010_0000, 0x7FFF_0010_8000),
        )
    }

    #[test]
    fn buffer_validation() {
        let (code, stack) = ranges();
        assert!(buffer_is_user_accessible(code, stack, 0x7FFF_0000_0000, 0x1000));
        assert!(buffer_is_user_accessible(code, stack, 0x7FFF_0000_0FFF, 1));
        assert!(buffer_is_user_accessible(code, stack, 0x7FFF_0010_0000, 0x8000));
        assert!(!buffer_is_user_accessible(code, stack, 0x7FFF_0000_0000, 0x2000));
        assert!(!buffer_is_user_accessible(code, stack, 0x7FFF_0000_1000, 1));
        assert!(!buffer_is_user_accessible(code, stack, 0x7FFF_0005_0000, 8));
        assert!(!buffer_is_user_accessible(code, stack, u64::MAX, 2));
        assert!(!buffer_is_user_accessible(None, None, 0x7FFF_0000_0000, 1));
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
