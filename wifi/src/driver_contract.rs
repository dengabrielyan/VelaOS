//! Integration with the versioned `rustos-drivers` lifecycle contract.
//!
//! The registry owns matching and lifecycle diagnostics. This adapter claims
//! only the native Intel AX200 target; other known WLAN families and generic
//! WLAN class devices are explicitly declined with `Unsupported`, leaving
//! them unbound instead of pretending they have an operational driver.

use core::sync::atomic::{AtomicBool, Ordering};

use rustos_drivers::{
    DRIVER_CONTRACT_VERSION, Driver, DriverDescriptor, DriverError, DriverKind, HardwareId,
    MatchRule, Registry, ResourceSet,
};

use crate::driver::{AX200_DEVICE_ID, AX200_VENDOR_ID, is_ax200_id};
use crate::ids::lookup_pci;
use crate::pci::is_wlan_pci_class;
use crate::usb::is_wlan_usb_class;

pub use rustos_drivers::{DriverError as ContractError, Registry as DriverRegistry};

/// Stable registration name used in driver diagnostics.
pub const WLAN_DRIVER_NAME: &str = "rustos-wlan-ax200";

/// Signals known to the contract: PCI WLAN class tuples, USB RF/WLAN class
/// and explicit IDs for the families in [`crate::ids::SUPPORTED_CHIP_IDS`].
pub const WLAN_MATCH_RULES: &[MatchRule] = &[
    // PCI network-other (the class used by Intel/MediaTek PCIe WLAN).
    MatchRule::pci_class_full(0x02, 0x80, 0x00),
    // PCI wireless controller classes.
    MatchRule::pci_class_full(0x0d, 0x80, 0x00),
    MatchRule::pci_class_full(0x0d, 0x20, 0x00),
    MatchRule::pci_class_full(0x0d, 0x21, 0x00),
    // USB Wireless Controller / RF Controller / WLAN (protocol 0).
    MatchRule::UsbClass {
        base: 0xe0,
        subclass: Some(0x01),
        protocol: Some(0x00),
    },
    // Native target.
    MatchRule::pci_id(AX200_VENDOR_ID, AX200_DEVICE_ID),
    // Other recognised PCI families (declined by probe until implemented).
    MatchRule::pci_id(0x8086, 0x2725),
    MatchRule::pci_id(0x8086, 0x02f0),
    MatchRule::pci_id(0x8086, 0xa0f0),
    MatchRule::pci_id(0x8086, 0x24fd),
    MatchRule::pci_id(0x8086, 0x24f3),
    MatchRule::pci_id(0x8086, 0x24fb),
    MatchRule::pci_id(0x8086, 0x3165),
    MatchRule::pci_id(0x8086, 0x095a),
    MatchRule::pci_id(0x8086, 0x08b1),
    MatchRule::pci_id(0x8086, 0x0083),
    MatchRule::pci_id(0x14c3, 0x7961),
    // USB vendor-specific WLAN IDs.
    MatchRule::UsbId {
        vendor: 0x0bda,
        product: Some(0x8179),
    },
    MatchRule::UsbId {
        vendor: 0x0bda,
        product: Some(0x8178),
    },
    MatchRule::UsbId {
        vendor: 0x0cf3,
        product: Some(0x9271),
    },
];

/// Stateless AX200 WLAN driver table.
pub struct WlanDriverContract;

pub static WLAN_DRIVER: WlanDriverContract = WlanDriverContract;

static NATIVE_BROUGHT_UP: AtomicBool = AtomicBool::new(false);

/// Mark whether a real AX200 transport completed bring-up.
///
/// It stays `false` in the virtual/synthetic QEMU path, so a physical AX200
/// enumerated by the driver registry is honestly declined/unbound rather than
/// marked active without touching hardware.
pub fn set_native_brought_up(ready: bool) {
    NATIVE_BROUGHT_UP.store(ready, Ordering::Release);
}

pub fn native_brought_up() -> bool {
    NATIVE_BROUGHT_UP.load(Ordering::Acquire)
}

/// Static driver table for registration through `kernel-v3/src/drivers.rs`.
pub fn driver() -> &'static dyn Driver {
    &WLAN_DRIVER
}

/// Register the WLAN driver with an existing driver registry.
pub fn register(registry: &mut Registry) -> Result<(), DriverError> {
    registry.register_driver(&WLAN_DRIVER)
}

impl Driver for WlanDriverContract {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: WLAN_DRIVER_NAME,
            owner: "wifi",
            description: "Intel AX200 native WLAN bring-up; other WLAN chips are recognised/declined",
            kind: DriverKind::Native,
            matches: WLAN_MATCH_RULES,
        }
    }

    fn probe(&self, id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        let pci = id.pci().ok_or(DriverError::Unsupported)?;
        if is_ax200_id(pci.vendor, pci.device)
            && is_wlan_pci_class(pci.class.base, pci.class.subclass, pci.class.prog_if)
            && native_brought_up()
        {
            return Ok(());
        }
        // Keep the classifier exercised so a future adapter can use it, but
        // never bind recognised-only or generic WLAN devices in this wave.
        let _recognised = lookup_pci(pci.vendor, pci.device).is_some()
            || is_wlan_pci_class(pci.class.base, pci.class.subclass, pci.class.prog_if);
        Err(DriverError::Unsupported)
    }

    fn start(&self, id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError> {
        let pci = id.pci().ok_or(DriverError::Unsupported)?;
        if !is_ax200_id(pci.vendor, pci.device)
            || !is_wlan_pci_class(pci.class.base, pci.class.subclass, pci.class.prog_if)
            || !native_brought_up()
        {
            return Err(DriverError::Unsupported);
        }
        let Some((base, len)) = resources.first_mmio() else {
            return Err(DriverError::ResourceUnavailable);
        };
        // Bring-up touches registers through 0x44c and uses BAR0.
        if base == 0 || len < 0x600 {
            return Err(DriverError::ResourceUnavailable);
        }
        // Lifecycle callbacks stay stateless. Register-level bring-up runs in
        // kernel-v3/src/wifi.rs (virtual model today; physical MMIO never
        // installed by this wave).
        Ok(())
    }

    fn poll(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<u32, DriverError> {
        Ok(0)
    }

    fn stop(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        Ok(())
    }
}

/// Minimal classification used by tests and diagnostics; independent of a
/// populated registry.
pub fn is_claimed_ax200(id: &HardwareId) -> bool {
    id.pci().is_some_and(|pci| {
        is_ax200_id(pci.vendor, pci.device)
            && is_wlan_pci_class(pci.class.base, pci.class.subclass, pci.class.prog_if)
    })
}

/// Check whether a USB ID is treated as a generic WLAN class by the contract.
pub const fn usb_id_is_wlan_class(class: u8, subclass: u8, protocol: u8) -> bool {
    is_wlan_usb_class(class, subclass, protocol)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustos_drivers::{DeviceState, PciAddress, PciClass, PciId, Resource};
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn ax200_id() -> HardwareId {
        HardwareId::Pci(PciId::new(
            PciAddress::new(0, 12, 0),
            0x8086,
            0x2723,
            PciClass::new(0x02, 0x80, 0x00),
            0x1a,
            0,
        ))
    }

    #[test]
    fn registry_binds_synthetic_ax200_with_mmio() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        set_native_brought_up(true);
        let mut registry = Registry::new();
        register(&mut registry).unwrap();
        assert!(register(&mut registry).is_err());
        let mut resources = ResourceSet::new();
        resources.push(Resource::mmio(0xfe00_0000, 0x1000)).unwrap();
        let index = registry
            .add_device(ax200_id(), resources, "synthetic-pci")
            .unwrap();
        registry.bind_device(index).unwrap();
        assert_eq!(registry.device(index).unwrap().state, DeviceState::Active);
        assert_eq!(
            registry.active_driver_descriptor(index).unwrap().name,
            WLAN_DRIVER_NAME
        );
        set_native_brought_up(false);
    }

    #[test]
    fn registry_declines_recognised_only_wlan_without_failure() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        set_native_brought_up(true);
        let mut registry = Registry::new();
        register(&mut registry).unwrap();
        let id = HardwareId::Pci(PciId::new(
            PciAddress::new(0, 13, 0),
            0x8086,
            0x2725,
            PciClass::new(0x02, 0x80, 0x00),
            0,
            0,
        ));
        let mut resources = ResourceSet::new();
        resources.push(Resource::mmio(0xfe00_0000, 0x1000)).unwrap();
        let index = registry.add_device(id, resources, "synthetic-pci").unwrap();
        assert!(registry.bind_device(index).is_err());
        let record = registry.device(index).unwrap();
        assert_eq!(record.state, DeviceState::Unbound);
        assert_eq!(record.failed_attempts, 0);
        assert_eq!(record.declined_by, Some(WLAN_DRIVER_NAME));
        set_native_brought_up(false);
    }

    #[test]
    fn ax200_without_mmio_is_not_reported_active() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        set_native_brought_up(true);
        let mut registry = Registry::new();
        register(&mut registry).unwrap();
        let index = registry
            .add_device(ax200_id(), ResourceSet::new(), "synthetic-pci")
            .unwrap();
        assert!(registry.bind_device(index).is_err());
        let record = registry.device(index).unwrap();
        assert_eq!(record.state, DeviceState::Failed);
        assert_eq!(record.failed_attempts, 1);
        set_native_brought_up(false);
    }

    #[test]
    fn physical_ax200_stays_unbound_until_native_transport_is_ready() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        set_native_brought_up(false);
        let mut registry = Registry::new();
        register(&mut registry).unwrap();
        let mut resources = ResourceSet::new();
        resources.push(Resource::mmio(0xfe00_0000, 0x1000)).unwrap();
        let index = registry
            .add_device(ax200_id(), resources, "physical-pci")
            .unwrap();
        assert!(registry.bind_device(index).is_err());
        let record = registry.device(index).unwrap();
        assert_eq!(record.state, DeviceState::Unbound);
        assert_eq!(record.failed_attempts, 0);
        assert_eq!(record.declined_by, Some(WLAN_DRIVER_NAME));
    }

    #[test]
    fn ethernet_and_usb_bt_are_not_claimed() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        set_native_brought_up(false);
        let mut registry = Registry::new();
        register(&mut registry).unwrap();
        let eth = HardwareId::Pci(PciId::new(
            PciAddress::new(0, 3, 0),
            0x8086,
            0x100e,
            PciClass::ETHERNET,
            0,
            0,
        ));
        let index = registry
            .add_device(eth, ResourceSet::new(), "synthetic-pci")
            .unwrap();
        assert!(registry.bind_device(index).is_err());
        assert_eq!(registry.device(index).unwrap().state, DeviceState::Unbound);
        assert!(usb_id_is_wlan_class(0xe0, 0x01, 0x00));
        assert!(!usb_id_is_wlan_class(0xe0, 0x01, 0x01));
        assert!(is_claimed_ax200(&ax200_id()));
    }
}
