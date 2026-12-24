// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Versioned RustOS driver contract.
//!
//! This crate is `no_std`, allocation-free and host-testable. It defines:
//!
//! * bus- and CPU-vendor-independent hardware identity ([`HardwareId`]);
//! * declarative matching by PCI vendor/device IDs, PCI/USB classes and ACPI
//!   hardware IDs ([`MatchRule`]);
//! * typed resources: MMIO windows, I/O ports, IRQs and DMA constraints/regions
//!   ([`Resource`], [`ResourceSet`]);
//! * the versioned driver table and `probe -> start -> poll -> stop` lifecycle
//!   ([`Driver`], [`DRIVER_CONTRACT_VERSION`]);
//! * a bounded registry with explicit device states, errors, fallback and
//!   allocation-free diagnostic enumeration ([`Registry`]);
//! * pure ACPI RSDP/RSDT/XSDT validation and bounded AML `_HID` extraction
//!   helpers used by the kernel adapter ([`acpi`]).
//!
//! The crate never talks to hardware and never inspects the CPU brand. The
//! kernel (`kernel-v3/src/drivers.rs`) performs port-I/O/MMIO discovery and
//! supplies results to this contract.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod acpi;
pub mod bounded;
pub mod driver;
pub mod error;
pub mod ids;
pub mod input;
pub mod matching;
pub mod registry;
pub mod resource;

pub use driver::{
    DRIVER_CONTRACT_NAME, DRIVER_CONTRACT_VERSION, Driver, DriverDescriptor, DriverKind,
};
pub use bounded::{
    AtomicWake, Channel, Consumer, DrainOutcome, Producer, QueueError, QueueState, WakeSignal,
    WORKER_QUEUE_VERSION,
};
pub use error::{DriverError, ErrorStage, Failure};
pub use ids::{
    AcpiHid, AcpiId, Bus, HardwareId, PciAddress, PciClass, PciId, PlatformId, UsbId,
};
pub use input::{
    DEFAULT_INPUT_BUDGET, INPUT_BUTTON_LEFT, INPUT_BUTTON_MIDDLE, INPUT_BUTTON_RIGHT,
    INPUT_CONTRACT_VERSION, InputChannel, InputCompletion, InputConsumer, InputDeviceId, InputEvent,
    InputEventKind, InputKey, InputProducer, InputSink, InputSource,
};
pub use matching::{MatchRule, best_match_score};
pub use registry::{
    BindSummary, DeviceCounts, DeviceRecord, DeviceState, MAX_DEVICES, MAX_DRIVERS,
    PollSummary, Registry, StopSummary,
};
pub use resource::{IrqTrigger, MAX_RESOURCES, Resource, ResourceSet};
