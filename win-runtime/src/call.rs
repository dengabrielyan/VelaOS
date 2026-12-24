//! Win64 syscall context and argument extraction.

use crate::backend::GuestBackend;
use crate::error::{ERROR_NOACCESS, WinResult};

/// Base syscall number for generated Win32 thunks.
pub const WIN32_SYSCALL_BASE: u64 = 0x4000;

/// Register context saved by the `int 0x80` entry stub.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawWinContext {
    /// Win64 `RCX` (argument 1).
    pub rcx: u64,
    /// Win64 `RDX` (argument 2).
    pub rdx: u64,
    /// Win64 `R8` (argument 3).
    pub r8: u64,
    /// Win64 `R9` (argument 4).
    pub r9: u64,
    /// User stack pointer at `int 0x80` (entry RSP minus two saved regs).
    pub user_rsp: u64,
    /// Saved user code selector.
    pub user_cs: u64,
}

/// Decoded high-level call context handed to runtime handlers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallContext {
    /// Catalog function id.
    pub id: u16,
    /// First four Win64 arguments.
    pub args: [u64; 4],
    /// User stack pointer saved at `int 0x80`.
    pub user_rsp: u64,
}

impl CallContext {
    /// Build from raw saved registers and the syscall function id.
    pub const fn from_raw(id: u16, raw: RawWinContext) -> Self {
        Self {
            id,
            args: [raw.rcx, raw.rdx, raw.r8, raw.r9],
            user_rsp: raw.user_rsp,
        }
    }
}

/// Offset from the interrupt-time user RSP to Win64 argument 5.
///
/// The generated thunk pushes `rdi` and `rsi`, so the saved user RSP is 16
/// bytes below the function-entry RSP. Win64 argument 5 lives at entry
/// `rsp + 0x28` (return address + 32-byte shadow space), therefore at
/// `saved_rsp + 0x38` here.
pub const ARG5_FROM_SAVED_RSP: u64 = 0x38;

/// Read Win64 argument `index` (zero-based).
///
/// Arguments 0..=3 come directly from `RCX`, `RDX`, `R8`, `R9`; later
/// arguments are read from validated guest stack memory.
pub fn arg(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
    index: usize,
) -> WinResult<u64> {
    if index < 4 {
        return Ok(context.args[index]);
    }
    let offset = ARG5_FROM_SAVED_RSP
        .checked_add((index - 4) as u64 * 8)
        .ok_or(ERROR_NOACCESS)?;
    let address = context
        .user_rsp
        .checked_add(offset)
        .ok_or(ERROR_NOACCESS)?;
    let mut bytes = [0u8; 8];
    backend.read(address, &mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
