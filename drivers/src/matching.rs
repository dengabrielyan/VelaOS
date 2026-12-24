use crate::ids::{AcpiHid, Bus, HardwareId};

/// Declarative hardware match rule.
///
/// Rules mention bus identity, vendor/device IDs or class tuples. None of them
/// depends on the CPU vendor, model or feature set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchRule {
    PciClass {
        base: u8,
        subclass: Option<u8>,
        prog_if: Option<u8>,
    },
    PciVendorDevice {
        vendor: u16,
        device: Option<u16>,
    },
    AcpiHid(AcpiHid),
    UsbId {
        vendor: u16,
        product: Option<u16>,
    },
    UsbClass {
        base: u8,
        subclass: Option<u8>,
        protocol: Option<u8>,
    },
    PlatformName(&'static str),
    Bus(Bus),
}

impl MatchRule {
    pub const fn pci_class(base: u8) -> Self {
        Self::PciClass {
            base,
            subclass: None,
            prog_if: None,
        }
    }

    pub const fn pci_class_sub(base: u8, subclass: u8) -> Self {
        Self::PciClass {
            base,
            subclass: Some(subclass),
            prog_if: None,
        }
    }

    pub const fn pci_class_full(base: u8, subclass: u8, prog_if: u8) -> Self {
        Self::PciClass {
            base,
            subclass: Some(subclass),
            prog_if: Some(prog_if),
        }
    }

    pub const fn pci_id(vendor: u16, device: u16) -> Self {
        Self::PciVendorDevice {
            vendor,
            device: Some(device),
        }
    }

    pub fn matches(&self, id: &HardwareId) -> bool {
        match (*self, *id) {
            (
                Self::PciClass {
                    base,
                    subclass,
                    prog_if,
                },
                HardwareId::Pci(pci),
            ) => {
                pci.class.base == base
                    && subclass.is_none_or(|value| pci.class.subclass == value)
                    && prog_if.is_none_or(|value| pci.class.prog_if == value)
            }
            (
                Self::PciVendorDevice { vendor, device },
                HardwareId::Pci(pci),
            ) => {
                pci.vendor == vendor && device.is_none_or(|value| pci.device == value)
            }
            (Self::AcpiHid(expected), HardwareId::Acpi(acpi)) => acpi.hid == expected,
            (Self::UsbId { vendor, product }, HardwareId::Usb(usb)) => {
                usb.vendor == vendor && product.is_none_or(|value| usb.product == value)
            }
            (
                Self::UsbClass {
                    base,
                    subclass,
                    protocol,
                },
                HardwareId::Usb(usb),
            ) => {
                usb.class == base
                    && subclass.is_none_or(|value| usb.subclass == value)
                    && protocol.is_none_or(|value| usb.protocol == value)
            }
            (Self::PlatformName(expected), HardwareId::Platform(platform)) => {
                platform.name == expected
            }
            (Self::Bus(expected), actual) => expected == actual.bus(),
            _ => false,
        }
    }

    /// Higher score wins between candidates; exact IDs score above class
    /// matches, and full class tuples score above partial class matches.
    pub const fn specificity(&self) -> u16 {
        match self {
            Self::PciVendorDevice { device: Some(_), .. } => 90,
            Self::PciVendorDevice { device: None, .. } => 40,
            Self::PciClass {
                prog_if: Some(_), ..
            } => 80,
            Self::PciClass {
                subclass: Some(_),
                prog_if: None,
                ..
            } => 65,
            Self::PciClass { .. } => 50,
            Self::AcpiHid(_) => 90,
            Self::UsbId { product: Some(_), .. } => 90,
            Self::UsbId { product: None, .. } => 40,
            Self::UsbClass {
                protocol: Some(_), ..
            } => 75,
            Self::UsbClass {
                subclass: Some(_),
                protocol: None,
                ..
            } => 65,
            Self::UsbClass { .. } => 50,
            Self::PlatformName(_) => 90,
            Self::Bus(_) => 10,
        }
    }
}

/// Best specificity among `rules` that match `id`, if any.
pub fn best_match_score(rules: &[MatchRule], id: &HardwareId) -> Option<u16> {
    let mut best: Option<u16> = None;
    for rule in rules {
        if rule.matches(id) {
            let score = rule.specificity();
            if best.is_none_or(|current| score > current) {
                best = Some(score);
            }
        }
    }
    best
}
