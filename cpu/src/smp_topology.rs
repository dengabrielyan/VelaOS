// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! ACPI MADT parsing, CPU topology and CPU sets.
//!
//! This module is deliberately pure: it operates on a complete MADT byte
//! slice and never dereferences physical memory. The kernel adapter reads
//! the ACPI tables once while physical memory is identity mapped and passes
//! the resulting bytes here. All fixed-size storage is bounded (no heap).

use super::MAX_CPUS;

/// Maximum number of I/O APIC entries retained from MADT.
pub const MAX_IOAPICS: usize = 8;
/// Maximum number of interrupt source overrides retained.
pub const MAX_ISO_OVERRIDES: usize = 32;
/// Maximum number of local APIC NMI entries retained.
pub const MAX_LAPIC_NMIS: usize = 16;
/// ACPI system-description-table header length.
pub const SDT_HEADER_LEN: usize = 36;
/// Fixed MADT header before the first entry (SDT header + LAPIC address + flags).
pub const MADT_HEADER_LEN: usize = SDT_HEADER_LEN + 8;
/// MADT table signature.
pub const MADT_SIGNATURE: [u8; 4] = *b"APIC";

/// Reason a MADT table cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MadtError {
    TooShort,
    BadSignature,
    BadLength,
    BadChecksum,
    TooManyCpus,
    TooManyIoApics,
    TooManyOverrides,
    TooManyNmis,
    MalformedEntry,
}

/// One Processor Local APIC entry (MADT type 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalApic {
    pub processor_uid: u8,
    pub apic_id: u8,
    pub flags: u32,
}

impl LocalApic {
    pub const EMPTY: Self = Self {
        processor_uid: 0,
        apic_id: 0,
        flags: 0,
    };

    /// Enabled bit in the MADT processor flags.
    pub const fn enabled(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// One Processor Local x2APIC entry (MADT type 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct X2Apic {
    pub processor_uid: u32,
    pub x2apic_id: u32,
    pub flags: u32,
}

impl X2Apic {
    pub const EMPTY: Self = Self {
        processor_uid: 0,
        x2apic_id: 0,
        flags: 0,
    };

    pub const fn enabled(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// One I/O APIC entry (MADT type 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApic {
    pub id: u8,
    pub address: u32,
    pub gsi_base: u32,
}

/// Interrupt Source Override entry (MADT type 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsoOverride {
    pub bus: u8,
    pub source_irq: u8,
    pub gsi: u32,
    pub flags: u16,
}

/// Local APIC NMI entry (MADT type 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LapicNmi {
    pub processor_uid: u8,
    pub flags: u16,
    pub lint: u8,
}

/// Parsed MADT contents in fixed-size inline storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Madt {
    /// Physical address of the local APIC (possibly overridden by type 5).
    pub local_apic_address: u64,
    /// MADT flags (bit 0 = PC-AT compatible dual-8259 setup).
    pub flags: u32,
    local_apics: [LocalApic; MAX_CPUS],
    local_apic_count: usize,
    x2apics: [X2Apic; MAX_CPUS],
    x2apic_count: usize,
    ioapics: [IoApic; MAX_IOAPICS],
    ioapic_count: usize,
    overrides: [IsoOverride; MAX_ISO_OVERRIDES],
    override_count: usize,
    nmis: [LapicNmi; MAX_LAPIC_NMIS],
    nmi_count: usize,
}

impl Madt {
    const EMPTY_IOAPIC: IoApic = IoApic {
        id: 0,
        address: 0,
        gsi_base: 0,
    };
    const EMPTY_OVERRIDE: IsoOverride = IsoOverride {
        bus: 0,
        source_irq: 0,
        gsi: 0,
        flags: 0,
    };
    const EMPTY_NMI: LapicNmi = LapicNmi {
        processor_uid: 0,
        flags: 0,
        lint: 0,
    };

    pub const fn empty() -> Self {
        Self {
            local_apic_address: 0,
            flags: 0,
            local_apics: [LocalApic::EMPTY; MAX_CPUS],
            local_apic_count: 0,
            x2apics: [X2Apic::EMPTY; MAX_CPUS],
            x2apic_count: 0,
            ioapics: [Self::EMPTY_IOAPIC; MAX_IOAPICS],
            ioapic_count: 0,
            overrides: [Self::EMPTY_OVERRIDE; MAX_ISO_OVERRIDES],
            override_count: 0,
            nmis: [Self::EMPTY_NMI; MAX_LAPIC_NMIS],
            nmi_count: 0,
        }
    }

    /// Validate and parse a complete MADT table (method form for callers
    /// that prefer `Madt::parse_madt(bytes)`).
    pub fn parse_madt(bytes: &[u8]) -> Result<Self, MadtError> {
        parse_madt(bytes)
    }

    /// True when bit 0 of MADT flags is set (PC-AT compatible).
    pub const fn is_pcat_compatible(&self) -> bool {
        self.flags & 1 != 0
    }

    pub fn local_apics(&self) -> &[LocalApic] {
        &self.local_apics[..self.local_apic_count]
    }

    pub fn x2apics(&self) -> &[X2Apic] {
        &self.x2apics[..self.x2apic_count]
    }

    pub fn ioapics(&self) -> &[IoApic] {
        &self.ioapics[..self.ioapic_count]
    }

    pub fn overrides(&self) -> &[IsoOverride] {
        &self.overrides[..self.override_count]
    }

    pub fn nmis(&self) -> &[LapicNmi] {
        &self.nmis[..self.nmi_count]
    }

    /// Number of enabled processor entries across type 0 and type 9.
    pub fn enabled_cpu_count(&self) -> usize {
        self.local_apics().iter().filter(|cpu| cpu.enabled()).count()
            + self.x2apics().iter().filter(|cpu| cpu.enabled()).count()
    }

    /// First enabled processor with a matching 8-bit or 32-bit APIC id.
    pub fn contains_apic_id(&self, apic_id: u32) -> bool {
        self.local_apics()
            .iter()
            .any(|cpu| cpu.enabled() && u32::from(cpu.apic_id) == apic_id)
            || self
                .x2apics()
                .iter()
                .any(|cpu| cpu.enabled() && cpu.x2apic_id == apic_id)
    }

    /// Resolve an ISA IRQ to its GSI using the first matching MADT override.
    pub fn irq_to_gsi(&self, irq: u8) -> u32 {
        for entry in self.overrides() {
            if entry.source_irq == irq {
                return entry.gsi;
            }
        }
        u32::from(irq)
    }

    /// Flags of the first matching MADT override, if any.
    pub fn override_flags(&self, irq: u8) -> Option<u16> {
        self.overrides()
            .iter()
            .find(|entry| entry.source_irq == irq)
            .map(|entry| entry.flags)
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let slice = bytes.get(offset..end)?;
    let mut value = [0u8; 8];
    value.copy_from_slice(slice);
    Some(u64::from_le_bytes(value))
}

/// Validate the ACPI byte checksum (sum of all bytes modulo 256 is zero).
pub fn checksum_ok(bytes: &[u8]) -> bool {
    let mut sum = 0u8;
    for byte in bytes {
        sum = sum.wrapping_add(*byte);
    }
    sum == 0
}

/// Parse and validate a complete MADT table beginning at byte 0.
pub fn parse_madt(bytes: &[u8]) -> Result<Madt, MadtError> {
    if bytes.len() < SDT_HEADER_LEN {
        return Err(MadtError::TooShort);
    }
    if &bytes[0..4] != &MADT_SIGNATURE[..] {
        return Err(MadtError::BadSignature);
    }
    let length = read_u32(bytes, 4).ok_or(MadtError::TooShort)? as usize;
    if length < MADT_HEADER_LEN || length > bytes.len() {
        return Err(MadtError::BadLength);
    }
    let table = &bytes[..length];
    if !checksum_ok(table) {
        return Err(MadtError::BadChecksum);
    }

    let mut madt = Madt::empty();
    madt.local_apic_address = u64::from(read_u32(table, 36).ok_or(MadtError::TooShort)?);
    madt.flags = read_u32(table, 40).ok_or(MadtError::TooShort)?;

    let mut offset = MADT_HEADER_LEN;
    while offset < length {
        if offset + 2 > length {
            return Err(MadtError::MalformedEntry);
        }
        let entry_type = table[offset];
        let entry_len = table[offset + 1] as usize;
        if entry_len < 2 || offset + entry_len > length {
            return Err(MadtError::MalformedEntry);
        }
        let entry = &table[offset..offset + entry_len];
        match entry_type {
            // Processor Local APIC.
            0 => {
                if entry_len < 8 {
                    return Err(MadtError::MalformedEntry);
                }
                if madt.local_apic_count >= MAX_CPUS {
                    return Err(MadtError::TooManyCpus);
                }
                madt.local_apics[madt.local_apic_count] = LocalApic {
                    processor_uid: entry[2],
                    apic_id: entry[3],
                    flags: read_u32(entry, 4).ok_or(MadtError::MalformedEntry)?,
                };
                madt.local_apic_count += 1;
            }
            // I/O APIC.
            1 => {
                if entry_len < 12 {
                    return Err(MadtError::MalformedEntry);
                }
                if madt.ioapic_count >= MAX_IOAPICS {
                    return Err(MadtError::TooManyIoApics);
                }
                madt.ioapics[madt.ioapic_count] = IoApic {
                    id: entry[2],
                    address: read_u32(entry, 4).ok_or(MadtError::MalformedEntry)?,
                    gsi_base: read_u32(entry, 8).ok_or(MadtError::MalformedEntry)?,
                };
                madt.ioapic_count += 1;
            }
            // Interrupt Source Override.
            2 => {
                if entry_len < 10 {
                    return Err(MadtError::MalformedEntry);
                }
                if madt.override_count >= MAX_ISO_OVERRIDES {
                    return Err(MadtError::TooManyOverrides);
                }
                madt.overrides[madt.override_count] = IsoOverride {
                    bus: entry[2],
                    source_irq: entry[3],
                    gsi: read_u32(entry, 4).ok_or(MadtError::MalformedEntry)?,
                    flags: read_u16(entry, 8).ok_or(MadtError::MalformedEntry)?,
                };
                madt.override_count += 1;
            }
            // Local APIC NMI.
            4 => {
                if entry_len < 6 {
                    return Err(MadtError::MalformedEntry);
                }
                if madt.nmi_count >= MAX_LAPIC_NMIS {
                    return Err(MadtError::TooManyNmis);
                }
                madt.nmis[madt.nmi_count] = LapicNmi {
                    processor_uid: entry[2],
                    flags: read_u16(entry, 3).ok_or(MadtError::MalformedEntry)?,
                    lint: entry[5] & 0x0F,
                };
                madt.nmi_count += 1;
            }
            // Local APIC Address Override.
            5 => {
                if entry_len < 12 {
                    return Err(MadtError::MalformedEntry);
                }
                let address = read_u64(entry, 4).ok_or(MadtError::MalformedEntry)?;
                if address != 0 {
                    madt.local_apic_address = address;
                }
            }
            // Processor Local x2APIC.
            9 => {
                if entry_len < 16 {
                    return Err(MadtError::MalformedEntry);
                }
                if madt.x2apic_count >= MAX_CPUS {
                    return Err(MadtError::TooManyCpus);
                }
                // ACPI 6.x Processor Local x2APIC: header(2), reserved(2),
                // x2APIC id @4, flags @8, processor UID @12.
                madt.x2apics[madt.x2apic_count] = X2Apic {
                    x2apic_id: read_u32(entry, 4).ok_or(MadtError::MalformedEntry)?,
                    flags: read_u32(entry, 8).ok_or(MadtError::MalformedEntry)?,
                    processor_uid: read_u32(entry, 12).ok_or(MadtError::MalformedEntry)?,
                };
                madt.x2apic_count += 1;
            }
            _ => {}
        }
        offset += entry_len;
    }
    if offset != length {
        return Err(MadtError::MalformedEntry);
    }
    Ok(madt)
}

/// Error while turning MADT entries into logical CPU numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopologyError {
    NoEnabledCpu,
    BspNotFound,
    DuplicateApicId(u32),
    TooManyCpus,
}

/// One enabled logical CPU. Index 0 is always the bootstrap processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalCpu {
    pub index: usize,
    pub processor_uid: u32,
    pub apic_id: u32,
    pub x2apic: bool,
    pub is_bsp: bool,
    pub flags: u32,
}

impl LogicalCpu {
    const EMPTY: Self = Self {
        index: 0,
        processor_uid: 0,
        apic_id: 0,
        x2apic: false,
        is_bsp: false,
        flags: 0,
    };
}

/// Logical CPU numbering derived from MADT and the BSP's APIC id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuTopology {
    cpus: [LogicalCpu; MAX_CPUS],
    count: usize,
}

impl CpuTopology {
    const EMPTY: Self = Self {
        cpus: [LogicalCpu::EMPTY; MAX_CPUS],
        count: 0,
    };

    /// Build a deterministic logical numbering. The BSP is index 0; enabled
    /// APs follow sorted by numeric APIC id (stable for QEMU and tests).
    pub fn from_madt(madt: &Madt, bsp_apic_id: u32) -> Result<Self, TopologyError> {
        let mut enabled = [LogicalCpu::EMPTY; MAX_CPUS];
        let mut enabled_count = 0usize;
        let mut add = |cpu: LogicalCpu| -> Result<(), TopologyError> {
            if enabled_count >= MAX_CPUS {
                return Err(TopologyError::TooManyCpus);
            }
            for existing in &enabled[..enabled_count] {
                if existing.apic_id == cpu.apic_id {
                    return Err(TopologyError::DuplicateApicId(cpu.apic_id));
                }
            }
            enabled[enabled_count] = cpu;
            enabled_count += 1;
            Ok(())
        };
        for entry in madt.local_apics() {
            if entry.enabled() {
                add(LogicalCpu {
                    processor_uid: u32::from(entry.processor_uid),
                    apic_id: u32::from(entry.apic_id),
                    x2apic: false,
                    flags: entry.flags,
                    ..LogicalCpu::EMPTY
                })?;
            }
        }
        for entry in madt.x2apics() {
            if entry.enabled() {
                add(LogicalCpu {
                    processor_uid: entry.processor_uid,
                    apic_id: entry.x2apic_id,
                    x2apic: true,
                    flags: entry.flags,
                    ..LogicalCpu::EMPTY
                })?;
            }
        }
        if enabled_count == 0 {
            return Err(TopologyError::NoEnabledCpu);
        }
        let bsp_pos = enabled[..enabled_count]
            .iter()
            .position(|cpu| cpu.apic_id == bsp_apic_id)
            .ok_or(TopologyError::BspNotFound)?;
        let mut topology = Self::EMPTY;
        let mut bsp = enabled[bsp_pos];
        bsp.index = 0;
        bsp.is_bsp = true;
        topology.cpus[0] = bsp;
        topology.count = 1;

        let mut aps = [LogicalCpu::EMPTY; MAX_CPUS];
        let mut ap_count = 0usize;
        for (position, mut cpu) in enabled[..enabled_count].iter().copied().enumerate() {
            if position == bsp_pos {
                continue;
            }
            cpu.index = 0;
            cpu.is_bsp = false;
            // Insertion sort by APIC id for deterministic startup order.
            let mut slot = ap_count;
            while slot > 0 && aps[slot - 1].apic_id > cpu.apic_id {
                aps[slot] = aps[slot - 1];
                slot -= 1;
            }
            aps[slot] = cpu;
            ap_count += 1;
        }
        for mut cpu in aps[..ap_count].iter().copied() {
            cpu.index = topology.count;
            topology.cpus[topology.count] = cpu;
            topology.count += 1;
        }
        Ok(topology)
    }

    pub fn cpu_count(&self) -> usize {
        self.count
    }

    pub fn ap_count(&self) -> usize {
        self.count.saturating_sub(1)
    }

    pub fn cpus(&self) -> &[LogicalCpu] {
        &self.cpus[..self.count]
    }

    pub fn aps(&self) -> &[LogicalCpu] {
        if self.count == 0 {
            &[]
        } else {
            &self.cpus[1..self.count]
        }
    }

    pub fn cpu(&self, index: usize) -> Option<LogicalCpu> {
        self.cpus().get(index).copied()
    }

    pub fn bsp(&self) -> Option<LogicalCpu> {
        self.cpu(0)
    }

    pub fn find_apic_id(&self, apic_id: u32) -> Option<LogicalCpu> {
        self.cpus().iter().copied().find(|cpu| cpu.apic_id == apic_id)
    }

    pub fn index_of_apic_id(&self, apic_id: u32) -> Option<usize> {
        self.cpus()
            .iter()
            .position(|cpu| cpu.apic_id == apic_id)
    }
}

impl Default for CpuTopology {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Compact 64-bit CPU set for affinity and targeted IPIs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuSet(u64);

impl CpuSet {
    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn all() -> Self {
        // MAX_CPUS is 64 in this crate; callers use `contains` to respect
        // smaller compile-time limits.
        Self(u64::MAX)
    }

    pub fn insert(&mut self, cpu: usize) -> bool {
        if cpu >= MAX_CPUS || cpu >= 64 {
            return false;
        }
        let mask = 1u64 << cpu;
        let changed = self.0 & mask == 0;
        self.0 |= mask;
        changed
    }

    pub fn remove(&mut self, cpu: usize) -> bool {
        if cpu >= MAX_CPUS || cpu >= 64 {
            return false;
        }
        let mask = 1u64 << cpu;
        let changed = self.0 & mask != 0;
        self.0 &= !mask;
        changed
    }

    pub const fn contains(self, cpu: usize) -> bool {
        cpu < MAX_CPUS && cpu < 64 && self.0 & (1u64 << cpu) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn count(self) -> usize {
        self.0.count_ones() as usize
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub fn first(self) -> Option<usize> {
        if self.0 == 0 {
            None
        } else {
            Some(self.0.trailing_zeros() as usize)
        }
    }

    pub fn next_after(self, cpu: usize) -> Option<usize> {
        let mask = if cpu >= 63 {
            0
        } else {
            !0u64 << (cpu + 1)
        };
        let remaining = self.0 & mask;
        if remaining == 0 {
            self.first()
        } else {
            Some(remaining.trailing_zeros() as usize)
        }
    }

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}
