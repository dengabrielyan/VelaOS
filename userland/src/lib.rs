// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Minimal userland runtime for VelaOS ELF64 programs.
//!
//! This crate targets the future own userland direction and exposes raw
//! wrappers over the initial `int 0x80` VelaOS ABI. The runtime is not wired
//! into `kernel-v3` yet; `elf-user` can load a static program, and the kernel
//! syscall dispatcher for these identifiers is the next integration step.
//!
//! The library is `no_std`, allocation-free and uses no unwinding. A bare
//! metal binary can use [`entry!`] to emit `_start` and link the panic handler
//! provided below.

#![no_std]

use core::convert::TryFrom;

use vela_user_abi::SyscallId;

pub use vela_user_abi::{KernelError, Prot, STDERR_FD, STDOUT_FD};

#[cfg(target_arch = "x86_64")]
#[inline]
unsafe fn raw_syscall(number: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> i64 {
    let result: i64;
    core::arch::asm!(
        "int 0x80",
        inlateout("rax") number as i64 => result,
        in("rdi") arg0,
        in("rsi") arg1,
        in("rdx") arg2,
        in("r10") arg3,
        options(nostack, preserves_flags),
    );
    result
}

#[cfg(not(target_arch = "x86_64"))]
fn raw_syscall(_number: u64, _arg0: u64, _arg1: u64, _arg2: u64, _arg3: u64) -> i64 {
    KernelError::NotSupported.code()
}

/// Write bytes to a VelaOS descriptor.
///
/// Returns the number of bytes accepted by the kernel. An empty slice does
/// not enter the kernel and returns `Ok(0)`.
pub fn write(fd: u32, buffer: &[u8]) -> Result<usize, KernelError> {
    if buffer.is_empty() {
        return Ok(0);
    }
    let len = u64::try_from(buffer.len()).map_err(|_| KernelError::Overflow)?;
    let raw = unsafe {
        raw_syscall(
            SyscallId::Write.number(),
            u64::from(fd),
            buffer.as_ptr() as u64,
            len,
            0,
        )
    };
    let written = KernelError::decode(raw)?;
    let written = usize::try_from(written).map_err(|_| KernelError::Overflow)?;
    if written > buffer.len() {
        return Err(KernelError::Io);
    }
    Ok(written)
}

/// Write the entire buffer, retrying short writes. A zero-progress syscall is
/// reported as `Io` instead of spinning forever.
pub fn write_all(fd: u32, mut buffer: &[u8]) -> Result<usize, KernelError> {
    let total = buffer.len();
    while !buffer.is_empty() {
        let written = write(fd, buffer)?;
        if written == 0 {
            return Err(KernelError::Io);
        }
        buffer = &buffer[written..];
    }
    Ok(total)
}

/// Write a UTF-8 string to a descriptor.
pub fn write_str(fd: u32, text: &str) -> Result<usize, KernelError> {
    write_all(fd, text.as_bytes())
}

/// Write one UTF-8 line terminated by `\n`.
pub fn write_line(fd: u32, text: &str) -> Result<usize, KernelError> {
    write_all(fd, text.as_bytes())?;
    write_all(fd, b"\n")?;
    Ok(text.len().saturating_add(1))
}

/// Convenience wrapper for standard output.
pub fn print(text: &str) -> Result<usize, KernelError> {
    write_str(STDOUT_FD, text)
}

/// Convenience wrapper for standard error.
pub fn eprint(text: &str) -> Result<usize, KernelError> {
    write_str(STDERR_FD, text)
}

/// Query the current user process id.
pub fn getpid() -> Result<u64, KernelError> {
    let raw = unsafe { raw_syscall(SyscallId::GetPid.number(), 0, 0, 0, 0) };
    KernelError::decode(raw)
}

/// Cooperatively yield the current thread.
pub fn yield_now() -> Result<(), KernelError> {
    let raw = unsafe { raw_syscall(SyscallId::Yield.number(), 0, 0, 0, 0) };
    KernelError::decode(raw).map(|_| ())
}

/// Terminate the current user process with `code`.
///
/// This call must never return. If a broken kernel returns anyway, the
/// runtime parks instead of continuing with undefined control flow.
pub fn exit(code: u32) -> ! {
    let _ = unsafe { raw_syscall(SyscallId::Exit.number(), u64::from(code), 0, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
}

/// Runtime trampoline used by the [`entry!`] macro.
pub fn run(entry: fn() -> !) -> ! {
    entry()
}

/// Emit a C-ABI `_start` entry point that calls the given Rust function.
///
/// ```ignore
/// #![no_std]
/// #![no_main]
/// vela_userland::entry!(my_main);
/// fn my_main() -> ! {
///     vela_userland::exit(0)
/// }
/// ```
#[macro_export]
macro_rules! entry {
    ($entry:path) => {
        #[no_mangle]
        pub extern "C" fn _start() -> ! {
            $crate::run($entry)
        }
    };
}

#[cfg(all(target_os = "none", not(test)))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    let _ = write_all(STDERR_FD, b"[vela-userland] panic\n");
    exit(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_writes_are_local_and_checked() {
        assert_eq!(write(STDOUT_FD, b""), Ok(0));
        assert_eq!(write_all(STDERR_FD, b""), Ok(0));
        assert_eq!(write_str(STDOUT_FD, ""), Ok(0));
    }
}
