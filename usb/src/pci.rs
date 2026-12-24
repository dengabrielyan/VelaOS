//! Legacy PCI configuration access and vendor-neutral xHCI discovery.

use crate::error::Result;

pub const CONFIG_ADDRESS_PORT: u16 = 0xCF8;
pub const CONFIG_DATA_PORT: u16 = 0xCFC;

pub const PCI_CLASS_SERIAL_BUS: u8 = 0x0C;
pub const PCI_SUBCLASS_USB: u8 = 0x03;
pub const PCI_PROG_IF_XHCI: u8 = 0x30;

pub const PCI_COMMAND_MEMORY: u16 = 0x0002;
pub const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;
pub const PCI_COMMAND_INTX_DISABLE: u16 = 0x0400;

/// A PCI bus/device/function tuple.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    pub const fn new(bus: u8, device: u8, function: u8) -> Self {
        Self { bus, device, function }
    }
}

/// Decoded PCI BAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciBar {
    pub base: u64,
    pub is_io: bool,
    pub is_64bit: bool,
    pub prefetchable: bool,
}

/// One discovered xHCI PCI function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XhciPciDevice {
    pub address: PciAddress,
    pub vendor_id: u16,
    pub device_id: u16,
    pub revision: u8,
    pub bar0: u64,
}

/// Configuration-space reader/writer abstraction (real ports or host mock).
pub trait PciConfigBus {
    fn read8(&self, address: PciAddress, offset: u8) -> u8;
    fn read16(&self, address: PciAddress, offset: u8) -> u16;
    fn read32(&self, address: PciAddress, offset: u8) -> u32;
    fn write16(&self, address: PciAddress, offset: u8, value: u16);
}

pub const fn config_address(address: PciAddress, offset: u8) -> u32 {
    0x8000_0000
        | ((address.bus as u32) << 16)
        | (((address.device as u32) & 0x1F) << 11)
        | (((address.function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC)
}

pub fn decode_bar(low: u32, high: Option<u32>) -> Option<PciBar> {
    if low == 0 {
        return None;
    }
    if low & 1 != 0 {
        return Some(PciBar {
            base: (low & !0x3) as u64,
            is_io: true,
            is_64bit: false,
            prefetchable: false,
        });
    }
    match (low >> 1) & 0x3 {
        0 => Some(PciBar {
            base: (low & !0xF) as u64,
            is_io: false,
            is_64bit: false,
            prefetchable: low & 8 != 0,
        }),
        2 => {
            let high = high?;
            let base = ((high as u64) << 32) | ((low & !0xF) as u64);
            if base == 0 {
                None
            } else {
                Some(PciBar {
                    base,
                    is_io: false,
                    is_64bit: true,
                    prefetchable: low & 8 != 0,
                })
            }
        }
        _ => None,
    }
}

/// Legacy mechanism #1 (0xCF8/0xCFC) port-I/O backend.
#[derive(Clone, Copy, Debug, Default)]
pub struct PortPciBus;

impl PortPciBus {
    #[inline]
    unsafe fn outl(port: u16, value: u32) {
        // SAFETY: caller guarantees register/port validity on x86_64 ring 0.
        unsafe {
            core::arch::asm!(
                "out dx, eax",
                in("dx") port,
                in("eax") value,
                options(nomem, nostack, preserves_flags)
            );
        }
    }

    #[inline]
    unsafe fn outw(port: u16, value: u16) {
        // SAFETY: same as outl.
        unsafe {
            core::arch::asm!(
                "out dx, ax",
                in("dx") port,
                in("ax") value,
                options(nomem, nostack, preserves_flags)
            );
        }
    }

    #[inline]
    unsafe fn inl(port: u16) -> u32 {
        let value: u32;
        // SAFETY: same as outl.
        unsafe {
            core::arch::asm!(
                "in eax, dx",
                out("eax") value,
                in("dx") port,
                options(nomem, nostack, preserves_flags)
            );
        }
        value
    }
}

impl PciConfigBus for PortPciBus {
    fn read32(&self, address: PciAddress, offset: u8) -> u32 {
        // SAFETY: 0xCF8/0xCFC is the standard x86 PCI config mechanism and is
        // only called after ExitBootServices from ring 0.
        unsafe {
            Self::outl(CONFIG_ADDRESS_PORT, config_address(address, offset));
            Self::inl(CONFIG_DATA_PORT)
        }
    }

    fn read16(&self, address: PciAddress, offset: u8) -> u16 {
        let dword = self.read32(address, offset & !2);
        (dword >> (((offset & 2) as u32) * 8)) as u16
    }

    fn read8(&self, address: PciAddress, offset: u8) -> u8 {
        let dword = self.read32(address, offset & !3);
        (dword >> (((offset & 3) as u32) * 8)) as u8
    }

    fn write16(&self, address: PciAddress, offset: u8, value: u16) {
        let aligned = offset & !3;
        let data_port = CONFIG_DATA_PORT + ((offset & 2) as u16);
        // 16-bit write at byte lane avoids RMW-clearing PCI status W1C bits.
        // SAFETY: same PCI mechanism #1 window.
        unsafe {
            Self::outl(CONFIG_ADDRESS_PORT, config_address(address, aligned));
            Self::outw(data_port, value);
        }
    }
}

fn class_code<B: PciConfigBus + ?Sized>(bus: &B, address: PciAddress) -> (u8, u8, u8, u8) {
    let dword = bus.read32(address, 0x08);
    (
        (dword >> 24) as u8,
        (dword >> 16) as u8,
        (dword >> 8) as u8,
        dword as u8,
    )
}

fn bar0<B: PciConfigBus + ?Sized>(bus: &B, address: PciAddress) -> Option<u64> {
    let low = bus.read32(address, 0x10);
    let is_64 = low & 1 == 0 && (low >> 1) & 3 == 2;
    let high = if is_64 {
        Some(bus.read32(address, 0x14))
    } else {
        None
    };
    decode_bar(low, high).filter(|bar| !bar.is_io).map(|bar| bar.base)
}

/// Scan PCI configuration space using a supplied bus backend.
pub fn scan_xhci_with<B: PciConfigBus + ?Sized>(
    bus: &B,
    out: &mut [XhciPciDevice],
) -> (usize, usize) {
    let mut found = 0usize;
    let mut stored = 0usize;
    if out.is_empty() {
        // Still count matches without storing.
    }
    for raw_bus in 0u16..=255 {
        let bus_number = raw_bus as u8;
        for device in 0u8..32 {
            let base = PciAddress::new(bus_number, device, 0);
            let ids = bus.read32(base, 0x00);
            if ids & 0xFFFF == 0xFFFF {
                continue;
            }
            let header = bus.read8(base, 0x0E);
            let functions = if header & 0x80 != 0 { 8u8 } else { 1u8 };
            for function in 0..functions {
                let address = PciAddress::new(bus_number, device, function);
                let ids = bus.read32(address, 0x00);
                let vendor_id = ids as u16;
                let device_id = (ids >> 16) as u16;
                if vendor_id == 0xFFFF {
                    continue;
                }
                let (class, subclass, prog_if, revision) = class_code(bus, address);
                if class != PCI_CLASS_SERIAL_BUS
                    || subclass != PCI_SUBCLASS_USB
                    || prog_if != PCI_PROG_IF_XHCI
                {
                    continue;
                }
                let Some(bar0) = bar0(bus, address) else {
                    continue;
                };
                found += 1;
                if stored < out.len() {
                    out[stored] = XhciPciDevice {
                        address,
                        vendor_id,
                        device_id,
                        revision,
                        bar0,
                    };
                    stored += 1;
                }
            }
        }
    }
    (found, stored)
}

/// Production scan through 0xCF8/0xCFC.
pub fn scan_xhci(out: &mut [XhciPciDevice]) -> (usize, usize) {
    scan_xhci_with(&PortPciBus, out)
}

/// Enable memory decoding, bus mastering and disable INTx; preserve all other
/// command bits.
pub fn enable_controller(address: PciAddress) -> Result<u16> {
    let bus = PortPciBus;
    let before = bus.read16(address, 0x04);
    let wanted = before | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER | PCI_COMMAND_INTX_DISABLE;
    if wanted != before {
        bus.write16(address, 0x04, wanted);
    }
    Ok(bus.read16(address, 0x04))
}

/// Enable memory + bus master using an arbitrary backend (unit tests).
pub fn enable_controller_with<B: PciConfigBus + ?Sized>(
    bus: &B,
    address: PciAddress,
) -> u16 {
    let before = bus.read16(address, 0x04);
    let wanted = before | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER | PCI_COMMAND_INTX_DISABLE;
    if wanted != before {
        bus.write16(address, 0x04, wanted);
    }
    bus.read16(address, 0x04)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct MockBus {
        regs: BTreeMap<(u8, u8, u8, u8), u32>,
    }

    impl MockBus {
        fn new() -> Self {
            Self { regs: BTreeMap::new() }
        }
        fn set32(&mut self, addr: PciAddress, offset: u8, value: u32) {
            self.regs.insert((addr.bus, addr.device, addr.function, offset & !3), value);
        }
        fn get32(&self, addr: PciAddress, offset: u8) -> u32 {
            *self
                .regs
                .get(&(addr.bus, addr.device, addr.function, offset & !3))
                .unwrap_or(&0xFFFF_FFFF)
        }
        fn put32(&mut self, addr: PciAddress, offset: u8, value: u32) {
            self.regs.insert((addr.bus, addr.device, addr.function, offset & !3), value);
        }
    }

    impl PciConfigBus for MockBus {
        fn read8(&self, address: PciAddress, offset: u8) -> u8 {
            (self.read32(address, offset & !3) >> ((offset & 3) * 8)) as u8
        }
        fn read16(&self, address: PciAddress, offset: u8) -> u16 {
            (self.read32(address, offset & !2) >> ((offset & 2) * 8)) as u16
        }
        fn read32(&self, address: PciAddress, offset: u8) -> u32 {
            self.get32(address, offset)
        }
        fn write16(&self, _address: PciAddress, _offset: u8, _value: u16) {}
    }

    #[test]
    fn config_address_encoding() {
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0), 0x8000_0000);
        assert_eq!(config_address(PciAddress::new(1, 2, 3), 0x08), 0x8001_1308);
        assert_eq!(config_address(PciAddress::new(0, 0x1f, 7), 0xff), 0x8000_fffc);
    }

    #[test]
    fn bar_decoding_32_and_64_bit() {
        assert_eq!(
            decode_bar(0xfe00_0008, None),
            Some(PciBar { base: 0xfe00_0000, is_io: false, is_64bit: false, prefetchable: true })
        );
        assert_eq!(
            decode_bar(0x0000_0004, Some(0x0000_0002)),
            Some(PciBar {
                base: 0x0000_0002_0000_0000,
                is_io: false,
                is_64bit: true,
                prefetchable: false
            })
        );
        assert!(decode_bar(0x0000_c001, None).unwrap().is_io);
        assert_eq!(decode_bar(0, None), None);
    }

    #[test]
    fn scans_xhci_by_class_not_vendor_and_supports_missing() {
        let mut bus = MockBus::new();
        let mut empty = [XhciPciDevice {
            address: PciAddress::new(0, 0, 0),
            vendor_id: 0,
            device_id: 0,
            revision: 0,
            bar0: 0,
        }; 4];
        assert_eq!(scan_xhci_with(&bus, &mut empty), (0, 0));

        // Vendor A, 32-bit BAR.
        let a = PciAddress::new(0, 0x14, 0);
        bus.set32(a, 0x00, 0x000D_1B36);
        bus.set32(a, 0x08, 0x0C03_3000);
        bus.set32(a, 0x10, 0xFEBF_0000);
        // Vendor B behind bus 3, 64-bit BAR and multi-function sibling.
        let b0 = PciAddress::new(3, 4, 0);
        bus.set32(b0, 0x00, 0x0001_8086);
        bus.set32(b0, 0x0C, 0x0080_0000); // header type bit 7 => 8 functions
        let b = PciAddress::new(3, 4, 1);
        bus.set32(b, 0x00, 0x0194_1033);
        bus.set32(b, 0x08, 0x0C03_3001);
        bus.set32(b, 0x10, 0x0000_000C);
        bus.set32(b, 0x14, 0x0000_0001);
        // Non-xHCI USB (EHCI) must be ignored.
        let ehci = PciAddress::new(0, 0x1d, 0);
        bus.set32(ehci, 0x00, 0x293A_8086);
        bus.set32(ehci, 0x08, 0x0C03_2000);
        bus.set32(ehci, 0x10, 0xFEBF_1000);

        let (found, stored) = scan_xhci_with(&bus, &mut empty[..1]);
        assert_eq!((found, stored), (2, 1));
        assert_eq!(empty[0].vendor_id, 0x1B36);
        assert_eq!(empty[0].bar0, 0xFEBF_0000);

        let (found, stored) = scan_xhci_with(&bus, &mut empty);
        assert_eq!((found, stored), (2, 2));
        assert_eq!(empty[1].vendor_id, 0x1033);
        assert_eq!(empty[1].bar0, 0x0000_0001_0000_0000);
        assert_eq!(empty[1].revision, 0x01);
    }

    #[test]
    fn scans_xhci_on_high_bus_and_nonzero_slot() {
        // Bus 200 proves discovery is not limited to the first eight buses,
        // and device 26 proves slot 0 is not assumed.
        let mut bus = MockBus::new();
        let address = PciAddress::new(200, 26, 0);
        bus.set32(address, 0x00, 0x000D_1B36);
        bus.set32(address, 0x08, 0x0C03_3000);
        bus.set32(address, 0x10, 0xFE80_0000);
        let mut out = [XhciPciDevice {
            address: PciAddress::new(0, 0, 0),
            vendor_id: 0,
            device_id: 0,
            revision: 0,
            bar0: 0,
        }; 1];
        assert_eq!(scan_xhci_with(&bus, &mut out), (1, 1));
        assert_eq!(out[0].address, address);
        assert_eq!(out[0].vendor_id, 0x1B36);
        assert_eq!(out[0].bar0, 0xFE80_0000);
    }
}
