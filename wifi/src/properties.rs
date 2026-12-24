//! System-properties model for the network section.
//!
//! This layer deliberately separates a guest Ethernet controller from a WLAN
//! adapter. In particular, [`EthernetCarrier::HostWifi`] records the common
//! virtual-machine case where the guest sees an emulated Ethernet NIC while
//! the host's uplink happens to be Wi-Fi. That is **not** WLAN support in the
//! guest and must never be displayed as such.

use core::fmt;

use crate::control::WlanLinkSnapshot;
use crate::driver::{FirmwareStatus, WlanState};
use crate::ids::{BusKind, WlanChip};
use crate::inventory::{WlanDeviceInfo, WlanInventory};

pub const MAX_WLAN_PROPERTIES: usize = 4;
pub const MAX_ETHERNET_PROPERTIES: usize = 4;
pub const MAX_PROPERTY_ROWS: usize = MAX_WLAN_PROPERTIES + MAX_ETHERNET_PROPERTIES;

/// What carries a guest Ethernet link outside the guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EthernetCarrier {
    /// Physical/wired Ethernet (or a virtual NIC backed by Ethernet).
    WiredEthernet,
    /// The guest sees Ethernet, but the host carries that traffic over its
    /// own Wi-Fi connection. Still an Ethernet NIC in the guest.
    HostWifi,
    /// Host transport is not known from inside the guest. Do not guess WLAN.
    Unknown,
}

impl EthernetCarrier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WiredEthernet => "wired Ethernet",
            Self::HostWifi => "guest Ethernet via host Wi-Fi",
            Self::Unknown => "host transport unknown",
        }
    }

    pub const fn is_host_wifi(self) -> bool {
        matches!(self, Self::HostWifi)
    }
}

/// One Ethernet adapter shown in system properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EthernetProperty {
    pub interface: &'static str,
    pub driver: &'static str,
    pub link_up: bool,
    pub carrier: EthernetCarrier,
}

impl EthernetProperty {
    pub const fn new(
        interface: &'static str,
        driver: &'static str,
        link_up: bool,
        carrier: EthernetCarrier,
    ) -> Self {
        Self {
            interface,
            driver,
            link_up,
            carrier,
        }
    }

    pub const fn value_label(&self) -> &'static str {
        match (self.link_up, self.carrier) {
            (true, EthernetCarrier::HostWifi) => "link up; Ethernet via host Wi-Fi",
            (false, EthernetCarrier::HostWifi) => "link down; Ethernet via host Wi-Fi",
            (true, EthernetCarrier::WiredEthernet) => "link up (wired Ethernet)",
            (false, EthernetCarrier::WiredEthernet) => "link down (wired Ethernet)",
            (true, EthernetCarrier::Unknown) => "link up (host transport unknown)",
            (false, EthernetCarrier::Unknown) => "link down (host transport unknown)",
        }
    }

    pub const fn detail(&self) -> &'static str {
        match self.carrier {
            EthernetCarrier::WiredEthernet => {
                "Ethernet NIC in the guest; this is not a WLAN adapter."
            }
            EthernetCarrier::HostWifi => {
                "Guest Ethernet is carried by the host's Wi-Fi uplink. This is not a WLAN adapter and does not indicate guest WLAN support."
            }
            EthernetCarrier::Unknown => {
                "Ethernet NIC in the guest. Host uplink transport is unknown and is not reported as WLAN."
            }
        }
    }
}

/// One WLAN adapter shown in system properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WlanAdapterProperty {
    pub interface: &'static str,
    pub name: &'static str,
    pub bus: BusKind,
    pub status: &'static str,
    pub firmware: &'static str,
    pub detail: &'static str,
    pub is_virtual_model: bool,
    pub association_ready: bool,
}

fn wlan_interface_name(info: &WlanDeviceInfo) -> &'static str {
    if info.virtual_model {
        match info.chip {
            Some(WlanChip::IntelAx200) => "ax200-model",
            Some(WlanChip::RealtekRtl8188eu) => "rtl8188eu-model",
            _ => "wlan-model",
        }
    } else {
        match info.bus {
            BusKind::Pci => "wlan-pci",
            BusKind::Usb => "wlan-usb",
        }
    }
}

fn firmware_static(info: &WlanDeviceInfo) -> &'static str {
    if info.support == Some(crate::ids::SupportLevel::Recognized)
        && info.firmware.is_some_and(|firmware| firmware.required)
    {
        return "required (no native driver)";
    }
    match info.firmware_status() {
        FirmwareStatus::NotRequested => "not requested",
        FirmwareStatus::Required => {
            if matches!(info.chip, Some(WlanChip::IntelAx200)) {
                "iwlwifi-cc-a0-77.ucode required"
            } else {
                "firmware required"
            }
        }
        FirmwareStatus::Loaded => "firmware handed to MAC",
        FirmwareStatus::Booted => "firmware booted",
        FirmwareStatus::RadioBlocked => "not started (RF-kill)",
        FirmwareStatus::Failed => "firmware loading failed",
    }
}

fn wlan_detail(info: &WlanDeviceInfo) -> &'static str {
    if info.virtual_model {
        "Synthetic Intel AX200 PCI model; no physical radio was accessed. No scanning, credentials or association."
    } else {
        match (info.support, info.driver_state) {
            (Some(crate::ids::SupportLevel::NativeBringup), WlanState::FirmwareBooted) => {
                "Native AX200 bring-up core reports firmware booted. Association and data-plane commands are not implemented."
            }
            (Some(crate::ids::SupportLevel::NativeBringup), _) => {
                "Intel AX200 native bring-up target; firmware/radio state is shown above."
            }
            (Some(crate::ids::SupportLevel::Recognized), _) => {
                "Controller family recognised from IDs/capabilities; no native driver is implemented."
            }
            (None, _) => "WLAN class controller with an unknown/unverified chip ID.",
        }
    }
}

impl WlanAdapterProperty {
    pub fn from_device(info: &WlanDeviceInfo) -> Self {
        Self {
            interface: wlan_interface_name(info),
            name: info.name,
            bus: info.bus,
            status: info.status_short(),
            firmware: firmware_static(info),
            detail: wlan_detail(info),
            is_virtual_model: info.virtual_model,
            association_ready: info.driver_state.association_ready(),
        }
    }
}

/// Section label for a property row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertySection {
    Wifi,
    Ethernet,
}

impl PropertySection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::Ethernet => "Ethernet",
        }
    }
}

/// Allocation-free row consumed by a GUI properties list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PropertyRow {
    pub section: PropertySection,
    pub label: &'static str,
    pub value: &'static str,
    pub detail: &'static str,
    pub detail_2: &'static str,
    pub is_virtual_model: bool,
}

/// Scan/connect state row for the WLAN interface. Supplied separately from the
/// adapter inventory so a hardware-only bring-up never looks associated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WlanLinkProperty {
    pub adapter: &'static str,
    pub snapshot: WlanLinkSnapshot,
}

impl WlanLinkProperty {
    pub const fn new(adapter: &'static str, snapshot: WlanLinkSnapshot) -> Self {
        Self { adapter, snapshot }
    }

    pub const fn is_virtual(&self) -> bool {
        self.snapshot.is_virtual()
    }

    pub const fn value_label(&self) -> &'static str {
        self.snapshot.connect_label()
    }

    pub const fn scan_label(&self) -> &'static str {
        self.snapshot.scan_label()
    }

    pub const fn detail(&self) -> &'static str {
        self.snapshot.limitation()
    }
}

/// Network section of system properties. WLAN and Ethernet are independent
/// lists with independent counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkProperties {
    wlan: [Option<WlanAdapterProperty>; MAX_WLAN_PROPERTIES],
    wlan_count: usize,
    ethernet: [Option<EthernetProperty>; MAX_ETHERNET_PROPERTIES],
    ethernet_count: usize,
    link: Option<WlanLinkProperty>,
}

impl Default for NetworkProperties {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkProperties {
    pub const fn new() -> Self {
        Self {
            wlan: [None; MAX_WLAN_PROPERTIES],
            wlan_count: 0,
            ethernet: [None; MAX_ETHERNET_PROPERTIES],
            ethernet_count: 0,
            link: None,
        }
    }

    pub const fn wlan_count(&self) -> usize {
        self.wlan_count
    }

    pub const fn ethernet_count(&self) -> usize {
        self.ethernet_count
    }

    pub fn wlan_adapters(&self) -> impl Iterator<Item = &WlanAdapterProperty> {
        self.wlan[..self.wlan_count]
            .iter()
            .filter_map(Option::as_ref)
    }

    pub fn ethernet_adapters(&self) -> impl Iterator<Item = &EthernetProperty> {
        self.ethernet[..self.ethernet_count]
            .iter()
            .filter_map(Option::as_ref)
    }

    pub const fn link(&self) -> Option<&WlanLinkProperty> {
        self.link.as_ref()
    }

    pub fn set_link(&mut self, link: WlanLinkProperty) {
        self.link = Some(link);
    }

    pub fn with_link(mut self, link: WlanLinkProperty) -> Self {
        self.link = Some(link);
        self
    }

    pub fn push_wlan(&mut self, adapter: WlanAdapterProperty) -> bool {
        if self.wlan_count >= MAX_WLAN_PROPERTIES {
            return false;
        }
        self.wlan[self.wlan_count] = Some(adapter);
        self.wlan_count += 1;
        true
    }

    pub fn push_ethernet(&mut self, adapter: EthernetProperty) -> bool {
        if self.ethernet_count >= MAX_ETHERNET_PROPERTIES {
            return false;
        }
        self.ethernet[self.ethernet_count] = Some(adapter);
        self.ethernet_count += 1;
        true
    }

    /// Build the network section from an inventory and up to four Ethernet
    /// adapters supplied by the NIC/network stack.
    pub fn from_inventory(inventory: &WlanInventory, ethernet: &[EthernetProperty]) -> Self {
        let mut properties = Self::new();
        for device in inventory.devices() {
            if !properties.push_wlan(WlanAdapterProperty::from_device(device)) {
                break;
            }
        }
        for adapter in ethernet.iter().take(MAX_ETHERNET_PROPERTIES) {
            properties.push_ethernet(*adapter);
        }
        properties
    }

    /// True only when an actual Ethernet NIC reports a host-Wi-Fi carrier.
    /// This never implies a guest WLAN adapter.
    pub fn ethernet_via_host_wifi(&self) -> bool {
        self.ethernet_adapters()
            .any(|adapter| adapter.carrier.is_host_wifi())
    }

    pub fn has_wlan_adapter(&self) -> bool {
        self.wlan_count != 0
    }

    /// True when at least one native bring-up path has not reported failure.
    /// This still does not mean that association is implemented.
    pub fn has_bringup_wlan(&self) -> bool {
        self.wlan_adapters().any(|adapter| {
            !adapter.association_ready
                && matches!(
                    adapter.status,
                    "AX200: detected"
                        | "AX200: firmware required"
                        | "AX200: firmware handed to MAC"
                        | "AX200: firmware booted (no association)"
                        | "AX200: radio blocked by RF-kill"
                )
        })
    }

    /// Fill `out` with stable rows for a system-properties screen.
    pub fn ui_rows(&self, out: &mut [PropertyRow]) -> usize {
        let mut written = 0usize;
        for adapter in self.wlan_adapters() {
            if written >= out.len() {
                break;
            }
            out[written] = PropertyRow {
                section: PropertySection::Wifi,
                label: adapter.interface,
                value: adapter.status,
                detail: adapter.firmware,
                detail_2: adapter.detail,
                is_virtual_model: adapter.is_virtual_model,
            };
            written += 1;
        }
        if let Some(link) = self.link.as_ref() {
            if written < out.len() {
                out[written] = PropertyRow {
                    section: PropertySection::Wifi,
                    label: "wifi-link",
                    value: link.value_label(),
                    detail: link.scan_label(),
                    detail_2: link.detail(),
                    is_virtual_model: link.is_virtual(),
                };
                written += 1;
            }
        }
        for adapter in self.ethernet_adapters() {
            if written >= out.len() {
                break;
            }
            out[written] = PropertyRow {
                section: PropertySection::Ethernet,
                label: adapter.interface,
                value: adapter.value_label(),
                detail: adapter.driver,
                detail_2: adapter.detail(),
                is_virtual_model: false,
            };
            written += 1;
        }
        written
    }

    /// Write only the WLAN rows. Useful when the NIC/network provider owns
    /// the separate Ethernet snapshot and the caller must not claim
    /// "no adapter" on its behalf.
    pub fn write_wifi_summary(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        if self.wlan_count == 0 {
            out.write_str("Wi-Fi: no WLAN controller\n")?;
        }
        for adapter in self.wlan_adapters() {
            write!(
                out,
                "Wi-Fi: {} ({}, {}) — {}; firmware: {}",
                adapter.name,
                adapter.interface,
                adapter.bus.as_str(),
                adapter.status,
                adapter.firmware
            )?;
            if adapter.is_virtual_model {
                out.write_str(" [virtual model, no physical radio]")?;
            }
            out.write_str("\n")?;
        }
        if let Some(link) = self.link.as_ref() {
            write!(out, "Wi-Fi link ({}): ", link.adapter)?;
            link.snapshot.write_detail(out)?;
            write!(out, " [{}]\n", link.snapshot.limitation())?;
        }
        Ok(())
    }

    /// Write a plain-text system-properties panel section.
    pub fn write_summary(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        self.write_wifi_summary(out)?;
        if self.ethernet_count == 0 {
            out.write_str("Ethernet: no adapter\n")?;
        }
        for adapter in self.ethernet_adapters() {
            write!(
                out,
                "Ethernet: {} ({}) — {}\n",
                adapter.interface,
                adapter.driver,
                adapter.value_label()
            )?;
            if adapter.carrier.is_host_wifi() {
                out.write_str(
                    "  NOTE: this is guest Ethernet carried by host Wi-Fi, not a WLAN adapter.\n",
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pci::{PciAddress, PciConfig};
    use std::string::String;

    fn ax200_inventory() -> WlanInventory {
        let mut bytes = [0u8; 256];
        bytes[0..2].copy_from_slice(&0x8086u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&0x2723u16.to_le_bytes());
        bytes[0x0a] = 0x80;
        bytes[0x0b] = 0x02;
        bytes[0x10..0x14].copy_from_slice(&0xfe00_0000u32.to_le_bytes());
        let config = PciConfig::from_bytes(bytes);
        let mut inv = WlanInventory::new();
        let index = inv.push_pci_at(PciAddress::new(0, 12, 0), &config).unwrap();
        inv.update_driver_state(index, WlanState::FirmwareRequired);
        if let Some(info) = inv.get_mut(index) {
            info.virtual_model = true;
        }
        inv
    }

    #[test]
    fn ethernet_via_host_wifi_is_explicitly_not_wlan() {
        let ethernet =
            EthernetProperty::new("eth0", "e1000 (QEMU)", true, EthernetCarrier::HostWifi);
        let properties = NetworkProperties::from_inventory(&WlanInventory::new(), &[ethernet]);
        assert_eq!(properties.wlan_count(), 0);
        assert_eq!(properties.ethernet_count(), 1);
        assert!(properties.ethernet_via_host_wifi());
        assert!(!properties.has_wlan_adapter());
        let mut rows = [PropertyRow {
            section: PropertySection::Wifi,
            label: "",
            value: "",
            detail: "",
            detail_2: "",
            is_virtual_model: false,
        }; MAX_PROPERTY_ROWS];
        assert_eq!(properties.ui_rows(&mut rows), 1);
        assert_eq!(rows[0].section, PropertySection::Ethernet);
        assert!(rows[0].value.contains("Ethernet via host Wi-Fi"));
        assert!(rows[0].detail_2.contains("not a WLAN adapter"));

        let mut text = String::new();
        properties.write_summary(&mut text).unwrap();
        assert!(text.contains("Wi-Fi: no WLAN controller"));
        assert!(text.contains("guest Ethernet carried by host Wi-Fi, not a WLAN adapter"));
    }

    #[test]
    fn wlan_and_ethernet_are_separate_rows_with_distinct_counts() {
        let inv = ax200_inventory();
        let eth = EthernetProperty::new("eth0", "e1000", false, EthernetCarrier::Unknown);
        let props = NetworkProperties::from_inventory(&inv, &[eth]);
        assert_eq!(props.wlan_count(), 1);
        assert_eq!(props.ethernet_count(), 1);
        assert!(!props.ethernet_via_host_wifi());
        let mut rows = [PropertyRow {
            section: PropertySection::Wifi,
            label: "",
            value: "",
            detail: "",
            detail_2: "",
            is_virtual_model: false,
        }; MAX_PROPERTY_ROWS];
        assert_eq!(props.ui_rows(&mut rows), 2);
        assert_eq!(rows[0].section, PropertySection::Wifi);
        assert!(rows[0].is_virtual_model);
        assert!(rows[0].value.contains("firmware required"));
        assert_eq!(rows[1].section, PropertySection::Ethernet);
        assert!(rows[1].detail_2.contains("not reported as WLAN"));

        let mut text = String::new();
        props.write_summary(&mut text).unwrap();
        assert!(text.contains("iwlwifi-cc-a0-77.ucode required"));
        assert!(text.contains("virtual model, no physical radio"));
    }

    #[test]
    fn link_row_shows_scan_connect_state_and_virtual_limit() {
        let inv = ax200_inventory();
        let snapshot = crate::virtual_model::synthetic_control_snapshot();
        let link = WlanLinkProperty::new("ax200-model", snapshot);
        let eth = EthernetProperty::new("eth0", "e1000", true, EthernetCarrier::HostWifi);
        let props = NetworkProperties::from_inventory(&inv, &[eth]).with_link(link);
        assert!(props.link().is_some());
        let mut rows = [PropertyRow {
            section: PropertySection::Wifi,
            label: "",
            value: "",
            detail: "",
            detail_2: "",
            is_virtual_model: false,
        }; MAX_PROPERTY_ROWS];
        assert_eq!(props.ui_rows(&mut rows), 3);
        assert_eq!(rows[0].section, PropertySection::Wifi);
        assert_eq!(rows[1].label, "wifi-link");
        assert_eq!(rows[1].value, "associated");
        assert_eq!(rows[1].detail, "complete");
        assert!(rows[1].is_virtual_model);
        assert!(rows[1].detail_2.contains("no physical radio"));
        assert_eq!(rows[2].section, PropertySection::Ethernet);
        let mut text = String::new();
        props.write_summary(&mut text).unwrap();
        assert!(text.contains("Wi-Fi link (ax200-model)"));
        assert!(text.contains("ssid=\"RustOS-Lab\""));
        assert!(text.contains("not a WLAN adapter"));
    }

    #[test]
    fn ui_rows_truncate_to_caller_capacity() {
        let mut props = NetworkProperties::new();
        for _ in 0..MAX_ETHERNET_PROPERTIES {
            assert!(props.push_ethernet(EthernetProperty::new(
                "eth0",
                "e1000",
                true,
                EthernetCarrier::WiredEthernet
            )));
        }
        assert!(!props.push_ethernet(EthernetProperty::new(
            "eth1",
            "e1000",
            true,
            EthernetCarrier::WiredEthernet
        )));
        let mut two = [PropertyRow {
            section: PropertySection::Wifi,
            label: "",
            value: "",
            detail: "",
            detail_2: "",
            is_virtual_model: false,
        }; 2];
        assert_eq!(props.ui_rows(&mut two), 2);
        assert_eq!(two[1].section, PropertySection::Ethernet);
    }
}
