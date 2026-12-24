// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS WLAN subsystem core (`no_std`, host-testable).
//!
//! Layers:
//! * [`ids`] — source-backed PCI/USB controller IDs, capabilities and
//!   firmware-family metadata;
//! * [`pci`] / [`usb`] — pure config/descriptor parsers; no port I/O;
//! * [`driver`] — native Intel AX200 reset/MAC-init/RF-kill/context-info DMA
//!   bring-up through explicit [`driver::MmioBus`] and
//!   [`driver::DmaAllocator`] seams;
//! * inventory — bounded inventory of recognised WLAN functions;
//! * control — discovery/scan/connect state machine, bounded scan table
//!   and honest hardware availability; protected networks never collect
//!   credentials;
//! * [`properties`] — system-properties network model that keeps guest
//!   Ethernet (including Ethernet carried over the host's Wi-Fi uplink)
//!   strictly separate from WLAN;
//! * [`virtual_model`] — deterministic synthetic AX200/DMA/USB fixtures and
//!   the QEMU-safe selftest;
//! * `driver_contract` (feature `drivers`) — registration table for
//!   `rustos-drivers`.
//!
//! Safety boundary: this crate never opens a physical device, scans for
//! networks, stores credentials or connects to a network. The AX200 driver
//! is a bring-up core and explicitly reports `association_ready() == false`.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod capabilities;
pub mod control;
pub mod driver;
pub mod ids;
pub mod inventory;
pub mod pci;
pub mod properties;
pub mod usb;
pub mod virtual_model;

#[cfg(feature = "drivers")]
pub mod driver_contract;

pub use capabilities::{
    BandSet, BluetoothSupport, FirmwareRequirement, WifiStandards, WlanCapabilities,
    WlanInterfaceKind,
};
pub use control::{
    Band, BssEntry, ConnectProgress, ConnectState, ControlAvailability, ControlBackend,
    ControlError, DiscoveryState, MAX_SCAN_RESULTS, SSID_MAX, ScanProgress, ScanState, ScanTable,
    Security, Ssid, UnavailableReason, WlanController, WlanLinkSnapshot, control_availability,
};
pub use driver::{
    AX200_FIRMWARE_REQUEST, Ax200Driver, BootQueues, DmaAllocator, DmaBlock, FirmwareImage,
    FirmwareRequest, FirmwareSection, FirmwareStatus, MmioBus, WlanError, WlanState,
};
pub use ids::{
    BusKind, ChipId, SUPPORTED_CHIP_IDS, SupportLevel, WlanChip, WlanFamily, lookup_chip,
    lookup_pci, lookup_usb,
};
pub use inventory::{MAX_WLAN_DEVICES, WlanDeviceInfo, WlanInventory, WlanLocation};
pub use pci::{
    PciAddress, PciBar, PciCapabilities, PciClassKind, PciConfig, PciWlanInfo, PcieLink, PcieSpeed,
    is_wlan_pci_class, parse_wlan_pci,
};
pub use properties::{
    EthernetCarrier, EthernetProperty, NetworkProperties, PropertyRow, PropertySection,
    WlanAdapterProperty, WlanLinkProperty,
};
pub use usb::{
    UsbConfigDescriptor, UsbDeviceDescriptor, UsbEndpoint, UsbInterfaceInfo, UsbWlanInfo,
    is_wlan_usb_class, parse_device_descriptor, parse_wlan_usb,
};
pub use virtual_model::{
    VIRTUAL_OPEN_SSID, VirtualSelftest, VirtualWlanBackend, synthetic_control_snapshot,
    synthetic_scan_entries, synthetic_selftest, virtual_ax200_inventory,
};
