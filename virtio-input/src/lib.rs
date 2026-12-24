// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS `no_std` modern-PCI virtio-input absolute pointer driver.
//!
//! This crate implements a polling split-virtqueue driver for a virtio-input
//! tablet exposing `ABS_X`/`ABS_Y`.  Polling belongs to an input worker:
//! `VirtioInput::poll_into` publishes decoded events into the bounded
//! `rustos-drivers` producer -> dispatcher ring, so GUI must not poll the
//! device.  It intentionally skips keyboards and relative mice, uses only
//! local RustOS crates, and works after UEFI `ExitBootServices`.
//!
//! ```no_run
//! # use rustos_virtio_input::{DmaRegion, IdentityMmio, VirtioInput};
//! # fn example(dma: DmaRegion) {
//! let mapper = IdentityMmio;
//! match VirtioInput::probe(&mapper, 1024, 768, 16, dma) {
//!     Ok(Some(tablet)) => { let _ = tablet; /* use tablet and suppress PS/2 */ }
//!     Ok(None) => { /* no tablet: keep the PS/2 path */ }
//!     Err(error) => { let _ = error; /* init failed: keep PS/2 */ }
//! }
//! # }
//! ```

#![no_std]

#[cfg(test)]
extern crate std;

mod device;
mod error;
mod event;
mod pci;
mod queue;

pub use device::{
    DeviceInfo, Discovery, DriverStats, IdentityMmio, MmioMapper, PollEnqueueOutcome,
    PollOutcome, VirtioInput,
};
pub use error::Error;
pub use event::{
    AxisCalibration, Buttons, DecoderStats, PointerDecoder, PointerEvent, PointerPacket,
    RawInputEvent, ABS_X, ABS_Y, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, EV_ABS, EV_KEY, EV_REL, EV_SYN,
    REL_WHEEL, SYN_DROPPED, SYN_REPORT,
};
pub use pci::{PciAddress, PCI_COMMAND_BUS_MASTER, PCI_COMMAND_MEMORY};
pub use queue::{DmaRegion, DMA_REGION_SIZE};

#[inline]
pub(crate) fn memory_fence() {
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}
