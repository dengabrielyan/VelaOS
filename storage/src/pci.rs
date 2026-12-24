//! PCI configuration space access through the legacy 0xCF8/0xCFC pair, and
//! discovery of the SATA/AHCI controller.
//!
//! No ECAM is assumed: the legacy mechanism works on every x86 PC, including
//! QEMU q35 under OVMF, and needs nothing but four I/O ports.

use crate::port::{inl, outl};

/// CONFIG_ADDRESS: the 0xCF8 I/O port.
pub const CONFIG_ADDRESS: u16 = 0xCF8;
/// CONFIG_DATA: the 0xCFC I/O port.
pub const CONFIG_DATA: u16 = 0xCFC;

/// PCI class code for mass-storage controllers.
pub const CLASS_STORAGE: u8 = 0x01;
/// Subclass for SATA controllers.
pub const SUBCLASS_SATA: u8 = 0x06;
/// Programming interface for an AHCI 1.0 SATA controller.
pub const PROG_IF_AHCI: u8 = 0x01;

/// A PCI device address (bus/device/function).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Build the 32-bit value written to CONFIG_ADDRESS.
///
/// `enable` is bit 31, bus is bits 23:16, device 15:11, function 10:8 and the
/// register offset (dword aligned) is bits 7:0.
pub const fn config_address(address: PciAddress, offset: u8) -> u32 {
    0x8000_0000
        | ((address.bus as u32) << 16)
        | (((address.device as u32) & 0x1F) << 11)
        | (((address.function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC)
}

/// Legacy PCI configuration space access.
pub struct PciConfig;

impl PciConfig {
    /// Read a 32-bit dword from configuration space.
    pub fn read32(address: PciAddress, offset: u8) -> u32 {
        outl(CONFIG_ADDRESS, config_address(address, offset));
        inl(CONFIG_DATA)
    }

    /// Read a 16-bit word from configuration space.
    pub fn read16(address: PciAddress, offset: u8) -> u16 {
        let dword = Self::read32(address, offset & !2);
        (dword >> (((offset & 2) as u32) * 8)) as u16
    }

    /// Read a byte from configuration space.
    pub fn read8(address: PciAddress, offset: u8) -> u8 {
        let dword = Self::read32(address, offset & !3);
        (dword >> (((offset & 3) as u32) * 8)) as u8
    }

    /// Write a 32-bit dword to configuration space.
    pub fn write32(address: PciAddress, offset: u8, value: u32) {
        outl(CONFIG_ADDRESS, config_address(address, offset));
        outl(CONFIG_DATA, value);
    }

    /// Write a 16-bit word to configuration space (read-modify-write).
    pub fn write16(address: PciAddress, offset: u8, value: u16) {
        let aligned = offset & !2;
        let mut dword = Self::read32(address, aligned);
        let shift = ((offset & 2) as u32) * 8;
        dword &= !(0xFFFF << shift);
        dword |= (value as u32) << shift;
        Self::write32(address, aligned, dword);
    }

    /// The vendor id of a device slot (`0xFFFF` means nothing is there).
    pub fn vendor_id(address: PciAddress) -> u16 {
        Self::read16(address, 0x00)
    }

    /// The device id of a device slot.
    pub fn device_id(address: PciAddress) -> u16 {
        Self::read16(address, 0x02)
    }

    /// Class code, subclass and programming interface (offset 0x08).
    pub fn class_code(address: PciAddress) -> (u8, u8, u8) {
        let dword = Self::read32(address, 0x08);
        ((dword >> 24) as u8, (dword >> 16) as u8, (dword >> 8) as u8)
    }

    /// Is this slot a PCI function that exists?
    pub fn present(address: PciAddress) -> bool {
        Self::vendor_id(address) != 0xFFFF
    }

    /// Read a memory BAR and return its MMIO base, or `None` for an I/O BAR
    /// or an unimplemented one.
    pub fn memory_bar(address: PciAddress, index: u8) -> Option<u64> {
        let bar = Self::read32(address, 0x10 + index * 4);
        if bar & 1 != 0 {
            return None; // I/O space BAR
        }
        if (bar & 0xFFFF_FFF0) == 0 {
            return None; // unimplemented
        }
        Some((bar & 0xFFFF_FFF0) as u64)
    }
}

/// A discovered AHCI controller.
#[derive(Clone, Copy, Debug)]
pub struct AhciController {
    pub address: PciAddress,
    pub vendor_id: u16,
    pub device_id: u16,
    /// ABAR from BAR5 (MMIO physical base).
    pub abar: u64,
}

/// Scan PCI configuration space for AHCI controllers and store up to
/// `out.len()` of them. Returns the number stored; `found > stored` means the
/// buffer was too small.
pub fn scan_ahci(out: &mut [AhciController]) -> (usize, usize) {
    let mut found = 0usize;
    let mut stored = 0usize;
    for bus in 0u16..=255 {
        for device in 0u8..32 {
            let base = PciAddress::new(bus as u8, device, 0);
            if !PciConfig::present(base) {
                continue;
            }
            // Header type bit 7 says the device has multiple functions.
            let header = PciConfig::read8(base, 0x0E);
            let functions = if header & 0x80 != 0 { 8 } else { 1 };
            for function in 0..functions {
                let address = PciAddress::new(bus as u8, device, function);
                if !PciConfig::present(address) {
                    continue;
                }
                let (class, subclass, prog_if) = PciConfig::class_code(address);
                if class != CLASS_STORAGE || subclass != SUBCLASS_SATA || prog_if != PROG_IF_AHCI {
                    continue;
                }
                found += 1;
                if stored < out.len() {
                    if let Some(abar) = PciConfig::memory_bar(address, 5) {
                        out[stored] = AhciController {
                            address,
                            vendor_id: PciConfig::vendor_id(address),
                            device_id: PciConfig::device_id(address),
                            abar,
                        };
                        stored += 1;
                    }
                }
            }
        }
    }
    (found, stored)
}

/// Find the first AHCI controller.
pub fn find_ahci() -> Option<AhciController> {
    let mut one = [AhciController {
        address: PciAddress::new(0, 0, 0),
        vendor_id: 0,
        device_id: 0,
        abar: 0,
    }; 1];
    let (_, stored) = scan_ahci(&mut one);
    if stored == 1 {
        Some(one[0])
    } else {
        None
    }
}

/// Enable memory space decoding and bus mastering for a device.
pub fn enable_memory_and_bus_master(address: PciAddress) -> u16 {
    let command = PciConfig::read16(address, 0x04);
    let wanted = command | 0x0006; // memory space + bus master
    if wanted != command {
        PciConfig::write16(address, 0x04, wanted);
    }
    PciConfig::read16(address, 0x04)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_address_encoding() {
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0), 0x8000_0000);
        assert_eq!(
            config_address(PciAddress::new(0, 0x1F, 2), 0x24),
            0x8000_FA24
        );
        assert_eq!(config_address(PciAddress::new(1, 2, 3), 0x08), 0x8001_1308);
        // Offset is dword aligned.
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0x0B), 0x8000_0008);
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0xFF), 0x8000_00FC);
    }

    #[test]
    fn class_code_extraction() {
        // 0x01060100: class 0x01, subclass 0x06, prog-if 0x01.
        let dword: u32 = 0x0106_0100;
        assert_eq!(
            ((dword >> 24) as u8, (dword >> 16) as u8, (dword >> 8) as u8),
            (CLASS_STORAGE, SUBCLASS_SATA, PROG_IF_AHCI)
        );
    }

    #[test]
    fn memory_bar_masking() {
        let bar: u32 = 0xFEBD_0004; // memory BAR, base 0xFEBD0000
        assert_eq!(bar & 1, 0);
        assert_eq!((bar & 0xFFFF_FFF0) as u64, 0xFEBD_0000);
        let io_bar: u32 = 0x0000_C051;
        assert_ne!(io_bar & 1, 0);
    }
}
