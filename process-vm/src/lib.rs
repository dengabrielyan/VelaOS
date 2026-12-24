// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-process-vm` — process virtual-memory manager for RustOS.
//!
//! The crate layers a sorted, fixed-capacity list of VMAs over the real
//! 4-level page tables of [`rustos_memory_core::paging::AddressSpace`] and
//! [`rustos_memory_core::paging::FrameProvider`]. Every operation changes real
//! page tables and real 4 KiB physical frames; there is no shadow dictionary.
//!
//! The library is strictly `no_std`, allocates no heap memory and has no
//! third-party dependencies. Process teardown ([`ProcessVm::destroy`]) frees
//! all committed data frames, all page-table frames and the PML4 frame
//! through the frame provider.
//!
//! # Core contract
//!
//! * Addresses and lengths are page-granular (4 KiB); zero/unaligned lengths,
//!   unaligned or non-canonical addresses, overflows and ranges outside the
//!   configured user arena are rejected before any table is touched.
//! * `reserve` only records a VMA: no frames and no PTEs. `commit` allocates
//!   and zeroes one frame per page, installs `USER` PTEs with the requested
//!   `Prot`, sets `NO_EXECUTE` where applicable and refuses W^X. It is
//!   transactional: any out-of-frames failure unmaps what was mapped, frees
//!   all newly allocated frames and leaves the VMA list unchanged.
//! * `decommit` unmaps committed pages, flushes each page through the
//!   caller-provided [`TlbFlush`] hook **before** returning its data frame to
//!   the provider, frees empty lower-level tables through `unmap_page`, and
//!   keeps the reservation as `Reserved`.
//! * `release` only removes VMAs that are already decommitted (`Reserved` or
//!   `Guard`); it refuses to release committed pages and does not change page
//!   tables, so it requires no TLB invalidation.
//! * [`ProcessVm::reserve_stack`] creates a reservation whose lowest page is
//!   a separate, non-committable `Guard` page; the usable stack lies directly
//!   above it. [`ProcessVm::commit_stack`] maps the usable part RW + NX.
//! * The library never executes `invlpg` or writes CR3. Every mutating call
//!   that touches page tables receives a `&mut dyn TlbFlush` and invokes it
//!   according to the contract documented on [`TlbFlush`]. [`NoTlbFlush`] is
//!   valid only when the address space is not active on any CPU.

#![no_std]

use core::fmt;
use core::ops::{BitOr, BitOrAssign};

use rustos_memory_core::paging::{
    is_canonical, AddressSpace, FrameProvider, PageFlags, PagingError, Translation, PAGE_SIZE,
    PHYS_ADDR_MASK,
};

/// Exclusive upper bound of the low canonical user half (2^47).
///
/// A page-aligned range may end at this value; its last byte is at
/// `USER_SPACE_LIMIT - 1`, which is canonical.
pub const USER_SPACE_LIMIT: u64 = 0x0000_8000_0000_0000;

/// Default first address handed out by first-fit automatic placement.
///
/// Keeps the null page and low 64 KiB unmapped.
pub const DEFAULT_ARENA_START: u64 = 0x0000_0000_0001_0000;

/// Default exclusive end of the automatic-placement arena.
pub const DEFAULT_ARENA_END: u64 = USER_SPACE_LIMIT;

/// Default maximum number of VMA segments stored inline in a [`ProcessVm`].
pub const DEFAULT_MAX_VMAS: usize = 64;

/// Virtual arena in which a [`ProcessVm`] may create VMAs.
///
/// Both bounds are page aligned; `arena_end` is exclusive and may equal
/// [`USER_SPACE_LIMIT`]. The arena must stay in the low canonical half.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmConfig {
    /// First page-aligned address that can belong to a VMA.
    pub arena_start: u64,
    /// Exclusive page-aligned end of the arena.
    pub arena_end: u64,
}

impl VmConfig {
    /// Default user arena: `[0x1_0000, USER_SPACE_LIMIT)`.
    pub const DEFAULT: Self = Self {
        arena_start: DEFAULT_ARENA_START,
        arena_end: DEFAULT_ARENA_END,
    };

    /// Construct a configuration; call [`VmConfig::validate`] or pass it to
    /// [`ProcessVm::with_config`] to check it.
    pub const fn new(arena_start: u64, arena_end: u64) -> Self {
        Self {
            arena_start,
            arena_end,
        }
    }

    /// Validate alignment, ordering, canonicality and user-half bounds.
    pub const fn validate(&self) -> Result<(), VmError> {
        if self.arena_start % PAGE_SIZE != 0 || self.arena_end % PAGE_SIZE != 0 {
            return Err(VmError::InvalidArena);
        }
        if self.arena_start >= self.arena_end {
            return Err(VmError::InvalidArena);
        }
        if self.arena_end > USER_SPACE_LIMIT || !is_canonical(self.arena_start) {
            return Err(VmError::InvalidArena);
        }
        Ok(())
    }
}

/// Protection bits requested for committed pages.
///
/// x86-64 pages are readable whenever they are present in a user mapping, so
/// [`Prot::READ`] is required. Executable pages are never writable and
/// writable pages are never executable: `WRITE | EXECUTE` is rejected as a
/// W^X violation.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Prot(u8);

impl Prot {
    /// No access; used for reserved and guard VMAs, never valid for commit.
    pub const NONE: Self = Self(0);
    /// Read-only, non-executable (`RO + NX`).
    pub const READ: Self = Self(1 << 0);
    /// Writable, non-executable (`RW + NX`).
    pub const WRITE: Self = Self(1 << 1);
    /// Executable; must be combined with [`Prot::READ`], never with `WRITE`.
    pub const EXECUTE: Self = Self(1 << 2);
    /// Read + write, non-executable (`RW + NX`).
    pub const READ_WRITE: Self = Self(Self::READ.0 | Self::WRITE.0);
    /// Read + execute, non-writable (`RX`).
    pub const READ_EXECUTE: Self = Self(Self::READ.0 | Self::EXECUTE.0);

    /// Raw protection bits.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Construct from raw bits; invalid bits are preserved so [`Prot::validate`]
    /// rejects them instead of silently changing the request.
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Whether all bits of `other` are present.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether the page may be written.
    pub const fn is_writable(self) -> bool {
        self.0 & Self::WRITE.0 != 0
    }

    /// Whether the page may be executed.
    pub const fn is_executable(self) -> bool {
        self.0 & Self::EXECUTE.0 != 0
    }

    /// Validate a protection for `commit`.
    ///
    /// * unknown bits -> [`VmError::InvalidProtection`]
    /// * `WRITE | EXECUTE` -> [`VmError::WxViolation`] (checked first)
    /// * missing `READ` -> [`VmError::InvalidProtection`]
    pub const fn validate(self) -> Result<(), VmError> {
        if self.0 & !0x7 != 0 {
            return Err(VmError::InvalidProtection);
        }
        if self.0 & Self::WRITE.0 != 0 && self.0 & Self::EXECUTE.0 != 0 {
            return Err(VmError::WxViolation);
        }
        if self.0 & Self::READ.0 == 0 {
            return Err(VmError::InvalidProtection);
        }
        Ok(())
    }

    /// Translate a validated protection into leaf PTE flags.
    ///
    /// `PRESENT` is added by `AddressSpace::map_page`; `USER` is always set
    /// for process pages. Non-executable pages get `NO_EXECUTE`.
    const fn page_flags(self) -> PageFlags {
        let mut bits = PageFlags::USER.bits();
        if self.0 & Self::WRITE.0 != 0 {
            bits |= PageFlags::WRITABLE.bits();
        }
        if self.0 & Self::EXECUTE.0 == 0 {
            bits |= PageFlags::NO_EXECUTE.bits();
        }
        PageFlags::from_bits(bits)
    }
}

impl BitOr for Prot {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Prot {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl fmt::Debug for Prot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Self::NONE {
            return f.write_str("Prot(NONE)");
        }
        f.write_str("Prot(")?;
        let mut first = true;
        for (bit, name) in [
            (Self::READ, "R"),
            (Self::WRITE, "W"),
            (Self::EXECUTE, "X"),
        ] {
            if self.contains(bit) {
                if !first {
                    f.write_str("|")?;
                }
                f.write_str(name)?;
                first = false;
            }
        }
        if !first && self.0 & !0x7 != 0 {
            f.write_str("|?")?;
        } else if first {
            write!(f, "{:#04x}", self.0)?;
        }
        f.write_str(")")
    }
}

/// Logical kind of a VMA (metadata only; it does not share frames).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmKind {
    /// Private anonymous memory.
    Private,
    /// Image section (PE/text/data mapping).
    Image,
    /// Stack region created by [`ProcessVm::reserve_stack`].
    Stack,
    /// Shared memory placeholder (currently backed by private frames).
    Shared,
}

/// State of one VMA segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmState {
    /// Virtual space only: no frames and no PTEs.
    Reserved,
    /// Backed by zero-initialized frames and present PTEs.
    Committed,
    /// Dedicated non-committable stack guard page (no PTEs).
    Guard,
}

/// A page-aligned virtual range `[start, start + len)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmRange {
    /// First virtual address.
    pub start: u64,
    /// Length in bytes; always a non-zero multiple of [`PAGE_SIZE`].
    pub len: u64,
}

impl VmRange {
    /// Exclusive end address.
    pub const fn end(self) -> u64 {
        self.start + self.len
    }

    /// Number of 4 KiB pages.
    pub const fn pages(self) -> u64 {
        self.len / PAGE_SIZE
    }
}

/// One VMA segment as stored in the sorted inline list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmaInfo {
    /// First virtual address.
    pub start: u64,
    /// Length in bytes.
    pub len: u64,
    /// Current state.
    pub state: VmState,
    /// Logical kind.
    pub kind: VmKind,
    /// Protection for committed segments; [`Prot::NONE`] otherwise.
    pub prot: Prot,
}

impl VmaInfo {
    const EMPTY: Self = Self {
        start: 0,
        len: 0,
        state: VmState::Reserved,
        kind: VmKind::Private,
        prot: Prot::NONE,
    };

    /// Exclusive end address.
    pub const fn end(self) -> u64 {
        self.start + self.len
    }
}

/// Layout returned by [`ProcessVm::reserve_stack`].
///
/// The guard page is the lowest page of the reservation; the usable stack
/// starts directly above it and grows downward into the guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackRegion {
    /// Whole reservation: guard page followed by the usable stack.
    pub reservation: VmRange,
    /// One-page guard range at the bottom of the reservation.
    pub guard: VmRange,
    /// Usable stack range above the guard page.
    pub usable: VmRange,
}

/// Errors returned by the process VM manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmError {
    /// [`VmConfig`] has unaligned, empty, non-canonical or kernel-half bounds.
    InvalidArena,
    /// A range length was zero.
    InvalidLength,
    /// An address or length was not a multiple of [`PAGE_SIZE`].
    NotPageAligned,
    /// `start + len` overflowed `u64`.
    AddressOverflow,
    /// The start address or the last byte of the range is non-canonical.
    NonCanonical,
    /// A range lies outside the configured arena.
    OutsideArena,
    /// No contiguous free virtual gap fits the request in the arena.
    ArenaExhausted,
    /// Protection has unknown bits or lacks `READ`.
    InvalidProtection,
    /// Protection requests both write and execute (W^X violation).
    WxViolation,
    /// `reserve` overlaps an existing VMA.
    Overlap,
    /// `commit`/`release` range is not fully covered by the expected VMAs.
    NotReserved,
    /// `commit` range includes an already committed page.
    AlreadyCommitted,
    /// `decommit` range includes a reserved, guard or unmapped page.
    NotCommitted,
    /// `release` range includes a committed page; decommit it first.
    StillCommitted,
    /// `commit` range includes a guard page.
    GuardPage,
    /// [`StackRegion`] layout is internally inconsistent or stale.
    InvalidStackRegion,
    /// Fixed-capacity VMA storage has no room for the required segments.
    OutOfVmaSlots,
    /// The frame provider ran out of physical frames.
    OutOfFrames,
    /// A page to be committed already had a PTE in the address space.
    AlreadyMapped,
    /// A page expected to be mapped was not present in the address space.
    MappingMismatch,
    /// The frame provider returned a misaligned or too-wide frame.
    InvalidFrame,
    /// A paging operation failed; the wrapped error has the detail.
    Paging(PagingError),
    /// Returning a data frame to the provider failed.
    FreeFrame(PagingError),
    /// A failed commit could not be rolled back cleanly.
    RollbackFailed(PagingError),
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VmError::InvalidArena => f.write_str("invalid virtual-memory arena"),
            VmError::InvalidLength => f.write_str("range length is zero"),
            VmError::NotPageAligned => f.write_str("address or length is not 4 KiB aligned"),
            VmError::AddressOverflow => f.write_str("address arithmetic overflowed"),
            VmError::NonCanonical => f.write_str("address range is not canonical"),
            VmError::OutsideArena => f.write_str("range is outside the configured arena"),
            VmError::ArenaExhausted => f.write_str("no free virtual gap in the arena"),
            VmError::InvalidProtection => f.write_str("invalid page protection"),
            VmError::WxViolation => f.write_str("write+execute protection violates W^X"),
            VmError::Overlap => f.write_str("range overlaps an existing VMA"),
            VmError::NotReserved => f.write_str("range is not reserved"),
            VmError::AlreadyCommitted => f.write_str("range is already committed"),
            VmError::NotCommitted => f.write_str("range is not committed"),
            VmError::StillCommitted => f.write_str("range is still committed; decommit it first"),
            VmError::GuardPage => f.write_str("range includes a stack guard page"),
            VmError::InvalidStackRegion => f.write_str("invalid or stale stack region"),
            VmError::OutOfVmaSlots => f.write_str("VMA table is full"),
            VmError::OutOfFrames => f.write_str("frame provider is exhausted"),
            VmError::AlreadyMapped => f.write_str("virtual page already has a PTE"),
            VmError::MappingMismatch => f.write_str("VMA metadata and page tables disagree"),
            VmError::InvalidFrame => f.write_str("frame provider returned an invalid frame"),
            VmError::Paging(err) => write!(f, "paging error: {err}"),
            VmError::FreeFrame(err) => write!(f, "frame release failed: {err}"),
            VmError::RollbackFailed(err) => write!(f, "commit rollback failed: {err}"),
        }
    }
}

/// Translation-maintenance hook used for every page-table mutation.
///
/// The library does not execute privileged instructions itself. The caller
/// supplies an implementation appropriate for the current CPU state:
///
/// * [`NoTlbFlush`] is valid **only** when this address space is not active on
///   any CPU (host tests, passive table construction, or after switching CR3
///   away).
/// * When the address space is active, `flush_page(virt)` must invalidate the
///   translation and paging-structure caches for the 4 KiB page containing
///   `virt` on every CPU that can use this address space (for example local
///   `invlpg` plus an SMP shootdown when more than one CPU shares the PML4).
/// * `flush_all()` must invalidate all translations of the address space
///   (for example a CR3 reload + shootdown).
///
/// Call ordering guaranteed by [`ProcessVm`]:
///
/// * `commit`: `flush_page(virt)` is called for every page after `map_page`
///   succeeds and before `commit` returns. On failure, every page mapped by
///   the failed call is unmapped, `flush_page(virt)` is called again, and only
///   then is its data frame freed.
/// * `decommit`: `unmap_page` runs first, then `flush_page(virt)`, then the
///   data frame is returned to the frame provider.
/// * `destroy`: same per-page order as `decommit` for every committed page,
///   then `flush_all()`, then the PML4 frame is returned to the provider.
/// * `reserve`, `reserve_stack`, `release`: no page-table changes and no TLB
///   callbacks (`release` only accepts already-decommitted VMAs).
///
/// Note that `AddressSpace::unmap_page` returns empty lower-level page-table
/// frames to the provider before it returns. The synchronous `flush_page`
/// hook is invoked immediately afterwards, with no allocation in between; the
/// caller must keep the address space quiescent (no concurrent frame reuse
/// or page-table walkers) until the hook completes, and must provide
/// shootdowns itself for SMP.
pub trait TlbFlush {
    /// Invalidate the translation of the 4 KiB page containing `virt`.
    fn flush_page(&mut self, virt: u64);
    /// Invalidate all translations of this address space.
    fn flush_all(&mut self);
}

/// No-op [`TlbFlush`] for an address space that is not active on any CPU.
///
/// Do not use while CR3 points at this address space.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTlbFlush;

impl TlbFlush for NoTlbFlush {
    fn flush_page(&mut self, _virt: u64) {}

    fn flush_all(&mut self) {}
}

#[derive(Clone, Copy)]
struct Coverage {
    first: usize,
    last: usize,
    left_split: bool,
    right_split: bool,
}

impl Coverage {
    fn selected(self) -> usize {
        self.last - self.first + 1
    }

    fn extra_splits(self) -> usize {
        usize::from(self.left_split) + usize::from(self.right_split)
    }
}

#[derive(Clone, Copy)]
enum CoverageMode {
    Commit,
    Decommit,
    Release,
}

/// Process virtual-memory manager.
///
/// Owns an [`AddressSpace`] (page tables and the [`FrameProvider`]) plus a
/// sorted inline array of at most `MAX_VMAS` disjoint VMA segments. No heap
/// allocation is performed; choose `MAX_VMAS` to bound memory use. Segments
/// are kept coalesced whenever adjacent ranges have identical
/// `(state, kind, prot)` (guard pages are never coalesced).
pub struct ProcessVm<F: FrameProvider, const MAX_VMAS: usize = DEFAULT_MAX_VMAS> {
    space: AddressSpace<F>,
    entries: [VmaInfo; MAX_VMAS],
    count: usize,
    config: VmConfig,
    phys_offset: u64,
    finished: bool,
}

impl<F: FrameProvider, const MAX_VMAS: usize> ProcessVm<F, MAX_VMAS> {
    /// Create a process VM with the default user arena and identity-mapped
    /// physical frames (`phys_offset == 0`).
    pub fn new(frames: F) -> Result<Self, VmError> {
        Self::with_config(frames, VmConfig::DEFAULT)
    }

    /// Create a process VM with a custom arena and identity-mapped physical
    /// frames (`phys_offset == 0`).
    pub fn with_config(frames: F, config: VmConfig) -> Result<Self, VmError> {
        config.validate()?;
        let space = AddressSpace::new(frames).map_err(map_new_error)?;
        Ok(Self::from_parts(space, config, 0))
    }

    /// Create a process VM whose page-table frames are accessed at
    /// `phys_offset + physical_address` instead of identity-mapped.
    ///
    /// # Safety
    ///
    /// The same contract as
    /// [`AddressSpace::new_with_phys_offset`] applies: for every frame `p`
    /// returned by `frames` (and every data frame allocated later), the
    /// address `phys_offset + p` must be mapped, writable and valid for the
    /// whole lifetime of this `ProcessVm`.
    pub unsafe fn with_config_and_phys_offset(
        frames: F,
        config: VmConfig,
        phys_offset: u64,
    ) -> Result<Self, VmError> {
        config.validate()?;
        // SAFETY: forwarded to the caller of this unsafe constructor.
        let space = unsafe { AddressSpace::new_with_phys_offset(frames, phys_offset) }
            .map_err(map_new_error)?;
        Ok(Self::from_parts(space, config, phys_offset))
    }

    fn from_parts(space: AddressSpace<F>, config: VmConfig, phys_offset: u64) -> Self {
        Self {
            space,
            entries: [VmaInfo::EMPTY; MAX_VMAS],
            count: 0,
            config,
            phys_offset,
            finished: false,
        }
    }

    // --- inspection -----------------------------------------------------

    /// Configured virtual arena.
    pub fn config(&self) -> VmConfig {
        self.config
    }

    /// Physical address of the PML4, i.e. the CR3 value for this process.
    pub fn pml4_phys(&self) -> u64 {
        self.space.pml4_phys()
    }

    /// Borrow the underlying page-table address space (read-only).
    ///
    /// Mutable access is intentionally not exposed so VMA metadata and PTEs
    /// cannot drift apart.
    pub fn address_space(&self) -> &AddressSpace<F> {
        &self.space
    }

    /// Borrow the frame provider for statistics.
    pub fn frames(&self) -> &F {
        self.space.frames()
    }

    /// Number of live VMA segments.
    pub fn vma_count(&self) -> usize {
        self.count
    }

    /// Live VMA segments in ascending address order.
    pub fn vmas(&self) -> &[VmaInfo] {
        &self.entries[..self.count]
    }

    /// Copy of the VMA segment at `index`, if any.
    pub fn vma(&self, index: usize) -> Option<VmaInfo> {
        if index < self.count {
            Some(self.entries[index])
        } else {
            None
        }
    }

    /// Find the VMA containing `addr`.
    pub fn find_vma(&self, addr: u64) -> Option<VmaInfo> {
        for i in 0..self.count {
            let entry = self.entries[i];
            if addr >= entry.start && addr < entry.end() {
                return Some(entry);
            }
            if entry.start > addr {
                break;
            }
        }
        None
    }

    /// Translate a virtual address (byte granular) through the real tables.
    pub fn translate(&self, virt: u64) -> Option<u64> {
        self.space.translate(virt)
    }

    /// Translate with leaf flags through the real tables.
    pub fn translate_full(&self, virt: u64) -> Option<Translation> {
        self.space.translate_full(virt)
    }

    /// Whether the real page tables contain a mapping for `virt`.
    pub fn is_mapped(&self, virt: u64) -> bool {
        self.space.is_mapped(virt)
    }

    // --- reserve / commit / decommit / release --------------------------

    /// Reserve `len` bytes at `addr_hint` (or first-fit in the arena when
    /// `addr_hint == 0`) without allocating frames or installing PTEs.
    ///
    /// A non-zero hint is exact: it must be page aligned, inside the arena,
    /// canonical and non-overlapping. Returns the reserved range.
    pub fn reserve(&mut self, addr_hint: u64, len: u64, kind: VmKind) -> Result<VmRange, VmError> {
        validate_len(len)?;
        if self.count >= MAX_VMAS {
            return Err(VmError::OutOfVmaSlots);
        }
        let start = if addr_hint == 0 {
            self.find_free_gap(len)?
        } else {
            let end = self.validate_range(addr_hint, len)?;
            if self.overlaps(addr_hint, end) {
                return Err(VmError::Overlap);
            }
            addr_hint
        };
        let vma = VmaInfo {
            start,
            len,
            state: VmState::Reserved,
            kind,
            prot: Prot::NONE,
        };
        let index = self.insertion_index(start);
        self.insert_vma(index, vma);
        self.coalesce();
        Ok(VmRange { start, len })
    }

    /// Reserve a stack region with a dedicated lowest guard page and
    /// `stack_pages` usable pages directly above it.
    ///
    /// `addr_hint == 0` first-fit places the whole `stack_pages + 1` page
    /// reservation. A non-zero hint is the lowest address (the guard page)
    /// and is exact. The call consumes two VMA slots before coalescing.
    pub fn reserve_stack(
        &mut self,
        addr_hint: u64,
        stack_pages: u64,
    ) -> Result<StackRegion, VmError> {
        if stack_pages == 0 {
            return Err(VmError::InvalidLength);
        }
        if self.count + 2 > MAX_VMAS {
            return Err(VmError::OutOfVmaSlots);
        }
        let total_pages = stack_pages
            .checked_add(1)
            .ok_or(VmError::AddressOverflow)?;
        let total_len = total_pages
            .checked_mul(PAGE_SIZE)
            .ok_or(VmError::AddressOverflow)?;
        let usable_len = stack_pages
            .checked_mul(PAGE_SIZE)
            .ok_or(VmError::AddressOverflow)?;

        let base = if addr_hint == 0 {
            self.find_free_gap(total_len)?
        } else {
            let end = self.validate_range(addr_hint, total_len)?;
            if self.overlaps(addr_hint, end) {
                return Err(VmError::Overlap);
            }
            addr_hint
        };

        let guard = VmaInfo {
            start: base,
            len: PAGE_SIZE,
            state: VmState::Guard,
            kind: VmKind::Stack,
            prot: Prot::NONE,
        };
        let usable_start = base + PAGE_SIZE;
        let usable = VmaInfo {
            start: usable_start,
            len: usable_len,
            state: VmState::Reserved,
            kind: VmKind::Stack,
            prot: Prot::NONE,
        };
        let index = self.insertion_index(base);
        self.insert_vma(index, guard);
        self.insert_vma(index + 1, usable);
        self.coalesce();

        Ok(StackRegion {
            reservation: VmRange {
                start: base,
                len: total_len,
            },
            guard: VmRange {
                start: base,
                len: PAGE_SIZE,
            },
            usable: VmRange {
                start: usable_start,
                len: usable_len,
            },
        })
    }

    /// Commit a range that lies completely inside Reserved VMAs.
    ///
    /// Every page gets a fresh zeroed frame and a present user PTE with
    /// `prot` applied (NX for non-executable, read-only without `WRITABLE`,
    /// and `WRITE | EXECUTE` rejected). On any error the VMA list is unchanged
    /// and all frames/tables allocated by this call are reclaimed.
    pub fn commit(
        &mut self,
        addr: u64,
        len: u64,
        prot: Prot,
        tlb: &mut dyn TlbFlush,
    ) -> Result<VmRange, VmError> {
        prot.validate()?;
        let end = self.validate_range(addr, len)?;
        let coverage = self.coverage(addr, end, CoverageMode::Commit)?;
        if self.count + coverage.extra_splits() > MAX_VMAS {
            return Err(VmError::OutOfVmaSlots);
        }

        // Preflight the real page tables: metadata says Reserved, so no page
        // in the range may already have a PTE.
        let mut probe = addr;
        while probe < end {
            if self.space.is_mapped(probe) {
                return Err(VmError::AlreadyMapped);
            }
            probe += PAGE_SIZE;
        }

        let flags = prot.page_flags();
        let mut mapped_end = addr;
        let mut primary: Option<VmError> = None;
        let mut virt = addr;
        while virt < end {
            let phys = match self.space.frames_mut().alloc_frame() {
                Some(phys) => phys,
                None => {
                    primary = Some(VmError::OutOfFrames);
                    break;
                }
            };
            if phys % PAGE_SIZE != 0 || phys & !PHYS_ADDR_MASK != 0 {
                let _ = self.space.frames_mut().free_frame(phys);
                primary = Some(VmError::InvalidFrame);
                break;
            }
            if let Err(err) = self.zero_frame(phys) {
                let _ = self.space.frames_mut().free_frame(phys);
                primary = Some(err);
                break;
            }
            match self.space.map_page(virt, phys, flags) {
                Ok(()) => {
                    tlb.flush_page(virt);
                    mapped_end = virt + PAGE_SIZE;
                    virt += PAGE_SIZE;
                }
                Err(err) => {
                    let _ = self.space.frames_mut().free_frame(phys);
                    primary = Some(map_map_error(err));
                    break;
                }
            }
        }

        if let Some(err) = primary {
            let mut rollback_err: Option<PagingError> = None;
            let mut rollback_virt = addr;
            while rollback_virt < mapped_end {
                match self.space.unmap_page(rollback_virt) {
                    Ok(phys) => {
                        tlb.flush_page(rollback_virt);
                        if let Err(free_err) = self.space.frames_mut().free_frame(phys) {
                            if rollback_err.is_none() {
                                rollback_err = Some(free_err);
                            }
                        }
                    }
                    Err(unmap_err) => {
                        if rollback_err.is_none() {
                            rollback_err = Some(unmap_err);
                        }
                    }
                }
                rollback_virt += PAGE_SIZE;
            }
            return Err(match rollback_err {
                Some(rollback_err) => VmError::RollbackFailed(rollback_err),
                None => err,
            });
        }

        // Capacity was checked before any frame was allocated, so the two
        // boundary splits below are guaranteed to fit.
        let split_ok = self.split_at_position(addr) && self.split_at_position(end);
        debug_assert!(split_ok, "commit split capacity was prechecked");
        for index in 0..self.count {
            let entry = self.entries[index];
            if entry.start >= addr && entry.end() <= end {
                self.entries[index].state = VmState::Committed;
                self.entries[index].prot = prot;
            }
        }
        self.coalesce();
        Ok(VmRange { start: addr, len })
    }

    /// Commit the usable part of a [`StackRegion`] as `READ_WRITE` (RW + NX).
    ///
    /// The guard page is checked to still exist as the region's guard and is
    /// never mapped.
    pub fn commit_stack(
        &mut self,
        stack: &StackRegion,
        tlb: &mut dyn TlbFlush,
    ) -> Result<(), VmError> {
        let Some(guard_end) = stack.guard.start.checked_add(stack.guard.len) else {
            return Err(VmError::InvalidStackRegion);
        };
        let Some(usable_end) = stack.usable.start.checked_add(stack.usable.len) else {
            return Err(VmError::InvalidStackRegion);
        };
        let Some(reservation_end) = stack.reservation.start.checked_add(stack.reservation.len) else {
            return Err(VmError::InvalidStackRegion);
        };
        let Some(expected_reservation_len) = stack.guard.len.checked_add(stack.usable.len) else {
            return Err(VmError::InvalidStackRegion);
        };
        if stack.guard.len != PAGE_SIZE
            || stack.usable.len == 0
            || stack.usable.len % PAGE_SIZE != 0
            || guard_end != stack.usable.start
            || usable_end != reservation_end
            || stack.reservation.start != stack.guard.start
            || stack.reservation.len != expected_reservation_len
        {
            return Err(VmError::InvalidStackRegion);
        }
        let guard_alive = self.vmas().iter().any(|entry| {
            entry.start == stack.guard.start
                && entry.len == stack.guard.len
                && entry.state == VmState::Guard
                && entry.kind == VmKind::Stack
        });
        if !guard_alive {
            return Err(VmError::InvalidStackRegion);
        }
        self.commit(stack.usable.start, stack.usable.len, Prot::READ_WRITE, tlb)?;
        Ok(())
    }

    /// Decommit a range that lies completely inside Committed VMAs.
    ///
    /// Each page is unmapped, flushed through `tlb`, and its data frame is
    /// returned to the provider. Empty lower-level tables are reclaimed by
    /// `AddressSpace::unmap_page`. The range becomes Reserved (same kind) and
    /// stays reserved for a later commit or release.
    pub fn decommit(
        &mut self,
        addr: u64,
        len: u64,
        tlb: &mut dyn TlbFlush,
    ) -> Result<VmRange, VmError> {
        let end = self.validate_range(addr, len)?;
        let coverage = self.coverage(addr, end, CoverageMode::Decommit)?;
        if self.count + coverage.extra_splits() > MAX_VMAS {
            return Err(VmError::OutOfVmaSlots);
        }

        // Preflight the real tables so a metadata/page-table mismatch is
        // reported before anything is unmapped.
        let mut probe = addr;
        while probe < end {
            if !self.space.is_mapped(probe) {
                return Err(VmError::MappingMismatch);
            }
            probe += PAGE_SIZE;
        }

        let mut virt = addr;
        while virt < end {
            let phys = match self.space.unmap_page(virt) {
                Ok(phys) => phys,
                Err(err) => return Err(map_map_error(err)),
            };
            tlb.flush_page(virt);
            self.space
                .frames_mut()
                .free_frame(phys)
                .map_err(VmError::FreeFrame)?;
            virt += PAGE_SIZE;
        }

        let split_ok = self.split_at_position(addr) && self.split_at_position(end);
        debug_assert!(split_ok, "decommit split capacity was prechecked");
        for index in 0..self.count {
            let entry = self.entries[index];
            if entry.start >= addr && entry.end() <= end {
                self.entries[index].state = VmState::Reserved;
                self.entries[index].prot = Prot::NONE;
            }
        }
        self.coalesce();
        Ok(VmRange { start: addr, len })
    }

    /// Remove a fully decommitted range (Reserved and/or Guard segments).
    ///
    /// Committed pages are refused with [`VmError::StillCommitted`]; call
    /// [`ProcessVm::decommit`] first. No page table changes occur, so no TLB
    /// invalidation is needed. The range may span adjacent Reserved/Guard
    /// segments (for example a whole stack reservation after decommitting its
    /// usable part).
    pub fn release(&mut self, addr: u64, len: u64) -> Result<VmRange, VmError> {
        let end = self.validate_range(addr, len)?;
        let coverage = self.coverage(addr, end, CoverageMode::Release)?;
        let final_count = self.count - coverage.selected() + coverage.extra_splits();
        if final_count > MAX_VMAS {
            return Err(VmError::OutOfVmaSlots);
        }

        let first_entry = self.entries[coverage.first];
        let last_entry = self.entries[coverage.last];
        let left_split = coverage.left_split;
        let right_split = coverage.right_split;
        let mut left = first_entry;
        if left_split {
            left.len = addr - first_entry.start;
        }
        let mut right = last_entry;
        if right_split {
            right.start = end;
            right.len = last_entry.end() - end;
        }

        let keep = usize::from(left_split) + usize::from(right_split);
        let src_base = coverage.last + 1;
        let dst_base = coverage.first + keep;
        let tail_len = self.count - src_base;
        // Shift the tail directly to its final position. The destination may
        // overlap the source; copy forward for a left shift and backward for a
        // right shift. Capacity was checked with the exact final count.
        if dst_base < src_base {
            for k in 0..tail_len {
                self.entries[dst_base + k] = self.entries[src_base + k];
            }
        } else if dst_base > src_base {
            let mut k = tail_len;
            while k > 0 {
                k -= 1;
                self.entries[dst_base + k] = self.entries[src_base + k];
            }
        }
        let mut dst = coverage.first;
        if left_split {
            self.entries[dst] = left;
            dst += 1;
        }
        if right_split {
            self.entries[dst] = right;
        }
        let new_count = final_count;
        debug_assert!(new_count <= MAX_VMAS);
        self.count = new_count;
        for slot in &mut self.entries[new_count..] {
            *slot = VmaInfo::EMPTY;
        }
        self.coalesce();
        Ok(VmRange { start: addr, len })
    }

    /// Release a range without splitting an existing VMA segment.
    ///
    /// This is the strict range-boundary half of the Windows `MEM_RELEASE`
    /// contract (the frontend additionally checks that `addr` is the exact
    /// base returned by its reserve operation and that the requested size is
    /// zero). Unlike [`ProcessVm::release`], an interior subrange of a
    /// still-reserved VMA is rejected with [`VmError::NotReserved`]. A whole
    /// reservation split by partial commit/decommit is still releasable once
    /// every page has been decommitted and the adjacent segments have
    /// coalesced or cover the complete range.
    pub fn release_reservation(&mut self, addr: u64, len: u64) -> Result<VmRange, VmError> {
        let end = self.validate_range(addr, len)?;
        let coverage = self.coverage(addr, end, CoverageMode::Release)?;
        if coverage.left_split || coverage.right_split {
            return Err(VmError::NotReserved);
        }
        self.release(addr, len)
    }

    // --- teardown -------------------------------------------------------

    /// Tear down the process address space: unmap and free every committed
    /// data page, reclaim all empty lower-level tables through `unmap_page`,
    /// call `tlb.flush_all()`, and finally return the PML4 frame itself.
    ///
    /// The caller must ensure no CPU is executing on this address space before
    /// the PML4 frame is freed (switch CR3 away first). `destroy` still
    /// invokes the TLB hook so an implementation can invalidate caches before
    /// the final free.
    pub fn destroy(mut self, tlb: &mut dyn TlbFlush) -> Result<(), VmError> {
        self.cleanup(tlb)
    }

    fn cleanup(&mut self, tlb: &mut dyn TlbFlush) -> Result<(), VmError> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let mut first_err: Option<VmError> = None;

        for index in 0..self.count {
            let entry = self.entries[index];
            if entry.state != VmState::Committed {
                continue;
            }
            let end = entry.end();
            let mut virt = entry.start;
            while virt < end {
                match self.space.unmap_page(virt) {
                    Ok(phys) => {
                        tlb.flush_page(virt);
                        if let Err(err) = self.space.frames_mut().free_frame(phys) {
                            if first_err.is_none() {
                                first_err = Some(VmError::FreeFrame(err));
                            }
                        }
                    }
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(if err == PagingError::NotMapped {
                                VmError::MappingMismatch
                            } else {
                                VmError::Paging(err)
                            });
                        }
                    }
                }
                virt += PAGE_SIZE;
            }
        }

        tlb.flush_all();
        let pml4 = self.space.pml4_phys();
        if let Err(err) = self.space.frames_mut().free_frame(pml4) {
            if first_err.is_none() {
                first_err = Some(VmError::FreeFrame(err));
            }
        }
        self.count = 0;
        for slot in &mut self.entries {
            *slot = VmaInfo::EMPTY;
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    // --- internals ------------------------------------------------------

    fn validate_range(&self, addr: u64, len: u64) -> Result<u64, VmError> {
        validate_len(len)?;
        if addr % PAGE_SIZE != 0 {
            return Err(VmError::NotPageAligned);
        }
        let end = addr.checked_add(len).ok_or(VmError::AddressOverflow)?;
        if !is_canonical(addr) || !is_canonical(end - 1) {
            return Err(VmError::NonCanonical);
        }
        if addr < self.config.arena_start || end > self.config.arena_end {
            return Err(VmError::OutsideArena);
        }
        Ok(end)
    }

    fn find_free_gap(&self, len: u64) -> Result<u64, VmError> {
        if len > self.config.arena_end - self.config.arena_start {
            return Err(VmError::ArenaExhausted);
        }
        let mut candidate = self.config.arena_start;
        for index in 0..self.count {
            let entry = self.entries[index];
            if entry.start > candidate && entry.start - candidate >= len {
                return Ok(candidate);
            }
            if entry.end() > candidate {
                candidate = entry.end();
            }
        }
        if candidate <= self.config.arena_end && self.config.arena_end - candidate >= len {
            Ok(candidate)
        } else {
            Err(VmError::ArenaExhausted)
        }
    }

    fn overlaps(&self, start: u64, end: u64) -> bool {
        for index in 0..self.count {
            let entry = self.entries[index];
            if entry.start < end && entry.end() > start {
                return true;
            }
        }
        false
    }

    fn coverage(
        &self,
        start: u64,
        end: u64,
        mode: CoverageMode,
    ) -> Result<Coverage, VmError> {
        let gap_error = match mode {
            CoverageMode::Commit | CoverageMode::Release => VmError::NotReserved,
            CoverageMode::Decommit => VmError::NotCommitted,
        };
        let mut cursor = start;
        let mut first: Option<usize> = None;
        let mut last: usize = 0;
        for index in 0..self.count {
            let entry = self.entries[index];
            if entry.end() <= start || entry.start >= end {
                continue;
            }
            if entry.start > cursor {
                return Err(gap_error);
            }
            match mode {
                CoverageMode::Commit => match entry.state {
                    VmState::Reserved => {}
                    VmState::Committed => return Err(VmError::AlreadyCommitted),
                    VmState::Guard => return Err(VmError::GuardPage),
                },
                CoverageMode::Decommit => {
                    if entry.state != VmState::Committed {
                        return Err(VmError::NotCommitted);
                    }
                }
                CoverageMode::Release => match entry.state {
                    VmState::Committed => return Err(VmError::StillCommitted),
                    VmState::Reserved | VmState::Guard => {}
                },
            }
            if first.is_none() {
                first = Some(index);
            }
            last = index;
            cursor = if entry.end() < end { entry.end() } else { end };
            if cursor == end {
                break;
            }
        }
        let Some(first) = first else {
            return Err(gap_error);
        };
        if cursor != end {
            return Err(gap_error);
        }
        let first_entry = self.entries[first];
        let last_entry = self.entries[last];
        Ok(Coverage {
            first,
            last,
            left_split: start > first_entry.start,
            right_split: end < last_entry.end(),
        })
    }

    fn insertion_index(&self, start: u64) -> usize {
        let mut index = 0;
        while index < self.count && self.entries[index].start < start {
            index += 1;
        }
        index
    }

    fn insert_vma(&mut self, index: usize, vma: VmaInfo) {
        debug_assert!(self.count < MAX_VMAS);
        let mut slot = self.count;
        while slot > index {
            self.entries[slot] = self.entries[slot - 1];
            slot -= 1;
        }
        self.entries[index] = vma;
        self.count += 1;
    }

    /// Split the entry containing `pos` (strictly inside) into two adjacent
    /// entries with identical metadata. Returns `false` if the inline table
    /// is full; callers precheck capacity.
    fn split_at_position(&mut self, pos: u64) -> bool {
        for index in 0..self.count {
            let entry = self.entries[index];
            if entry.start >= pos {
                return true;
            }
            if pos < entry.end() {
                if self.count >= MAX_VMAS {
                    return false;
                }
                let mut slot = self.count;
                while slot > index + 1 {
                    self.entries[slot] = self.entries[slot - 1];
                    slot -= 1;
                }
                let right = VmaInfo {
                    start: pos,
                    len: entry.end() - pos,
                    state: entry.state,
                    kind: entry.kind,
                    prot: entry.prot,
                };
                self.entries[index].len = pos - entry.start;
                self.entries[index + 1] = right;
                self.count += 1;
                return true;
            }
        }
        true
    }

    fn coalesce(&mut self) {
        let mut index = 0;
        while index + 1 < self.count {
            let left = self.entries[index];
            let right = self.entries[index + 1];
            let mergeable = left.state != VmState::Guard
                && left.end() == right.start
                && left.state == right.state
                && left.kind == right.kind
                && left.prot == right.prot;
            if mergeable {
                self.entries[index].len = left.len + right.len;
                let mut slot = index + 1;
                while slot + 1 < self.count {
                    self.entries[slot] = self.entries[slot + 1];
                    slot += 1;
                }
                self.count -= 1;
                self.entries[self.count] = VmaInfo::EMPTY;
            } else {
                index += 1;
            }
        }
    }

    fn zero_frame(&self, phys: u64) -> Result<(), VmError> {
        let virt = self
            .phys_offset
            .checked_add(phys)
            .ok_or(VmError::Paging(PagingError::AddressOverflow))?;
        // SAFETY: FrameProvider and phys_offset contracts guarantee that a
        // freshly allocated, aligned frame is writable and valid at
        // `phys_offset + phys`; the frame is owned exclusively by this VM.
        unsafe {
            core::ptr::write_bytes(virt as *mut u8, 0, PAGE_SIZE as usize);
        }
        Ok(())
    }
}

impl<F: FrameProvider, const MAX_VMAS: usize> Drop for ProcessVm<F, MAX_VMAS> {
    fn drop(&mut self) {
        if !self.finished {
            // Best-effort teardown for inactive/dropped spaces. Active spaces
            // must call destroy() after switching CR3 away with a real TLB
            // hook.
            let mut no_tlb = NoTlbFlush;
            let _ = self.cleanup(&mut no_tlb);
        }
    }
}

fn validate_len(len: u64) -> Result<(), VmError> {
    if len == 0 {
        return Err(VmError::InvalidLength);
    }
    if len % PAGE_SIZE != 0 {
        return Err(VmError::NotPageAligned);
    }
    Ok(())
}

fn map_new_error(err: PagingError) -> VmError {
    match err {
        PagingError::OutOfFrames => VmError::OutOfFrames,
        PagingError::NotAligned | PagingError::InvalidPhysAddr => VmError::InvalidFrame,
        other => VmError::Paging(other),
    }
}

fn map_map_error(err: PagingError) -> VmError {
    match err {
        PagingError::OutOfFrames => VmError::OutOfFrames,
        PagingError::AlreadyMapped => VmError::AlreadyMapped,
        other => VmError::Paging(other),
    }
}
