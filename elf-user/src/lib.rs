// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Static ELF64 x86-64 user-program loader for RustOS processes.
//!
//! The loader builds on [`rustos_process_vm::ProcessVm`]: it validates an
//! `ET_EXEC` (or static, already-relocatable `ET_DYN`) image, maps its
//! `PT_LOAD` segments with W^X page protections, copies file-backed bytes,
//! leaves `p_memsz - p_filesz` as zero-filled BSS, and installs a separate
//! RW/NX user stack with a non-committable guard page.
//!
//! The crate is `no_std` and allocation-free. It never dereferences guest
//! addresses directly: file bytes are written through a
//! [`PhysicalMemory`] sink after translating each destination page with
//! [`ProcessVm::translate`].
//!
//! # Failure semantics
//!
//! All ELF/header/segment/stack-parameter validation happens before any VMA
//! or page-table mutation. A failure during `ProcessVm::reserve`,
//! `ProcessVm::commit`, stack commit, or a [`PhysicalMemory`] write can leave
//! already-installed mappings in the supplied [`ProcessVm`]; the caller owns
//! that VM and must destroy it (which frees every mapped frame) on error.
//! Static ELF support is intentionally limited: `PT_INTERP`, `PT_DYNAMIC`,
//! and `PT_TLS` are rejected rather than silently loaded without relocation
//! or TLS setup.

#![no_std]

use core::convert::TryFrom;
use core::fmt;

use rustos_memory_core::paging::{FrameProvider, PAGE_SIZE};
use rustos_process_vm::{
    ProcessVm, Prot, StackRegion, TlbFlush, VmError, VmKind, USER_SPACE_LIMIT,
};

/// Size of an ELF64 file header (`Elf64_Ehdr`).
pub const ELF_HEADER_SIZE: usize = 64;
/// Size of one ELF64 program header (`Elf64_Phdr`).
pub const ELF_PHDR_SIZE: usize = 56;
/// Maximum number of `PT_LOAD` segments accepted by the fixed-size loader.
pub const MAX_LOAD_SEGMENTS: usize = 64;
/// Default user stack size in pages (256 KiB of usable stack).
pub const DEFAULT_STACK_PAGES: u64 = 64;
/// Upper bound for a caller-requested stack (16 MiB of usable stack).
pub const MAX_STACK_PAGES: u64 = 4096;

/// ELF identification bytes.
pub const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
/// ELF class for 64-bit objects (`ELFCLASS64`).
pub const ELF_CLASS_64: u8 = 2;
/// Little-endian ELF data encoding (`ELFDATA2LSB`).
pub const ELF_DATA_LSB: u8 = 1;
/// Current ELF identification version (`EV_CURRENT`).
pub const ELF_VERSION_CURRENT: u8 = 1;
/// Static executable file type.
pub const ET_EXEC: u16 = 2;
/// Position-independent executable file type.
pub const ET_DYN: u16 = 3;
/// x86-64 ELF machine id.
pub const EM_X86_64: u16 = 62;
/// Loadable segment program-header type.
pub const PT_LOAD: u32 = 1;
/// Dynamic linking information program-header type.
pub const PT_DYNAMIC: u32 = 2;
/// Program interpreter (dynamic loader) program-header type.
pub const PT_INTERP: u32 = 3;
/// Thread-local storage template program-header type.
pub const PT_TLS: u32 = 7;
/// GNU stack flags program-header type.
pub const PT_GNU_STACK: u32 = 0x6474_e551;
/// Segment is executable.
pub const PF_X: u32 = 1;
/// Segment is writable.
pub const PF_W: u32 = 2;
/// Segment is readable.
pub const PF_R: u32 = 4;

const PAGE_MASK: u64 = !(PAGE_SIZE - 1);
const PAGE_BYTES: usize = PAGE_SIZE as usize;

/// Physical-memory destination used to copy loaded segment bytes.
///
/// The loader passes an already-translated physical address and a contiguous
/// slice that never crosses a 4 KiB page boundary. Implementations must not
/// access the slice through guest virtual addresses and must return an error
/// rather than panicking if the destination is not writable.
pub trait PhysicalMemory {
    fn write_phys(&mut self, phys: u64, data: &[u8]) -> Result<(), ElfError>;
}

/// Options for [`load_elf64`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElfLoadOptions {
    /// Bias added to every `p_vaddr`, `e_entry` and the entry check.
    ///
    /// Must be zero for `ET_EXEC`. `ET_DYN` requires a non-zero, page-aligned
    /// bias and does not process dynamic relocations.
    pub load_bias: u64,
    /// Number of usable stack pages above the dedicated guard page.
    pub stack_pages: u64,
    /// Optional exact address of the guard page (the lowest stack page).
    ///
    /// `None` places the stack at the top of the canonical user arena.
    /// `Some(0)` and unaligned addresses are rejected.
    pub stack_address: Option<u64>,
}

impl Default for ElfLoadOptions {
    fn default() -> Self {
        Self {
            load_bias: 0,
            stack_pages: DEFAULT_STACK_PAGES,
            stack_address: None,
        }
    }
}

impl ElfLoadOptions {
    pub const fn new() -> Self {
        Self {
            load_bias: 0,
            stack_pages: DEFAULT_STACK_PAGES,
            stack_address: None,
        }
    }
}

/// Result of a successful ELF image load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadedElf {
    /// User instruction pointer at process start (already biased).
    pub entry: u64,
    /// Physical PML4 address to load into CR3 for this process.
    pub pml4_phys: u64,
    /// Bias applied to the ELF's link-time addresses.
    pub load_bias: u64,
    /// Lowest page-aligned image address mapped by `PT_LOAD`.
    pub image_start: u64,
    /// Exclusive highest page-aligned image address mapped by `PT_LOAD`.
    pub image_end: u64,
    /// Stack reservation with guard page, usable RW/NX pages and top.
    pub stack: StackRegion,
    /// Initial user stack pointer (page-aligned, one byte past usable stack).
    pub stack_top: u64,
    /// Number of non-empty `PT_LOAD` program headers loaded.
    pub load_segments: u16,
}

/// Errors produced while validating or loading an ELF64 image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    TooSmall,
    BadMagic,
    BadClass,
    BadDataEncoding,
    BadIdentVersion,
    InvalidHeader,
    UnsupportedType(u16),
    UnsupportedMachine(u16),
    NoProgramHeaders,
    ProgramHeaderTableOutOfBounds,
    UnsupportedInterpreter,
    UnsupportedDynamic,
    UnsupportedTls,
    ExecutableStackRequested,
    TooManySegments,
    InvalidSegment(u16),
    InvalidSegmentAlign(u16),
    MisalignedSegment(u16),
    SegmentOutOfFile(u16),
    SegmentOutsideUserSpace(u16),
    InvalidSegmentFlags(u16),
    WxSegment(u16),
    OverlappingSegments,
    PageProtectionConflict,
    NoLoadableSegments,
    InvalidLoadBias,
    MissingLoadBias,
    EntryNotExecutable,
    InvalidStackParameters,
    StackOutsideUserSpace,
    UnmappedImagePage(u64),
    MemoryWrite(u64),
    Vm(VmError),
}

impl From<VmError> for ElfError {
    fn from(error: VmError) -> Self {
        Self::Vm(error)
    }
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElfError::TooSmall => f.write_str("ELF image is smaller than Elf64_Ehdr"),
            ElfError::BadMagic => f.write_str("invalid ELF magic"),
            ElfError::BadClass => f.write_str("ELF image is not ELFCLASS64"),
            ElfError::BadDataEncoding => f.write_str("ELF image is not little-endian"),
            ElfError::BadIdentVersion => f.write_str("unsupported ELF identification version"),
            ElfError::InvalidHeader => f.write_str("invalid ELF64 header"),
            ElfError::UnsupportedType(kind) => write!(f, "unsupported ELF file type {kind}"),
            ElfError::UnsupportedMachine(machine) => {
                write!(f, "unsupported ELF machine {machine}")
            }
            ElfError::NoProgramHeaders => f.write_str("ELF image has no program headers"),
            ElfError::ProgramHeaderTableOutOfBounds => {
                f.write_str("ELF program-header table is outside the file")
            }
            ElfError::UnsupportedInterpreter => {
                f.write_str("dynamic PT_INTERP images are not supported")
            }
            ElfError::UnsupportedDynamic => f.write_str("PT_DYNAMIC images are not supported"),
            ElfError::UnsupportedTls => f.write_str("PT_TLS images are not supported"),
            ElfError::ExecutableStackRequested => {
                f.write_str("PT_GNU_STACK requests an executable stack")
            }
            ElfError::TooManySegments => f.write_str("too many PT_LOAD segments"),
            ElfError::InvalidSegment(index) => write!(f, "invalid PT_LOAD segment {index}"),
            ElfError::InvalidSegmentAlign(index) => {
                write!(f, "invalid p_align in segment {index}")
            }
            ElfError::MisalignedSegment(index) => {
                write!(
                    f,
                    "p_offset and p_vaddr are not congruent in segment {index}"
                )
            }
            ElfError::SegmentOutOfFile(index) => {
                write!(f, "segment {index} file data is outside the ELF file")
            }
            ElfError::SegmentOutsideUserSpace(index) => {
                write!(f, "segment {index} is outside canonical user space")
            }
            ElfError::InvalidSegmentFlags(index) => {
                write!(f, "segment {index} has invalid p_flags")
            }
            ElfError::WxSegment(index) => {
                write!(f, "segment {index} requests writable executable memory")
            }
            ElfError::OverlappingSegments => f.write_str("PT_LOAD segments overlap in memory"),
            ElfError::PageProtectionConflict => {
                f.write_str("PT_LOAD segments share a page with conflicting protections")
            }
            ElfError::NoLoadableSegments => f.write_str("ELF image has no non-empty PT_LOAD"),
            ElfError::InvalidLoadBias => f.write_str("invalid ELF load bias"),
            ElfError::MissingLoadBias => {
                f.write_str("ET_DYN requires a non-zero explicit load bias")
            }
            ElfError::EntryNotExecutable => {
                f.write_str("ELF entry point is not inside executable file-backed bytes")
            }
            ElfError::InvalidStackParameters => f.write_str("invalid stack parameters"),
            ElfError::StackOutsideUserSpace => {
                f.write_str("stack reservation is outside user space")
            }
            ElfError::UnmappedImagePage(virt) => {
                write!(f, "image page {virt:#x} is not mapped")
            }
            ElfError::MemoryWrite(phys) => {
                write!(f, "physical memory write failed at {phys:#x}")
            }
            ElfError::Vm(error) => write!(f, "process VM error: {error}"),
        }
    }
}

#[derive(Clone, Copy)]
struct ElfHeader {
    file_type: u16,
    entry: u64,
    phoff: u64,
    phnum: u16,
}

#[derive(Clone, Copy)]
struct ProgramHeader {
    kind: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
}

#[derive(Clone, Copy)]
struct LoadSegment {
    ph_index: u16,
    vaddr: u64,
    memsz: u64,
    filesz: u64,
    offset: u64,
    prot: Prot,
}

impl LoadSegment {
    const EMPTY: Self = Self {
        ph_index: 0,
        vaddr: 0,
        memsz: 0,
        filesz: 0,
        offset: 0,
        prot: Prot::NONE,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PageRange {
    start: u64,
    end: u64,
    prot: Prot,
}

impl PageRange {
    const EMPTY: Self = Self {
        start: 0,
        end: 0,
        prot: Prot::NONE,
    };

    const fn len(self) -> u64 {
        self.end - self.start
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
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn parse_header(bytes: &[u8]) -> Result<ElfHeader, ElfError> {
    if bytes.len() < ELF_HEADER_SIZE {
        return Err(ElfError::TooSmall);
    }
    if bytes.get(0..4) != Some(&ELF_MAGIC[..]) {
        return Err(ElfError::BadMagic);
    }
    if bytes[4] != ELF_CLASS_64 {
        return Err(ElfError::BadClass);
    }
    if bytes[5] != ELF_DATA_LSB {
        return Err(ElfError::BadDataEncoding);
    }
    if bytes[6] != ELF_VERSION_CURRENT {
        return Err(ElfError::BadIdentVersion);
    }
    if read_u32(bytes, 20).ok_or(ElfError::InvalidHeader)? != 1 {
        return Err(ElfError::InvalidHeader);
    }
    let file_type = read_u16(bytes, 16).ok_or(ElfError::InvalidHeader)?;
    if file_type != ET_EXEC && file_type != ET_DYN {
        return Err(ElfError::UnsupportedType(file_type));
    }
    let machine = read_u16(bytes, 18).ok_or(ElfError::InvalidHeader)?;
    if machine != EM_X86_64 {
        return Err(ElfError::UnsupportedMachine(machine));
    }
    let entry = read_u64(bytes, 24).ok_or(ElfError::InvalidHeader)?;
    let phoff = read_u64(bytes, 32).ok_or(ElfError::InvalidHeader)?;
    let ehsize = read_u16(bytes, 52).ok_or(ElfError::InvalidHeader)?;
    let phentsize = read_u16(bytes, 54).ok_or(ElfError::InvalidHeader)?;
    let phnum = read_u16(bytes, 56).ok_or(ElfError::InvalidHeader)?;
    if usize::from(ehsize) != ELF_HEADER_SIZE || usize::from(phentsize) != ELF_PHDR_SIZE {
        return Err(ElfError::InvalidHeader);
    }
    if phnum == 0 {
        return Err(ElfError::NoProgramHeaders);
    }
    let table_len = u64::from(phnum)
        .checked_mul(ELF_PHDR_SIZE as u64)
        .ok_or(ElfError::ProgramHeaderTableOutOfBounds)?;
    let table_end = phoff
        .checked_add(table_len)
        .ok_or(ElfError::ProgramHeaderTableOutOfBounds)?;
    if table_end > bytes.len() as u64 {
        return Err(ElfError::ProgramHeaderTableOutOfBounds);
    }
    Ok(ElfHeader {
        file_type,
        entry,
        phoff,
        phnum,
    })
}

fn parse_phdr(bytes: &[u8], phoff: u64, index: u16) -> Result<ProgramHeader, ElfError> {
    let base = phoff
        .checked_add(u64::from(index).saturating_mul(ELF_PHDR_SIZE as u64))
        .ok_or(ElfError::ProgramHeaderTableOutOfBounds)?;
    let base = usize::try_from(base).map_err(|_| ElfError::ProgramHeaderTableOutOfBounds)?;
    let end = base
        .checked_add(ELF_PHDR_SIZE)
        .ok_or(ElfError::ProgramHeaderTableOutOfBounds)?;
    if end > bytes.len() {
        return Err(ElfError::ProgramHeaderTableOutOfBounds);
    }
    Ok(ProgramHeader {
        kind: read_u32(bytes, base).ok_or(ElfError::ProgramHeaderTableOutOfBounds)?,
        flags: read_u32(bytes, base + 4).ok_or(ElfError::ProgramHeaderTableOutOfBounds)?,
        offset: read_u64(bytes, base + 8).ok_or(ElfError::ProgramHeaderTableOutOfBounds)?,
        vaddr: read_u64(bytes, base + 16).ok_or(ElfError::ProgramHeaderTableOutOfBounds)?,
        filesz: read_u64(bytes, base + 32).ok_or(ElfError::ProgramHeaderTableOutOfBounds)?,
        memsz: read_u64(bytes, base + 40).ok_or(ElfError::ProgramHeaderTableOutOfBounds)?,
        align: read_u64(bytes, base + 48).ok_or(ElfError::ProgramHeaderTableOutOfBounds)?,
    })
}

fn flags_to_prot(flags: u32) -> Prot {
    if flags & PF_X != 0 {
        Prot::READ_EXECUTE
    } else if flags & PF_W != 0 {
        Prot::READ_WRITE
    } else {
        Prot::READ
    }
}

fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start < b_end && b_start < a_end
}

fn align_up_page(value: u64) -> Option<u64> {
    value
        .checked_add(PAGE_SIZE - 1)
        .map(|rounded| rounded & PAGE_MASK)
}

/// Load a static ELF64 x86-64 image into `vm`.
///
/// `bytes` is the complete ELF file. `memory` receives physical writes for
/// file-backed segment bytes; BSS was already zero-filled by
/// [`ProcessVm::commit`]. The caller should keep `vm` inactive while loading
/// and should pass a real SMP-safe `tlb` hook if the address space is active.
pub fn load_elf64<F, M, const MAX_VMAS: usize>(
    bytes: &[u8],
    vm: &mut ProcessVm<F, MAX_VMAS>,
    memory: &mut M,
    tlb: &mut dyn TlbFlush,
    options: ElfLoadOptions,
) -> Result<LoadedElf, ElfError>
where
    F: FrameProvider,
    M: PhysicalMemory + ?Sized,
{
    // Validate options that affect mappings before touching the VM so all
    // deterministic input errors leave `vm` unchanged.
    if options.stack_pages == 0 || options.stack_pages > MAX_STACK_PAGES {
        return Err(ElfError::InvalidStackParameters);
    }
    let total_stack_pages = options
        .stack_pages
        .checked_add(1)
        .ok_or(ElfError::InvalidStackParameters)?;
    let total_stack_len = total_stack_pages
        .checked_mul(PAGE_SIZE)
        .ok_or(ElfError::InvalidStackParameters)?;
    let stack_hint = match options.stack_address {
        Some(address) => {
            if address == 0 || address % PAGE_SIZE != 0 {
                return Err(ElfError::InvalidStackParameters);
            }
            address
        }
        None => USER_SPACE_LIMIT
            .checked_sub(total_stack_len)
            .ok_or(ElfError::InvalidStackParameters)?,
    };
    let stack_reservation_end = stack_hint
        .checked_add(total_stack_len)
        .ok_or(ElfError::StackOutsideUserSpace)?;
    if stack_reservation_end > USER_SPACE_LIMIT {
        return Err(ElfError::StackOutsideUserSpace);
    }

    let header = parse_header(bytes)?;
    let load_bias = options.load_bias;
    match header.file_type {
        ET_EXEC => {
            if load_bias != 0 {
                return Err(ElfError::InvalidLoadBias);
            }
        }
        ET_DYN => {
            if load_bias == 0 {
                return Err(ElfError::MissingLoadBias);
            }
            if load_bias % PAGE_SIZE != 0 || load_bias >= USER_SPACE_LIMIT {
                return Err(ElfError::InvalidLoadBias);
            }
        }
        _ => return Err(ElfError::UnsupportedType(header.file_type)),
    }

    let mut loads = [LoadSegment::EMPTY; MAX_LOAD_SEGMENTS];
    let mut load_count = 0usize;
    for index in 0..header.phnum {
        let ph = parse_phdr(bytes, header.phoff, index)?;
        match ph.kind {
            PT_LOAD => {
                if ph.flags & !(PF_R | PF_W | PF_X) != 0 {
                    return Err(ElfError::InvalidSegmentFlags(index));
                }
                if ph.flags & PF_W != 0 && ph.flags & PF_X != 0 {
                    return Err(ElfError::WxSegment(index));
                }
                if ph.memsz < ph.filesz {
                    return Err(ElfError::InvalidSegment(index));
                }
                if ph.align > 1 {
                    if !ph.align.is_power_of_two() {
                        return Err(ElfError::InvalidSegmentAlign(index));
                    }
                    if ph.vaddr % ph.align != ph.offset % ph.align {
                        return Err(ElfError::MisalignedSegment(index));
                    }
                }
                if ph.filesz != 0 && (ph.vaddr & (PAGE_SIZE - 1)) != (ph.offset & (PAGE_SIZE - 1)) {
                    return Err(ElfError::MisalignedSegment(index));
                }
                let file_end = ph
                    .offset
                    .checked_add(ph.filesz)
                    .ok_or(ElfError::SegmentOutOfFile(index))?;
                if file_end > bytes.len() as u64 {
                    return Err(ElfError::SegmentOutOfFile(index));
                }
                let vaddr = ph
                    .vaddr
                    .checked_add(load_bias)
                    .ok_or(ElfError::SegmentOutsideUserSpace(index))?;
                let mem_end = vaddr
                    .checked_add(ph.memsz)
                    .ok_or(ElfError::SegmentOutsideUserSpace(index))?;
                if mem_end > USER_SPACE_LIMIT {
                    return Err(ElfError::SegmentOutsideUserSpace(index));
                }
                if ph.memsz == 0 {
                    // Empty PT_LOAD records are valid metadata but map no
                    // pages and cannot supply an entry point.
                    continue;
                }
                if load_count == MAX_LOAD_SEGMENTS {
                    return Err(ElfError::TooManySegments);
                }
                loads[load_count] = LoadSegment {
                    ph_index: index,
                    vaddr,
                    memsz: ph.memsz,
                    filesz: ph.filesz,
                    offset: ph.offset,
                    prot: flags_to_prot(ph.flags),
                };
                load_count += 1;
            }
            PT_INTERP => return Err(ElfError::UnsupportedInterpreter),
            PT_DYNAMIC => return Err(ElfError::UnsupportedDynamic),
            PT_TLS => return Err(ElfError::UnsupportedTls),
            PT_GNU_STACK => {
                if ph.flags & PF_X != 0 {
                    return Err(ElfError::ExecutableStackRequested);
                }
            }
            _ => {}
        }
    }
    if load_count == 0 {
        return Err(ElfError::NoLoadableSegments);
    }

    let entry = match header.file_type {
        ET_DYN => header
            .entry
            .checked_add(load_bias)
            .ok_or(ElfError::EntryNotExecutable)?,
        _ => header.entry,
    };
    let mut entry_ok = false;
    for segment in &loads[..load_count] {
        if !segment.prot.is_executable() {
            continue;
        }
        let file_end = segment
            .vaddr
            .checked_add(segment.filesz)
            .ok_or(ElfError::EntryNotExecutable)?;
        if entry >= segment.vaddr && entry < file_end {
            entry_ok = true;
            break;
        }
    }
    if !entry_ok {
        return Err(ElfError::EntryNotExecutable);
    }

    // Reject byte-overlapping segments. Sharing whole pages with the same
    // protection is allowed below (common at section boundaries); differing
    // protections on one shared page are rejected explicitly.
    for i in 0..load_count {
        let a = &loads[i];
        let a_end = a.vaddr + a.memsz;
        for j in 0..i {
            let b = &loads[j];
            let b_end = b.vaddr + b.memsz;
            if ranges_overlap(a.vaddr, a_end, b.vaddr, b_end) {
                return Err(ElfError::OverlappingSegments);
            }
        }
    }

    let mut page_ranges = [PageRange::EMPTY; MAX_LOAD_SEGMENTS];
    let mut page_range_count = 0usize;
    for segment in &loads[..load_count] {
        let start = segment.vaddr & PAGE_MASK;
        let segment_end = segment.vaddr + segment.memsz;
        let end = align_up_page(segment_end)
            .ok_or(ElfError::SegmentOutsideUserSpace(segment.ph_index))?;
        if end > USER_SPACE_LIMIT {
            return Err(ElfError::SegmentOutsideUserSpace(segment.ph_index));
        }
        if end <= start {
            continue;
        }
        if page_range_count == MAX_LOAD_SEGMENTS {
            return Err(ElfError::TooManySegments);
        }
        page_ranges[page_range_count] = PageRange {
            start,
            end,
            prot: segment.prot,
        };
        page_range_count += 1;
    }

    // Fixed-capacity insertion sort by start address.
    let mut sort_index = 1usize;
    while sort_index < page_range_count {
        let current = page_ranges[sort_index];
        let mut slot = sort_index;
        while slot > 0 && page_ranges[slot - 1].start > current.start {
            page_ranges[slot] = page_ranges[slot - 1];
            slot -= 1;
        }
        page_ranges[slot] = current;
        sort_index += 1;
    }

    let mut merged = [PageRange::EMPTY; MAX_LOAD_SEGMENTS];
    let mut merged_count = 0usize;
    for range in &page_ranges[..page_range_count] {
        let range = *range;
        if merged_count > 0 {
            let previous = merged[merged_count - 1];
            if range.start < previous.end {
                if range.prot != previous.prot {
                    return Err(ElfError::PageProtectionConflict);
                }
                if range.end > previous.end {
                    merged[merged_count - 1].end = range.end;
                }
                continue;
            }
            if range.start == previous.end && range.prot == previous.prot {
                // Adjacent page ranges with equal protections coalesce into
                // one VMA; adjacent ranges with different protections remain
                // separate.
                merged[merged_count - 1].end = range.end;
                continue;
            }
        }
        if merged_count == MAX_LOAD_SEGMENTS {
            return Err(ElfError::TooManySegments);
        }
        merged[merged_count] = range;
        merged_count += 1;
    }
    if merged_count == 0 {
        return Err(ElfError::NoLoadableSegments);
    }

    // The default stack placement or an explicit stack must not overlap the
    // image's page ranges; fail before any VM mutation in that case.
    let config = vm.config();
    for range in &merged[..merged_count] {
        if range.start < config.arena_start || range.end > config.arena_end {
            return Err(ElfError::Vm(VmError::OutsideArena));
        }
        if ranges_overlap(range.start, range.end, stack_hint, stack_reservation_end) {
            return Err(ElfError::Vm(VmError::Overlap));
        }
        for existing in vm.vmas() {
            if ranges_overlap(range.start, range.end, existing.start, existing.end()) {
                return Err(ElfError::Vm(VmError::Overlap));
            }
        }
    }
    if stack_hint < config.arena_start || stack_reservation_end > config.arena_end {
        return Err(ElfError::StackOutsideUserSpace);
    }
    for existing in vm.vmas() {
        if ranges_overlap(
            stack_hint,
            stack_reservation_end,
            existing.start,
            existing.end(),
        ) {
            return Err(ElfError::Vm(VmError::Overlap));
        }
    }

    // Reserve the complete image first, then commit every page range with
    // its exact protection. All failures before this point left vm untouched.
    for range in &merged[..merged_count] {
        vm.reserve(range.start, range.len(), VmKind::Image)?;
    }
    for range in &merged[..merged_count] {
        vm.commit(range.start, range.len(), range.prot, tlb)?;
    }

    // Copy file-backed bytes after every page is committed and zeroed, so
    // BSS tails and any untouched page bytes remain zero.
    for segment in &loads[..load_count] {
        let mut copied = 0u64;
        while copied < segment.filesz {
            let virt = segment
                .vaddr
                .checked_add(copied)
                .ok_or(ElfError::InvalidSegment(segment.ph_index))?;
            let page_virt = virt & PAGE_MASK;
            let in_page = (virt - page_virt) as usize;
            let remaining = segment.filesz - copied;
            let room = PAGE_BYTES - in_page;
            let chunk = remaining.min(room as u64) as usize;
            let phys_page = vm
                .translate(page_virt)
                .ok_or(ElfError::UnmappedImagePage(page_virt))?;
            if phys_page % PAGE_SIZE != 0 {
                return Err(ElfError::UnmappedImagePage(page_virt));
            }
            let file_offset = segment
                .offset
                .checked_add(copied)
                .ok_or(ElfError::SegmentOutOfFile(segment.ph_index))?;
            let file_start = usize::try_from(file_offset)
                .map_err(|_| ElfError::SegmentOutOfFile(segment.ph_index))?;
            let file_end = file_start
                .checked_add(chunk)
                .ok_or(ElfError::SegmentOutOfFile(segment.ph_index))?;
            let data = bytes
                .get(file_start..file_end)
                .ok_or(ElfError::SegmentOutOfFile(segment.ph_index))?;
            memory.write_phys(phys_page + in_page as u64, data)?;
            copied = copied
                .checked_add(chunk as u64)
                .ok_or(ElfError::InvalidSegment(segment.ph_index))?;
        }
    }

    let stack = vm.reserve_stack(stack_hint, options.stack_pages)?;
    vm.commit_stack(&stack, tlb)?;
    let stack_top = stack
        .usable
        .start
        .checked_add(stack.usable.len)
        .ok_or(ElfError::InvalidStackParameters)?;

    Ok(LoadedElf {
        entry,
        pml4_phys: vm.pml4_phys(),
        load_bias,
        image_start: merged[0].start,
        image_end: merged[merged_count - 1].end,
        stack,
        stack_top,
        load_segments: load_count as u16,
    })
}
