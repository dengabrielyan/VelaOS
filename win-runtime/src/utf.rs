//! UTF-8 / UTF-16 conversion helpers for Win32 string APIs.

use crate::error::{ERROR_INSUFFICIENT_BUFFER, ERROR_NO_UNICODE_TRANSLATION, WinResult};

/// Convert valid UTF-8 bytes to UTF-16 code units.
///
/// Returns the number of units written. Fails with `ERROR_INSUFFICIENT_BUFFER`
/// if `out` is too small and `ERROR_NO_UNICODE_TRANSLATION` for invalid UTF-8.
pub fn utf8_to_utf16(input: &[u8], out: &mut [u16]) -> WinResult<usize> {
    let text = core::str::from_utf8(input).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?;
    let mut len = 0usize;
    for ch in text.chars() {
        let mut encoded = [0u16; 2];
        let units = ch.encode_utf16(&mut encoded);
        if len + units.len() > out.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        out[len..len + units.len()].copy_from_slice(units);
        len += units.len();
    }
    Ok(len)
}

/// Number of UTF-16 code units required for valid UTF-8 bytes.
pub fn utf16_len(input: &[u8]) -> WinResult<usize> {
    let text = core::str::from_utf8(input).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?;
    Ok(text.encode_utf16().count())
}

/// Convert UTF-16 code units to strict UTF-8.
///
/// Surrogate pairs are combined; unpaired surrogates fail with
/// `ERROR_NO_UNICODE_TRANSLATION`.
pub fn utf16_to_utf8(input: &[u16], out: &mut [u8]) -> WinResult<usize> {
    let mut len = 0usize;
    let mut index = 0usize;
    while index < input.len() {
        let unit = input[index];
        let scalar = if (0xD800..=0xDBFF).contains(&unit) {
            let low = *input
                .get(index + 1)
                .ok_or(ERROR_NO_UNICODE_TRANSLATION)?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(ERROR_NO_UNICODE_TRANSLATION);
            }
            index += 2;
            0x1_0000
                + (((unit - 0xD800) as u32) << 10)
                + ((low - 0xDC00) as u32)
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            return Err(ERROR_NO_UNICODE_TRANSLATION);
        } else {
            index += 1;
            unit as u32
        };
        let ch = char::from_u32(scalar).ok_or(ERROR_NO_UNICODE_TRANSLATION)?;
        let mut encoded = [0u8; 4];
        let bytes = ch.encode_utf8(&mut encoded).as_bytes();
        if len + bytes.len() > out.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        out[len..len + bytes.len()].copy_from_slice(bytes);
        len += bytes.len();
    }
    Ok(len)
}

/// Byte length of the strict UTF-8 encoding of `input`.
pub fn utf16_utf8_len(input: &[u16]) -> WinResult<usize> {
    let mut scratch = [0u8; 4];
    let mut len = 0usize;
    let mut index = 0usize;
    while index < input.len() {
        let unit = input[index];
        let scalar = if (0xD800..=0xDBFF).contains(&unit) {
            let low = *input
                .get(index + 1)
                .ok_or(ERROR_NO_UNICODE_TRANSLATION)?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(ERROR_NO_UNICODE_TRANSLATION);
            }
            index += 2;
            0x1_0000
                + (((unit - 0xD800) as u32) << 10)
                + ((low - 0xDC00) as u32)
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            return Err(ERROR_NO_UNICODE_TRANSLATION);
        } else {
            index += 1;
            unit as u32
        };
        let ch = char::from_u32(scalar).ok_or(ERROR_NO_UNICODE_TRANSLATION)?;
        len += ch.encode_utf8(&mut scratch).len();
    }
    Ok(len)
}
