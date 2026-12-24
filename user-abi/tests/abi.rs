// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

use vela_user_abi::{
    is_canonical, is_user_address, validate_buffer, validate_c_string, Access, KernelError,
    MappingError, Prot, SyscallId, UserByteReader, UserMapping, ABI_VERSION, PAGE_SIZE, STDOUT_FD,
    SYSCALL_VECTOR, USER_SPACE_LIMIT,
};

#[test]
fn syscall_ids_round_trip_and_reject_unknown_numbers() {
    assert_eq!(ABI_VERSION, 1);
    assert_eq!(SYSCALL_VECTOR, 0x80);
    assert_eq!(STDOUT_FD, 1);
    for id in [
        SyscallId::Exit,
        SyscallId::Write,
        SyscallId::Yield,
        SyscallId::GetPid,
    ] {
        assert_eq!(SyscallId::from_number(id.number()), Some(id));
    }
    assert_eq!(SyscallId::from_number(0), None);
    assert_eq!(SyscallId::from_number(999), None);
}

#[test]
fn error_codes_are_negative_unique_and_decode_safely() {
    let errors = [
        KernelError::InvalidArgument,
        KernelError::BadHandle,
        KernelError::AccessDenied,
        KernelError::NoMemory,
        KernelError::NotFound,
        KernelError::AlreadyExists,
        KernelError::WouldBlock,
        KernelError::TimedOut,
        KernelError::NotSupported,
        KernelError::Fault,
        KernelError::Io,
        KernelError::NoSpace,
        KernelError::NameTooLong,
        KernelError::Busy,
        KernelError::NoSuchProcess,
        KernelError::Overflow,
    ];
    let mut codes = [0i64; 16];
    for (index, error) in errors.into_iter().enumerate() {
        let code = error.code();
        assert!(code < 0);
        assert_eq!(KernelError::from_code(code), Some(error));
        assert_eq!(KernelError::decode(code), Err(error));
        assert!(!codes[..index].contains(&code));
        codes[index] = code;
    }
    assert_eq!(KernelError::decode(0), Ok(0));
    assert_eq!(KernelError::decode(42), Ok(42));
    assert_eq!(
        KernelError::from_code(-999),
        Some(KernelError::Unknown(-999))
    );
}

#[test]
fn mapping_validation_rejects_alignment_and_wx_violations() {
    assert_eq!(
        UserMapping::new(1, PAGE_SIZE, Prot::READ),
        Err(MappingError::NotPageAligned)
    );
    assert_eq!(
        UserMapping::new(PAGE_SIZE, 0, Prot::READ),
        Err(MappingError::Empty)
    );
    assert_eq!(
        UserMapping::new(USER_SPACE_LIMIT, PAGE_SIZE, Prot::READ),
        Err(MappingError::OutsideUserSpace)
    );
    assert_eq!(
        UserMapping::new(PAGE_SIZE, PAGE_SIZE, Prot::from_bits(0x80).unwrap()),
        Err(MappingError::InvalidProtection)
    );
    assert_eq!(
        UserMapping::new(
            PAGE_SIZE,
            PAGE_SIZE,
            Prot::from_bits(Prot::READ.bits() | Prot::WRITE.bits() | Prot::EXECUTE.bits())
                .unwrap(),
        ),
        Err(MappingError::WxViolation)
    );
    assert!(UserMapping::new(0x1000, PAGE_SIZE, Prot::READ_EXECUTE).is_ok());
    assert!(UserMapping::new(0x2000, PAGE_SIZE, Prot::READ_WRITE).is_ok());
}

#[test]
fn canonical_and_user_half_checks_are_exact() {
    assert!(is_canonical(0));
    assert!(is_canonical(0x0000_7fff_ffff_ffff));
    assert!(is_canonical(0xffff_8000_0000_0000));
    assert!(!is_canonical(0x0000_8000_0000_0000));
    assert!(!is_canonical(0x0001_0000_0000_0000));
    assert!(is_user_address(0x0000_7fff_ffff_ffff));
    assert!(!is_user_address(USER_SPACE_LIMIT));
    assert!(!is_user_address(0xffff_8000_0000_0000));
}

#[test]
fn buffer_validation_checks_zero_length_null_gaps_and_permissions() {
    let read_only = UserMapping::new(0x1000, 0x2000, Prot::READ).unwrap();
    let rw = UserMapping::new(0x3000, 0x2000, Prot::READ_WRITE).unwrap();
    let mappings = [read_only, rw];

    assert_eq!(validate_buffer(0, 0, Access::Write, &mappings), Ok(()));
    assert_eq!(
        validate_buffer(0, 1, Access::Read, &mappings),
        Err(KernelError::Fault)
    );
    assert_eq!(
        validate_buffer(0x1000, 0x4000, Access::Read, &mappings),
        Ok(())
    );
    assert_eq!(
        validate_buffer(0x1000, 0x2000, Access::Write, &mappings),
        Err(KernelError::AccessDenied)
    );
    assert_eq!(
        validate_buffer(0x3000, 0x2000, Access::Write, &mappings),
        Ok(())
    );
    assert_eq!(
        validate_buffer(0x5000, 0x1000, Access::Read, &mappings),
        Err(KernelError::Fault)
    );
    assert_eq!(
        validate_buffer(u64::MAX, 2, Access::Read, &mappings),
        Err(KernelError::Fault)
    );
    assert_eq!(
        validate_buffer(USER_SPACE_LIMIT - 1, 2, Access::Read, &mappings),
        Err(KernelError::Fault)
    );
}

#[test]
fn c_string_validation_is_bounded_and_checks_read_access() {
    struct Bytes {
        base: u64,
        data: &'static [u8],
    }
    impl UserByteReader for Bytes {
        fn read_byte(&self, address: u64) -> Option<u8> {
            let offset: usize = address.checked_sub(self.base)?.try_into().ok()?;
            self.data.get(offset).copied()
        }
    }
    let base = 0x1000u64;
    let mapping = UserMapping::new(base, PAGE_SIZE, Prot::READ).unwrap();
    let bytes = Bytes {
        base,
        data: b"ok\0",
    };
    assert_eq!(validate_c_string(base, 16, &[mapping], &bytes), Ok(2));
    assert_eq!(
        validate_c_string(base, 16, &[], &bytes),
        Err(KernelError::Fault)
    );
    assert_eq!(
        validate_c_string(base, 2, &[mapping], &bytes),
        Err(KernelError::NameTooLong)
    );
    assert_eq!(
        validate_c_string(0, 16, &[mapping], &bytes),
        Err(KernelError::Fault)
    );
}
