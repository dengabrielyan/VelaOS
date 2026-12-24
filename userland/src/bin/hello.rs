// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

#![no_std]
#![no_main]

use vela_userland::{exit, write_all, STDOUT_FD};

vela_userland::entry!(user_main);

fn user_main() -> ! {
    let message = b"hello from VelaOS userland\n";
    if write_all(STDOUT_FD, message).is_ok() {
        exit(0)
    } else {
        exit(1)
    }
}
