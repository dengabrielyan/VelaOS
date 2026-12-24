//! Allocation-free parsing of a 256-byte PCI configuration space snapshot.
//!
//! This module performs no port I/O. A kernel adapter fills a [`PciConfig`]
//! from either real enumeration (when the platform owner enables it) or from
//! a synthetic test fixture, and passes the snapshot here for WLAN class,
//! capability and ID classification.

use core::fmt;

use crate::capabilities::WlanCapabilities;
use crate::ids::{WlanChip, lookup_pci};

pub const PCI_CONFIG_SIZE: usize = 256;

pub const PCI_COMMAND_OFFSET: u8 = 0x04;
pub const PCI_COMMAND_IO_SPACE: u16 = 0x0001;
pub const PCI_COMMAND_MEMORY_SPACE: u16 = 0x0002;
pub const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;
pub const PCI_COMMAND_INTX_DISABLE: u16 = 0x0400;

const PCI_STATUS_CAPABILITIES_LIST: u16 = 0x0010;
const PCI_HEADER_TYPE_MASK: u8 = 0x7f;
const PCI_CAP_POINTER: u8 = 0x34;
const PCI_BAR_FIRST: u8 = 0x10;
const PCI_BAR_COUNT: usize = 6;

/// A PCI bus/device/function address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    pub const fn new(bus: u8, device: u8, function: u8) -> Self {
        Self {
            bus,
            device,
            function,
        }
    }
}

impl fmt::Display for PciAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x}:{:02x}.{}", self.bus, self.device, self.function)
    }
}

/// Immutable snapshot of the standard 256-byte type-0/1 PCI config space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciConfig {
    bytes: [u8; PCI_CONFIG_SIZE],
}

impl PciConfig {
    pub const fn from_bytes(bytes: [u8; PCI_CONFIG_SIZE]) -> Self {
        Self { bytes }
    }

    pub const fn zeroed() -> Self {
        Self {
            bytes: [0; PCI_CONFIG_SIZE],
        }
    }

    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < PCI_CONFIG_SIZE {
            return None;
        }
        let mut copy = [0u8; PCI_CONFIG_SIZE];
        copy.copy_from_slice(&bytes[..PCI_CONFIG_SIZE]);
        Some(Self { bytes: copy })
    }

    pub const fn as_bytes(&self) -> &[u8; PCI_CONFIG_SIZE] {
        &self.bytes
    }

    pub const fn read8(&self, offset: u8) -> u8 {
        let index = offset as usize;
        if index < PCI_CONFIG_SIZE {
            self.bytes[index]
        } else {
            0xff
        }
    }

    pub const fn read16(&self, offset: u8) -> u16 {
        let index = offset as usize;
        if index + 1 < PCI_CONFIG_SIZE {
            u16::from_le_bytes([self.bytes[index], self.bytes[index + 1]])
        } else {
            0xffff
        }
    }

    pub const fn read32(&self, offset: u8) -> u32 {
        let index = offset as usize;
        if index + 3 < PCI_CONFIG_SIZE {
            u32::from_le_bytes([
                self.bytes[index],
                self.bytes[index + 1],
                self.bytes[index + 2],
                self.bytes[index + 3],
            ])
        } else {
            0xffff_ffff
        }
    }

    pub const fn vendor_id(&self) -> u16 {
        self.read16(0x00)
    }

    pub const fn device_id(&self) -> u16 {
        self.read16(0x02)
    }

    pub const fn command(&self) -> u16 {
        self.read16(PCI_COMMAND_OFFSET)
    }

    pub const fn status(&self) -> u16 {
        self.read16(0x06)
    }

    pub const fn revision(&self) -> u8 {
        self.read8(0x08)
    }

    pub const fn prog_if(&self) -> u8 {
        self.read8(0x09)
    }

    pub const fn subclass(&self) -> u8 {
        self.read8(0x0a)
    }

    pub const fn base_class(&self) -> u8 {
        self.read8(0x0b)
    }

    pub const fn header_type(&self) -> u8 {
        self.read8(0x0e)
    }

    pub const fn is_endpoint(&self) -> bool {
        self.header_type() & PCI_HEADER_TYPE_MASK == 0
    }

    pub const fn subsystem_vendor(&self) -> u16 {
        if self.is_endpoint() {
            self.read16(0x2c)
        } else {
            0
        }
    }

    pub const fn subsystem_device(&self) -> u16 {
        if self.is_endpoint() {
            self.read16(0x2e)
        } else {
            0
        }
    }

    /// Decode one memory BAR. For a 64-bit BAR at `index`, the upper half is
    /// consumed from `index + 1` and reported as `None` at that slot.
    pub fn bar(&self, index: usize) -> Option<PciBar> {
        if index >= PCI_BAR_COUNT {
            return None;
        }
        let mut current = 0usize;
        while current <= index {
            let raw = self.read32(PCI_BAR_FIRST + (current as u8) * 4);
            if current == index {
                return self.decode_bar(index, raw);
            }
            let is_memory = raw & 1 == 0;
            let is_64bit = is_memory && (raw >> 1) & 0x3 == 2;
            current += if is_64bit { 2 } else { 1 };
        }
        None
    }

    fn decode_bar(&self, index: usize, raw: u32) -> Option<PciBar> {
        if raw == 0 || raw == 0xffff_ffff {
            return None;
        }
        if raw & 1 != 0 {
            return Some(PciBar::Io { base: raw & !0x3 });
        }
        let kind = (raw >> 1) & 0x3;
        match kind {
            0 => Some(PciBar::Memory32 {
                base: raw & !0xf,
                prefetchable: raw & 0x8 != 0,
            }),
            2 if index + 1 < PCI_BAR_COUNT => {
                let upper = self.read32(PCI_BAR_FIRST + ((index + 1) as u8) * 4);
                Some(PciBar::Memory64 {
                    base: ((raw as u64) & !0xf) | ((upper as u64) << 32),
                    prefetchable: raw & 0x8 != 0,
                })
            }
            _ => Some(PciBar::Reserved { raw }),
        }
    }

    pub fn capabilities(&self) -> PciCapabilities {
        let mut result = PciCapabilities::default();
        if self.status() & PCI_STATUS_CAPABILITIES_LIST == 0 {
            return result;
        }
        let mut pointer = self.read8(PCI_CAP_POINTER) & !0x3;
        let mut visited = [0u8; 48];
        let mut visited_len = 0usize;
        while pointer >= 0x40 && (pointer as usize) + 2 <= PCI_CONFIG_SIZE {
            if visited[..visited_len].contains(&pointer) {
                break;
            }
            if visited_len < visited.len() {
                visited[visited_len] = pointer;
                visited_len += 1;
            }
            let id = self.read8(pointer);
            result.count = result.count.saturating_add(1);
            match id {
                0x01 => {
                    result.pm = true;
                    result.pm_offset = Some(pointer);
                }
                0x05 => {
                    result.msi = true;
                    result.msi_offset = Some(pointer);
                }
                0x09 => {
                    result.vendor_specific = true;
                    result.vendor_offset = Some(pointer);
                }
                0x10 => {
                    result.pcie = true;
                    result.pcie_offset = Some(pointer);
                    result.pcie_link = parse_pcie_link(self, pointer);
                }
                0x11 => {
                    result.msix = true;
                    result.msix_offset = Some(pointer);
                }
                _ => {}
            }
            let next = self.read8(pointer + 1) & !0x3;
            if next == 0 || next == pointer {
                break;
            }
            pointer = next;
        }
        result
    }
}

/// Decoded PCI BAR base. BAR sizing requires destructive probing and is not
/// inferred from a read-only snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PciBar {
    Io { base: u32 },
    Memory32 { base: u32, prefetchable: bool },
    Memory64 { base: u64, prefetchable: bool },
    Reserved { raw: u32 },
}

impl PciBar {
    pub const fn base(self) -> Option<u64> {
        match self {
            Self::Io { base } => Some(base as u64),
            Self::Memory32 { base, .. } => Some(base as u64),
            Self::Memory64 { base, .. } => Some(base),
            Self::Reserved { .. } => None,
        }
    }

    pub const fn is_memory(self) -> bool {
        matches!(self, Self::Memory32 { .. } | Self::Memory64 { .. })
    }
}

/// PCI Express link speed decoded from the link capability/status fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PcieSpeed {
    #[default]
    Unknown,
    Gen1,
    Gen2,
    Gen3,
    Gen4,
    Gen5,
}

impl PcieSpeed {
    pub const fn from_code(code: u32) -> Self {
        match code & 0xf {
            1 => Self::Gen1,
            2 => Self::Gen2,
            3 => Self::Gen3,
            4 => Self::Gen4,
            5 => Self::Gen5,
            _ => Self::Unknown,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Gen1 => "2.5 GT/s",
            Self::Gen2 => "5 GT/s",
            Self::Gen3 => "8 GT/s",
            Self::Gen4 => "16 GT/s",
            Self::Gen5 => "32 GT/s",
        }
    }
}

/// PCIe link capabilities and current status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PcieLink {
    pub max_speed: PcieSpeed,
    pub max_width: u8,
    pub current_speed: PcieSpeed,
    pub current_width: u8,
}

impl fmt::Display for PcieLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "x{} @ {} (max x{} @ {})",
            self.current_width,
            self.current_speed.as_str(),
            self.max_width,
            self.max_speed.as_str()
        )
    }
}

fn parse_pcie_link(config: &PciConfig, cap: u8) -> Option<PcieLink> {
    if cap < 0x40 || (cap as usize) + 0x14 > PCI_CONFIG_SIZE {
        return None;
    }
    let cap_dword = config.read32(cap + 0x0c);
    let status_word = config.read16(cap + 0x12);
    Some(PcieLink {
        max_speed: PcieSpeed::from_code(cap_dword),
        max_width: (((cap_dword >> 4) & 0x3f) as u8).saturating_add(1),
        current_speed: PcieSpeed::from_code(status_word as u32),
        current_width: (((status_word >> 4) & 0x3f) as u8).saturating_add(1),
    })
}

/// Compact summary of the capability linked list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PciCapabilities {
    pub count: u8,
    pub pm: bool,
    pub msi: bool,
    pub msix: bool,
    pub pcie: bool,
    pub vendor_specific: bool,
    pub pm_offset: Option<u8>,
    pub msi_offset: Option<u8>,
    pub msix_offset: Option<u8>,
    pub pcie_offset: Option<u8>,
    pub vendor_offset: Option<u8>,
    pub pcie_link: Option<PcieLink>,
}

/// How a PCI class tuple maps to WLAN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PciClassKind {
    /// Vendor/device IDs did not indicate WLAN and class is not WLAN.
    NotWlan,
    /// `02.80.xx`, the class used by Wi-Fi controllers including Intel and
    /// MediaTek PCIe parts.
    NetworkOther,
    /// `0d.20.xx` or `0d.21.xx`, the PCI Wireless Controller 802.11 classes.
    Wireless80211,
    /// `0d.80.xx`, generic wireless controller.
    WirelessOther,
}

/// Classify a PCI base/subclass/prog-if tuple.
pub const fn classify_pci_class(base: u8, subclass: u8, prog_if: u8) -> PciClassKind {
    match (base, subclass) {
        (0x02, 0x80) => PciClassKind::NetworkOther,
        (0x0d, 0x20 | 0x21) => PciClassKind::Wireless80211,
        (0x0d, 0x80) => PciClassKind::WirelessOther,
        _ => {
            let _ = prog_if;
            PciClassKind::NotWlan
        }
    }
}

pub const fn is_wlan_pci_class(base: u8, subclass: u8, prog_if: u8) -> bool {
    !matches!(
        classify_pci_class(base, subclass, prog_if),
        PciClassKind::NotWlan
    )
}

/// Full WLAN-oriented view of one PCI config snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciWlanInfo {
    pub vendor_id: u16,
    pub device_id: u16,
    pub revision: u8,
    pub class_kind: PciClassKind,
    pub class_code: [u8; 3],
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub bar0: Option<PciBar>,
    pub capabilities: PciCapabilities,
    pub chip: Option<WlanChip>,
}

impl PciWlanInfo {
    pub fn chip_capabilities(&self) -> Option<WlanCapabilities> {
        self.chip.map(WlanChip::capabilities)
    }

    pub const fn is_known_chip(&self) -> bool {
        self.chip.is_some()
    }
}

/// Parse a config snapshot and return it if its WLAN class or known ID marks
/// it as a WLAN controller.
pub fn parse_wlan_pci(config: &PciConfig) -> Option<PciWlanInfo> {
    let chip = lookup_pci(config.vendor_id(), config.device_id());
    let class_kind = classify_pci_class(config.base_class(), config.subclass(), config.prog_if());
    if chip.is_none() && class_kind == PciClassKind::NotWlan {
        return None;
    }
    let capabilities = config.capabilities();
    Some(PciWlanInfo {
        vendor_id: config.vendor_id(),
        device_id: config.device_id(),
        revision: config.revision(),
        class_kind,
        class_code: [config.base_class(), config.subclass(), config.prog_if()],
        subsystem_vendor: config.subsystem_vendor(),
        subsystem_device: config.subsystem_device(),
        bar0: config.bar(0),
        capabilities,
        chip,
    })
}

/// Command-register bits a native memory-mapped WLAN driver sets before
/// decoding its BAR. INTx is disabled because this driver poll s status.
pub const fn driver_command_bits(original: u16) -> u16 {
    original | PCI_COMMAND_MEMORY_SPACE | PCI_COMMAND_BUS_MASTER | PCI_COMMAND_INTX_DISABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put16(bytes: &mut [u8; 256], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(bytes: &mut [u8; 256], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn ax200_config() -> PciConfig {
        let mut bytes = [0u8; 256];
        put16(&mut bytes, 0x00, 0x8086);
        put16(&mut bytes, 0x02, 0x2723);
        put16(&mut bytes, 0x04, 0x0006);
        put16(&mut bytes, 0x06, 0x0010);
        bytes[0x08] = 0x1a;
        bytes[0x09] = 0x00;
        bytes[0x0a] = 0x80;
        bytes[0x0b] = 0x02;
        bytes[0x0e] = 0x00;
        put32(&mut bytes, 0x10, 0xfe00_0000);
        put16(&mut bytes, 0x2c, 0x8086);
        put16(&mut bytes, 0x2e, 0x0084);
        bytes[0x34] = 0x40;
        // PCIe capability at 0x40 -> MSI at 0x70 -> end.
        bytes[0x40] = 0x10;
        bytes[0x41] = 0x70;
        put32(&mut bytes, 0x4c, ((2 - 1) << 4) | 2); // max Gen2 x2 (raw width-1)
        put16(&mut bytes, 0x52, ((2 - 1) << 4) | 2); // current Gen2 x2
        bytes[0x70] = 0x05;
        bytes[0x71] = 0x00;
        PciConfig::from_bytes(bytes)
    }

    #[test]
    fn parses_synthetic_ax200_caps_bar_and_pcie_link() {
        let config = ax200_config();
        let info = parse_wlan_pci(&config).unwrap();
        assert_eq!(info.chip, Some(WlanChip::IntelAx200));
        assert_eq!(info.class_kind, PciClassKind::NetworkOther);
        assert_eq!(info.class_code, [0x02, 0x80, 0x00]);
        assert_eq!(
            info.bar0,
            Some(PciBar::Memory32 {
                base: 0xfe00_0000,
                prefetchable: false
            })
        );
        assert!(info.capabilities.pcie);
        assert!(info.capabilities.msi);
        assert_eq!(info.capabilities.pcie_offset, Some(0x40));
        let link = info.capabilities.pcie_link.unwrap();
        assert_eq!(link.max_speed, PcieSpeed::Gen2);
        assert_eq!(link.current_speed, PcieSpeed::Gen2);
        assert_eq!(link.max_width, 2);
        assert_eq!(link.current_width, 2);
        assert_eq!(link.to_string(), "x2 @ 5 GT/s (max x2 @ 5 GT/s)");
    }

    #[test]
    fn decodes_64bit_bar_and_skips_upper_half() {
        let mut bytes = [0u8; 256];
        put16(&mut bytes, 0x00, 0x8086);
        put16(&mut bytes, 0x02, 0x2725);
        bytes[0x0a] = 0x80;
        bytes[0x0b] = 0x02;
        put32(&mut bytes, 0x10, 0x0000_0004); // 64-bit memory BAR
        put32(&mut bytes, 0x14, 0x0000_00c0);
        let config = PciConfig::from_bytes(bytes);
        assert_eq!(
            config.bar(0),
            Some(PciBar::Memory64 {
                base: 0x0000_00c0_0000_0000,
                prefetchable: false
            })
        );
        assert_eq!(config.bar(1), None);
    }

    #[test]
    fn rejects_network_and_storage_non_wlan_devices() {
        let mut bytes = [0u8; 256];
        put16(&mut bytes, 0x00, 0x8086);
        put16(&mut bytes, 0x02, 0x100e); // e1000 Ethernet
        bytes[0x0a] = 0x00;
        bytes[0x0b] = 0x02;
        assert_eq!(parse_wlan_pci(&PciConfig::from_bytes(bytes)), None);

        // Known AX200 ID with an obviously wrong class still reports known
        // ID; the native driver must reject it on class validation.
        put16(&mut bytes, 0x02, 0x2723);
        bytes[0x0a] = 0x06;
        bytes[0x0b] = 0x01;
        let info = parse_wlan_pci(&PciConfig::from_bytes(bytes)).unwrap();
        assert_eq!(info.class_kind, PciClassKind::NotWlan);
        assert_eq!(info.chip, Some(WlanChip::IntelAx200));
    }

    #[test]
    fn capability_walk_survives_cycle_and_bounds() {
        let mut bytes = [0u8; 256];
        put16(&mut bytes, 0x06, 0x0010);
        bytes[0x34] = 0xfc;
        bytes[0xfc] = 0x05;
        bytes[0xfd] = 0xfc; // points to itself
        let config = PciConfig::from_bytes(bytes);
        let caps = config.capabilities();
        assert_eq!(caps.count, 1);
        assert!(caps.msi);
        assert!(!caps.pcie);
        assert_eq!(caps.msi_offset, Some(0xfc));
    }

    #[test]
    fn class_helpers_cover_both_wlan_class_styles() {
        assert!(is_wlan_pci_class(0x02, 0x80, 0x00));
        assert!(is_wlan_pci_class(0x0d, 0x20, 0));
        assert!(is_wlan_pci_class(0x0d, 0x21, 0));
        assert!(is_wlan_pci_class(0x0d, 0x80, 0));
        assert!(!is_wlan_pci_class(0x02, 0x00, 0));
        assert!(!is_wlan_pci_class(0x01, 0x06, 0x01));
    }

    #[test]
    fn short_snapshot_is_rejected_and_command_bits_preserve_existing() {
        assert!(PciConfig::from_slice(&[0u8; 64]).is_none());
        assert_eq!(
            driver_command_bits(PCI_COMMAND_IO_SPACE),
            PCI_COMMAND_IO_SPACE
                | PCI_COMMAND_MEMORY_SPACE
                | PCI_COMMAND_BUS_MASTER
                | PCI_COMMAND_INTX_DISABLE
        );
    }
}
