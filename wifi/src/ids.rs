//! WLAN controller identification.
//!
//! IDs come from the public PCI ID database and the PCI/USB tables shipped
//! with the Linux `iwlwifi`/`rtlwifi`/`ath9k_htc`/`mt76` drivers.  A match
//! here means "recognised", not "usable": only the Intel AX200 entry has a
//! native bring-up path in this crate.

use crate::capabilities::{
    BandSet, BluetoothSupport, FirmwareRequirement, WifiStandards, WlanCapabilities,
    WlanInterfaceKind,
};

pub const PCI_VENDOR_INTEL: u16 = 0x8086;
pub const PCI_VENDOR_MEDIATEK: u16 = 0x14c3;
pub const PCI_VENDOR_REALTEK: u16 = 0x10ec;
pub const PCI_VENDOR_ATHEROS: u16 = 0x168c;
pub const USB_VENDOR_REALTEK: u16 = 0x0bda;
pub const USB_VENDOR_ATHEROS: u16 = 0x0cf3;

/// Protocol generations relevant to firmware naming/status reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WlanFamily {
    IntelLegacy,
    Intel1000,
    Intel2000,
    Intel5000,
    Intel6000,
    Intel7000,
    Intel8000,
    Intel9000,
    Intel22000,
    IntelAx210,
    MediatekMt79xx,
    RealtekRtl8188e,
    RealtekRtl8192c,
    RealtekRtl8821ae,
    AtherosAr9285,
    AtherosAr9271,
}

impl WlanFamily {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IntelLegacy => "Intel legacy WLAN",
            Self::Intel1000 => "Intel 1000",
            Self::Intel2000 => "Intel 2000/2030",
            Self::Intel5000 => "Intel 4965/3945",
            Self::Intel6000 => "Intel 6000",
            Self::Intel7000 => "Intel 7000",
            Self::Intel8000 => "Intel 8000",
            Self::Intel9000 => "Intel 9000",
            Self::Intel22000 => "Intel 22000",
            Self::IntelAx210 => "Intel AX210 (Bz)",
            Self::MediatekMt79xx => "MediaTek MT79xx",
            Self::RealtekRtl8188e => "Realtek RTL8188E",
            Self::RealtekRtl8192c => "Realtek RTL8192C",
            Self::RealtekRtl8821ae => "Realtek RTL8821AE",
            Self::AtherosAr9285 => "Atheros AR9285",
            Self::AtherosAr9271 => "Atheros AR9271",
        }
    }
}

/// Implementation level. Only `NativeBringup` means that executable driver
/// code exists in this crate (hardware init + firmware context handoff for
/// AX200, still without association/data-plane support).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportLevel {
    NativeBringup,
    Recognized,
}

impl SupportLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NativeBringup => "native bring-up",
            Self::Recognized => "recognised only",
        }
    }
}

/// Controller families recognised by PCI or USB IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WlanChip {
    IntelAx200,
    IntelAx201,
    IntelAx210,
    Intel9560,
    Intel9260,
    Intel8265,
    Intel8260,
    Intel3168,
    Intel3165,
    Intel7265,
    Intel7260,
    Intel2230,
    Intel1000,
    Intel4965,
    Intel3945,
    MediatekMt7921,
    RealtekRtl8188eu,
    RealtekRtl8192cu,
    RealtekRtl8821ae,
    AtherosAr9285,
    AtherosAr9271,
}

const INTEL_LEGACY_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::tri_band(),
    standards: WifiStandards::new().a().b().g(),
    max_channel_width_mhz: 20,
    tx_streams: 1,
    rx_streams: 1,
    bluetooth: BluetoothSupport::None,
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_1000_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::GHZ_2_4_ONLY,
    standards: WifiStandards::new().b().g().n(),
    max_channel_width_mhz: 40,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::None,
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_2230_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::GHZ_2_4_ONLY,
    standards: WifiStandards::new().b().g().n(),
    max_channel_width_mhz: 40,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::Version("Bluetooth 4.0 companion"),
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_4965_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().a().b().g().n(),
    max_channel_width_mhz: 40,
    tx_streams: 3,
    rx_streams: 3,
    bluetooth: BluetoothSupport::None,
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_100_AC_1X1_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().b().g().n().a().ac(),
    max_channel_width_mhz: 80,
    tx_streams: 1,
    rx_streams: 1,
    bluetooth: BluetoothSupport::Version("Bluetooth companion"),
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_2X2_AC_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().b().g().n().a().ac(),
    max_channel_width_mhz: 80,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::Version("Bluetooth companion"),
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_9560_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().b().g().n().a().ac(),
    max_channel_width_mhz: 160,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::Version("Bluetooth 5"),
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_AX200_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().a().b().g().n().ac().ax(),
    max_channel_width_mhz: 160,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::Version("Bluetooth 5.1 companion"),
    interface: WlanInterfaceKind::Pcie,
};

const INTEL_AX201_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().a().b().g().n().ac().ax(),
    max_channel_width_mhz: 160,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::Version("Bluetooth 5.1 companion"),
    interface: WlanInterfaceKind::CnviIntegrated,
};

const INTEL_AX210_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::tri_band(),
    standards: WifiStandards::new().a().b().g().n().ac().ax(),
    max_channel_width_mhz: 160,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::Version("Bluetooth 5.2 companion"),
    interface: WlanInterfaceKind::Pcie,
};

const MT7921_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().a().b().g().n().ac().ax(),
    max_channel_width_mhz: 80,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::Version("Bluetooth 5.2 companion"),
    interface: WlanInterfaceKind::Pcie,
};

const RTL8188EU_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::GHZ_2_4_ONLY,
    standards: WifiStandards::new().b().g().n(),
    max_channel_width_mhz: 40,
    tx_streams: 1,
    rx_streams: 1,
    bluetooth: BluetoothSupport::None,
    interface: WlanInterfaceKind::Usb,
};

const RTL8192CU_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::GHZ_2_4_ONLY,
    standards: WifiStandards::new().b().g().n(),
    max_channel_width_mhz: 40,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::None,
    interface: WlanInterfaceKind::Usb,
};

const RTL8821AE_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::dual_band(),
    standards: WifiStandards::new().a().b().g().n().ac(),
    max_channel_width_mhz: 80,
    tx_streams: 1,
    rx_streams: 1,
    bluetooth: BluetoothSupport::Version("Bluetooth 4.0 companion"),
    interface: WlanInterfaceKind::Pcie,
};

const AR9285_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::GHZ_2_4_ONLY,
    standards: WifiStandards::new().b().g().n(),
    max_channel_width_mhz: 40,
    tx_streams: 2,
    rx_streams: 2,
    bluetooth: BluetoothSupport::None,
    interface: WlanInterfaceKind::Pcie,
};

const AR9271_CAPS: WlanCapabilities = WlanCapabilities {
    bands: BandSet::GHZ_2_4_ONLY,
    standards: WifiStandards::new().b().g().n(),
    max_channel_width_mhz: 40,
    tx_streams: 1,
    rx_streams: 1,
    bluetooth: BluetoothSupport::None,
    interface: WlanInterfaceKind::Usb,
};

impl WlanChip {
    pub const fn name(self) -> &'static str {
        match self {
            Self::IntelAx200 => "Intel Wi-Fi 6 AX200",
            Self::IntelAx201 => "Intel Wi-Fi 6 AX201",
            Self::IntelAx210 => "Intel Wi-Fi 6E AX210",
            Self::Intel9560 => "Intel Wireless-AC 9560",
            Self::Intel9260 => "Intel Wireless-AC 9260",
            Self::Intel8265 => "Intel Dual Band Wireless-AC 8265",
            Self::Intel8260 => "Intel Dual Band Wireless-AC 8260",
            Self::Intel3168 => "Intel Dual Band Wireless-AC 3168",
            Self::Intel3165 => "Intel Dual Band Wireless-AC 3165",
            Self::Intel7265 => "Intel Dual Band Wireless-AC 7265",
            Self::Intel7260 => "Intel Dual Band Wireless-AC 7260",
            Self::Intel2230 => "Intel Centrino Wireless-N 2230",
            Self::Intel1000 => "Intel Centrino Wireless-N 1000",
            Self::Intel4965 => "Intel Wireless WiFi Link 4965AGN",
            Self::Intel3945 => "Intel PRO/Wireless 3945ABG",
            Self::MediatekMt7921 => "MediaTek MT7921",
            Self::RealtekRtl8188eu => "Realtek RTL8188EU",
            Self::RealtekRtl8192cu => "Realtek RTL8192CU",
            Self::RealtekRtl8821ae => "Realtek RTL8821AE",
            Self::AtherosAr9285 => "Qualcomm Atheros AR9285",
            Self::AtherosAr9271 => "Qualcomm Atheros AR9271",
        }
    }

    pub const fn family(self) -> WlanFamily {
        match self {
            Self::IntelAx200 | Self::IntelAx201 => WlanFamily::Intel22000,
            Self::IntelAx210 => WlanFamily::IntelAx210,
            Self::Intel9560 | Self::Intel9260 => WlanFamily::Intel9000,
            Self::Intel8265 | Self::Intel8260 => WlanFamily::Intel8000,
            Self::Intel3168 | Self::Intel3165 | Self::Intel7265 | Self::Intel7260 => {
                WlanFamily::Intel7000
            }
            Self::Intel2230 => WlanFamily::Intel2000,
            Self::Intel1000 => WlanFamily::Intel1000,
            Self::Intel4965 | Self::Intel3945 => WlanFamily::Intel5000,
            Self::MediatekMt7921 => WlanFamily::MediatekMt79xx,
            Self::RealtekRtl8188eu => WlanFamily::RealtekRtl8188e,
            Self::RealtekRtl8192cu => WlanFamily::RealtekRtl8192c,
            Self::RealtekRtl8821ae => WlanFamily::RealtekRtl8821ae,
            Self::AtherosAr9285 => WlanFamily::AtherosAr9285,
            Self::AtherosAr9271 => WlanFamily::AtherosAr9271,
        }
    }

    pub const fn support(self) -> SupportLevel {
        match self {
            Self::IntelAx200 => SupportLevel::NativeBringup,
            _ => SupportLevel::Recognized,
        }
    }

    pub const fn capabilities(self) -> WlanCapabilities {
        match self {
            Self::IntelAx200 => INTEL_AX200_CAPS,
            Self::IntelAx201 => INTEL_AX201_CAPS,
            Self::IntelAx210 => INTEL_AX210_CAPS,
            Self::Intel9560 | Self::Intel9260 => INTEL_9560_CAPS,
            Self::Intel8265 | Self::Intel8260 => INTEL_2X2_AC_CAPS,
            Self::Intel3168 | Self::Intel3165 => INTEL_100_AC_1X1_CAPS,
            Self::Intel7265 | Self::Intel7260 => INTEL_2X2_AC_CAPS,
            Self::Intel2230 => INTEL_2230_CAPS,
            Self::Intel1000 => INTEL_1000_CAPS,
            Self::Intel4965 => INTEL_4965_CAPS,
            Self::Intel3945 => INTEL_LEGACY_CAPS,
            Self::MediatekMt7921 => MT7921_CAPS,
            Self::RealtekRtl8188eu => RTL8188EU_CAPS,
            Self::RealtekRtl8192cu => RTL8192CU_CAPS,
            Self::RealtekRtl8821ae => RTL8821AE_CAPS,
            Self::AtherosAr9285 => AR9285_CAPS,
            Self::AtherosAr9271 => AR9271_CAPS,
        }
    }

    pub const fn firmware(self) -> FirmwareRequirement {
        match self {
            Self::IntelAx200 => FirmwareRequirement::new(
                "iwlwifi-cc-a0",
                50,
                77,
                "Intel 22000-family `.ucode` image; API 77 is the newest used by the AX200 driver",
            ),
            Self::IntelAx201 => FirmwareRequirement::new(
                "iwlwifi-QuZ-a0-hr-b0",
                50,
                77,
                "CNVi AX201 image; some revisions use the Qu-b0-hr-b0 prefix",
            ),
            Self::IntelAx210 => FirmwareRequirement::new(
                "iwlwifi-ty-a0-gf-a0",
                0,
                0,
                "Bz-family firmware prefix; exact API depends on stepping",
            ),
            Self::Intel9560 | Self::Intel9260 => FirmwareRequirement::new(
                "iwlwifi-9260-th-b0-jf-b0",
                0,
                0,
                "9000-family image; some 9560 designs use iwlwifi-QuZ-a0-jf-b0",
            ),
            Self::Intel8265 => {
                FirmwareRequirement::new("iwlwifi-8265", 36, 36, "8265 image (API 36)")
            }
            Self::Intel8260 => {
                FirmwareRequirement::new("iwlwifi-8000C", 36, 36, "8000C image (API 36)")
            }
            Self::Intel3168 => {
                FirmwareRequirement::new("iwlwifi-3168", 0, 29, "3168 image (newest API 29)")
            }
            Self::Intel3165 => {
                FirmwareRequirement::new("iwlwifi-3165", 0, 29, "3165 image (newest API 29)")
            }
            Self::Intel7265 => FirmwareRequirement::new(
                "iwlwifi-7265D",
                0,
                29,
                "7265D image; older 7265 variants use the -7265 prefix",
            ),
            Self::Intel7260 => {
                FirmwareRequirement::new("iwlwifi-7260", 0, 17, "7260 image (newest API 17)")
            }
            Self::Intel2230 => {
                FirmwareRequirement::new("iwlwifi-2030", 5, 6, "2000-series image (API 5-6)")
            }
            Self::Intel1000 => {
                FirmwareRequirement::new("iwlwifi-1000", 0, 5, "1000-series image (newest API 5)")
            }
            Self::Intel4965 => FirmwareRequirement::new("iwlwifi-4965", 0, 2, "4965 image (API 2)"),
            Self::Intel3945 => FirmwareRequirement::new("iwlwifi-3945", 0, 2, "3945 image (API 2)"),
            Self::MediatekMt7921 => FirmwareRequirement::new(
                "mediatek/WIFI_RAM_CODE_MT7961_1.bin",
                0,
                0,
                "MT7961 RAM code plus patch/ROM firmware blobs are required",
            ),
            Self::RealtekRtl8188eu => {
                FirmwareRequirement::new("rtlwifi/rtl8188eufw.bin", 0, 0, "RTL8188EU firmware blob")
            }
            Self::RealtekRtl8192cu => {
                FirmwareRequirement::new("rtlwifi/rtl8192cufw.bin", 0, 0, "RTL8192CU firmware blob")
            }
            Self::RealtekRtl8821ae => FirmwareRequirement::new(
                "rtlwifi/rtl8821aefw.bin",
                0,
                0,
                "RTL8821AE firmware (plus WoWLAN blob on some systems)",
            ),
            Self::AtherosAr9285 => FirmwareRequirement::none(),
            Self::AtherosAr9271 => {
                FirmwareRequirement::new("htc_9271.fw", 0, 0, "AR9271 HTC firmware blob")
            }
        }
    }
}

/// Bus on which a chip family is normally discovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusKind {
    Pci,
    Usb,
}

impl BusKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pci => "PCI",
            Self::Usb => "USB",
        }
    }
}

/// One concrete vendor/device ID mapped to a controller family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipId {
    pub bus: BusKind,
    pub vendor: u16,
    pub product: u16,
    pub chip: WlanChip,
}

const fn pci(vendor: u16, product: u16, chip: WlanChip) -> ChipId {
    ChipId {
        bus: BusKind::Pci,
        vendor,
        product,
        chip,
    }
}

const fn usb(vendor: u16, product: u16, chip: WlanChip) -> ChipId {
    ChipId {
        bus: BusKind::Usb,
        vendor,
        product,
        chip,
    }
}

/// Public PCI/USB IDs recognised by RustOS.
///
/// The list favours explicit, source-backed IDs instead of wildcard device
/// families. Several cards share one family enum, so a device can appear
/// multiple times with different IDs.
pub const SUPPORTED_CHIP_IDS: &[ChipId] = &[
    // Intel AX200: the only native bring-up target.
    pci(PCI_VENDOR_INTEL, 0x2723, WlanChip::IntelAx200),
    // Intel AX201 CNVi functions appear under several PCH/SoC IDs.
    pci(PCI_VENDOR_INTEL, 0x02f0, WlanChip::IntelAx201),
    pci(PCI_VENDOR_INTEL, 0x06f0, WlanChip::IntelAx201),
    pci(PCI_VENDOR_INTEL, 0x34f0, WlanChip::IntelAx201),
    pci(PCI_VENDOR_INTEL, 0x43f0, WlanChip::IntelAx201),
    pci(PCI_VENDOR_INTEL, 0xa0f0, WlanChip::IntelAx201),
    // Intel AX210.
    pci(PCI_VENDOR_INTEL, 0x2725, WlanChip::IntelAx210),
    // Intel 9000 family.
    pci(PCI_VENDOR_INTEL, 0x9df0, WlanChip::Intel9560),
    pci(PCI_VENDOR_INTEL, 0xa370, WlanChip::Intel9560),
    pci(PCI_VENDOR_INTEL, 0x30dc, WlanChip::Intel9560),
    pci(PCI_VENDOR_INTEL, 0x31dc, WlanChip::Intel9560),
    pci(PCI_VENDOR_INTEL, 0x2526, WlanChip::Intel9260),
    // Intel 8000 family.
    pci(PCI_VENDOR_INTEL, 0x24fd, WlanChip::Intel8265),
    pci(PCI_VENDOR_INTEL, 0x24f3, WlanChip::Intel8260),
    // Intel 7000/316x family.
    pci(PCI_VENDOR_INTEL, 0x24fb, WlanChip::Intel3168),
    pci(PCI_VENDOR_INTEL, 0x3165, WlanChip::Intel3165),
    pci(PCI_VENDOR_INTEL, 0x095a, WlanChip::Intel7265),
    pci(PCI_VENDOR_INTEL, 0x095b, WlanChip::Intel7265),
    pci(PCI_VENDOR_INTEL, 0x08b1, WlanChip::Intel7260),
    pci(PCI_VENDOR_INTEL, 0x08b2, WlanChip::Intel7260),
    // Intel Centrino Wireless-N 2230.
    pci(PCI_VENDOR_INTEL, 0x0887, WlanChip::Intel2230),
    pci(PCI_VENDOR_INTEL, 0x0888, WlanChip::Intel2230),
    // Intel 1000 and legacy 3945/4965.
    pci(PCI_VENDOR_INTEL, 0x0083, WlanChip::Intel1000),
    pci(PCI_VENDOR_INTEL, 0x0084, WlanChip::Intel1000),
    pci(PCI_VENDOR_INTEL, 0x4229, WlanChip::Intel4965),
    pci(PCI_VENDOR_INTEL, 0x4230, WlanChip::Intel4965),
    pci(PCI_VENDOR_INTEL, 0x4222, WlanChip::Intel3945),
    // MediaTek MT7921 PCIe.
    pci(PCI_VENDOR_MEDIATEK, 0x7961, WlanChip::MediatekMt7921),
    pci(PCI_VENDOR_MEDIATEK, 0x0608, WlanChip::MediatekMt7921),
    // Realtek RTL8821AE and Atheros AR9285 PCIe.
    pci(PCI_VENDOR_REALTEK, 0x8821, WlanChip::RealtekRtl8821ae),
    pci(PCI_VENDOR_ATHEROS, 0x002b, WlanChip::AtherosAr9285),
    // USB Realtek families.
    usb(USB_VENDOR_REALTEK, 0x8179, WlanChip::RealtekRtl8188eu),
    usb(USB_VENDOR_REALTEK, 0x010c, WlanChip::RealtekRtl8188eu),
    usb(USB_VENDOR_REALTEK, 0x8178, WlanChip::RealtekRtl8192cu),
    usb(USB_VENDOR_REALTEK, 0x8176, WlanChip::RealtekRtl8192cu),
    // Qualcomm Atheros AR9271 USB.
    usb(USB_VENDOR_ATHEROS, 0x9271, WlanChip::AtherosAr9271),
    usb(USB_VENDOR_ATHEROS, 0x1006, WlanChip::AtherosAr9271),
    usb(USB_VENDOR_ATHEROS, 0xb002, WlanChip::AtherosAr9271),
    usb(USB_VENDOR_ATHEROS, 0xb003, WlanChip::AtherosAr9271),
];

/// Look up an explicit PCI or USB vendor/product pair.
pub fn lookup_chip(bus: BusKind, vendor: u16, product: u16) -> Option<WlanChip> {
    SUPPORTED_CHIP_IDS
        .iter()
        .find(|id| id.bus == bus && id.vendor == vendor && id.product == product)
        .map(|id| id.chip)
}

pub fn lookup_pci(vendor: u16, product: u16) -> Option<WlanChip> {
    lookup_chip(BusKind::Pci, vendor, product)
}

pub fn lookup_usb(vendor: u16, product: u16) -> Option<WlanChip> {
    lookup_chip(BusKind::Usb, vendor, product)
}

pub const fn pci_vendor_name(vendor: u16) -> &'static str {
    match vendor {
        PCI_VENDOR_INTEL => "Intel",
        PCI_VENDOR_MEDIATEK => "MediaTek",
        PCI_VENDOR_REALTEK => "Realtek",
        PCI_VENDOR_ATHEROS => "Qualcomm Atheros",
        _ => "unknown",
    }
}

pub const fn usb_vendor_name(vendor: u16) -> &'static str {
    match vendor {
        USB_VENDOR_REALTEK => "Realtek",
        USB_VENDOR_ATHEROS => "Qualcomm Atheros",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ax200_is_the_only_native_bringup_target() {
        assert_eq!(lookup_pci(0x8086, 0x2723), Some(WlanChip::IntelAx200));
        assert_eq!(WlanChip::IntelAx200.support(), SupportLevel::NativeBringup);
        assert_eq!(lookup_pci(0x8086, 0x2725), Some(WlanChip::IntelAx210));
        assert_eq!(WlanChip::IntelAx210.support(), SupportLevel::Recognized);
    }

    #[test]
    fn usb_ids_cover_realtek_and_atheros() {
        assert_eq!(lookup_usb(0x0bda, 0x8179), Some(WlanChip::RealtekRtl8188eu));
        assert_eq!(lookup_usb(0x0bda, 0x8178), Some(WlanChip::RealtekRtl8192cu));
        assert_eq!(lookup_usb(0x0cf3, 0x9271), Some(WlanChip::AtherosAr9271));
        assert_eq!(
            lookup_usb(0x0bda, 0x8179),
            lookup_chip(BusKind::Usb, 0x0bda, 0x8179)
        );
        assert_eq!(lookup_usb(0x8086, 0x2723), None);
    }

    #[test]
    fn capabilities_and_firmware_are_consistent() {
        let ax200 = WlanChip::IntelAx200.capabilities();
        assert!(ax200.standards.has_ax());
        assert!(ax200.bands.has_2ghz() && ax200.bands.has_5ghz());
        assert!(!ax200.bands.has_6ghz());
        assert_eq!(ax200.max_channel_width_mhz, 160);
        assert_eq!(ax200.tx_streams, 2);
        assert_eq!(ax200.interface, WlanInterfaceKind::Pcie);
        assert_eq!(ax200.generation_label(), "Wi-Fi 6 (802.11ax)");

        let ax210 = WlanChip::IntelAx210.capabilities();
        assert!(ax210.bands.has_6ghz());
        assert_eq!(ax210.interface, WlanInterfaceKind::Pcie);
        assert_eq!(ax210.generation_label(), "Wi-Fi 6E (802.11ax)");

        let ax201 = WlanChip::IntelAx201.capabilities();
        assert_eq!(ax201.interface, WlanInterfaceKind::CnviIntegrated);

        let rtl = WlanChip::RealtekRtl8188eu.capabilities();
        assert!(rtl.bands.has_2ghz());
        assert!(!rtl.bands.has_5ghz());
        assert_eq!(rtl.interface, WlanInterfaceKind::Usb);

        let fw = WlanChip::IntelAx200.firmware();
        assert!(fw.required);
        assert_eq!(fw.family, "iwlwifi-cc-a0");
        assert!(fw.api_in_range(77));
        assert!(!fw.api_in_range(49));
        assert!(!fw.api_in_range(78));
    }

    #[test]
    fn every_table_entry_resolves_to_its_bus() {
        for id in SUPPORTED_CHIP_IDS {
            assert_eq!(lookup_chip(id.bus, id.vendor, id.product), Some(id.chip));
        }
    }
}
