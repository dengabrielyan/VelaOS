// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

use vela_user_abi::KernelError;
use vela_userland::{eprint, print, write, write_all, write_str, STDOUT_FD};

#[test]
fn empty_slices_never_enter_kernel() {
    assert_eq!(write(STDOUT_FD, b""), Ok(0));
    assert_eq!(write_all(STDOUT_FD, b""), Ok(0));
    assert_eq!(write_str(STDOUT_FD, ""), Ok(0));
    assert_eq!(print(""), Ok(0));
    assert_eq!(eprint(""), Ok(0));
}

#[test]
fn decode_helper_distinguishes_success_and_negative_codes() {
    assert_eq!(KernelError::decode(0), Ok(0));
    assert_eq!(KernelError::decode(17), Ok(17));
    assert_eq!(
        KernelError::decode(KernelError::Fault.code()),
        Err(KernelError::Fault)
    );
}
