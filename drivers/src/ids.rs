use core::fmt;

/// Device bus. The enum is deliberately small and transport-oriented; a
/// virtio function on PCI is a [`Bus::Pci`] device matched by its PCI IDs or
/// class, not by the CPU vendor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Bus {
    Pci = 0,
    Acpi = 1,
    Usb = 2,
    Platform = 3,
    Ps2 = 4,
    Legacy = 5,
}

impl Bus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pci => "pci",
            Self::Acpi => "acpi",
            Self::Usb => "usb",
            Self::Platform => "platform",
            Self::Ps2 => "ps2",
            Self::Legacy => "legacy",
        }
    }
}

impl fmt::Display for Bus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// PCI bus/device/function address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
        write!(
            f,
            "{:04x}:{:02x}:{:02x}.{}",
            0, self.bus, self.device, self.function
        )
    }
}

/// PCI class tuple (base class, subclass, programming interface).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PciClass {
    pub base: u8,
    pub subclass: u8,
    pub prog_if: u8,
}

impl PciClass {
    pub const fn new(base: u8, subclass: u8, prog_if: u8) -> Self {
        Self {
            base,
            subclass,
            prog_if,
        }
    }

    pub const AHCI: Self = Self::new(0x01, 0x06, 0x01);
    pub const ETHERNET: Self = Self::new(0x02, 0x00, 0x00);
    pub const OTHER_NETWORK: Self = Self::new(0x02, 0x80, 0x00);
    pub const HDA_AUDIO: Self = Self::new(0x04, 0x03, 0x00);
    pub const OTHER_MULTIMEDIA: Self = Self::new(0x04, 0x80, 0x00);
    pub const HOST_BRIDGE: Self = Self::new(0x06, 0x00, 0x00);
    pub const PCI_BRIDGE: Self = Self::new(0x06, 0x04, 0x00);
    pub const USB_XHCI: Self = Self::new(0x0C, 0x03, 0x30);
    pub const WLAN_OTHER: Self = Self::new(0x0D, 0x80, 0x00);

    pub const fn label(self) -> &'static str {
        match (self.base, self.subclass) {
            (0x01, 0x06) if self.prog_if == 0x01 => "storage-ahci",
            (0x02, 0x00) => "network-ethernet",
            (0x02, 0x80) => "network-other",
            (0x04, 0x03) => "multimedia-audio",
            (0x04, 0x80) => "multimedia-other",
            (0x06, 0x00) => "host-bridge",
            (0x06, 0x04) => "pci-bridge",
            (0x0C, 0x03) if self.prog_if == 0x30 => "usb-xhci",
            (0x0D, 0x80) => "wireless-other",
            _ => "pci-class",
        }
    }
}

impl fmt::Display for PciClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x}.{:02x}.{:02x}", self.base, self.subclass, self.prog_if)
    }
}

/// PCI function identity. `subsystem_vendor`/`subsystem_device` are zero when
/// the function has no type-0 header or reports no subsystem IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PciId {
    pub address: PciAddress,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub class: PciClass,
    pub revision: u8,
    pub header_type: u8,
}

impl PciId {
    pub const fn new(
        address: PciAddress,
        vendor: u16,
        device: u16,
        class: PciClass,
        revision: u8,
        header_type: u8,
    ) -> Self {
        Self {
            address,
            vendor,
            device,
            subsystem_vendor: 0,
            subsystem_device: 0,
            class,
            revision,
            header_type,
        }
    }

    pub const fn is_bridge(self) -> bool {
        self.header_type & 0x7f == 0x01
    }

    pub const fn is_multi_function(self) -> bool {
        self.header_type & 0x80 != 0
    }
}

/// ACPI hardware ID, stored as up to eight ASCII bytes, zero padded.
///
/// Examples: `PNP0303` (i8042 keyboard), `PNP0F13` (PS/2 mouse),
/// `PNP0A08` (PCIe root bridge), `ACPI0007` (processor container).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AcpiHid([u8; 8]);

impl AcpiHid {
    pub const PNP0303: Self = Self(*b"PNP0303\0");
    pub const PNP0F13: Self = Self(*b"PNP0F13\0");
    pub const PNP0A03: Self = Self(*b"PNP0A03\0");
    pub const PNP0A08: Self = Self(*b"PNP0A08\0");
    pub const PNP0B00: Self = Self(*b"PNP0B00\0");
    pub const PNP0501: Self = Self(*b"PNP0501\0");

    pub const fn new(bytes: [u8; 8]) -> Self {
        Self(bytes)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > 8 {
            return None;
        }
        let mut out = [0u8; 8];
        let mut index = 0;
        while index < bytes.len() {
            let byte = bytes[index];
            if !(byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_') {
                return None;
            }
            out[index] = byte;
            index += 1;
        }
        Some(Self(out))
    }

    /// Decode the ACPI EISA ID integer (for example `0x41d00303` for
    /// `PNP0303`). Returns `None` for a non-letter vendor block.
    pub const fn from_eisa(value: u32) -> Option<Self> {
        let c1 = ((value >> 26) & 0x1f) as u8;
        let c2 = ((value >> 21) & 0x1f) as u8;
        let c3 = ((value >> 16) & 0x1f) as u8;
        if c1 == 0 || c1 > 26 || c2 == 0 || c2 > 26 || c3 == 0 || c3 > 26 {
            return None;
        }
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let product = value & 0xffff;
        let mut out = [0u8; 8];
        out[0] = b'A' + (c1 - 1);
        out[1] = b'A' + (c2 - 1);
        out[2] = b'A' + (c3 - 1);
        out[3] = HEX[((product >> 12) & 0xf) as usize];
        out[4] = HEX[((product >> 8) & 0xf) as usize];
        out[5] = HEX[((product >> 4) & 0xf) as usize];
        out[6] = HEX[(product & 0xf) as usize];
        out[7] = 0;
        Some(Self(out))
    }

    pub const fn as_bytes(&self) -> &[u8; 8] {
        &self.0
    }

    pub fn as_str(&self) -> &str {
        let mut len = 0;
        while len < self.0.len() && self.0[len] != 0 {
            len += 1;
        }
        core::str::from_utf8(&self.0[..len]).unwrap_or("")
    }

    pub fn equals_str(&self, text: &str) -> bool {
        let bytes = text.as_bytes();
        if bytes.len() > 8 {
            return false;
        }
        let mut index = 0;
        while index < 8 {
            let expected = if index < bytes.len() { bytes[index] } else { 0 };
            if self.0[index] != expected {
                return false;
            }
            index += 1;
        }
        true
    }
}

impl fmt::Display for AcpiHid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// ACPI object identity discovered from AML or a platform table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AcpiId {
    pub hid: AcpiHid,
    pub uid: u32,
}

impl AcpiId {
    pub const fn new(hid: AcpiHid, uid: u32) -> Self {
        Self { hid, uid }
    }
}

/// USB device/interface identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UsbId {
    pub bus: u8,
    pub address: u8,
    pub vendor: u16,
    pub product: u16,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

impl UsbId {
    pub const fn new(
        bus: u8,
        address: u8,
        vendor: u16,
        product: u16,
        class: u8,
        subclass: u8,
        protocol: u8,
    ) -> Self {
        Self {
            bus,
            address,
            vendor,
            product,
            class,
            subclass,
            protocol,
        }
    }
}

/// Named platform device (for example an i8042 port, COM1 or a future
/// firmware-described controller not enumerated on PCI/USB).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlatformId {
    pub name: &'static str,
}

impl PlatformId {
    pub const fn new(name: &'static str) -> Self {
        Self { name }
    }
}

/// Hardware identity independent of the CPU vendor/model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HardwareId {
    Pci(PciId),
    Acpi(AcpiId),
    Usb(UsbId),
    Platform(PlatformId),
}

impl HardwareId {
    pub const fn bus(&self) -> Bus {
        match self {
            Self::Pci(_) => Bus::Pci,
            Self::Acpi(_) => Bus::Acpi,
            Self::Usb(_) => Bus::Usb,
            Self::Platform(_) => Bus::Platform,
        }
    }

    pub const fn pci(&self) -> Option<PciId> {
        match self {
            Self::Pci(id) => Some(*id),
            _ => None,
        }
    }

    pub const fn acpi(&self) -> Option<AcpiId> {
        match self {
            Self::Acpi(id) => Some(*id),
            _ => None,
        }
    }

    pub const fn usb(&self) -> Option<UsbId> {
        match self {
            Self::Usb(id) => Some(*id),
            _ => None,
        }
    }
}

impl fmt::Display for HardwareId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pci(id) => write!(
                f,
                "pci {} ven={:04x} dev={:04x} sub={:04x}:{:04x} class={} rev={:02x} hdr={:02x}",
                id.address,
                id.vendor,
                id.device,
                id.subsystem_vendor,
                id.subsystem_device,
                id.class,
                id.revision,
                id.header_type
            ),
            Self::Acpi(id) => write!(f, "acpi {} uid={}", id.hid, id.uid),
            Self::Usb(id) => write!(
                f,
                "usb {:03}:{:03} vid={:04x} pid={:04x} class={:02x}.{:02x}.{:02x}",
                id.bus, id.address, id.vendor, id.product, id.class, id.subclass, id.protocol
            ),
            Self::Platform(id) => write!(f, "platform {}", id.name),
        }
    }
}
