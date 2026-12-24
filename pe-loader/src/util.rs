//! Bounds-checked little-endian readers.

use crate::error::PeError;

/// Return `data[offset..offset + len]`, checking both arithmetic and bounds.
pub(crate) fn range(data: &[u8], offset: usize, len: usize) -> Result<&[u8], PeError> {
    let end = offset.checked_add(len).ok_or(PeError::IntegerOverflow)?;
    data.get(offset..end).ok_or(PeError::Truncated)
}

pub(crate) fn read_u16(data: &[u8], offset: usize) -> Result<u16, PeError> {
    let bytes = range(data, offset, 2)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

pub(crate) fn read_u32(data: &[u8], offset: usize) -> Result<u32, PeError> {
    let bytes = range(data, offset, 4)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub(crate) fn read_u64(data: &[u8], offset: usize) -> Result<u64, PeError> {
    let bytes = range(data, offset, 8)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// Read a NUL-terminated byte string starting at `offset`.
///
/// At most `max` bytes are examined. The returned slice does not include the
/// terminator. An unterminated string is an error, never a panic.
pub(crate) fn cstr(data: &[u8], offset: usize, max: usize) -> Result<&[u8], PeError> {
    let tail = data.get(offset..).ok_or(PeError::Truncated)?;
    let limit = core::cmp::min(tail.len(), max);
    for (index, &byte) in tail[..limit].iter().enumerate() {
        if byte == 0 {
            return Ok(&tail[..index]);
        }
    }
    Err(PeError::CStringTooLong)
}
