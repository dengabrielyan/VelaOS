//! Capability and firmware requirement descriptions for recognised WLAN
//! controllers.
//!
//! The values are metadata used by inventory/property code. They do not claim
//! that the corresponding PHY, firmware API or Bluetooth transport is
//! implemented or active.

use core::fmt;

/// Wi-Fi standards advertised by a controller family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WifiStandards {
    bits: u8,
}

impl WifiStandards {
    const B: u8 = 1 << 0;
    const G: u8 = 1 << 1;
    const N: u8 = 1 << 2;
    const A: u8 = 1 << 3;
    const AC: u8 = 1 << 4;
    const AX: u8 = 1 << 5;
    const BE: u8 = 1 << 6;

    pub const fn new() -> Self {
        Self { bits: 0 }
    }

    pub const fn with(mut self, other: Self) -> Self {
        self.bits |= other.bits;
        self
    }

    pub const fn b(self) -> Self {
        Self {
            bits: self.bits | Self::B,
        }
    }

    pub const fn g(self) -> Self {
        Self {
            bits: self.bits | Self::G,
        }
    }

    pub const fn n(self) -> Self {
        Self {
            bits: self.bits | Self::N,
        }
    }

    pub const fn a(self) -> Self {
        Self {
            bits: self.bits | Self::A,
        }
    }

    pub const fn ac(self) -> Self {
        Self {
            bits: self.bits | Self::AC,
        }
    }

    pub const fn ax(self) -> Self {
        Self {
            bits: self.bits | Self::AX,
        }
    }

    pub const fn be(self) -> Self {
        Self {
            bits: self.bits | Self::BE,
        }
    }

    pub const fn has_b(self) -> bool {
        self.bits & Self::B != 0
    }

    pub const fn has_g(self) -> bool {
        self.bits & Self::G != 0
    }

    pub const fn has_n(self) -> bool {
        self.bits & Self::N != 0
    }

    pub const fn has_a(self) -> bool {
        self.bits & Self::A != 0
    }

    pub const fn has_ac(self) -> bool {
        self.bits & Self::AC != 0
    }

    pub const fn has_ax(self) -> bool {
        self.bits & Self::AX != 0
    }

    pub const fn has_be(self) -> bool {
        self.bits & Self::BE != 0
    }

    /// Short generation label used by the properties UI.
    pub const fn generation_label(self) -> &'static str {
        if self.has_be() {
            "Wi-Fi 7 (802.11be)"
        } else if self.has_ax() {
            "Wi-Fi 6/6E (802.11ax)"
        } else if self.has_ac() {
            "Wi-Fi 5 (802.11ac)"
        } else if self.has_n() {
            "Wi-Fi 4 (802.11n)"
        } else if self.has_g() {
            "802.11g"
        } else if self.has_a() || self.has_b() {
            "802.11a/b"
        } else {
            "unknown"
        }
    }

    /// Write the exact standard set, for example `802.11a/b/g/n/ac/ax`.
    pub fn write_spec(self, out: &mut dyn fmt::Write) -> fmt::Result {
        out.write_str("802.11")?;
        if self.has_a() {
            out.write_str("/a")?;
        }
        if self.has_b() {
            out.write_str("/b")?;
        }
        if self.has_g() {
            out.write_str("/g")?;
        }
        if self.has_n() {
            out.write_str("/n")?;
        }
        if self.has_ac() {
            out.write_str("/ac")?;
        }
        if self.has_ax() {
            out.write_str("/ax")?;
        }
        if self.has_be() {
            out.write_str("/be")?;
        }
        Ok(())
    }
}

/// Frequency bands exposed by a controller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BandSet {
    bits: u8,
}

impl BandSet {
    pub const NONE: Self = Self { bits: 0 };
    pub const GHZ_2_4: u8 = 1 << 0;
    pub const GHZ_5: u8 = 1 << 1;
    pub const GHZ_6: u8 = 1 << 2;
    pub const GHZ_2_4_ONLY: Self = Self {
        bits: Self::GHZ_2_4,
    };

    pub const fn new() -> Self {
        Self::NONE
    }

    pub const fn has_2ghz(self) -> bool {
        self.bits & Self::GHZ_2_4 != 0
    }

    pub const fn has_5ghz(self) -> bool {
        self.bits & Self::GHZ_5 != 0
    }

    pub const fn has_6ghz(self) -> bool {
        self.bits & Self::GHZ_6 != 0
    }

    pub const fn dual_band() -> Self {
        Self {
            bits: Self::GHZ_2_4 | Self::GHZ_5,
        }
    }

    pub const fn tri_band() -> Self {
        Self {
            bits: Self::GHZ_2_4 | Self::GHZ_5 | Self::GHZ_6,
        }
    }

    pub fn write_bands(self, out: &mut dyn fmt::Write) -> fmt::Result {
        let mut first = true;
        for (present, label) in [
            (self.has_2ghz(), "2.4"),
            (self.has_5ghz(), "5"),
            (self.has_6ghz(), "6"),
        ] {
            if present {
                if !first {
                    out.write_str("/")?;
                }
                out.write_str(label)?;
                first = false;
            }
        }
        if first {
            out.write_str("none")?;
        } else {
            out.write_str(" GHz")?;
        }
        Ok(())
    }
}

/// Controllers with an integrated Bluetooth radio or companion interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BluetoothSupport {
    None,
    Version(&'static str),
}

impl BluetoothSupport {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "no Bluetooth",
            Self::Version(value) => value,
        }
    }
}

/// Physical/logical host interface style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WlanInterfaceKind {
    Pcie,
    CnviIntegrated,
    Usb,
}

impl WlanInterfaceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pcie => "PCIe",
            Self::CnviIntegrated => "CNVi integrated",
            Self::Usb => "USB",
        }
    }
}

/// Firmware required before a controller's MAC/PHY can boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareRequirement {
    pub required: bool,
    /// Prefix/path without an API suffix, or the complete filename for USB
    /// drivers whose firmware is a single named blob.
    pub family: &'static str,
    pub min_api: u16,
    pub max_api: u16,
    pub note: &'static str,
}

impl FirmwareRequirement {
    pub const fn none() -> Self {
        Self {
            required: false,
            family: "",
            min_api: 0,
            max_api: 0,
            note: "no separate firmware blob is required for identification",
        }
    }

    pub const fn new(family: &'static str, min_api: u16, max_api: u16, note: &'static str) -> Self {
        Self {
            required: true,
            family,
            min_api,
            max_api,
            note,
        }
    }

    pub const fn api_in_range(self, api: u16) -> bool {
        !self.required || (api >= self.min_api && api <= self.max_api)
    }

    pub const fn has_api_window(self) -> bool {
        self.required && self.max_api != 0
    }
}

/// Static capability summary of one WLAN controller family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WlanCapabilities {
    pub bands: BandSet,
    pub standards: WifiStandards,
    pub max_channel_width_mhz: u16,
    pub tx_streams: u8,
    pub rx_streams: u8,
    pub bluetooth: BluetoothSupport,
    pub interface: WlanInterfaceKind,
}

impl WlanCapabilities {
    pub const fn generation_label(&self) -> &'static str {
        if self.standards.has_be() {
            "Wi-Fi 7 (802.11be)"
        } else if self.standards.has_ax() {
            if self.bands.has_6ghz() {
                "Wi-Fi 6E (802.11ax)"
            } else {
                "Wi-Fi 6 (802.11ax)"
            }
        } else if self.standards.has_ac() {
            "Wi-Fi 5 (802.11ac)"
        } else if self.standards.has_n() {
            "Wi-Fi 4 (802.11n)"
        } else if self.standards.has_g() {
            "802.11g"
        } else if self.standards.has_a() || self.standards.has_b() {
            "802.11a/b"
        } else {
            "unknown"
        }
    }

    /// Write a compact human-readable capability line.
    pub fn write_summary(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        out.write_str(self.generation_label())?;
        out.write_str(", ")?;
        self.bands.write_bands(out)?;
        write!(
            out,
            ", {}x{}, {} MHz, {}, {}",
            self.tx_streams,
            self.rx_streams,
            self.max_channel_width_mhz,
            self.interface.as_str(),
            self.bluetooth.label()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    #[test]
    fn standard_set_renders_in_expected_order() {
        let standards = WifiStandards::new().b().g().n().a().ac().ax();
        let mut text = String::new();
        standards.write_spec(&mut text).unwrap();
        assert_eq!(text, "802.11/a/b/g/n/ac/ax");
        assert_eq!(standards.generation_label(), "Wi-Fi 6/6E (802.11ax)");
    }

    #[test]
    fn band_and_capability_render_are_stable() {
        let caps = WlanCapabilities {
            bands: BandSet::tri_band(),
            standards: WifiStandards::new().a().b().g().n().ac().ax(),
            max_channel_width_mhz: 160,
            tx_streams: 2,
            rx_streams: 2,
            bluetooth: BluetoothSupport::Version("Bluetooth 5.2"),
            interface: WlanInterfaceKind::Pcie,
        };
        let mut text = String::new();
        caps.write_summary(&mut text).unwrap();
        assert_eq!(
            text,
            "Wi-Fi 6E (802.11ax), 2.4/5/6 GHz, 2x2, 160 MHz, PCIe, Bluetooth 5.2"
        );
    }

    #[test]
    fn non_generation_standards_have_readable_label() {
        assert_eq!(WifiStandards::new().b().g().generation_label(), "802.11g");
        assert_eq!(WifiStandards::new().generation_label(), "unknown");
        assert!(!FirmwareRequirement::none().required);
        assert!(FirmwareRequirement::none().api_in_range(999));
    }
}
