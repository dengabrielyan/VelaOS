//! EFI status codes.
//!
//! `EFI_STATUS` is `UINTN` on the UEFI ABI (64-bit here). The most significant
//! bit is set for errors; values without it are success or warning codes.

/// UEFI `EFI_STATUS` (`UINTN` on x86_64).
pub type Status = usize;

/// The error bit of an `EFI_STATUS` value.
pub const EFI_ERROR_BIT: Status = 1 << 63;

/// `EFI_SUCCESS`.
pub const EFI_SUCCESS: Status = 0;

// Error codes (`EFI_ERROR_BIT | code`).
pub const EFI_LOAD_ERROR: Status = EFI_ERROR_BIT | 1;
pub const EFI_INVALID_PARAMETER: Status = EFI_ERROR_BIT | 2;
pub const EFI_UNSUPPORTED: Status = EFI_ERROR_BIT | 3;
pub const EFI_BAD_BUFFER_SIZE: Status = EFI_ERROR_BIT | 4;
pub const EFI_BUFFER_TOO_SMALL: Status = EFI_ERROR_BIT | 5;
pub const EFI_NOT_READY: Status = EFI_ERROR_BIT | 6;
pub const EFI_DEVICE_ERROR: Status = EFI_ERROR_BIT | 7;
pub const EFI_WRITE_PROTECTED: Status = EFI_ERROR_BIT | 8;
pub const EFI_OUT_OF_RESOURCES: Status = EFI_ERROR_BIT | 9;
pub const EFI_VOLUME_CORRUPTED: Status = EFI_ERROR_BIT | 10;
pub const EFI_VOLUME_FULL: Status = EFI_ERROR_BIT | 11;
pub const EFI_NO_MEDIA: Status = EFI_ERROR_BIT | 12;
pub const EFI_MEDIA_CHANGED: Status = EFI_ERROR_BIT | 13;
pub const EFI_NOT_FOUND: Status = EFI_ERROR_BIT | 14;
pub const EFI_ACCESS_DENIED: Status = EFI_ERROR_BIT | 15;
pub const EFI_NO_RESPONSE: Status = EFI_ERROR_BIT | 16;
pub const EFI_NO_MAPPING: Status = EFI_ERROR_BIT | 17;
pub const EFI_TIMEOUT: Status = EFI_ERROR_BIT | 18;
pub const EFI_NOT_STARTED: Status = EFI_ERROR_BIT | 19;
pub const EFI_ALREADY_STARTED: Status = EFI_ERROR_BIT | 20;
pub const EFI_ABORTED: Status = EFI_ERROR_BIT | 21;
pub const EFI_ICMP_ERROR: Status = EFI_ERROR_BIT | 22;
pub const EFI_TFTP_ERROR: Status = EFI_ERROR_BIT | 23;
pub const EFI_PROTOCOL_ERROR: Status = EFI_ERROR_BIT | 24;
pub const EFI_INCOMPATIBLE_VERSION: Status = EFI_ERROR_BIT | 25;
pub const EFI_SECURITY_VIOLATION: Status = EFI_ERROR_BIT | 26;
pub const EFI_CRC_ERROR: Status = EFI_ERROR_BIT | 27;
pub const EFI_END_OF_TABLE: Status = EFI_ERROR_BIT | 28;
pub const EFI_END_OF_FILE: Status = EFI_ERROR_BIT | 31;
pub const EFI_END_OF_MEDIA: Status = EFI_ERROR_BIT | 32;
pub const EFI_INVALID_LANGUAGE: Status = EFI_ERROR_BIT | 33;
pub const EFI_COMPROMISED_DATA: Status = EFI_ERROR_BIT | 34;
pub const EFI_IP_ADDRESS_CONFLICT: Status = EFI_ERROR_BIT | 35;
pub const EFI_HTTP_ERROR: Status = EFI_ERROR_BIT | 36;

// Warning codes (non-zero, error bit clear).
pub const EFI_WARN_UNKNOWN_GLYPH: Status = 1;
pub const EFI_WARN_DELETE_FAILURE: Status = 2;
pub const EFI_WARN_WRITE_FAILURE: Status = 3;
pub const EFI_WARN_BUFFER_TOO_SMALL: Status = 4;
pub const EFI_WARN_STALE_DATA: Status = 5;
pub const EFI_WARN_FILE_SYSTEM: Status = 6;
pub const EFI_WARN_RESET_REQUIRED: Status = 7;

/// UEFI `EFI_ERROR(Status)` macro: true when the error bit is set.
#[inline]
pub const fn efi_error(status: Status) -> bool {
    status & EFI_ERROR_BIT != 0
}

/// True for a warning (non-zero status without the error bit).
#[inline]
pub const fn efi_warning(status: Status) -> bool {
    status != EFI_SUCCESS && !efi_error(status)
}

/// The error/warning code with the error bit stripped.
#[inline]
pub const fn efi_code(status: Status) -> Status {
    status & !EFI_ERROR_BIT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_bit_distinguishes_errors_from_success_and_warnings() {
        assert!(!efi_error(EFI_SUCCESS));
        assert!(efi_error(EFI_NOT_FOUND));
        assert!(efi_error(EFI_DEVICE_ERROR));
        assert!(!efi_error(EFI_WARN_UNKNOWN_GLYPH));
        assert!(efi_warning(EFI_WARN_UNKNOWN_GLYPH));
        assert!(!efi_warning(EFI_SUCCESS));
        assert!(!efi_warning(EFI_ABORTED));
    }

    #[test]
    fn code_strips_the_error_bit() {
        assert_eq!(efi_code(EFI_NOT_FOUND), 14);
        assert_eq!(efi_code(EFI_SUCCESS), 0);
        assert_eq!(efi_code(EFI_WARN_STALE_DATA), 5);
    }
}
