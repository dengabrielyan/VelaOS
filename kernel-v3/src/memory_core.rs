// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Shared frame allocator and page tables used by the kernel and process VM.
#![cfg_attr(not(test), no_std)]

pub mod frame;
pub mod paging;
