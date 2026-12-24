//! Minimal PCI configuration-space access and virtio modern capability parsing.
//!
//! The driver uses the legacy 0xCF8/0xCFC configuration mechanism because it
//! works both under OVMF and after `ExitBootServices` on x86_64 without an
//! ECAM dependency.  Only candidate virtio-input functions are inspected;
//! unrelated functions are never modified.

use crate::error::Error;

#[cfg(not(target_arch = "x86_64"))]
compile_error!("rustos-virtio-input currently targets x86_64 only");

/// PCI CONFIG_ADDRESS I/O port.
pub const CONFIG_ADDRESS_PORT: u16 = 0xCF8;
/// PCI CONFIG_DATA I/O port.
pub const CONFIG_DATA_PORT: u16 = 0xCFC;

/// PCI vendor ID used by virtio devices.
pub const VIRTIO_VENDOR_ID: u16 = 0x1AF4;
/// Modern virtio-input PCI device ID (`0x1040 + VIRTIO_ID_INPUT(18)`).
pub const VIRTIO_INPUT_MODERN_DEVICE_ID: u16 = 0x1052;
/// Transitional/legacy virtio-input device ID (`0x1000 + 18`).  A device with
/// this ID is still probed for modern capabilities; legacy-only devices are
/// skipped without being reset.
pub const VIRTIO_INPUT_TRANSITIONAL_DEVICE_ID: u16 = 0x1012;

const PCI_STATUS: u8 = 0x06;
const PCI_STATUS_CAP_LIST: u16 = 0x0010;
/// PCI command register offset.
pub const PCI_COMMAND_OFFSET: u8 = 0x04;
pub(crate) const PCI_HEADER_TYPE_OFFSET: u8 = 0x0E;
const PCI_CAPABILITIES_POINTER: u8 = 0x34;
const PCI_BAR0: u8 = 0x10;
const PCI_CAP_ID_VENDOR: u8 = 0x09;
const MAX_CAPABILITIES: usize = 48;

/// PCI command register: memory space decode.
pub const PCI_COMMAND_MEMORY: u16 = 0x0002;
/// PCI command register: bus mastering (DMA).
pub const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;
/// PCI command register: disable INTx assertion.
pub const PCI_COMMAND_INTX_DISABLE: u16 = 0x0400;

/// A PCI bus/device/function address.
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

/// Build the value written to CONFIG_ADDRESS (bit 31 enabled).
pub const fn config_address(address: PciAddress, offset: u8) -> u32 {
    0x8000_0000
        | ((address.bus as u32) << 16)
        | (((address.device as u32) & 0x1F) << 11)
        | (((address.function as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC)
}

#[inline]
unsafe fn outl(port: u16, value: u32) {
    // SAFETY: caller guarantees the port access is valid on this CPU.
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
    // SAFETY: caller guarantees the port access is valid on this CPU.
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
    // SAFETY: caller guarantees the port access is valid on this CPU.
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

/// Read-only access to a PCI function's 256-byte config space.
pub trait PciConfigReader {
    fn read8(&self, offset: u8) -> u8;
    fn read16(&self, offset: u8) -> u16;
    fn read32(&self, offset: u8) -> u32;
}

/// Read/write PCI configuration access (writes and dword-aligned reads).
pub trait PciConfigAccess: PciConfigReader {
    fn write16(&self, offset: u8, value: u16);
}

/// Address-aware configuration-space access used by discovery and tests.
pub(crate) trait PciConfigBus {
    fn read8(&self, address: PciAddress, offset: u8) -> u8;
    fn read16(&self, address: PciAddress, offset: u8) -> u16;
    fn read32(&self, address: PciAddress, offset: u8) -> u32;
    fn write16(&self, address: PciAddress, offset: u8, value: u16);
}

/// Production access through the legacy 0xCF8/0xCFC mechanism.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PortPciBus;

impl PciConfigBus for PortPciBus {
    fn read8(&self, address: PciAddress, offset: u8) -> u8 {
        PciConfigReader::read8(&PciFunction::new(address), offset)
    }

    fn read16(&self, address: PciAddress, offset: u8) -> u16 {
        PciConfigReader::read16(&PciFunction::new(address), offset)
    }

    fn read32(&self, address: PciAddress, offset: u8) -> u32 {
        PciConfigReader::read32(&PciFunction::new(address), offset)
    }

    fn write16(&self, address: PciAddress, offset: u8, value: u16) {
        PciConfigAccess::write16(&PciFunction::new(address), offset, value);
    }
}

/// A PCI function accessed through the legacy 0xCF8/0xCFC ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciFunction {
    pub address: PciAddress,
}

impl PciFunction {
    pub const fn new(address: PciAddress) -> Self {
        Self { address }
    }

    pub fn command(&self) -> u16 {
        self.read16(PCI_COMMAND_OFFSET)
    }

    pub fn restore_command(&self, command: u16) {
        self.write16(PCI_COMMAND_OFFSET, command);
    }
}

impl PciConfigReader for PciFunction {
    fn read32(&self, offset: u8) -> u32 {
        // SAFETY: CONFIG_ADDRESS/DATA are the standard x86 PCI mechanism #1
        // ports and this runs in ring 0 (UEFI or kernel).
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
        let aligned_dword = offset & !3;
        let data_port = CONFIG_DATA_PORT + ((offset & 2) as u16);
        // Use a 16-bit write to the byte lane instead of read-modify-write so
        // the write-1-to-clear bits in the adjacent PCI status register are
        // never accidentally cleared.
        // SAFETY: same PCI mechanism #1 access as read32; CONFIG_DATA covers
        // four byte lanes at 0xCFC..0xCFF.
        unsafe {
            outl(
                CONFIG_ADDRESS_PORT,
                config_address(self.address, aligned_dword),
            );
            outw(data_port, value);
        }
    }
}

/// A single function viewed through an address-aware [`PciConfigBus`].
pub(crate) struct FunctionConfig<'a, B: PciConfigBus + ?Sized> {
    pub bus: &'a B,
    pub address: PciAddress,
}

impl<B: PciConfigBus + ?Sized> FunctionConfig<'_, B> {
    pub fn command(&self) -> u16 {
        self.bus.read16(self.address, PCI_COMMAND_OFFSET)
    }

    pub fn restore_command(&self, command: u16) {
        self.bus
            .write16(self.address, PCI_COMMAND_OFFSET, command);
    }
}

impl<B: PciConfigBus + ?Sized> PciConfigReader for FunctionConfig<'_, B> {
    fn read8(&self, offset: u8) -> u8 {
        self.bus.read8(self.address, offset)
    }

    fn read16(&self, offset: u8) -> u16 {
        self.bus.read16(self.address, offset)
    }

    fn read32(&self, offset: u8) -> u32 {
        self.bus.read32(self.address, offset)
    }
}

impl<B: PciConfigBus + ?Sized> PciConfigAccess for FunctionConfig<'_, B> {
    fn write16(&self, offset: u8, value: u16) {
        self.bus.write16(self.address, offset, value);
    }
}

/// Decoded PCI BAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciBar {
    pub address: u64,
    pub is_io: bool,
    pub is_64bit: bool,
    pub prefetchable: bool,
}

/// Decode a BAR from its low dword and (for 64-bit memory BARs) high dword.
pub fn decode_bar(low: u32, high: Option<u32>) -> Option<PciBar> {
    if low & 1 != 0 {
        return Some(PciBar {
            address: (low & !0x3) as u64,
            is_io: true,
            is_64bit: false,
            prefetchable: false,
        });
    }
    let kind = (low >> 1) & 0x3;
    match kind {
        0 => Some(PciBar {
            address: (low & !0xF) as u64,
            is_io: false,
            is_64bit: false,
            prefetchable: low & 0x8 != 0,
        }),
        2 => {
            let high = high?;
            Some(PciBar {
                address: ((high as u64) << 32) | ((low & !0xF) as u64),
                is_io: false,
                is_64bit: true,
                prefetchable: low & 0x8 != 0,
            })
        }
        _ => None,
    }
}

/// Read and decode BAR `index` (0..5) from config space.
pub fn read_bar<R: PciConfigReader>(reader: &R, index: u8) -> Option<PciBar> {
    if index >= 6 {
        return None;
    }
    let offset = PCI_BAR0 + index * 4;
    let low = reader.read32(offset);
    let kind = (low & 1 == 0).then_some((low >> 1) & 0x3);
    let high = if kind == Some(2) && index + 1 < 6 {
        Some(reader.read32(offset + 4))
    } else {
        None
    };
    decode_bar(low, high)
}

/// Capability type values for virtio vendor-specific PCI capabilities.
pub const VIRTIO_PCI_CAP_COMMON_CFG: u8 = 1;
pub const VIRTIO_PCI_CAP_NOTIFY_CFG: u8 = 2;
pub const VIRTIO_PCI_CAP_ISR_CFG: u8 = 3;
pub const VIRTIO_PCI_CAP_DEVICE_CFG: u8 = 4;

/// One parsed virtio PCI capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtioPciCap {
    pub cfg_type: u8,
    pub bar: u8,
    pub offset: u32,
    pub length: u32,
    /// `notify_off_multiplier` for `VIRTIO_PCI_CAP_NOTIFY_CFG`, else zero.
    pub notify_multiplier: u32,
}

/// The set of modern virtio capabilities exposed by one PCI function.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtioPciCaps {
    pub common: Option<VirtioPciCap>,
    pub notify: Option<VirtioPciCap>,
    pub isr: Option<VirtioPciCap>,
    pub device: Option<VirtioPciCap>,
}

fn valid_cap_bar(bar: u8) -> bool {
    bar < 6
}

fn cfg8<R: PciConfigReader>(reader: &R, offset: usize) -> u8 {
    reader.read8(offset as u8)
}

fn cfg32<R: PciConfigReader>(reader: &R, offset: usize) -> u32 {
    reader.read32(offset as u8)
}

/// Parse the PCI capability list and collect virtualisation capability types
/// 1..4.  A missing capability list or missing required common/notify/device
/// capability returns [`Error::MissingCapability`]; malformed entries return
/// [`Error::MalformedCapability`].
pub fn parse_virtio_caps<R: PciConfigReader>(reader: &R) -> Result<VirtioPciCaps, Error> {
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
        // All capability headers start on a dword boundary; fetch the first
        // four bytes with one configuration-space cycle.
        let header = cfg32(reader, pos);
        let id = (header & 0xFF) as u8;
        let next = ((header >> 8) & 0xFF) as u8 & !0x03;
        let cap_len = ((header >> 16) & 0xFF) as u8;
        let cfg_type = ((header >> 24) & 0xFF) as u8;

        if id == PCI_CAP_ID_VENDOR {
            if cap_len < 4 || pos + cap_len as usize > 256 {
                return Err(Error::MalformedCapability);
            }
            if (1..=4).contains(&cfg_type) {
                if cap_len < 16 {
                    return Err(Error::MalformedCapability);
                }
                let bar = cfg8(reader, pos + 4);
                let offset = cfg32(reader, pos + 8);
                let length = cfg32(reader, pos + 12);
                if !valid_cap_bar(bar) || length == 0 {
                    return Err(Error::MalformedCapability);
                }
                let notify_multiplier = if cfg_type == VIRTIO_PCI_CAP_NOTIFY_CFG {
                    if cap_len < 20 {
                        return Err(Error::MalformedCapability);
                    }
                    cfg32(reader, pos + 16)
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
    if common.length < 0x38 || notify.length < 2 || device.length < 16 {
        return Err(Error::MalformedCapability);
    }
    if let Some(isr) = caps.isr {
        if isr.length < 1 {
            return Err(Error::MalformedCapability);
        }
    }
    Ok(caps)
}

/// Physical MMIO range for one capability after resolving its BAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysRange {
    pub phys: u64,
    pub length: u32,
}

/// Resolved physical ranges for the modern virtio capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtioPhysRanges {
    pub common: PhysRange,
    pub notify: PhysRange,
    pub isr: Option<PhysRange>,
    pub device: PhysRange,
    pub notify_multiplier: u32,
}

fn resolve_cap<R: PciConfigReader>(
    reader: &R,
    cap: VirtioPciCap,
) -> Result<PhysRange, Error> {
    let bar = read_bar(reader, cap.bar).ok_or(Error::MalformedCapability)?;
    if bar.is_io || bar.address == 0 {
        return Err(Error::MalformedCapability);
    }
    let start = bar
        .address
        .checked_add(cap.offset as u64)
        .ok_or(Error::CapabilityRange)?;
    let end = start
        .checked_add(cap.length as u64)
        .ok_or(Error::CapabilityRange)?;
    if start == 0 || end <= start || end > u64::MAX {
        return Err(Error::CapabilityRange);
    }
    Ok(PhysRange {
        phys: start,
        length: cap.length,
    })
}

/// Validate BARs and resolve every parsed modern capability to a physical
/// MMIO range.  I/O BARs, unassigned BARs and overflowing ranges are rejected.
pub fn resolve_virtio_ranges<R: PciConfigReader>(
    reader: &R,
    caps: &VirtioPciCaps,
) -> Result<VirtioPhysRanges, Error> {
    let common_cap = caps.common.ok_or(Error::MissingCapability)?;
    let notify_cap = caps.notify.ok_or(Error::MissingCapability)?;
    let device_cap = caps.device.ok_or(Error::MissingCapability)?;
    if common_cap.offset & 0x3 != 0 || notify_cap.offset & 0x1 != 0 {
        return Err(Error::MalformedCapability);
    }
    let common = resolve_cap(reader, common_cap)?;
    let notify = resolve_cap(reader, notify_cap)?;
    let device = resolve_cap(reader, device_cap)?;
    let isr = match caps.isr {
        Some(cap) => Some(resolve_cap(reader, cap)?),
        None => None,
    };
    Ok(VirtioPhysRanges {
        common,
        notify,
        isr,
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
        fn put16(&mut self, off: usize, v: u16) {
            self.bytes[off..off + 2].copy_from_slice(&v.to_le_bytes());
        }
        fn put32(&mut self, off: usize, v: u32) {
            self.bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
        fn put8(&mut self, off: usize, v: u8) {
            self.bytes[off] = v;
        }
    }

    impl PciConfigReader for MockConfig {
        fn read8(&self, offset: u8) -> u8 {
            self.bytes[offset as usize]
        }
        fn read16(&self, offset: u8) -> u16 {
            u16::from_le_bytes([self.bytes[offset as usize], self.bytes[offset as usize + 1]])
        }
        fn read32(&self, offset: u8) -> u32 {
            let o = offset as usize;
            u32::from_le_bytes([
                self.bytes[o],
                self.bytes[o + 1],
                self.bytes[o + 2],
                self.bytes[o + 3],
            ])
        }
    }

    fn add_vendor_cap(
        cfg: &mut MockConfig,
        at: usize,
        next: u8,
        cfg_type: u8,
        bar: u8,
        offset: u32,
        length: u32,
        mult: Option<u32>,
    ) {
        let cap_len = if mult.is_some() { 20 } else { 16 };
        cfg.put8(at, PCI_CAP_ID_VENDOR);
        cfg.put8(at + 1, next);
        cfg.put8(at + 2, cap_len);
        cfg.put8(at + 3, cfg_type);
        cfg.put8(at + 4, bar);
        cfg.put32(at + 8, offset);
        cfg.put32(at + 12, length);
        if let Some(m) = mult {
            cfg.put32(at + 16, m);
        }
    }

    fn valid_config() -> MockConfig {
        let mut cfg = MockConfig::new();
        cfg.put16(0x06, PCI_STATUS_CAP_LIST);
        cfg.put8(0x34, 0x40);
        cfg.put16(0x10, 0); // placeholder replaced below
        // BAR1: 32-bit MMIO at 0xfe000000.
        cfg.put32(0x14, 0xFE00_0000);
        // BAR4: 64-bit MMIO at 0x4_0000_0000.
        cfg.put32(0x20, 0x0000_0004);
        cfg.put32(0x24, 0x0000_0004);
        add_vendor_cap(&mut cfg, 0x40, 0x60, 1, 1, 0x1000, 0x38, None);
        add_vendor_cap(&mut cfg, 0x60, 0x80, 4, 4, 0x2000, 0x100, None);
        add_vendor_cap(&mut cfg, 0x80, 0xA0, 2, 4, 0x3000, 0x80, Some(4));
        add_vendor_cap(&mut cfg, 0xA0, 0, 3, 1, 0x4000, 1, None);
        cfg.put16(0x10, 0x1111);
        cfg
    }

    #[test]
    fn config_address_encoding() {
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0), 0x8000_0000);
        assert_eq!(
            config_address(PciAddress::new(0, 0x1f, 2), 0x24),
            0x8000_FA24
        );
        assert_eq!(config_address(PciAddress::new(1, 2, 3), 0x08), 0x8001_1308);
        assert_eq!(config_address(PciAddress::new(0, 0, 0), 0x0b), 0x8000_0008);
    }

    #[test]
    fn bar_decoding() {
        let io = decode_bar(0x0000_C051, None).unwrap();
        assert!(io.is_io && !io.is_64bit);
        assert_eq!(io.address, 0x0000_C050);

        let mem32 = decode_bar(0xFEBD_0008, None).unwrap();
        assert!(!mem32.is_io && !mem32.is_64bit && mem32.prefetchable);
        assert_eq!(mem32.address, 0xFEBD_0000);

        let mem64 = decode_bar(0x0000_0004, Some(0x0000_0002)).unwrap();
        assert!(!mem64.is_io && mem64.is_64bit);
        assert_eq!(mem64.address, 0x2_0000_0000);

        assert!(decode_bar(0x0000_0002, None).is_none()); // reserved type
    }

    #[test]
    fn parses_capabilities_and_resolves_ranges() {
        let cfg = valid_config();
        let caps = parse_virtio_caps(&cfg).unwrap();
        assert_eq!(caps.common.unwrap().length, 0x38);
        assert_eq!(caps.notify.unwrap().notify_multiplier, 4);
        assert!(caps.isr.is_some());
        let ranges = resolve_virtio_ranges(&cfg, &caps).unwrap();
        assert_eq!(
            ranges.common,
            PhysRange {
                phys: 0xFE00_1000,
                length: 0x38
            }
        );
        assert_eq!(
            ranges.device,
            PhysRange {
                phys: 0x4_0000_2000,
                length: 0x100
            }
        );
        assert_eq!(
            ranges.notify,
            PhysRange {
                phys: 0x4_0000_3000,
                length: 0x80
            }
        );
        assert_eq!(ranges.isr.unwrap().phys, 0xFE00_4000);
        assert_eq!(ranges.notify_multiplier, 4);
    }

    #[test]
    fn rejects_missing_or_invalid_capabilities() {
        let mut cfg = MockConfig::new();
        assert_eq!(parse_virtio_caps(&cfg).unwrap_err(), Error::MissingCapability);

        cfg = valid_config();
        cfg.put8(0x40 + 1, 0x40); // self-loop
        assert_eq!(parse_virtio_caps(&cfg).unwrap_err(), Error::MalformedCapability);

        cfg = valid_config();
        cfg.put8(0x40 + 4, 6); // invalid BAR index
        assert_eq!(parse_virtio_caps(&cfg).unwrap_err(), Error::MalformedCapability);

        cfg = valid_config();
        cfg.put32(0x14, 0x0000_0001 | 0xFE00_0000); // I/O BAR for common cfg
        let caps = parse_virtio_caps(&cfg).unwrap();
        assert_eq!(resolve_virtio_ranges(&cfg, &caps).unwrap_err(), Error::MalformedCapability);
    }

    #[test]
    fn rejects_range_overflow() {
        let mut cfg = valid_config();
        cfg.put32(0x20, 0xFFFF_FFF4);
        cfg.put32(0x24, 0xFFFF_FFFF);
        let caps = parse_virtio_caps(&cfg).unwrap();
        assert_eq!(resolve_virtio_ranges(&cfg, &caps).unwrap_err(), Error::CapabilityRange);
    }
}
