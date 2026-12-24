// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS device discovery and driver registry adapter (contract v1).
//!
//! This module is the only machine-specific part of the driver contract:
//!
//! * it enumerates PCI functions through mechanism #1 (`0xCF8/0xCFC`) and
//!   decodes IDs, class tuples, BAR resources and IRQ lines;
//! * it locates ACPI RSDP/RSDT/XSDT tables in identity-mapped low memory,
//!   validates checksums and extracts constant `_HID` IDs from DSDT/SSDT AML;
//! * it registers built-in adapters over the existing input, storage, network
//!   and audio/capture paths, then runs the versioned registry lifecycle
//!   (`probe -> start -> poll -> stop`);
//! * it prints allocation-free diagnostics to COM1.
//!
//! Matching uses bus/class/vendor/device/ACPI identifiers only. The CPU vendor
//! (`GenuineIntel` vs `AuthenticAMD`) is never consulted.
//!
//! Adapters are intentionally labelled `Adapter`: their `start` records that
//! the owning subsystem path is attached; actual device I/O remains in the
//! existing modules (`sink`/PS/2, `tablet`, `storage`, `net_device`, `audio`,
//! ...). Owner readiness is explicit via [`set_owner_ready`], so an adapter
//! never claims a device when its owner has not attached.

#![allow(dead_code)]

use core::cell::UnsafeCell;
use core::fmt::{self, Write as _};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use rustos_console::serial;
use rustos_drivers::acpi::{
    self, AmlSource, Rsdp, SdtHeader, RSDP_SIGNATURE, RSDP_V1_LEN, RSDP_V2_LEN, SDT_HEADER_LEN,
};
use rustos_drivers::{
    AcpiHid, AcpiId, Bus, DRIVER_CONTRACT_VERSION, DeviceCounts, DeviceState, Driver,
    DriverDescriptor, DriverError, DriverKind, HardwareId, IrqTrigger, MatchRule, PciAddress,
    PciClass, PciId, Registry, Resource, ResourceSet,
};
use rustos_storage::port;

const PCI_CONFIG_ADDRESS: u16 = 0xCF8;
const PCI_CONFIG_DATA: u16 = 0xCFC;
const PCI_VENDOR_ABSENT: u16 = 0xFFFF;

const ACPI_MAX_TABLE_LEN: usize = 1024 * 1024;
const ACPI_MAX_ROOT_LEN: usize = 64 * 1024;
const ACPI_MAX_ROOT_ENTRIES: usize = 96;
const ACPI_MAX_VISITED_TABLES: usize = 48;
const ACPI_MAX_HIDS: usize = 32;
// ACPI tables on x86 firmware are expected below 4 GiB, inside the low
// identity map built by `vm::init`. Higher table pointers are reported as
// skipped rather than dereferenced.
const PHYS_ACPI_LIMIT: u64 = 0x1_0000_0000;
const BAR_MAX_WINDOW: u64 = 1024 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Registry storage and serialization
// ---------------------------------------------------------------------------

struct RegistryCell(UnsafeCell<Registry>);

// SAFETY: all access goes through `RegistryGuard` (single-core spin lock).
// Driver callbacks never re-enter the registry by contract.
unsafe impl Sync for RegistryCell {}

static REGISTRY: RegistryCell = RegistryCell(UnsafeCell::new(Registry::new()));
static REGISTRY_LOCK: AtomicBool = AtomicBool::new(false);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static READY_OWNERS: AtomicU32 = AtomicU32::new(0);
/// Owners explicitly configured through `set_owner_ready`. Owners that never
/// reported readiness keep the legacy defaults established by `init`.
static CONFIGURED_OWNERS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
struct AcpiCache {
    scanned: bool,
    summary: AcpiSummary,
    hids: [AcpiHid; ACPI_MAX_HIDS],
    hid_count: usize,
}

impl AcpiCache {
    const fn new() -> Self {
        Self {
            scanned: false,
            summary: AcpiSummary {
                found: false,
                revision: 0,
                rsdp: 0,
                root: "none",
                tables: 0,
                facp: false,
                apic: false,
                mcfg: false,
                hpet: false,
                hids: 0,
                errors: 0,
                truncated: false,
            },
            hids: [AcpiHid::new([0; 8]); ACPI_MAX_HIDS],
            hid_count: 0,
        }
    }
}

struct AcpiCacheCell(UnsafeCell<AcpiCache>);

// SAFETY: ACPI scanning runs once before the CR3 switch while single-threaded;
// later reads happen under `RegistryGuard`.
unsafe impl Sync for AcpiCacheCell {}

static ACPI_CACHE: AcpiCacheCell = AcpiCacheCell(UnsafeCell::new(AcpiCache::new()));

struct RegistryGuard;

impl RegistryGuard {
    fn acquire() -> Self {
        while REGISTRY_LOCK
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        Self
    }
}

impl Drop for RegistryGuard {
    fn drop(&mut self) {
        REGISTRY_LOCK.store(false, Ordering::Release);
    }
}

/// COM1 `fmt::Write` bridge that converts `\n` to CRLF without allocating.
struct SerialWriter;

impl fmt::Write for SerialWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                serial::write_str("\r\n");
            }
            if !part.is_empty() {
                serial::write_str(part);
            }
        }
        Ok(())
    }
}

fn write_report(registry: &Registry) {
    let mut writer = SerialWriter;
    let _ = registry.write_report(&mut writer);
    let _ = writer.write_str("\n");
}

// ---------------------------------------------------------------------------
// Owner readiness and public integration API
// ---------------------------------------------------------------------------

/// Subsystems that can attach an adapter facade or native driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Owner {
    InputPs2 = 0,
    InputTablet = 1,
    Storage = 2,
    Network = 3,
    Audio = 4,
    Capture = 5,
    Usb = 6,
    Wifi = 7,
}

const OWNER_COUNT: u8 = 8;

impl Owner {
    const fn bit(self) -> u32 {
        1u32 << (self as u8)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::InputPs2 => "input-ps2",
            Self::InputTablet => "input-tablet",
            Self::Storage => "storage",
            Self::Network => "network",
            Self::Audio => "audio",
            Self::Capture => "capture",
            Self::Usb => "usb",
            Self::Wifi => "wifi",
        }
    }
}

pub fn owner_ready(owner: Owner) -> bool {
    READY_OWNERS.load(Ordering::Acquire) & owner.bit() != 0
}

/// Update readiness without re-entering the registry. Returns true if changed.
fn set_owner_ready_raw(owner: Owner, ready: bool) -> bool {
    let bit = owner.bit();
    let current = READY_OWNERS.load(Ordering::Acquire);
    let next = if ready { current | bit } else { current & !bit };
    if next == current {
        return false;
    }
    READY_OWNERS.store(next, Ordering::Release);
    true
}

/// Explicit owner input also latches the owner as configured, so a later
/// `init` default cannot overwrite a deliberate `false` from the console/input
/// bring-up path.
fn configure_owner_ready(owner: Owner, ready: bool) -> bool {
    CONFIGURED_OWNERS.fetch_or(owner.bit(), Ordering::AcqRel);
    set_owner_ready_raw(owner, ready)
}

/// Attach or detach an owning subsystem after initial discovery.
///
/// Owners call this after their own initialization succeeds (or with `false`
/// if it fails). Before [`init`] it simply records readiness and `init` binds
/// everything once. After [`init`] the registry is rebound and a fresh report
/// is printed.
pub fn set_owner_ready(owner: Owner, ready: bool) {
    if !configure_owner_ready(owner, ready) {
        return;
    }
    if !INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    let _guard = RegistryGuard::acquire();
    // SAFETY: the guard serializes every registry access on this single-core
    // kernel; no driver callback re-enters it.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    let (detached, reattached) = if ready {
        (0, reattach_owner_adapters(registry, owner))
    } else {
        (stop_owner_adapters(registry, owner), 0)
    };
    let bind = registry.bind_all();
    let mut writer = SerialWriter;
    let _ = writeln!(
        writer,
        "DRIVERS: owner-ready {}={} detached={} reattached={} newly_bound={} active={} unbound={} failed={}",
        owner.name(),
        ready,
        detached,
        reattached,
        bind.bound,
        registry.counts().active,
        bind.unbound,
        bind.failed
    );
    write_report(registry);
}

/// GUI/tablet integration helper: called after the virtio-input driver probe.
pub fn set_tablet_ready(ready: bool) {
    set_owner_ready(Owner::InputTablet, ready);
}

/// Register an external driver (for a neighbor crate implementing
/// [`rustos_drivers::Driver`]). If discovery already ran, devices are rebound
/// and the report is refreshed.
pub fn register_driver(driver: &'static dyn Driver) -> Result<(), DriverError> {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `set_owner_ready`.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    registry.register_driver(driver)?;
    if INITIALIZED.load(Ordering::Acquire) {
        let _ = registry.bind_all();
        let mut writer = SerialWriter;
        let descriptor = driver.descriptor();
        let _ = writeln!(
            writer,
            "DRIVERS: registered {} owner={}",
            descriptor.name, descriptor.owner
        );
        write_report(registry);
    }
    Ok(())
}

/// Add a device discovered after boot (for example a USB device after port
/// enumeration or a reconnected device). If the registry is already active,
/// the new record is immediately passed through `probe/start` and reported.
/// A failed bind is kept in the record (`state=unbound`/`failed`) and is not
/// returned as an error, because absence or an unsupported device is normal.
pub fn register_device(
    id: HardwareId,
    resources: ResourceSet,
    source: &'static str,
) -> Result<usize, DriverError> {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `set_owner_ready`.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    let index = registry.add_device(id, resources, source)?;
    if INITIALIZED.load(Ordering::Acquire) {
        let bind = registry.bind_device(index);
        let mut writer = SerialWriter;
        let _ = writeln!(
            writer,
            "DRIVERS: hotplug index={} source={} bind_ok={} active={}",
            index,
            source,
            bind.is_ok(),
            registry.counts().active
        );
        write_report(registry);
    }
    Ok(index)
}

/// Run one explicit bind pass for a device index.
pub fn bind_device(index: usize) -> Result<(), DriverError> {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `set_owner_ready`.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    let result = registry.bind_device(index);
    if result.is_ok() {
        write_report(registry);
    }
    result
}

/// Unbind one device while keeping its record for diagnostics.
pub fn unbind_device(index: usize) -> Result<(), DriverError> {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `set_owner_ready`.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    let result = registry.unbind_device(index);
    write_report(registry);
    result
}

/// Remove one device after unbinding it. The slot becomes `Removed`; a later
/// reconnect can register the same [`HardwareId`] again as a new record.
pub fn remove_device(index: usize) -> Result<(), DriverError> {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `set_owner_ready`.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    registry.remove_device(index)?;
    write_report(registry);
    Ok(())
}

// ---------------------------------------------------------------------------
// Built-in adapters over existing kernel paths
// ---------------------------------------------------------------------------

fn require_owner(owner: Owner) -> Result<(), DriverError> {
    if owner_ready(owner) {
        Ok(())
    } else {
        Err(DriverError::Unsupported)
    }
}

fn require_io_resource(resources: &ResourceSet) -> Result<(), DriverError> {
    if resources.first_mmio().is_some() || resources.has_io_port() {
        Ok(())
    } else {
        Err(DriverError::ResourceUnavailable)
    }
}

fn owner_driver_names(owner: Owner) -> &'static [&'static str] {
    match owner {
        Owner::InputPs2 => &["input-ps2-adapter"],
        Owner::InputTablet => &["input-virtio-tablet-adapter"],
        Owner::Storage => &["storage-ahci-adapter"],
        Owner::Network => &["network-e1000-adapter"],
        Owner::Audio => &["audio-hda-adapter"],
        Owner::Capture => &["capture-class-adapter"],
        Owner::Usb => &["usb-xhci-adapter", "usb-hid-adapter"],
        Owner::Wifi => &["wlan-class-adapter"],
    }
}

/// Stop adapter facades owned by a subsystem that has just withdrawn.
/// Native drivers registered by an owner are left to their own lifecycle.
fn stop_owner_adapters(registry: &mut Registry, owner: Owner) -> usize {
    let names = owner_driver_names(owner);
    let mut detached = 0usize;
    for index in 0..registry.device_count() {
        let Some(descriptor) = registry.active_driver_descriptor(index) else {
            continue;
        };
        if descriptor.kind != DriverKind::Adapter || !names.contains(&descriptor.name) {
            continue;
        }
        let state = registry.device(index).map(|record| record.state);
        if matches!(state, Some(DeviceState::Active | DeviceState::Failed))
            && registry.unbind_device(index).is_ok()
        {
            detached += 1;
        }
    }
    detached
}

/// Rebind adapter facades that were detached by an earlier owner withdrawal.
fn reattach_owner_adapters(registry: &mut Registry, owner: Owner) -> usize {
    let names = owner_driver_names(owner);
    let mut reattached = 0usize;
    for index in 0..registry.device_count() {
        let Some(descriptor) = registry.active_driver_descriptor(index) else {
            continue;
        };
        if descriptor.kind != DriverKind::Adapter || !names.contains(&descriptor.name) {
            continue;
        }
        let state = registry.device(index).map(|record| record.state);
        if state == Some(DeviceState::Stopped) && registry.restart_device(index).is_ok() {
            reattached += 1;
        }
    }
    reattached
}

// PS/2 keyboard and mouse are described by ACPI HIDs. Their data path is the
// existing i8042/sink/ps2_irq code; this facade only binds when that path has
// been brought up.
const INPUT_PS2_MATCHES: &[MatchRule] = &[
    MatchRule::AcpiHid(AcpiHid::PNP0303),
    MatchRule::AcpiHid(AcpiHid::PNP0F13),
];

struct InputPs2Adapter;

impl Driver for InputPs2Adapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "input-ps2-adapter",
            owner: "input",
            description: "facade over existing i8042/PS2 input path; I/O owned by kernel input modules",
            kind: DriverKind::Adapter,
            matches: INPUT_PS2_MATCHES,
        }
    }

    fn probe(&self, id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::InputPs2)?;
        match id {
            HardwareId::Acpi(acpi)
                if acpi.hid == AcpiHid::PNP0303 || acpi.hid == AcpiHid::PNP0F13 =>
            {
                Ok(())
            }
            _ => Err(DriverError::Unsupported),
        }
    }

    fn start(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        Ok(())
    }
}

const TABLET_MATCHES: &[MatchRule] = &[
    MatchRule::pci_id(0x1AF4, 0x1052),
    MatchRule::pci_id(0x1AF4, 0x1012),
];

struct InputTabletAdapter;

impl Driver for InputTabletAdapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "input-virtio-tablet-adapter",
            owner: "input",
            description: "facade over rustos-virtio-input; ready only after tablet probe result is reported",
            kind: DriverKind::Adapter,
            matches: TABLET_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::InputTablet)
    }

    fn start(&self, _id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> {
        if resources.mmio_count() > 0 {
            Ok(())
        } else {
            Err(DriverError::ResourceUnavailable)
        }
    }
}

const AHCI_MATCHES: &[MatchRule] = &[MatchRule::pci_class_full(0x01, 0x06, 0x01)];

struct StorageAhciAdapter;

impl Driver for StorageAhciAdapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "storage-ahci-adapter",
            owner: "storage",
            description: "facade over existing RustOS AHCI/FAT32 path; AHCI registers and DMA stay in kernel storage",
            kind: DriverKind::Adapter,
            matches: AHCI_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::Storage)
    }

    fn start(&self, _id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> {
        if resources.first_mmio().is_some() {
            Ok(())
        } else {
            Err(DriverError::ResourceUnavailable)
        }
    }
}

// The NIC owner currently implements the QEMU e1000 82540EM only. The
// adapter deliberately matches that exact ID instead of every class-0x02
// controller, so unsupported NICs remain honestly unbound.
const NETWORK_MATCHES: &[MatchRule] = &[MatchRule::pci_id(0x8086, 0x100e)];

struct NetworkE1000Adapter;

impl Driver for NetworkE1000Adapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "network-e1000-adapter",
            owner: "nic",
            description: "facade over rustos-net-device e1000; ready only after nic init succeeds",
            kind: DriverKind::Adapter,
            matches: NETWORK_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::Network)
    }

    fn start(&self, _id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> {
        require_io_resource(resources)
    }
}

const HDA_MATCHES: &[MatchRule] = &[MatchRule::pci_class_sub(0x04, 0x03)];

struct AudioHdaAdapter;

impl Driver for AudioHdaAdapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "audio-hda-adapter",
            owner: "audio",
            description: "facade over kernel-v3 audio HDA path; ready only after audio init succeeds",
            kind: DriverKind::Adapter,
            matches: HDA_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::Audio)
    }

    fn start(&self, _id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> {
        require_io_resource(resources)
    }
}

// UVC is a USB interface class (0x0E video, subclass 1 control / 2
// streaming). There is no PCI 04:80 capture driver in this wave, so the
// facade must not claim an unrelated PCI multimedia device when Owner::Capture
// becomes ready for a virtual or USB capture path.
const CAPTURE_MATCHES: &[MatchRule] = &[
    MatchRule::UsbClass {
        base: 0x0e,
        subclass: Some(0x01),
        protocol: None,
    },
    MatchRule::UsbClass {
        base: 0x0e,
        subclass: Some(0x02),
        protocol: None,
    },
];

struct CaptureClassAdapter;

impl Driver for CaptureClassAdapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "capture-class-adapter",
            owner: "capture",
            description: "facade for UVC USB video-class interfaces; ready only after capture owns a path",
            kind: DriverKind::Adapter,
            matches: CAPTURE_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::Capture)
    }

    fn start(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        Ok(())
    }
}

const XHCI_MATCHES: &[MatchRule] = &[MatchRule::pci_class_full(0x0c, 0x03, 0x30)];

struct UsbXhciAdapter;

impl Driver for UsbXhciAdapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "usb-xhci-adapter",
            owner: "usb",
            description: "facade for xHCI host controllers; ready only after usb owner attaches",
            kind: DriverKind::Adapter,
            matches: XHCI_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::Usb)
    }

    fn start(&self, _id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> {
        require_io_resource(resources)
    }
}

// USB HID input is already polled by `kernel-v3/src/usb.rs` after xHCI
// enumeration. This facade lets a registered USB HID record (boot
// keyboard/mouse or absolute pointer) show as an active input path; report
// descriptor support and event decoding remain owned by usb.rs.
const USB_HID_MATCHES: &[MatchRule] = &[
    MatchRule::UsbClass {
        base: 0x03,
        subclass: Some(0x01),
        protocol: Some(0x01),
    },
    MatchRule::UsbClass {
        base: 0x03,
        subclass: Some(0x01),
        protocol: Some(0x02),
    },
    MatchRule::UsbClass {
        base: 0x03,
        subclass: Some(0x00),
        protocol: None,
    },
];

struct UsbHidAdapter;

impl Driver for UsbHidAdapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "usb-hid-adapter",
            owner: "usb",
            description: "facade over usb.rs HID input path; registered only after xHCI enumeration",
            kind: DriverKind::Adapter,
            matches: USB_HID_MATCHES,
        }
    }

    fn probe(&self, id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::Usb)?;
        match id {
            HardwareId::Usb(usb) if usb.class == 0x03 => Ok(()),
            _ => Err(DriverError::Unsupported),
        }
    }

    fn start(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        Ok(())
    }
}

const WLAN_MATCHES: &[MatchRule] = &[MatchRule::pci_class_full(0x0d, 0x80, 0x00)];

struct WlanClassAdapter;

impl Driver for WlanClassAdapter {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "wlan-class-adapter",
            owner: "wifi",
            description: "class facade for WLAN controllers; owner must confirm firmware/runtime support before attaching",
            kind: DriverKind::Adapter,
            matches: WLAN_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        require_owner(Owner::Wifi)
    }

    fn start(&self, _id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> {
        require_io_resource(resources)
    }
}

static INPUT_PS2_DRIVER: InputPs2Adapter = InputPs2Adapter;
static INPUT_TABLET_DRIVER: InputTabletAdapter = InputTabletAdapter;
static STORAGE_AHCI_DRIVER: StorageAhciAdapter = StorageAhciAdapter;
static NETWORK_E1000_DRIVER: NetworkE1000Adapter = NetworkE1000Adapter;
static AUDIO_HDA_DRIVER: AudioHdaAdapter = AudioHdaAdapter;
static CAPTURE_CLASS_DRIVER: CaptureClassAdapter = CaptureClassAdapter;
static USB_XHCI_DRIVER: UsbXhciAdapter = UsbXhciAdapter;
static USB_HID_DRIVER: UsbHidAdapter = UsbHidAdapter;
static WLAN_CLASS_DRIVER: WlanClassAdapter = WlanClassAdapter;

fn register_builtin_drivers(registry: &mut Registry) -> u32 {
    let drivers: &[&'static dyn Driver] = &[
        &INPUT_PS2_DRIVER,
        &INPUT_TABLET_DRIVER,
        &STORAGE_AHCI_DRIVER,
        &NETWORK_E1000_DRIVER,
        &AUDIO_HDA_DRIVER,
        &CAPTURE_CLASS_DRIVER,
        &USB_XHCI_DRIVER,
        &USB_HID_DRIVER,
        &WLAN_CLASS_DRIVER,
    ];
    let mut errors = 0u32;
    for &driver in drivers {
        if registry.register_driver(driver).is_err() {
            errors += 1;
        }
    }
    errors
}

// ---------------------------------------------------------------------------
// PCI configuration-space discovery (mechanism #1)
// ---------------------------------------------------------------------------

fn pci_config_address(address: PciAddress, offset: u8) -> u32 {
    0x8000_0000
        | ((address.bus as u32) << 16)
        | (((address.device as u32) & 0x1f) << 11)
        | (((address.function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xfc)
}

fn pci_read32(address: PciAddress, offset: u8) -> u32 {
    port::outl(PCI_CONFIG_ADDRESS, pci_config_address(address, offset));
    port::inl(PCI_CONFIG_DATA)
}

fn pci_read16(address: PciAddress, offset: u8) -> u16 {
    let dword = pci_read32(address, offset & !2);
    (dword >> (((offset & 2) as u32) * 8)) as u16
}

fn pci_read8(address: PciAddress, offset: u8) -> u8 {
    let dword = pci_read32(address, offset & !3);
    (dword >> (((offset & 3) as u32) * 8)) as u8
}

fn pci_write32(address: PciAddress, offset: u8, value: u32) {
    port::outl(PCI_CONFIG_ADDRESS, pci_config_address(address, offset));
    port::outl(PCI_CONFIG_DATA, value);
}

// A 16-bit write to the addressed dword lane preserves the adjacent PCI
// status register (including write-1-to-clear bits).
fn pci_write16(address: PciAddress, offset: u8, value: u16) {
    let aligned = offset & !2;
    port::outl(PCI_CONFIG_ADDRESS, pci_config_address(address, aligned));
    port::outw(PCI_CONFIG_DATA + (offset & 2) as u16, value);
}

struct BarProbe {
    resource: Option<Resource>,
    consumes_two: bool,
}

fn decode_bar_size(base: u64, mask: u64, is_io: bool) -> Option<u64> {
    let clear_mask = if is_io { !0x3u64 } else { !0xfu64 };
    let raw = mask & clear_mask;
    let size = (!raw).wrapping_add(1);
    let limit = if is_io { 0x1_0000u64 } else { BAR_MAX_WINDOW };
    if size == 0 || size > limit || !size.is_power_of_two() {
        return None;
    }
    if base == 0 || base.checked_add(size).is_none() {
        return None;
    }
    if is_io && base.saturating_add(size) > 0x1_0000 {
        return None;
    }
    Some(size)
}

fn probe_pci_bar(address: PciAddress, index: u8) -> BarProbe {
    let offset = 0x10 + index * 4;
    let low = pci_read32(address, offset);
    if low == 0 || low == 0xffff_ffff {
        return BarProbe {
            resource: None,
            consumes_two: false,
        };
    }
    let command = pci_read16(address, 0x04);

    if low & 1 != 0 {
        let base = (low & !0x3) as u64;
        pci_write16(address, 0x04, command & !0x3);
        pci_write32(address, offset, 0xffff_ffff);
        // 32-bit BARs implicitly have all upper address bits set when
        // returned by the sizing write; sign-extend the mask so `!mask`
        // yields the actual window size instead of a 64-bit complement.
        let mask = 0xffff_ffff_0000_0000u64 | pci_read32(address, offset) as u64;
        pci_write32(address, offset, low);
        pci_write16(address, 0x04, command);
        let resource = decode_bar_size(base, mask, true).and_then(|size| {
            if base <= u16::MAX as u64 && size <= u16::MAX as u64 {
                Some(Resource::io_port(base as u16, size as u16))
            } else {
                None
            }
        });
        return BarProbe {
            resource,
            consumes_two: false,
        };
    }

    let kind = (low >> 1) & 0x3;
    match kind {
        0 => {
            let base = (low & !0xf) as u64;
            pci_write16(address, 0x04, command & !0x3);
            pci_write32(address, offset, 0xffff_ffff);
            let mask = 0xffff_ffff_0000_0000u64 | pci_read32(address, offset) as u64;
            pci_write32(address, offset, low);
            pci_write16(address, 0x04, command);
            let resource =
                decode_bar_size(base, mask, false).map(|size| Resource::mmio(base, size));
            BarProbe {
                resource,
                consumes_two: false,
            }
        }
        2 if index + 1 < 6 => {
            let high = pci_read32(address, offset + 4);
            let base = ((high as u64) << 32) | ((low & !0xf) as u64);
            pci_write16(address, 0x04, command & !0x3);
            pci_write32(address, offset, 0xffff_ffff);
            pci_write32(address, offset + 4, 0xffff_ffff);
            let mask_low = pci_read32(address, offset) as u64;
            let mask_high = pci_read32(address, offset + 4) as u64;
            pci_write32(address, offset + 4, high);
            pci_write32(address, offset, low);
            pci_write16(address, 0x04, command);
            let mask = (mask_high << 32) | (mask_low & !0xf);
            let resource =
                decode_bar_size(base, mask, false).map(|size| Resource::mmio(base, size));
            BarProbe {
                resource,
                consumes_two: true,
            }
        }
        // Reserved BAR type or truncated 64-bit pair: leave untouched.
        _ => BarProbe {
            resource: None,
            consumes_two: false,
        },
    }
}

fn class_uses_dma(class: PciClass, vendor: u16) -> bool {
    matches!(class.base, 0x01 | 0x02 | 0x03 | 0x04 | 0x0c | 0x0d) || vendor == 0x1af4
}

fn collect_pci_resources(address: PciAddress, header_type: u8, vendor: u16, class: PciClass) -> ResourceSet {
    let mut resources = ResourceSet::new();
    let header_kind = header_type & 0x7f;
    if header_kind == 0 {
        let mut index = 0u8;
        while index < 6 {
            let probe = probe_pci_bar(address, index);
            if let Some(resource) = probe.resource {
                let _ = resources.push(resource);
            }
            index += if probe.consumes_two { 2 } else { 1 };
        }
        let irq_line = pci_read8(address, 0x3c);
        if irq_line != 0 && irq_line != 0xff {
            let _ = resources.push(Resource::irq(
                irq_line as u16,
                IrqTrigger::LevelHigh,
                true,
            ));
        }
    }
    if class_uses_dma(class, vendor) && header_kind == 0 {
        // Discovery records a DMA request/constraint, not an allocated buffer.
        // `max_addr == 0` means the addressing limit is not known yet.
        let _ = resources.push(Resource::dma_constraint(0, true));
    }
    resources
}

#[derive(Clone, Copy, Default)]
struct PciSummary {
    present: u32,
    stored: u32,
    errors: u32,
}

fn discover_pci(registry: &mut Registry) -> PciSummary {
    let mut summary = PciSummary::default();
    for bus in 0u16..=255 {
        for device in 0u8..32 {
            let function0 = PciAddress::new(bus as u8, device, 0);
            if pci_read16(function0, 0x00) == PCI_VENDOR_ABSENT {
                continue;
            }
            let header0 = pci_read8(function0, 0x0e);
            let functions = if header0 & 0x80 != 0 { 8u8 } else { 1u8 };
            for function in 0..functions {
                let address = PciAddress::new(bus as u8, device, function);
                let ids = pci_read32(address, 0x00);
                let vendor = ids as u16;
                if vendor == PCI_VENDOR_ABSENT {
                    continue;
                }
                let product = (ids >> 16) as u16;
                let class_rev = pci_read32(address, 0x08);
                let revision = class_rev as u8;
                let class = PciClass::new(
                    (class_rev >> 24) as u8,
                    (class_rev >> 16) as u8,
                    (class_rev >> 8) as u8,
                );
                let header_type = pci_read8(address, 0x0e);
                let header_kind = header_type & 0x7f;
                let subsystem = if header_kind == 0 {
                    let value = pci_read32(address, 0x2c);
                    (value as u16, (value >> 16) as u16)
                } else {
                    (0, 0)
                };
                let id = PciId {
                    address,
                    vendor,
                    device: product,
                    subsystem_vendor: subsystem.0,
                    subsystem_device: subsystem.1,
                    class,
                    revision,
                    header_type,
                };
                let resources = collect_pci_resources(address, header_type, vendor, class);
                summary.present += 1;
                match registry.add_device(HardwareId::Pci(id), resources, "pci-cfg1") {
                    Ok(_) => summary.stored += 1,
                    Err(_) => summary.errors += 1,
                }
            }
        }
    }
    summary
}

// ---------------------------------------------------------------------------
// ACPI physical discovery and AML _HID scan
// ---------------------------------------------------------------------------

fn phys_read_into(address: u64, out: &mut [u8]) -> bool {
    if address == 0 {
        return false;
    }
    let Some(end) = address.checked_add(out.len() as u64) else {
        return false;
    };
    if end > PHYS_ACPI_LIMIT {
        return false;
    }
    for (index, slot) in out.iter_mut().enumerate() {
        // SAFETY: ACPI tables are identity-mapped below `PHYS_ACPI_LIMIT` by
        // `vm::init`; byte reads avoid alignment and aliasing requirements.
        *slot = unsafe { core::ptr::read_volatile((address + index as u64) as *const u8) };
    }
    true
}

fn phys_read_u16(address: u64) -> Option<u16> {
    let mut bytes = [0u8; 2];
    phys_read_into(address, &mut bytes).then(|| u16::from_le_bytes(bytes))
}

fn phys_read_u32(address: u64) -> Option<u32> {
    let mut bytes = [0u8; 4];
    phys_read_into(address, &mut bytes).then(|| u32::from_le_bytes(bytes))
}

fn phys_read_u64(address: u64) -> Option<u64> {
    let mut bytes = [0u8; 8];
    phys_read_into(address, &mut bytes).then(|| u64::from_le_bytes(bytes))
}

fn phys_checksum(address: u64, length: usize) -> bool {
    if length == 0 {
        return false;
    }
    let Some(end) = address.checked_add(length as u64) else {
        return false;
    };
    if address == 0 || end > PHYS_ACPI_LIMIT {
        return false;
    }
    let mut sum = 0u8;
    let mut offset = 0usize;
    let mut chunk = [0u8; 64];
    while offset < length {
        let take = (length - offset).min(chunk.len());
        if !phys_read_into(address + offset as u64, &mut chunk[..take]) {
            return false;
        }
        for byte in &chunk[..take] {
            sum = sum.wrapping_add(*byte);
        }
        offset += take;
    }
    sum == 0
}

fn rsdp_at(address: u64) -> Option<(Rsdp, u64, u8)> {
    let mut bytes = [0u8; RSDP_V2_LEN];
    if !phys_read_into(address, &mut bytes[..RSDP_V1_LEN]) {
        return None;
    }
    if &bytes[..8] != RSDP_SIGNATURE {
        return None;
    }
    let revision = bytes[15];
    let len = if revision >= 2 { RSDP_V2_LEN } else { RSDP_V1_LEN };
    if len == RSDP_V2_LEN
        && !phys_read_into(address + RSDP_V1_LEN as u64, &mut bytes[RSDP_V1_LEN..RSDP_V2_LEN])
    {
        return None;
    }
    acpi::parse_rsdp(&bytes[..len]).map(|rsdp| (rsdp, address, revision))
}

fn scan_rsdp_window(start: u64, end: u64) -> Option<(Rsdp, u64, u8)> {
    let mut address = start & !0xf;
    while address + 20 <= end {
        if let Some(found) = rsdp_at(address) {
            return Some(found);
        }
        address += 16;
    }
    None
}

fn find_rsdp() -> Option<(Rsdp, u64, u8)> {
    // EBDA pointer at BIOS data area offset 0x40e (real-mode segment).
    let ebda = phys_read_u16(0x40e).unwrap_or(0);
    if ebda != 0 {
        let base = (ebda as u64) << 4;
        if (0x8_0000..0xa_0000).contains(&base) {
            if let Some(found) = scan_rsdp_window(base, base + 1024) {
                return Some(found);
            }
        }
    }
    scan_rsdp_window(0xe_0000, 0x10_0000)
}

struct PhysAml {
    base: u64,
    len: usize,
}

impl AmlSource for PhysAml {
    fn len(&self) -> usize {
        self.len
    }

    fn byte(&self, offset: usize) -> Option<u8> {
        if offset >= self.len {
            return None;
        }
        let address = self.base.checked_add(offset as u64)?;
        let mut byte = [0u8; 1];
        phys_read_into(address, &mut byte).then_some(byte[0])
    }
}

#[derive(Clone, Copy, Default)]
struct AcpiSummary {
    found: bool,
    revision: u8,
    rsdp: u64,
    root: &'static str,
    tables: u32,
    facp: bool,
    apic: bool,
    mcfg: bool,
    hpet: bool,
    hids: u32,
    errors: u32,
    truncated: bool,
}

struct AcpiDiscovery {
    visited: [u64; ACPI_MAX_VISITED_TABLES],
    visited_count: usize,
    hids: [AcpiHid; ACPI_MAX_HIDS],
    hid_count: usize,
    summary: AcpiSummary,
}

impl AcpiDiscovery {
    fn new(rsdp: Rsdp, rsdp_address: u64) -> Self {
        Self {
            visited: [0; ACPI_MAX_VISITED_TABLES],
            visited_count: 0,
            hids: [AcpiHid::new([0; 8]); ACPI_MAX_HIDS],
            hid_count: 0,
            summary: AcpiSummary {
                found: true,
                revision: rsdp.revision,
                rsdp: rsdp_address,
                ..AcpiSummary::default()
            },
        }
    }

    fn add_hid(&mut self, hid: AcpiHid) {
        if self.hid_count >= ACPI_MAX_HIDS {
            self.summary.truncated = true;
            return;
        }
        if self.hids[..self.hid_count].contains(&hid) {
            return;
        }
        self.hids[self.hid_count] = hid;
        self.hid_count += 1;
        self.summary.hids += 1;
    }

    fn scan_aml_table(&mut self, address: u64, length: usize) {
        let source = PhysAml {
            base: address,
            len: length,
        };
        let mut found = [AcpiHid::new([0; 8]); ACPI_MAX_HIDS];
        let stored = acpi::scan_aml_hids(&source, &mut found);
        for hid in &found[..stored] {
            self.add_hid(*hid);
        }
    }

    fn visit_table(&mut self, address: u64, depth: u8) {
        if address == 0 || depth > 3 {
            return;
        }
        if self.visited[..self.visited_count].contains(&address) {
            return;
        }
        if self.visited_count >= ACPI_MAX_VISITED_TABLES {
            self.summary.truncated = true;
            return;
        }
        self.visited[self.visited_count] = address;
        self.visited_count += 1;

        let mut prefix = [0u8; SDT_HEADER_LEN];
        if !phys_read_into(address, &mut prefix) {
            self.summary.errors += 1;
            return;
        }
        let Some(header) = SdtHeader::from_prefix(&prefix) else {
            self.summary.errors += 1;
            return;
        };
        let length = header.length as usize;
        if length < SDT_HEADER_LEN || length > ACPI_MAX_TABLE_LEN {
            self.summary.errors += 1;
            return;
        }
        if !phys_checksum(address, length) {
            self.summary.errors += 1;
            return;
        }
        self.summary.tables += 1;

        if header.signature_is(b"FACP") {
            self.summary.facp = true;
            let dsdt32 = if length >= 44 {
                phys_read_u32(address + 40).unwrap_or(0)
            } else {
                0
            };
            let xdsdt = if length >= 148 {
                phys_read_u64(address + 140).unwrap_or(0)
            } else {
                0
            };
            let dsdt = if xdsdt != 0 { xdsdt } else { dsdt32 as u64 };
            if dsdt != 0 {
                self.visit_table(dsdt, depth + 1);
            }
        } else if header.signature_is(b"DSDT") || header.signature_is(b"SSDT") {
            self.scan_aml_table(address, length);
        } else if header.signature_is(b"APIC") {
            self.summary.apic = true;
        } else if header.signature_is(b"MCFG") {
            self.summary.mcfg = true;
        } else if header.signature_is(b"HPET") {
            self.summary.hpet = true;
        }
    }

    fn process_root(&mut self, address: u64, xsdt: bool) -> bool {
        if address == 0 {
            return false;
        }
        let mut prefix = [0u8; SDT_HEADER_LEN];
        if !phys_read_into(address, &mut prefix) {
            self.summary.errors += 1;
            return false;
        }
        let Some(header) = SdtHeader::from_prefix(&prefix) else {
            self.summary.errors += 1;
            return false;
        };
        let expected: &[u8; 4] = if xsdt { b"XSDT" } else { b"RSDT" };
        let length = header.length as usize;
        if !header.signature_is(expected)
            || length < SDT_HEADER_LEN
            || length > ACPI_MAX_ROOT_LEN
            || !phys_checksum(address, length)
        {
            self.summary.errors += 1;
            return false;
        }
        let entry_size = if xsdt { 8usize } else { 4usize };
        let payload = length - SDT_HEADER_LEN;
        if payload % entry_size != 0 {
            self.summary.errors += 1;
            return false;
        }
        let total = payload / entry_size;
        let count = total.min(ACPI_MAX_ROOT_ENTRIES);
        if total > count {
            self.summary.truncated = true;
        }
        self.summary.root = if xsdt { "xsdt" } else { "rsdt" };
        for index in 0..count {
            let offset = address + SDT_HEADER_LEN as u64 + (index * entry_size) as u64;
            let entry = if xsdt {
                phys_read_u64(offset).unwrap_or(0)
            } else {
                phys_read_u32(offset).unwrap_or(0) as u64
            };
            if entry != 0 {
                self.visit_table(entry, 0);
            }
        }
        true
    }
}

/// Scan ACPI tables and cache device HIDs. Must run before `vm::init`
/// replaces the firmware page tables: after the CR3 switch low BIOS/ACPI
/// pages (for example `0xe0000`) are intentionally not identity mapped.
///
/// `rsdp_hint` is the physical address from the UEFI ACPI configuration
/// table (0 if unavailable); the legacy EBDA/BIOS scan is the fallback.
/// Safe when called more than once or when no valid RSDP exists.
pub fn discover_acpi_early(rsdp_hint: u64) {
    let _guard = RegistryGuard::acquire();
    // SAFETY: single-threaded boot before the scheduler starts; guard prevents
    // overlap with an accidental later call.
    let cache = unsafe { &mut *ACPI_CACHE.0.get() };
    *cache = AcpiCache::new();
    cache.scanned = true;
    let found = if rsdp_hint != 0 {
        rsdp_at(rsdp_hint)
    } else {
        None
    }
    .or_else(find_rsdp);
    let Some((rsdp, address, _revision)) = found else {
        return;
    };
    let mut discovery = AcpiDiscovery::new(rsdp, address);
    let used_xsdt = if let Some(xsdt) = rsdp.xsdt_address {
        discovery.process_root(xsdt, true)
    } else {
        false
    };
    if !used_xsdt {
        if let Some(rsdt) = rsdp.rsdt_address {
            discovery.process_root(rsdt as u64, false);
        }
    }
    cache.summary = discovery.summary;
    cache.hid_count = discovery.hid_count;
    cache.hids = discovery.hids;
}

fn format_hid_list(hids: &[AcpiHid], out: &mut dyn fmt::Write) -> fmt::Result {
    if hids.is_empty() {
        return out.write_str("none");
    }
    for (index, hid) in hids.iter().enumerate() {
        if index > 0 {
            out.write_str(",")?;
        }
        write!(out, "{}", hid)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Boot, poll, shutdown and diagnostic entry points
// ---------------------------------------------------------------------------

/// Discover devices, register built-in adapters and run `probe/start/poll`.
///
/// `storage_mounted` reports whether the existing AHCI/FAT32 bring-up
/// succeeded; only then does the storage adapter claim AHCI. Safe to call
/// with absent hardware, invalid ACPI tables or zero devices.
pub fn init(storage_mounted: bool) {
    let configured = CONFIGURED_OWNERS.load(Ordering::Acquire);
    if (configured & Owner::InputPs2.bit()) == 0 {
        set_owner_ready_raw(Owner::InputPs2, true);
    }
    if (configured & Owner::Storage.bit()) == 0 {
        set_owner_ready_raw(Owner::Storage, storage_mounted);
    }

    let already = INITIALIZED.load(Ordering::Acquire);
    let _guard = RegistryGuard::acquire();
    // SAFETY: guard-held single mutable registry access; no callbacks re-enter.
    let registry = unsafe { &mut *REGISTRY.0.get() };

    let mut driver_errors = 0u32;
    let mut pci = PciSummary::default();
    let mut acpi = AcpiSummary::default();
    let mut acpi_scanned = false;
    let mut acpi_hid_list = [AcpiHid::new([0; 8]); ACPI_MAX_HIDS];
    let mut acpi_hid_count = 0usize;
    if !already {
        driver_errors = register_builtin_drivers(registry);
        pci = discover_pci(registry);
        // SAFETY: `RegistryGuard` plus pre-scheduler single-core execution
        // serialize cache access.
        let cache = unsafe { *ACPI_CACHE.0.get() };
        acpi_scanned = cache.scanned;
        if cache.scanned && cache.summary.found {
            acpi = cache.summary;
            acpi_hid_list = cache.hids;
            acpi_hid_count = cache.hid_count;
            for hid in &cache.hids[..cache.hid_count] {
                let id = HardwareId::Acpi(AcpiId::new(*hid, 0));
                if registry
                    .add_device(id, ResourceSet::new(), "acpi-aml")
                    .is_err()
                {
                    acpi.errors += 1;
                }
            }
        }
    }
    let bind = registry.bind_all();
    let poll = registry.poll_all();
    let counts = registry.counts();
    INITIALIZED.store(true, Ordering::Release);

    let mut writer = SerialWriter;
    let _ = writeln!(
        writer,
        "DRIVERS: contract=v{} pci_buses=256 pci_present={} pci_stored={} pci_errors={} driver_errors={}",
        DRIVER_CONTRACT_VERSION, pci.present, pci.stored, pci.errors, driver_errors
    );
    if already {
        // Re-running init keeps existing devices; report the current registry.
    } else if !acpi_scanned {
        let _ = writeln!(
            writer,
            "DRIVERS: acpi scan skipped (discover_acpi_early was not called before CR3 switch)"
        );
    } else if acpi.found {
        let _ = write!(
            writer,
            "DRIVERS: acpi rsdp=0x{:x} rev={} root={} tables={} facp={} apic={} mcfg={} hpet={} hids={} errors={} truncated={} list=",
            acpi.rsdp,
            acpi.revision,
            acpi.root,
            acpi.tables,
            acpi.facp,
            acpi.apic,
            acpi.mcfg,
            acpi.hpet,
            acpi.hids,
            acpi.errors,
            acpi.truncated
        );
        let _ = format_hid_list(&acpi_hid_list[..acpi_hid_count], &mut writer);
        let _ = writer.write_str("\n");
    } else {
        let _ = writeln!(
            writer,
            "DRIVERS: acpi unavailable (no valid RSDP); continuing without ACPI"
        );
    }
    let _ = writeln!(
        writer,
        "DRIVERS: lifecycle bind(bound={} existing={} unbound={} failed={}) poll(polled={} failed={} work={}) active={} adapters={}",
        bind.bound,
        bind.active_existing,
        bind.unbound,
        bind.failed,
        poll.polled,
        poll.failed,
        poll.work,
        counts.active,
        counts.adapters_active
    );
    write_report(registry);
}

/// Poll every active device once. Returns `(polled, failed)`.
pub fn poll() -> (usize, usize) {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `init`.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    let summary = registry.poll_all();
    if summary.failed > 0 {
        let mut writer = SerialWriter;
        let _ = writeln!(
            writer,
            "DRIVERS: poll polled={} failed={} work={}",
            summary.polled, summary.failed, summary.work
        );
    }
    (summary.polled, summary.failed)
}

/// Stop every bound device (called by the kernel shutdown path).
pub fn shutdown() {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `init`.
    let registry = unsafe { &mut *REGISTRY.0.get() };
    let stop = registry.stop_all();
    let counts = registry.counts();
    let mut writer = SerialWriter;
    let _ = writeln!(
        writer,
        "DRIVERS: stop stopped={} failed={} inactive={} active_remaining={}",
        stop.stopped, stop.failed, stop.already_inactive, counts.active
    );
}

/// Allocation-free device view for shell/UI/system-property consumers.
///
/// Fields map directly onto the GUI `DeviceEntry` model: bus/address in `id`,
/// PCI/USB IDs, class tuple, bind state and owner/driver. `driver`/`owner`
/// are empty strings when no driver is bound. No entry is fabricated for
/// devices that were not discovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceSummary {
    pub id: HardwareId,
    pub bus: Bus,
    pub source: &'static str,
    pub vendor_id: u16,
    pub device_id: u16,
    pub has_ids: bool,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub state: DeviceState,
    pub driver: &'static str,
    pub owner: &'static str,
    pub adapter: bool,
    pub failure: Option<DriverError>,
    pub declined_by: &'static str,
}

pub const MAX_SNAPSHOT_DEVICES: usize = rustos_drivers::MAX_DEVICES;

pub fn is_initialized() -> bool {
    INITIALIZED.load(Ordering::Acquire)
}

/// Number of discovered device records, or 0 before [`init`] ran.
pub fn snapshot_count() -> usize {
    if !is_initialized() {
        return 0;
    }
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `init`.
    let registry = unsafe { &*REGISTRY.0.get() };
    registry.device_count()
}

/// Return one device record by discovery index.
pub fn snapshot(index: usize) -> Option<DeviceSummary> {
    if !is_initialized() {
        return None;
    }
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `init`.
    let registry = unsafe { &*REGISTRY.0.get() };
    let record = registry.device(index)?;
    let descriptor = registry.active_driver_descriptor(index);
    let (vendor_id, device_id, has_ids, class, subclass, prog_if) = match record.id {
        HardwareId::Pci(pci) => (
            pci.vendor,
            pci.device,
            true,
            pci.class.base,
            pci.class.subclass,
            pci.class.prog_if,
        ),
        HardwareId::Usb(usb) => (
            usb.vendor,
            usb.product,
            true,
            usb.class,
            usb.subclass,
            usb.protocol,
        ),
        HardwareId::Acpi(_) | HardwareId::Platform(_) => (0, 0, false, 0, 0, 0),
    };
    Some(DeviceSummary {
        id: record.id,
        bus: record.id.bus(),
        source: record.source,
        vendor_id,
        device_id,
        has_ids,
        class,
        subclass,
        prog_if,
        state: record.state,
        driver: descriptor.map(|value| value.name).unwrap_or(""),
        owner: descriptor.map(|value| value.owner).unwrap_or(""),
        adapter: descriptor.is_some_and(|value| value.kind == DriverKind::Adapter),
        failure: record.last_failure.map(|failure| failure.error),
        declined_by: record.declined_by.unwrap_or(""),
    })
}

/// Visit every discovered device summary. Returns the number visited.
pub fn for_each_snapshot(mut visit: impl FnMut(DeviceSummary)) -> usize {
    let count = snapshot_count();
    let mut visited = 0usize;
    for index in 0..count {
        if let Some(summary) = snapshot(index) {
            visit(summary);
            visited += 1;
        }
    }
    visited
}

/// Registry counters for compact UI/system-property status lines.
pub fn counts() -> DeviceCounts {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `init`.
    let registry = unsafe { &*REGISTRY.0.get() };
    registry.counts()
}

/// Write the full diagnostic report to any `fmt::Write` sink (serial, GUI
/// fixed buffer, tests) without allocating inside the registry.
pub fn write_report_to(out: &mut dyn fmt::Write) -> fmt::Result {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `init`.
    let registry = unsafe { &*REGISTRY.0.get() };
    registry.write_report(out)
}

/// Print the full current registry report to COM1.
pub fn report() {
    let _guard = RegistryGuard::acquire();
    // SAFETY: see `init`.
    let registry = unsafe { &*REGISTRY.0.get() };
    write_report(registry);
}

/// Build the fixed-size device-registry snapshot consumed by the GUI
/// Device Registry window (`rustos_gui::system::DeviceRegistry`).
///
/// No row is fabricated before [`init`] or when zero devices were found.
/// `driver` is the bound owner/driver name, or the declining driver name when
/// an owner has not attached; `state` carries the lifecycle state and a short
/// failure reason when present. The full diagnostic text remains available
/// through [`write_report_to`].
#[cfg(feature = "gui")]
pub fn device_registry() -> rustos_gui::system::DeviceRegistry {
    use rustos_gui::system::{DeviceClass, DeviceEntry, DeviceRegistry, FixedStr};

    let mut out = DeviceRegistry::new();
    out.initialized = is_initialized();
    if !out.initialized {
        return out;
    }
    for_each_snapshot(|summary| {
        let mut name = FixedStr::<40>::empty();
        match summary.id {
            HardwareId::Pci(pci) => {
                let _ = write!(
                    name,
                    "PCI {:02x}:{:02x}.{}",
                    pci.address.bus, pci.address.device, pci.address.function
                );
            }
            HardwareId::Acpi(acpi) => {
                let _ = write!(name, "ACPI {}", acpi.hid);
            }
            HardwareId::Usb(usb) => {
                let _ = write!(name, "USB {:03}:{:03}", usb.bus, usb.address);
            }
            HardwareId::Platform(platform) => name.set(platform.name),
        }

        let mut bus = FixedStr::<14>::empty();
        bus.set(match summary.bus {
            Bus::Pci => "PCI",
            Bus::Acpi => "ACPI",
            Bus::Usb => "USB",
            Bus::Platform => "Platform",
            Bus::Ps2 => "PS/2",
            Bus::Legacy => "Legacy",
        });

        let mut driver = FixedStr::<24>::empty();
        if !summary.driver.is_empty() {
            driver.set(summary.driver);
        } else if !summary.declined_by.is_empty() {
            let _ = write!(driver, "declined:{}", summary.declined_by);
        }

        let mut state = FixedStr::<18>::empty();
        let _ = write!(state, "{}", state_label(summary.state));
        if let Some(error) = summary.failure {
            let _ = write!(state, ":{}", error.as_str());
        }

        let class = match summary.id {
            HardwareId::Acpi(acpi)
                if acpi.hid == AcpiHid::PNP0303 || acpi.hid == AcpiHid::PNP0F13 =>
            {
                DeviceClass::Input
            }
            HardwareId::Acpi(_) => DeviceClass::Platform,
            HardwareId::Usb(_) => match summary.class {
                0x03 => DeviceClass::Input,
                0x0e => DeviceClass::Capture,
                0xe0 => DeviceClass::Network,
                _ => DeviceClass::Usb,
            },
            HardwareId::Pci(_) => match summary.class {
                0x01 => DeviceClass::Storage,
                0x02 => DeviceClass::Network,
                0x04 if summary.subclass == 0x03 => DeviceClass::Audio,
                0x04 if summary.subclass == 0x80 => DeviceClass::Capture,
                0x0c if summary.subclass == 0x03 => DeviceClass::Usb,
                _ => DeviceClass::Pci,
            },
            HardwareId::Platform(_) => DeviceClass::Platform,
        };

        let mut entry = DeviceEntry::new(name.as_str(), bus.as_str(), class);
        entry.driver = driver;
        entry.state = state;
        entry.vendor_id = summary.vendor_id;
        entry.device_id = summary.device_id;
        entry.has_ids = summary.has_ids;
        out.push(entry);
    });
    out
}

#[cfg(feature = "gui")]
fn state_label(state: DeviceState) -> &'static str {
    match state {
        DeviceState::Discovered => "Discovered",
        DeviceState::Unbound => "Unbound",
        DeviceState::Active => "Active",
        DeviceState::Stopped => "Stopped",
        DeviceState::Failed => "Failed",
        DeviceState::Removed => "Removed",
    }
}
