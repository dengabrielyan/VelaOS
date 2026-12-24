// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS native USB stack.
//!
//! `no_std` crate containing vendor-neutral PCI xHCI discovery, controller and
//! ring management, descriptor parsing, HID input decoding and the minimal UVC
//! class-control/streaming transport. Hardware I/O lives behind raw MMIO/DMA
//! regions supplied by the kernel adapter (`kernel-v3/src/usb.rs`).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(test)]
extern crate std;

pub mod descriptor;
pub mod dma;
pub mod error;
pub mod hid;
pub mod pci;
pub mod uvc;
pub mod xhci;

pub use dma::{DmaArena, DmaBlock, DmaRegion, DMA_ALIGN, DMA_PAGE_SIZE, DMA_REGION_SIZE};
pub use error::{Result, UsbError};
pub use pci::{PciAddress, XhciPciDevice};
pub use xhci::{ControllerInfo, DeviceInfo, EnumerationError, HidEvent, XhciController};

#[inline]
pub(crate) fn memory_fence() {
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}
