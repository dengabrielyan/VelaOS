//! PE import/export name resolution.

use crate::kernel32::{ExitProcess, GetLastError, GetStdHandle, SetLastError, WriteFile};

/// Resolves one PE import to the address of a shim function.
///
/// `dll` is matched case-insensitively against `kernel32.dll` or `kernel32`
/// (the extension is optional, as on Windows). `func` is matched exactly and
/// case-sensitively, like the PE import table. Trailing NUL bytes are
/// tolerated on both names, in case the caller passes a string-table entry
/// with its terminator.
///
/// Returns `None` for an unknown DLL or an unknown function.
#[must_use]
pub fn resolve_import(dll: &[u8], func: &[u8]) -> Option<*const ()> {
    let dll = trim_trailing_nuls(dll);
    if !(eq_ascii_ignore_case(dll, b"kernel32.dll") || eq_ascii_ignore_case(dll, b"kernel32")) {
        return None;
    }
    resolve_export(func)
}

/// Resolves a `kernel32` function name exported by the shim.
///
/// Matching is exact and case-sensitive; trailing NUL bytes are ignored.
#[must_use]
pub fn resolve_export(func: &[u8]) -> Option<*const ()> {
    let func = trim_trailing_nuls(func);
    let address: *const () = if func == b"GetStdHandle" {
        GetStdHandle as *const ()
    } else if func == b"WriteFile" {
        WriteFile as *const ()
    } else if func == b"ExitProcess" {
        ExitProcess as *const ()
    } else if func == b"GetLastError" {
        GetLastError as *const ()
    } else if func == b"SetLastError" {
        SetLastError as *const ()
    } else {
        return None;
    };
    Some(address)
}

/// Strips trailing NUL bytes from a PE name slice.
fn trim_trailing_nuls(mut bytes: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = bytes {
        bytes = rest;
    }
    bytes
}

/// ASCII-only case-insensitive comparison.
fn eq_ascii_ignore_case(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}
