//! Bounded WLAN inventory populated from PCI/USB config snapshots.
//!
//! Discovery parsing is pure: the caller supplies synthetic or previously
//! captured descriptors. No probe, scan, port I/O or radio access occurs in
//! this module.

use core::fmt;

use crate::capabilities::{FirmwareRequirement, WlanCapabilities};
use crate::driver::{FirmwareStatus, WlanState};
use crate::ids::{BusKind, SupportLevel, WlanChip};
use crate::pci::{PciAddress, PciClassKind, PciConfig, PcieLink, parse_wlan_pci};
use crate::usb::parse_wlan_usb;

pub const MAX_WLAN_DEVICES: usize = 16;

/// Bus-specific location used by diagnostics and the properties UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WlanLocation {
    Pci(PciAddress),
    Usb { bus: u8, address: u8, interface: u8 },
}

impl fmt::Display for WlanLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pci(address) => write!(f, "pci {}", address),
            Self::Usb {
                bus,
                address,
                interface,
            } => write!(f, "usb {:02x}:{:02x} if{}", bus, address, interface),
        }
    }
}

/// One recognised WLAN function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WlanDeviceInfo {
    pub bus: BusKind,
    pub location: WlanLocation,
    pub vendor_id: u16,
    pub product_id: u16,
    pub revision: u8,
    pub name: &'static str,
    pub chip: Option<WlanChip>,
    pub support: Option<SupportLevel>,
    pub capabilities: Option<WlanCapabilities>,
    pub firmware: Option<FirmwareRequirement>,
    /// True when the bus class itself is a WLAN/RF controller class.
    pub class_wlan: bool,
    /// True when a vendor-specific USB WLAN interface exposes both bulk
    /// endpoints needed by a future USB transport.
    pub usb_bulk_ready: bool,
    pub pcie_link: Option<PcieLink>,
    pub driver_state: WlanState,
    /// Explicitly marks the synthetic AX200 entry used for QEMU selftests.
    /// The properties UI labels it as a model and never as physical Wi-Fi.
    pub virtual_model: bool,
}

impl WlanDeviceInfo {
    pub const fn is_known_chip(&self) -> bool {
        self.chip.is_some()
    }

    pub const fn is_ax200_model(&self) -> bool {
        self.virtual_model && matches!(self.chip, Some(WlanChip::IntelAx200))
    }

    pub const fn firmware_status(&self) -> FirmwareStatus {
        self.driver_state.firmware_status()
    }

    /// Short availability phrase safe for a single UI value cell.
    pub const fn status_short(&self) -> &'static str {
        if self.virtual_model {
            return match self.driver_state {
                WlanState::Detected => "virtual model: detected",
                WlanState::FirmwareRequired => "virtual model: firmware required",
                WlanState::FirmwareLoaded => "virtual model: firmware loaded",
                WlanState::FirmwareBooted => "virtual model: firmware booted (no association)",
                WlanState::RadioBlocked => "virtual model: RF-kill blocked",
                WlanState::Error(_) => "virtual model: driver error",
            };
        }
        match (self.support, self.driver_state) {
            (Some(SupportLevel::NativeBringup), WlanState::FirmwareRequired) => {
                "AX200: firmware required"
            }
            (Some(SupportLevel::NativeBringup), WlanState::FirmwareLoaded) => {
                "AX200: firmware handed to MAC"
            }
            (Some(SupportLevel::NativeBringup), WlanState::FirmwareBooted) => {
                "AX200: firmware booted (no association)"
            }
            (Some(SupportLevel::NativeBringup), WlanState::RadioBlocked) => {
                "AX200: radio blocked by RF-kill"
            }
            (Some(SupportLevel::NativeBringup), WlanState::Error(_)) => "AX200: driver error",
            (Some(SupportLevel::NativeBringup), _) => "AX200: detected",
            (Some(SupportLevel::Recognized), _) => "recognised; native driver not implemented",
            (None, _) => "unsupported WLAN class",
        }
    }

    pub fn write_detail(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        write!(
            out,
            "{} {} ven={:04x} dev={:04x} rev={:02x}: {}",
            self.bus.as_str(),
            self.location,
            self.vendor_id,
            self.product_id,
            self.revision,
            self.name
        )?;
        if let Some(link) = self.pcie_link {
            write!(out, " [{}]", link)?;
        }
        if let Some(caps) = self.capabilities {
            out.write_str("; ")?;
            caps.write_summary(out)?;
        }
        if let Some(firmware) = self.firmware {
            if firmware.required {
                write!(out, "; firmware {}", firmware.family)?;
                if firmware.max_api >= firmware.min_api && firmware.max_api != 0 {
                    write!(out, " API {}-{}", firmware.min_api, firmware.max_api)?;
                }
            }
        }
        write!(
            out,
            "; status {}; association not implemented",
            self.driver_state.as_str()
        )
    }

    pub fn write_line(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        out.write_str("WLAN: ")?;
        self.write_detail(out)
    }
}

/// Fixed-capacity inventory that never allocates.
#[derive(Clone, Copy, Debug)]
pub struct WlanInventory {
    slots: [Option<WlanDeviceInfo>; MAX_WLAN_DEVICES],
    count: usize,
}

impl Default for WlanInventory {
    fn default() -> Self {
        Self::new()
    }
}

impl WlanInventory {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_WLAN_DEVICES],
            count: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn devices(&self) -> impl Iterator<Item = &WlanDeviceInfo> {
        self.slots[..self.count].iter().filter_map(Option::as_ref)
    }

    pub fn get(&self, index: usize) -> Option<&WlanDeviceInfo> {
        if index < self.count {
            self.slots[index].as_ref()
        } else {
            None
        }
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut WlanDeviceInfo> {
        if index < self.count {
            self.slots[index].as_mut()
        } else {
            None
        }
    }

    fn push(&mut self, info: WlanDeviceInfo) -> Option<usize> {
        if self.count >= MAX_WLAN_DEVICES
            || self
                .devices()
                .any(|existing| existing.bus == info.bus && existing.location == info.location)
        {
            return None;
        }
        let index = self.count;
        self.slots[index] = Some(info);
        self.count += 1;
        Some(index)
    }

    pub fn push_pci(&mut self, config: &PciConfig) -> Option<usize> {
        self.push_pci_at(PciAddress::default(), config)
    }

    /// Classify one PCI config snapshot and append it if it is a WLAN
    /// function (known ID or WLAN/RF class).
    pub fn push_pci_at(&mut self, address: PciAddress, config: &PciConfig) -> Option<usize> {
        let parsed = parse_wlan_pci(config)?;
        let chip = parsed.chip;
        let info = WlanDeviceInfo {
            bus: BusKind::Pci,
            location: WlanLocation::Pci(address),
            vendor_id: parsed.vendor_id,
            product_id: parsed.device_id,
            revision: parsed.revision,
            name: chip.map_or("Unclassified WLAN controller", WlanChip::name),
            chip,
            support: chip.map(WlanChip::support),
            capabilities: chip.map(WlanChip::capabilities),
            firmware: chip.map(WlanChip::firmware),
            class_wlan: parsed.class_kind != PciClassKind::NotWlan,
            usb_bulk_ready: false,
            pcie_link: parsed.capabilities.pcie_link,
            driver_state: WlanState::Detected,
            virtual_model: false,
        };
        self.push(info)
    }

    /// Parse device/configuration descriptors and append a USB WLAN
    /// interface if its class or VID/PID matches.
    pub fn push_usb(
        &mut self,
        bus: u8,
        address: u8,
        device_descriptor: &[u8],
        config_descriptors: &[u8],
    ) -> Option<usize> {
        let parsed = parse_wlan_usb(device_descriptor, config_descriptors)?;
        let chip = parsed.chip;
        let info = WlanDeviceInfo {
            bus: BusKind::Usb,
            location: WlanLocation::Usb {
                bus,
                address,
                interface: parsed.interface.number,
            },
            vendor_id: parsed.device.id_vendor,
            product_id: parsed.device.id_product,
            revision: (parsed.device.device_version_bcd >> 8) as u8,
            name: chip.map_or("USB WLAN controller", WlanChip::name),
            chip,
            support: chip.map(WlanChip::support),
            capabilities: chip.map(WlanChip::capabilities),
            firmware: chip.map(WlanChip::firmware),
            class_wlan: parsed.interface_class_wlan,
            usb_bulk_ready: parsed.interface.has_bulk_pair(),
            pcie_link: None,
            driver_state: WlanState::Detected,
            virtual_model: false,
        };
        self.push(info)
    }

    pub fn update_driver_state(&mut self, index: usize, state: WlanState) -> bool {
        if let Some(info) = self.get_mut(index) {
            info.driver_state = state;
            true
        } else {
            false
        }
    }

    /// Return the first Intel AX200 entry, if present.
    pub fn find_ax200(&self) -> Option<&WlanDeviceInfo> {
        self.devices()
            .find(|info| matches!(info.chip, Some(WlanChip::IntelAx200)))
    }
}

pub fn write_inventory(inventory: &WlanInventory, out: &mut dyn fmt::Write) -> fmt::Result {
    if inventory.is_empty() {
        return out.write_str("WLAN: no controllers discovered");
    }
    let mut first = true;
    for info in inventory.devices() {
        if !first {
            out.write_str("\n")?;
        }
        first = false;
        info.write_line(out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    fn pci_config(vendor: u16, product: u16, class: [u8; 3], bar0: u32) -> PciConfig {
        let mut bytes = [0u8; 256];
        bytes[0..2].copy_from_slice(&vendor.to_le_bytes());
        bytes[2..4].copy_from_slice(&product.to_le_bytes());
        bytes[0x09] = class[2];
        bytes[0x0a] = class[1];
        bytes[0x0b] = class[0];
        bytes[0x10..0x14].copy_from_slice(&bar0.to_le_bytes());
        PciConfig::from_bytes(bytes)
    }

    #[test]
    fn pci_inventory_carries_chip_caps_firmware_and_link() {
        let config = pci_config(0x8086, 0x2723, [0x02, 0x80, 0x00], 0xfe00_0000);
        let mut inv = WlanInventory::new();
        let index = inv.push_pci_at(PciAddress::new(1, 0, 0), &config).unwrap();
        let info = inv.get(index).unwrap();
        assert_eq!(info.chip, Some(WlanChip::IntelAx200));
        assert_eq!(info.support, Some(SupportLevel::NativeBringup));
        assert_eq!(info.firmware.unwrap().family, "iwlwifi-cc-a0");
        assert!(info.class_wlan);

        let mut text = String::new();
        info.write_detail(&mut text).unwrap();
        assert!(text.contains("Intel Wi-Fi 6 AX200"));
        assert!(text.contains("association not implemented"));
    }

    #[test]
    fn unknown_wlan_class_is_inventoried_but_unsupported() {
        let config = pci_config(0x1abc, 0x0001, [0x02, 0x80, 0x00], 0x1000_0000);
        let mut inv = WlanInventory::new();
        let i = inv.push_pci(&config).unwrap();
        let info = inv.get(i).unwrap();
        assert_eq!(info.chip, None);
        assert!(info.class_wlan);
        assert_eq!(info.status_short(), "unsupported WLAN class");
        assert_eq!(info.capabilities, None);
    }

    #[test]
    fn inventory_ignores_ethernet_and_deduplicates_location() {
        let eth = pci_config(0x8086, 0x100e, [0x02, 0x00, 0x00], 0xfebc_0000);
        let ax = pci_config(0x8086, 0x2723, [0x02, 0x80, 0x00], 0xfe00_0000);
        let mut inv = WlanInventory::new();
        assert_eq!(inv.push_pci(&eth), None);
        let address = PciAddress::new(0, 4, 0);
        assert!(inv.push_pci_at(address, &ax).is_some());
        assert_eq!(inv.push_pci_at(address, &ax), None);
        assert_eq!(inv.len(), 1);
    }

    #[test]
    fn usb_inventory_records_bulk_pair_and_location() {
        let mut device = [0u8; 18];
        device[0] = 18;
        device[1] = 1;
        device[8..10].copy_from_slice(&0x0bdau16.to_le_bytes());
        device[10..12].copy_from_slice(&0x8179u16.to_le_bytes());
        let mut config = [0u8; 32];
        let mut p = 0;
        for value in [9, 2, 32, 0, 1, 1, 0, 0x80, 50] {
            config[p] = value;
            p += 1;
        }
        for value in [9, 4, 0, 0, 2, 0xff, 0xff, 0xff, 0] {
            config[p] = value;
            p += 1;
        }
        for value in [7, 5, 0x81, 2, 0, 2, 0] {
            config[p] = value;
            p += 1;
        }
        for value in [7, 5, 0x02, 2, 0, 2, 0] {
            config[p] = value;
            p += 1;
        }
        let parsed = parse_wlan_usb(&device, &config).unwrap();
        assert_eq!(parsed.device.id_product, 0x8179);
        assert!(parsed.has_bulk_pair());
        let mut inv = WlanInventory::new();
        let i = inv.push_usb(2, 7, &device, &config).unwrap();
        let info = inv.get(i).unwrap();
        assert!(info.usb_bulk_ready);
        assert_eq!(info.location.to_string(), "usb 02:07 if0");
        assert!(info.status_short().contains("recognised"));
    }
}
