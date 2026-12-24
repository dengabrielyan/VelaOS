// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Neutral VelaOS userland syscall ABI.
//!
//! The crate is allocation-free and independent of the kernel implementation.
//! It defines the initial `int 0x80` ABI used while VelaOS brings up its own
//! userland. A future `syscall`/`sysret` entry point can keep the same typed
//! syscall identifiers and internal semantics.
//!
//! Register convention for `int 0x80`:
//!
//! | register | meaning |
//! |---|---|
//! | `rax` | syscall number on entry, signed result on return |
//! | `rdi` | argument 0 |
//! | `rsi` | argument 1 |
//! | `rdx` | argument 2 |
//! | `r10` | argument 3 |
//!
//! The kernel preserves user registers other than `rax`. Non-negative results
//! are success values. Negative results are [`KernelError`] codes.

#![no_std]

/// Version of the userland ABI described by this crate.
pub const ABI_VERSION: u16 = 1;
/// Interrupt vector used by the initial bring-up ABI.
pub const SYSCALL_VECTOR: u8 = 0x80;
/// Size of one user page and of the kernel's mapping granularity.
pub const PAGE_SIZE: u64 = 4096;
/// Exclusive upper bound of the low canonical user address space.
pub const USER_SPACE_LIMIT: u64 = 0x0000_8000_0000_0000;

/// Standard output descriptor.
pub const STDOUT_FD: u32 = 1;
/// Standard error descriptor.
pub const STDERR_FD: u32 = 2;

/// Typed syscall identifiers accepted by the initial VelaOS ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum SyscallId {
    Exit = 1,
    Write = 2,
    Yield = 3,
    GetPid = 4,
}

impl SyscallId {
    /// Wire value placed in `rax` on syscall entry.
    pub const fn number(self) -> u64 {
        self as u64
    }

    /// Decode a raw syscall number. Unknown values are rejected instead of
    /// silently aliasing a supported operation.
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            1 => Some(Self::Exit),
            2 => Some(Self::Write),
            3 => Some(Self::Yield),
            4 => Some(Self::GetPid),
            _ => None,
        }
    }
}

/// Neutral internal error type shared by the ABI helpers and the future
/// kernel syscall dispatcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelError {
    InvalidArgument,
    BadHandle,
    AccessDenied,
    NoMemory,
    NotFound,
    AlreadyExists,
    WouldBlock,
    TimedOut,
    NotSupported,
    Fault,
    Io,
    NoSpace,
    NameTooLong,
    Busy,
    NoSuchProcess,
    Overflow,
    /// Unknown negative value returned by a future kernel. Keeping it visible
    /// is safer than treating an unknown failure as success.
    Unknown(i64),
}

impl KernelError {
    /// Signed value returned in `rax` on failure.
    pub const fn code(self) -> i64 {
        match self {
            Self::InvalidArgument => -1,
            Self::BadHandle => -2,
            Self::AccessDenied => -3,
            Self::NoMemory => -4,
            Self::NotFound => -5,
            Self::AlreadyExists => -6,
            Self::WouldBlock => -7,
            Self::TimedOut => -8,
            Self::NotSupported => -9,
            Self::Fault => -10,
            Self::Io => -11,
            Self::NoSpace => -12,
            Self::NameTooLong => -13,
            Self::Busy => -14,
            Self::NoSuchProcess => -15,
            Self::Overflow => -16,
            Self::Unknown(value) => value,
        }
    }

    /// Decode a negative wire value. Non-negative values are not errors.
    pub const fn from_code(code: i64) -> Option<Self> {
        if code >= 0 {
            return None;
        }
        Some(match code {
            -1 => Self::InvalidArgument,
            -2 => Self::BadHandle,
            -3 => Self::AccessDenied,
            -4 => Self::NoMemory,
            -5 => Self::NotFound,
            -6 => Self::AlreadyExists,
            -7 => Self::WouldBlock,
            -8 => Self::TimedOut,
            -9 => Self::NotSupported,
            -10 => Self::Fault,
            -11 => Self::Io,
            -12 => Self::NoSpace,
            -13 => Self::NameTooLong,
            -14 => Self::Busy,
            -15 => Self::NoSuchProcess,
            -16 => Self::Overflow,
            other => Self::Unknown(other),
        })
    }

    /// Decode the signed result returned by a syscall.
    pub const fn decode(raw: i64) -> Result<u64, Self> {
        if raw >= 0 {
            Ok(raw as u64)
        } else {
            match Self::from_code(raw) {
                Some(error) => Err(error),
                None => Err(Self::Unknown(raw)),
            }
        }
    }
}

/// Errors detected by pure user-mapping validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingError {
    NotPageAligned,
    Empty,
    Overflow,
    NonCanonical,
    OutsideUserSpace,
    InvalidProtection,
    WxViolation,
}

/// Protection bits stored with a user mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Prot(u8);

impl Prot {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const EXECUTE: Self = Self(1 << 2);
    pub const READ_WRITE: Self = Self(Self::READ.0 | Self::WRITE.0);
    pub const READ_EXECUTE: Self = Self(Self::READ.0 | Self::EXECUTE.0);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn from_bits(bits: u8) -> Option<Self> {
        // Preserve unknown bits so `validate()` can reject them explicitly
        // instead of silently dropping an invalid protection request.
        Some(Self(bits))
    }

    pub const fn contains(self, required: Self) -> bool {
        self.0 & required.0 == required.0
    }

    /// Validate a mapping protection under VelaOS W^X rules.
    pub const fn validate(self) -> Result<(), MappingError> {
        if self.0 & !0x7 != 0 || self.0 & Self::READ.0 == 0 {
            return Err(MappingError::InvalidProtection);
        }
        if self.0 & Self::WRITE.0 != 0 && self.0 & Self::EXECUTE.0 != 0 {
            return Err(MappingError::WxViolation);
        }
        Ok(())
    }
}

/// Access type checked for a user buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Page-aligned user mapping registered with a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserMapping {
    pub start: u64,
    pub len: u64,
    pub prot: Prot,
}

impl UserMapping {
    /// Validate a mapping range and its protection.
    pub const fn new(start: u64, len: u64, prot: Prot) -> Result<Self, MappingError> {
        if start % PAGE_SIZE != 0 || len % PAGE_SIZE != 0 {
            return Err(MappingError::NotPageAligned);
        }
        if len == 0 {
            return Err(MappingError::Empty);
        }
        let end = match start.checked_add(len) {
            Some(end) => end,
            None => return Err(MappingError::Overflow),
        };
        if start >= USER_SPACE_LIMIT || end > USER_SPACE_LIMIT {
            return Err(MappingError::OutsideUserSpace);
        }
        if !is_canonical(start) || !is_canonical(end - 1) {
            return Err(MappingError::NonCanonical);
        }
        if let Err(error) = prot.validate() {
            return Err(error);
        }
        Ok(Self { start, len, prot })
    }

    pub const fn end(self) -> u64 {
        self.start + self.len
    }

    pub const fn contains_address(self, address: u64) -> bool {
        address >= self.start && address < self.end()
    }

    pub const fn allows(self, access: Access) -> bool {
        match access {
            Access::Read => self.prot.contains(Prot::READ),
            Access::Write => self.prot.contains(Prot::WRITE),
        }
    }
}

/// True when `address` is canonical for 48-bit four-level paging.
pub const fn is_canonical(address: u64) -> bool {
    let upper = address >> 48;
    let sign = (address >> 47) & 1;
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xFFFF
    }
}

/// True when an address belongs to the low canonical user half.
pub const fn is_user_address(address: u64) -> bool {
    address < USER_SPACE_LIMIT
}

/// Validate a user buffer against a fixed slice of mappings.
///
/// Zero-length buffers always succeed, matching typical syscall semantics
/// where an ignored pointer can be null. Non-empty buffers must be entirely
/// covered by mappings with the required access. A gap is reported as
/// [`KernelError::Fault`], while a mapped page missing write access is
/// reported as [`KernelError::AccessDenied`].
pub fn validate_buffer(
    address: u64,
    len: u64,
    access: Access,
    mappings: &[UserMapping],
) -> Result<(), KernelError> {
    if len == 0 {
        return Ok(());
    }
    let end = address.checked_add(len).ok_or(KernelError::Fault)?;
    if address == 0 || !is_user_address(address) || !is_user_address(end - 1) {
        return Err(KernelError::Fault);
    }
    let mut cursor = address;
    while cursor < end {
        let mut next = cursor;
        let mut covering = None;
        for mapping in mappings {
            if mapping.contains_address(cursor) {
                if next < mapping.end() {
                    next = mapping.end().min(end);
                    covering = Some(*mapping);
                }
            }
        }
        let Some(mapping) = covering else {
            return Err(KernelError::Fault);
        };
        if !mapping.allows(access) {
            return Err(KernelError::AccessDenied);
        }
        cursor = next;
    }
    Ok(())
}

/// Safe byte source used by ABI validation helpers. Implementations may read
/// already-validated user memory through a kernel copy routine or a test
/// buffer without exposing raw pointer dereferences in this crate.
pub trait UserByteReader {
    fn read_byte(&self, address: u64) -> Option<u8>;
}

/// Validate a NUL-terminated user string within the supplied mappings and
/// through a caller-supplied safe byte source.
pub fn validate_c_string<R: UserByteReader + ?Sized>(
    address: u64,
    max_len: u64,
    mappings: &[UserMapping],
    reader: &R,
) -> Result<u64, KernelError> {
    if address == 0 || max_len == 0 || !is_user_address(address) {
        return Err(KernelError::Fault);
    }
    let limit = address.checked_add(max_len).ok_or(KernelError::Fault)?;
    let mut cursor = address;
    while cursor < limit {
        let mapping = mappings
            .iter()
            .copied()
            .find(|mapping| mapping.contains_address(cursor))
            .ok_or(KernelError::Fault)?;
        if !mapping.allows(Access::Read) {
            return Err(KernelError::AccessDenied);
        }
        let byte = reader.read_byte(cursor).ok_or(KernelError::Fault)?;
        if byte == 0 {
            return Ok(cursor - address);
        }
        cursor += 1;
    }
    Err(KernelError::NameTooLong)
}
