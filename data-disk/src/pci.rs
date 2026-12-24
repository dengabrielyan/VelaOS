//! Minimal x86 PCI configuration access and modern virtio capability parsing.

use crate::error::Error;

#[cfg(not(target_arch = "x86_64"))]
compile_error!("rustos-data-disk currently targets x86_64 only");

pub(crate) const CONFIG_ADDRESS_PORT: u16 = 0xCF8;
pub(crate) const CONFIG_DATA_PORT: u16 = 0xCFC;

pub(crate) const VIRTIO_VENDOR_ID: u16 = 0x1AF4;
/// Modern virtio block device (`0x1040 + VIRTIO_ID_BLOCK(2)`).
pub(crate) const VIRTIO_BLK_MODERN_DEVICE_ID: u16 = 0x1042;

pub(crate) const PCI_COMMAND_OFFSET: u8 = 0x04;
const PCI_STATUS: u8 = 0x06;
const PCI_STATUS_CAP_LIST: u16 = 0x0010;
const PCI_HEADER_TYPE: u8 = 0x0E;
const PCI_CAPABILITIES_POINTER: u8 = 0x34;
const PCI_BAR0: u8 = 0x10;

pub(crate) const PCI_COMMAND_MEMORY: u16 = 0x0002;
pub(crate) const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;
pub(crate) const PCI_COMMAND_INTX_DISABLE: u16 = 0x0400;

const PCI_CAP_ID_VENDOR: u8 = 0x09;
const VIRTIO_PCI_CAP_COMMON_CFG: u8 = 1;
const VIRTIO_PCI_CAP_NOTIFY_CFG: u8 = 2;
const VIRTIO_PCI_CAP_ISR_CFG: u8 = 3;
const VIRTIO_PCI_CAP_DEVICE_CFG: u8 = 4;
const MAX_CAPABILITIES: usize = 64;

/// A PCI bus/device/function address.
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

/// Build a CONFIG_ADDRESS dword with bit 31 enabled.
pub(crate) const fn config_address(address: PciAddress, offset: u8) -> u32 {
    0x8000_0000
        | ((address.bus as u32) << 16)
        | (((address.device as u32) & 0x1F) << 11)
        | (((address.function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC)
}

/// Read-only access to a 256-byte PCI configuration space.
pub(crate) trait PciConfigReader {
    fn read8(&self, offset: u8) -> u8;
    fn read16(&self, offset: u8) -> u16;
    fn read32(&self, offset: u8) -> u32;
}

/// Read/write access used for the PCI command register.
pub(crate) trait PciConfigAccess: PciConfigReader {
    /// Write a 16-bit register without touching the adjacent status lane.
    fn write16(&self, offset: u8, value: u16);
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

/// A PCI function accessed through mechanism #1 ports 0xCF8/0xCFC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PciFunction {
    pub address: PciAddress,
}

impl PciFunction {
    pub(crate) const fn new(address: PciAddress) -> Self {
        Self { address }
    }

    pub(crate) fn vendor_id(&self) -> u16 {
        self.read16(0x00)
    }

    pub(crate) fn device_id(&self) -> u16 {
        self.read16(0x02)
    }

    pub(crate) fn command(&self) -> u16 {
        self.read16(PCI_COMMAND_OFFSET)
    }

    pub(crate) fn header_type(&self) -> u8 {
        self.read8(PCI_HEADER_TYPE)
    }

    pub(crate) fn restore_command(&self, command: u16) {
        self.write16(PCI_COMMAND_OFFSET, command);
    }
}

impl PciConfigReader for PciFunction {
    fn read32(&self, offset: u8) -> u32 {
        // SAFETY: ring-0 x86 PCI mechanism #1 access.
        unsafe {
            outl(CONFIG_ADDRESS_PORT, config_address(self.address, offset));
            inl(CONFIG_DATA_PORT)
        }
    }

    fn read16(&self, offset: u8) -> u16 {
        let dword = self.read32(offset & !2);
        let shift = ((offset & 2) as u32) * 8;
        (dword >> shift) as u16
    }

    fn read8(&self, offset: u8) -> u8 {
        let dword = self.read32(offset & !3);
        let shift = ((offset & 3) as u32) * 8;
        (dword >> shift) as u8
    }
}

impl PciConfigAccess for PciFunction {
    fn write16(&self, offset: u8, value: u16) {
        let aligned = offset & !3;
        let data_port = CONFIG_DATA_PORT + ((offset & 2) as u16);
        // SAFETY: the 16-bit cycle accesses only the requested command lane,
        // leaving PCI status write-1-to-clear bits untouched.
        unsafe {
            outl(CONFIG_ADDRESS_PORT, config_address(self.address, aligned));
            outw(data_port, value);
        }
    }
}

/// Decoded memory BAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PciBar {
    address: u64,
}

fn decode_memory_bar(low: u32, high: Option<u32>) -> Option<PciBar> {
    if low & 1 != 0 {
        return None; // I/O BAR
    }
    match (low >> 1) & 0x3 {
        0 => Some(PciBar {
            address: (low & !0xF) as u64,
        }),
        2 => {
            let high = high?;
            Some(PciBar {
                address: ((high as u64) << 32) | ((low & !0xF) as u64),
            })
        }
        _ => None,
    }
}

fn read_bar<R: PciConfigReader>(reader: &R, index: u8) -> Option<PciBar> {
    if index >= 6 {
        return None;
    }
    let offset = PCI_BAR0 + index * 4;
    let low = reader.read32(offset);
    let kind = if low & 1 == 0 {
        Some((low >> 1) & 0x3)
    } else {
        None
    };
    let high = if kind == Some(2) && index + 1 < 6 {
        Some(reader.read32(offset + 4))
    } else {
        None
    };
    decode_memory_bar(low, high)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VirtioPciCap {
    cfg_type: u8,
    bar: u8,
    offset: u32,
    length: u32,
    notify_multiplier: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct VirtioPciCaps {
    common: Option<VirtioPciCap>,
    notify: Option<VirtioPciCap>,
    isr: Option<VirtioPciCap>,
    device: Option<VirtioPciCap>,
}

fn parse_virtio_caps<R: PciConfigReader>(reader: &R) -> Result<VirtioPciCaps, Error> {
    if reader.read16(PCI_STATUS) & PCI_STATUS_CAP_LIST == 0 {
        return Err(Error::MissingCapability);
    }
    let mut pointer = reader.read8(PCI_CAPABILITIES_POINTER) & !0x03;
    if pointer == 0 {
        return Err(Error::MissingCapability);
    }

    let mut caps = VirtioPciCaps::default();
    let mut steps = 0usize;
    while pointer != 0 {
        steps += 1;
        if steps > MAX_CAPABILITIES {
            return Err(Error::MalformedCapability);
        }
        let pos = pointer as usize;
        if !(0x40..=0xFC).contains(&pos) || pos & 0x3 != 0 || pos + 4 > 256 {
            return Err(Error::MalformedCapability);
        }
        let id = reader.read8(pos as u8);
        let next = reader.read8((pos + 1) as u8) & !0x03;
        let cap_len = reader.read8((pos + 2) as u8);

        if id == PCI_CAP_ID_VENDOR {
            if cap_len < 4 || pos + cap_len as usize > 256 {
                return Err(Error::MalformedCapability);
            }
            let cfg_type = reader.read8((pos + 3) as u8);
            if (1..=4).contains(&cfg_type) {
                if cap_len < 16 {
                    return Err(Error::MalformedCapability);
                }
                let bar = reader.read8((pos + 4) as u8);
                let offset = reader.read32((pos + 8) as u8);
                let length = reader.read32((pos + 12) as u8);
                if bar >= 6 || length == 0 {
                    return Err(Error::MalformedCapability);
                }
                let notify_multiplier = if cfg_type == VIRTIO_PCI_CAP_NOTIFY_CFG {
                    if cap_len < 20 {
                        return Err(Error::MalformedCapability);
                    }
                    reader.read32((pos + 16) as u8)
                } else {
                    0
                };
                let cap = VirtioPciCap {
                    cfg_type,
                    bar,
                    offset,
                    length,
                    notify_multiplier,
                };
                let slot = match cfg_type {
                    VIRTIO_PCI_CAP_COMMON_CFG => &mut caps.common,
                    VIRTIO_PCI_CAP_NOTIFY_CFG => &mut caps.notify,
                    VIRTIO_PCI_CAP_ISR_CFG => &mut caps.isr,
                    VIRTIO_PCI_CAP_DEVICE_CFG => &mut caps.device,
                    _ => unreachable!(),
                };
                if slot.is_some() {
                    return Err(Error::MalformedCapability);
                }
                *slot = Some(cap);
            }
        }

        if next == pointer {
            return Err(Error::MalformedCapability);
        }
        pointer = next;
    }

    let common = caps.common.ok_or(Error::MissingCapability)?;
    let notify = caps.notify.ok_or(Error::MissingCapability)?;
    let device = caps.device.ok_or(Error::MissingCapability)?;
    if common.length < 0x38
        || notify.length < 2
        || device.length < 8
        || common.offset & 0x3 != 0
        || notify.offset & 0x1 != 0
        || device.offset & 0x3 != 0
    {
        return Err(Error::MalformedCapability);
    }
    if let Some(isr) = caps.isr {
        if isr.length < 1 {
            return Err(Error::MalformedCapability);
        }
    }
    Ok(caps)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PhysRange {
    pub phys: u64,
    pub length: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VirtioPhysRanges {
    pub common: PhysRange,
    pub notify: PhysRange,
    pub device: PhysRange,
    pub notify_multiplier: u32,
}

fn resolve_cap<R: PciConfigReader>(
    reader: &R,
    cap: VirtioPciCap,
) -> Result<PhysRange, Error> {
    let bar = read_bar(reader, cap.bar).ok_or(Error::MalformedCapability)?;
    if bar.address == 0 {
        return Err(Error::MalformedCapability);
    }
    let start = bar
        .address
        .checked_add(cap.offset as u64)
        .ok_or(Error::CapabilityRange)?;
    let end = start
        .checked_add(cap.length as u64)
        .ok_or(Error::CapabilityRange)?;
    if start == 0 || end <= start {
        return Err(Error::CapabilityRange);
    }
    Ok(PhysRange {
        phys: start,
        length: cap.length,
    })
}

pub(crate) fn resolve_virtio_ranges<R: PciConfigReader>(
    reader: &R,
) -> Result<VirtioPhysRanges, Error> {
    let caps = parse_virtio_caps(reader)?;
    let common_cap = caps.common.ok_or(Error::MissingCapability)?;
    let notify_cap = caps.notify.ok_or(Error::MissingCapability)?;
    let device_cap = caps.device.ok_or(Error::MissingCapability)?;
    let common = resolve_cap(reader, common_cap)?;
    let notify = resolve_cap(reader, notify_cap)?;
    let device = resolve_cap(reader, device_cap)?;
    Ok(VirtioPhysRanges {
        common,
        notify,
        device,
        notify_multiplier: notify_cap.notify_multiplier,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockConfig {
        bytes: [u8; 256],
    }

    impl MockConfig {
        fn new() -> Self {
            Self { bytes: [0; 256] }
        }

        fn put8(&mut self, off: usize, value: u8) {
            self.bytes[off] = value;
        }

        fn put16(&mut self, off: usize, value: u16) {
            self.bytes[off..off + 2].copy_from_slice(&value.to_le_bytes());
        }

        fn put32(&mut self, off: usize, value: u32) {
            self.bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
    }

    impl PciConfigReader for MockConfig {
        fn read8(&self, offset: u8) -> u8 {
            self.bytes[offset as usize]
        }

        fn read16(&self, offset: u8) -> u16 {
            let o = (offset & !1) as usize;
            u16::from_le_bytes([self.bytes[o], self.bytes[o + 1]])
        }

        fn read32(&self, offset: u8) -> u32 {
            let o = (offset & !3) as usize;
            u32::from_le_bytes([
                self.bytes[o],
                self.bytes[o + 1],
                self.bytes[o + 2],
                self.bytes[o + 3],
            ])
        }
    }

    fn add_cap(
        cfg: &mut MockConfig,
        at: usize,
        next: u8,
        cfg_type: u8,
        bar: u8,
        offset: u32,
        length: u32,
        multiplier: Option<u32>,
    ) {
        let cap_len = if multiplier.is_some() { 20 } else { 16 };
        cfg.put8(at, PCI_CAP_ID_VENDOR);
        cfg.put8(at + 1, next);
        cfg.put8(at + 2, cap_len);
        cfg.put8(at + 3, cfg_type);
        cfg.put8(at + 4, bar);
        cfg.put32(at + 8, offset);
        cfg.put32(at + 12, length);
        if let Some(value) = multiplier {
            cfg.put32(at + 16, value);
        }
    }

    fn valid_config() -> MockConfig {
        let mut cfg = MockConfig::new();
        cfg.put16(PCI_STATUS as usize, PCI_STATUS_CAP_LIST);
        cfg.put8(PCI_CAPABILITIES_POINTER as usize, 0x40);
        cfg.put32(0x10, 0xFE00_0000);
        cfg.put32(0x14, 0xFE10_0000);
        cfg.put32(0x18, 0xFE20_0000);
        cfg.put32(0x1C, 0xFE30_0000);
        add_cap(&mut cfg, 0x40, 0x50, 1, 1, 0, 0x100, None);
        add_cap(&mut cfg, 0x50, 0x64, 2, 2, 0x200, 0x100, Some(4));
        add_cap(&mut cfg, 0x64, 0x74, 4, 3, 0x300, 0x100, None);
        add_cap(&mut cfg, 0x74, 0, 3, 1, 0x400, 1, None);
        cfg
    }

    #[test]
    fn config_address_encoding() {
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0), 0x8000_0000);
        assert_eq!(
            config_address(PciAddress::new(0, 0x1F, 7), 0xFC),
            0x8000_FFFC
        );
        assert_eq!(config_address(PciAddress::new(3, 4, 2), 0x1A), 0x8003_2218);
    }

    #[test]
    fn resolves_caps_and_64bit_bar() {
        let mut cfg = valid_config();
        // Replace notify BAR with a 64-bit BAR in slots 4/5.
        cfg.put32(0x20, 0x2000_0004);
        cfg.put32(0x24, 0x0000_0002);
        add_cap(&mut cfg, 0x50, 0x64, 2, 4, 0x20, 0x80, Some(4));
        let ranges = resolve_virtio_ranges(&cfg).unwrap();
        assert_eq!(
            ranges.common,
            PhysRange {
                phys: 0xFE10_0000,
                length: 0x100
            }
        );
        assert_eq!(
            ranges.notify,
            PhysRange {
                phys: 0x0000_0002_2000_0020,
                length: 0x80
            }
        );
        assert_eq!(ranges.notify_multiplier, 4);
        assert_eq!(
            ranges.device,
            PhysRange {
                phys: 0xFE30_0300,
                length: 0x100
            }
        );
    }

    #[test]
    fn rejects_io_bar_and_overflow() {
        let mut io = valid_config();
        io.put32(0x14, 0x0000_C001);
        assert_eq!(
            resolve_virtio_ranges(&io).unwrap_err(),
            Error::MalformedCapability
        );

        let mut overflow = valid_config();
        // Common capability uses BAR 1 in valid_config(); replace BAR1/2 with
        // a 64-bit BAR whose base is eight bytes below u64::MAX.
        overflow.put32(0x14, 0xFFFF_FFF4);
        overflow.put32(0x18, 0xFFFF_FFFF);
        assert_eq!(
            resolve_virtio_ranges(&overflow).unwrap_err(),
            Error::CapabilityRange
        );
    }

    #[test]
    fn rejects_missing_or_duplicate_cap() {
        let mut missing = valid_config();
        missing.put16(PCI_STATUS as usize, 0);
        assert_eq!(
            resolve_virtio_ranges(&missing).unwrap_err(),
            Error::MissingCapability
        );

        let mut duplicate = valid_config();
        duplicate.put8(0x64, PCI_CAP_ID_VENDOR);
        duplicate.put8(0x67, 1);
        assert_eq!(
            resolve_virtio_ranges(&duplicate).unwrap_err(),
            Error::MalformedCapability
        );
    }
}
