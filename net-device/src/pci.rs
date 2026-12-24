//! Minimal x86 PCI mechanism #1 access for e1000 discovery.

#[cfg(not(target_arch = "x86_64"))]
compile_error!("rustos-net-device currently targets x86_64 only");

use crate::error::Error;

const CONFIG_ADDRESS_PORT: u16 = 0xCF8;
const CONFIG_DATA_PORT: u16 = 0xCFC;
const PCI_COMMAND_OFFSET: u8 = 0x04;
const PCI_HEADER_TYPE: u8 = 0x0E;
const PCI_BAR0: u8 = 0x10;

pub(crate) const PCI_COMMAND_MEMORY: u16 = 0x0002;
pub(crate) const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;
pub(crate) const PCI_COMMAND_INTX_DISABLE: u16 = 0x0400;

const INTEL_VENDOR_ID: u16 = 0x8086;

/// e1000 PCI device IDs emulated by QEMU and compatible with this register set.
const E1000_DEVICE_IDS: [u16; 3] = [
    0x100E, // 82540EM (QEMU `-device e1000`)
    0x100F, // 82545EM
    0x1004, // 82543GC / 82544GC-class QEMU model
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    pub(crate) const fn new(bus: u8, device: u8, function: u8) -> Self {
        Self {
            bus,
            device,
            function,
        }
    }
}

pub(crate) const fn config_address(address: PciAddress, offset: u8) -> u32 {
    0x8000_0000
        | ((address.bus as u32) << 16)
        | (((address.device as u32) & 0x1F) << 11)
        | (((address.function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC)
}

#[inline]
unsafe fn outl(port: u16, value: u32) {
    // SAFETY: caller guarantees ring-0 access to the standard PCI I/O port.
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
    // SAFETY: caller guarantees ring-0 access to the standard PCI I/O port.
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
    // SAFETY: caller guarantees ring-0 access to the standard PCI I/O port.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PciFunction {
    pub address: PciAddress,
}

impl PciFunction {
    pub(crate) const fn new(address: PciAddress) -> Self {
        Self { address }
    }

    pub(crate) fn read32(&self, offset: u8) -> u32 {
        // SAFETY: ring-0 access to the standard PCI CONFIG_ADDRESS/DATA pair.
        unsafe {
            outl(CONFIG_ADDRESS_PORT, config_address(self.address, offset));
            inl(CONFIG_DATA_PORT)
        }
    }

    pub(crate) fn read16(&self, offset: u8) -> u16 {
        let dword = self.read32(offset & !2);
        (dword >> (((offset & 2) as u32) * 8)) as u16
    }

    pub(crate) fn read8(&self, offset: u8) -> u8 {
        let dword = self.read32(offset & !3);
        (dword >> (((offset & 3) as u32) * 8)) as u8
    }

    /// Write a 16-bit PCI register without touching the adjacent status lane.
    pub(crate) fn write16(&self, offset: u8, value: u16) {
        let aligned = offset & !3;
        let data_port = CONFIG_DATA_PORT + ((offset & 2) as u16);
        // SAFETY: same ring-0 PCI mechanism; 16-bit lane write preserves W1C
        // bits in the other half of the dword.
        unsafe {
            outl(CONFIG_ADDRESS_PORT, config_address(self.address, aligned));
            outw(data_port, value);
        }
    }

    pub(crate) fn vendor_id(&self) -> u16 {
        self.read16(0x00)
    }

    pub(crate) fn device_id(&self) -> u16 {
        self.read16(0x02)
    }

    pub(crate) fn header_type(&self) -> u8 {
        self.read8(PCI_HEADER_TYPE)
    }

    pub(crate) fn command(&self) -> u16 {
        self.read16(PCI_COMMAND_OFFSET)
    }

    pub(crate) fn restore_command(&self, command: u16) {
        self.write16(PCI_COMMAND_OFFSET, command);
    }
}

pub(crate) fn is_supported_e1000(vendor: u16, device: u16) -> bool {
    vendor == INTEL_VENDOR_ID && E1000_DEVICE_IDS.contains(&device)
}

/// Decode memory BAR0. I/O and reserved BAR types are rejected.
pub(crate) fn decode_bar0(low: u32, high: Option<u32>) -> Option<u64> {
    if low & 1 != 0 {
        return None;
    }
    match (low >> 1) & 0x3 {
        0 => {
            let address = (low & !0xF) as u64;
            (address != 0).then_some(address)
        }
        2 => {
            let high = high?;
            let address = ((high as u64) << 32) | ((low & !0xF) as u64);
            (address != 0).then_some(address)
        }
        _ => None,
    }
}

pub(crate) fn read_bar0(function: &PciFunction) -> Result<u64, Error> {
    let low = function.read32(PCI_BAR0);
    let high = if low & 1 == 0 && ((low >> 1) & 0x3) == 2 {
        Some(function.read32(PCI_BAR0 + 4))
    } else {
        None
    };
    decode_bar0(low, high).ok_or(Error::MissingBar)
}

pub(crate) fn enable_memory_bus_master(function: &PciFunction) -> Result<(), Error> {
    let original = function.command();
    let wanted = original | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER | PCI_COMMAND_INTX_DISABLE;
    if wanted != original {
        function.write16(PCI_COMMAND_OFFSET, wanted);
    }
    crate::memory_fence();
    let command = function.command();
    let required = PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER | PCI_COMMAND_INTX_DISABLE;
    if command & required != required {
        return Err(Error::DeviceStatus);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_address_encoding() {
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0), 0x8000_0000);
        assert_eq!(config_address(PciAddress::new(0, 31, 7), 0xFC), 0x8000_FFFC);
        assert_eq!(config_address(PciAddress::new(3, 4, 2), 0x14), 0x8003_2214);
    }

    #[test]
    fn bar0_decoding() {
        assert_eq!(decode_bar0(0xFEBC_0000, None), Some(0xFEBC_0000));
        assert_eq!(decode_bar0(0x0000_C001, None), None); // I/O BAR
        assert_eq!(decode_bar0(0x0000_0000, None), None);
        assert_eq!(
            decode_bar0(0x0000_0004, Some(0x0000_0002)),
            Some(0x0000_0002_0000_0000)
        );
        assert_eq!(decode_bar0(0x0000_0008, None), None); // reserved type
    }

    #[test]
    fn supported_ids_are_limited_to_e1000() {
        assert!(is_supported_e1000(0x8086, 0x100E));
        assert!(is_supported_e1000(0x8086, 0x100F));
        assert!(!is_supported_e1000(0x8086, 0x10D3)); // e1000e, not this driver
        assert!(!is_supported_e1000(0x1AF4, 0x1041)); // virtio-net
    }
}
