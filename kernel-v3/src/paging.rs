// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! x86_64 4-level paging for the kernel.
//!
//! **Ported from `outputs/rustos/mm` (`rustos-mm`, `src/paging.rs` +
//! `src/error.rs`) by the RustOS M1 memory-management task.** The structures
//! and algorithms are that crate's: a native [`PageTable`] of 512
//! [`PageTableEntry`]s, [`PageFlags`], an [`AddressSpace`] that owns its
//! PML4/PDPT/PD/PT frames through a [`FrameProvider`], 4 KiB map/unmap,
//! identity mapping with 2 MiB pages, and translation. Adaptations for this
//! kernel:
//!
//! * the frame provider is this kernel's own bitmap allocator
//!   (`crate::frame::FrameAllocator`) instead of `rustos-mm`'s;
//! * the error type is local and trimmed to the variants the kernel uses;
//! * CR3/TLB helpers are in the kernel binary and are not required by this
//!   pure page-table module, so it stays host-testable without privileged asm.
//!
//! Page-table frames are physical addresses. The address space reaches them
//! through a constant `phys_offset` (`0` = physical memory identity mapped,
//! which is true both under the firmware and under this kernel's own tables,
//! since the kernel identity-maps every firmware descriptor).

#![allow(dead_code)] // Ported library API; the kernel does not use every operation yet.

use core::fmt;
use core::ops::{BitOr, BitOrAssign};

use crate::frame::{FRAME_SIZE, FrameAllocator, FreeError};

/// Size of one page / frame.
pub const PAGE_SIZE: u64 = FRAME_SIZE as u64;

/// Entries in one page table.
pub const ENTRIES_PER_TABLE: usize = 512;

/// Size in bytes of one page table.
pub const TABLE_BYTES: usize = 4096;

/// Mask of the physical address bits in a page-table entry (bits 12..51).
pub const PHYS_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Size of a 2 MiB huge page.
pub const HUGE_2M: u64 = 1 << 21;

/// Size of a 1 GiB huge page.
pub const HUGE_1G: u64 = 1 << 30;

/// Errors returned by the paging code (ported from `rustos-mm`'s `MmError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagingError {
    /// No free physical frame is left in the allocator.
    OutOfFrames,
    /// An address is not aligned to [`PAGE_SIZE`].
    NotAligned,
    /// An address lies outside the range tracked by the allocator.
    OutOfRange,
    /// The frame was not allocated (double free).
    DoubleFree,
    /// The virtual page already has a mapping.
    AlreadyMapped,
    /// No mapping exists for the virtual page.
    NotMapped,
    /// The virtual address is not canonical for 4-level paging.
    NonCanonical,
    /// Arithmetic on a physical or virtual address overflowed `u64`.
    AddressOverflow,
    /// A physical address has bits set above the supported physical width.
    InvalidPhysAddr,
    /// A 4 KiB operation would have to split an existing 2 MiB/1 GiB page.
    HugePageConflict,
}

impl fmt::Display for PagingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PagingError::OutOfFrames => "out of physical frames",
            PagingError::NotAligned => "address is not page aligned",
            PagingError::OutOfRange => "address is outside the tracked range",
            PagingError::DoubleFree => "frame is not allocated (double free?)",
            PagingError::AlreadyMapped => "virtual page is already mapped",
            PagingError::NotMapped => "virtual page is not mapped",
            PagingError::NonCanonical => "virtual address is not canonical",
            PagingError::AddressOverflow => "address arithmetic overflowed",
            PagingError::InvalidPhysAddr => "physical address is too wide",
            PagingError::HugePageConflict => "operation conflicts with a huge page mapping",
        })
    }
}

/// Source of 4 KiB physical frames for page tables.
///
/// Ported from `rustos-mm`: implementations must return 4 KiB aligned,
/// writable, zeroable frames and must not hand out the same frame twice.
pub trait FrameProvider {
    /// Allocate one 4 KiB frame, returning its physical address.
    fn alloc_frame(&mut self) -> Option<u64>;

    /// Release a frame previously returned by [`FrameProvider::alloc_frame`].
    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError>;
}

impl<T: FrameProvider + ?Sized> FrameProvider for &mut T {
    fn alloc_frame(&mut self) -> Option<u64> {
        (**self).alloc_frame()
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        (**self).free_frame(frame)
    }
}

impl FrameProvider for FrameAllocator<'_> {
    fn alloc_frame(&mut self) -> Option<u64> {
        self.alloc()
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        match self.free(frame) {
            Ok(()) => Ok(()),
            Err(FreeError::NotAligned) => Err(PagingError::NotAligned),
            Err(FreeError::OutOfRange) => Err(PagingError::OutOfRange),
            Err(FreeError::NotAllocated) => Err(PagingError::DoubleFree),
        }
    }
}

/// Flags of a page-table entry.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct PageFlags(u64);

impl PageFlags {
    /// No flags.
    pub const NONE: Self = Self(0);
    /// The entry is present.
    pub const PRESENT: Self = Self(1 << 0);
    /// Writes are allowed.
    pub const WRITABLE: Self = Self(1 << 1);
    /// User-mode (ring 3) access is allowed. Must be set on every level.
    pub const USER: Self = Self(1 << 2);
    /// Write-through caching.
    pub const WRITE_THROUGH: Self = Self(1 << 3);
    /// Caching disabled.
    pub const CACHE_DISABLE: Self = Self(1 << 4);
    /// The entry was accessed.
    pub const ACCESSED: Self = Self(1 << 5);
    /// The page was written (leaf entries only).
    pub const DIRTY: Self = Self(1 << 6);
    /// Leaf entry maps a huge page (2 MiB at PD level, 1 GiB at PDPT level).
    pub const HUGE_PAGE: Self = Self(1 << 7);
    /// Global translation (not flushed on CR3 reload).
    pub const GLOBAL: Self = Self(1 << 8);
    /// Execution is forbidden (requires EFER.NXE).
    pub const NO_EXECUTE: Self = Self(1 << 63);

    /// Raw flag bits.
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Build flags from raw bits, dropping any physical-address bits.
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits & !PHYS_ADDR_MASK)
    }

    /// Add the given flags.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether all bits of `other` are set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Return these flags with [`PageFlags::WRITABLE`] added.
    pub const fn writable(self) -> Self {
        self.union(Self::WRITABLE)
    }

    /// Return these flags with [`PageFlags::NO_EXECUTE`] added.
    pub const fn no_execute(self) -> Self {
        self.union(Self::NO_EXECUTE)
    }
}

impl BitOr for PageFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl BitOrAssign for PageFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl fmt::Debug for PageFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PageFlags({:#018x})", self.0)
    }
}

/// One 64-bit page-table entry.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PageTableEntry(u64);

impl PageTableEntry {
    /// A not-present entry.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Build an entry from a physical address and flags.
    pub const fn new(phys: u64, flags: PageFlags) -> Self {
        Self((phys & PHYS_ADDR_MASK) | (flags.bits() & !PHYS_ADDR_MASK))
    }

    /// Raw entry bits.
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Whether the entry is present.
    pub const fn is_present(self) -> bool {
        self.0 & PageFlags::PRESENT.bits() != 0
    }

    /// Whether the entry is writable.
    pub const fn is_writable(self) -> bool {
        self.0 & PageFlags::WRITABLE.bits() != 0
    }

    /// Whether the entry allows user access.
    pub const fn is_user(self) -> bool {
        self.0 & PageFlags::USER.bits() != 0
    }

    /// Whether the entry maps a huge page.
    pub const fn is_huge(self) -> bool {
        self.0 & PageFlags::HUGE_PAGE.bits() != 0
    }

    /// Whether execution is forbidden.
    pub const fn is_no_execute(self) -> bool {
        self.0 & PageFlags::NO_EXECUTE.bits() != 0
    }

    /// Physical address bits of the entry.
    pub const fn phys_addr(self) -> u64 {
        self.0 & PHYS_ADDR_MASK
    }

    /// Flag bits of the entry.
    pub const fn flags(self) -> PageFlags {
        PageFlags::from_bits(self.0)
    }
}

impl fmt::Debug for PageTableEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PageTableEntry({:#018x})", self.0)
    }
}

/// A 4 KiB page table (512 entries).
#[repr(C, align(4096))]
pub struct PageTable {
    /// The 512 entries.
    pub entries: [PageTableEntry; ENTRIES_PER_TABLE],
}

impl PageTable {
    /// A table with every entry not present.
    pub const fn new() -> Self {
        Self { entries: [PageTableEntry::empty(); ENTRIES_PER_TABLE] }
    }
}

impl Default for PageTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of a successful virtual-to-physical translation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Translation {
    /// Physical address of the translated byte.
    pub phys: u64,
    /// Flags of the final (leaf) entry.
    pub flags: PageFlags,
}

/// Whether `addr` is canonical for 4-level (48-bit) paging.
///
/// Bits 63..48 must all equal bit 47.
pub const fn is_canonical(addr: u64) -> bool {
    let upper = addr >> 48;
    let sign = (addr >> 47) & 1;
    if sign == 0 { upper == 0 } else { upper == 0xFFFF }
}

/// Table indices for a virtual address: `[PML4, PDPT, PD, PT]`.
pub const fn indices(virt: u64) -> [usize; 4] {
    [
        ((virt >> 39) & 0x1FF) as usize,
        ((virt >> 30) & 0x1FF) as usize,
        ((virt >> 21) & 0x1FF) as usize,
        ((virt >> 12) & 0x1FF) as usize,
    ]
}

fn validate_virt(virt: u64) -> Result<(), PagingError> {
    if virt % PAGE_SIZE != 0 {
        return Err(PagingError::NotAligned);
    }
    if !is_canonical(virt) {
        return Err(PagingError::NonCanonical);
    }
    Ok(())
}

fn validate_phys(phys: u64) -> Result<(), PagingError> {
    if phys % PAGE_SIZE != 0 {
        return Err(PagingError::NotAligned);
    }
    if phys & !PHYS_ADDR_MASK != 0 {
        return Err(PagingError::InvalidPhysAddr);
    }
    Ok(())
}

fn intermediate_flags(leaf: PageFlags) -> PageFlags {
    // Non-leaf entries must stay executable (NX is inherited) and writable.
    PageFlags::PRESENT
        .union(PageFlags::WRITABLE)
        .union(PageFlags::from_bits(leaf.bits() & PageFlags::USER.bits()))
}

/// An x86_64 4-level address space (one PML4).
pub struct AddressSpace<F: FrameProvider> {
    pml4: u64,
    frames: F,
    phys_offset: u64,
}

impl<F: FrameProvider> AddressSpace<F> {
    /// Create an empty address space with a fresh PML4.
    ///
    /// Assumes physical memory is identity mapped in the currently active
    /// address space (true for UEFI and for this kernel's own tables).
    pub fn new(frames: F) -> Result<Self, PagingError> {
        Self::new_inner(frames, 0)
    }

    /// Create an empty address space whose page-table frames are accessed at
    /// `phys_offset + physical_address`.
    ///
    /// # Safety
    ///
    /// For every page-table frame `p` obtained from `frames`, the address
    /// `phys_offset + p` must be mapped, writable and valid for the whole
    /// lifetime of the address space (and must not alias unrelated memory).
    pub unsafe fn new_with_phys_offset(
        frames: F,
        phys_offset: u64,
    ) -> Result<Self, PagingError> {
        Self::new_inner(frames, phys_offset)
    }

    fn new_inner(frames: F, phys_offset: u64) -> Result<Self, PagingError> {
        let mut space = Self { pml4: 0, frames, phys_offset };
        let pml4 = space.alloc_table()?;
        space.pml4 = pml4;
        Ok(space)
    }

    /// Physical address of this address space's PML4 (the value loaded into
    /// CR3).
    pub fn pml4_phys(&self) -> u64 {
        self.pml4
    }

    /// Borrow the frame provider.
    pub fn frames(&self) -> &F {
        &self.frames
    }

    /// Mutably borrow the frame provider.
    pub fn frames_mut(&mut self) -> &mut F {
        &mut self.frames
    }

    /// Map one 4 KiB page at `virt` to the physical frame `phys`.
    ///
    /// Intermediate tables are allocated as needed. `PageFlags::PRESENT` is
    /// added automatically; `PageFlags::USER` is propagated to every level.
    pub fn map_page(
        &mut self,
        virt: u64,
        phys: u64,
        flags: PageFlags,
    ) -> Result<(), PagingError> {
        validate_virt(virt)?;
        validate_phys(phys)?;
        self.install_leaf(virt, phys, flags, 3)
    }

    /// Update an existing 4 KiB leaf mapping at `virt`, or install one when
    /// the leaf is not present.
    ///
    /// Unlike [`AddressSpace::map_page`], an existing 4 KiB leaf is replaced
    /// instead of rejected with [`PagingError::AlreadyMapped`]. If the
    /// address is currently covered by a 2 MiB huge page, that page is split
    /// into a private 4 KiB page table, preserving all 512 translations and
    /// their old flags before the requested leaf flags are applied. A 1 GiB
    /// huge page is not split and returns [`PagingError::HugePageConflict`].
    ///
    /// Returns `Ok(true)` when an existing mapping was changed, including a
    /// huge-page split. The TLB is **not** flushed here: the caller must
    /// invalidate the affected translations (for example with `INVLPG` or a
    /// CR3 reload) before relying on the new flags. `Ok(false)` means the
    /// page was newly mapped or already had the exact requested leaf entry,
    /// so no TLB invalidation is required.
    pub fn remap_page(
        &mut self,
        virt: u64,
        phys: u64,
        flags: PageFlags,
    ) -> Result<bool, PagingError> {
        validate_virt(virt)?;
        validate_phys(phys)?;
        // A 4 KiB leaf never has the huge-page bit. Clear it defensively so a
        // caller cannot accidentally turn bit 7 into a PAT attribute.
        let leaf_flags =
            PageFlags::from_bits(flags.bits() & !PageFlags::HUGE_PAGE.bits()) | PageFlags::PRESENT;
        let idx = indices(virt);
        let mut tables = [self.pml4; 4];
        let mut existing = 0usize;
        let mut split_huge = false;

        while existing < 3 {
            let entry = self.entry(tables[existing], idx[existing])?;
            if !entry.is_present() {
                break;
            }
            if entry.is_huge() {
                if existing != 2 {
                    return Err(PagingError::HugePageConflict);
                }
                tables[3] = self.split_2m_table(tables[2], idx[2], entry)?;
                existing = 3;
                split_huge = true;
                break;
            }
            existing += 1;
            tables[existing] = entry.phys_addr();
        }

        if existing < 3 {
            for level in existing + 1..=3 {
                match self.alloc_table() {
                    Ok(table) => tables[level] = table,
                    Err(error) => {
                        for &table in &tables[existing + 1..level] {
                            let _ = self.frames.free_frame(table);
                        }
                        return Err(error);
                    }
                }
            }
        }

        let leaf_slot = self.entry_ptr(tables[3], idx[3])?;
        // SAFETY: `tables[3]` is a PT owned by this address space and
        // `idx[3]` is in bounds.
        let old_leaf = unsafe { *leaf_slot };
        let old_present = old_leaf.is_present();
        let new_leaf = PageTableEntry::new(phys, leaf_flags);
        let leaf_changed = !old_present || old_leaf != new_leaf;
        if leaf_changed {
            // SAFETY: as above; this method has exclusive access to the
            // address space and therefore to the page-table entry.
            unsafe { *leaf_slot = new_leaf };
        }

        let mut changed_existing = split_huge || (old_present && leaf_changed);
        let mid = intermediate_flags(leaf_flags);
        for level in (0..3).rev() {
            let parent = self.entry_ptr(tables[level], idx[level])?;
            // SAFETY: `tables[level]` is owned by this address space and
            // `idx[level]` is in bounds.
            unsafe {
                if level >= existing {
                    *parent = PageTableEntry::new(tables[level + 1], mid);
                } else if leaf_flags.contains(PageFlags::USER) && !(*parent).is_user() {
                    *parent = PageTableEntry::new(
                        (*parent).phys_addr(),
                        (*parent).flags() | PageFlags::USER,
                    );
                    if old_present {
                        changed_existing = true;
                    }
                }
            }
        }
        Ok(changed_existing)
    }

    /// Build missing levels privately. Publish the path only after all
    /// allocations succeed and the leaf is known to be vacant.
    fn install_leaf(&mut self, virt: u64, phys: u64, flags: PageFlags, depth: usize) -> Result<(), PagingError> {
        let idx = indices(virt);
        let mut tables = [self.pml4; 4];
        let mut existing = 0;
        while existing < depth {
            let entry = self.entry(tables[existing], idx[existing])?;
            if !entry.is_present() { break; }
            if entry.is_huge() { return Err(PagingError::HugePageConflict); }
            existing += 1;
            tables[existing] = entry.phys_addr();
        }
        if existing == depth && self.entry(tables[depth], idx[depth])?.is_present() {
            return Err(if depth == 2 { PagingError::HugePageConflict } else { PagingError::AlreadyMapped });
        }
        for level in existing + 1..=depth {
            match self.alloc_table() {
                Ok(table) => tables[level] = table,
                Err(err) => {
                    for &table in &tables[existing + 1..level] {
                        let _ = self.frames.free_frame(table);
                    }
                    return Err(err);
                }
            }
        }
        // SAFETY: all tables were validated during traversal or allocation.
        // The path is private to this address space. A supervisor leaf stays
        // supervisor-only even if we add a user sibling below a shared parent.
        unsafe {
            *self.entry_ptr(tables[depth], idx[depth])? =
                PageTableEntry::new(phys, flags | PageFlags::PRESENT);
            let mid = intermediate_flags(flags);
            for level in (0..depth).rev() {
                let parent = &mut *self.entry_ptr(tables[level], idx[level])?;
                if level >= existing {
                    *parent = PageTableEntry::new(tables[level + 1], mid);
                } else if flags.contains(PageFlags::USER) && !parent.is_user() {
                    *parent = PageTableEntry::new(parent.phys_addr(), parent.flags() | PageFlags::USER);
                }
            }
        }
        Ok(())
    }

    /// Remove the 4 KiB mapping at `virt`, returning the physical frame that
    /// was mapped.
    ///
    /// Empty intermediate tables are returned to the frame provider. The TLB
    /// is **not** flushed: callers must invalidate the affected translations
    /// (for example with `INVLPG` or a CR3 reload) before relying on the
    /// removal.
    pub fn unmap_page(&mut self, virt: u64) -> Result<u64, PagingError> {
        validate_virt(virt)?;
        let idx = indices(virt);

        let e3 = self.entry(self.pml4, idx[0])?;
        if !e3.is_present() {
            return Err(PagingError::NotMapped);
        }
        if e3.is_huge() {
            return Err(PagingError::HugePageConflict);
        }
        let pdpt = e3.phys_addr();
        let e2 = self.entry(pdpt, idx[1])?;
        if !e2.is_present() {
            return Err(PagingError::NotMapped);
        }
        if e2.is_huge() {
            return Err(PagingError::HugePageConflict);
        }
        let pd = e2.phys_addr();
        let e1 = self.entry(pd, idx[2])?;
        if !e1.is_present() {
            return Err(PagingError::NotMapped);
        }
        if e1.is_huge() {
            return Err(PagingError::HugePageConflict);
        }
        let pt = e1.phys_addr();
        let phys = {
            // SAFETY: table and index validated by `entry_ptr`.
            let leaf = unsafe { &mut *self.entry_ptr(pt, idx[3])? };
            if !leaf.is_present() {
                return Err(PagingError::NotMapped);
            }
            let phys = leaf.phys_addr();
            *leaf = PageTableEntry::empty();
            phys
        };

        // Reclaim tables that became empty, from the leaf upwards.
        if self.table_is_empty(pt) {
            self.clear_entry(pd, idx[2])?;
            let _ = self.frames.free_frame(pt);
            if self.table_is_empty(pd) {
                self.clear_entry(pdpt, idx[1])?;
                let _ = self.frames.free_frame(pd);
                if self.table_is_empty(pdpt) {
                    self.clear_entry(self.pml4, idx[0])?;
                    let _ = self.frames.free_frame(pdpt);
                }
            }
        }
        Ok(phys)
    }

    /// Translate a virtual address.
    ///
    /// Returns `None` for unmapped or non-canonical addresses. Huge pages are
    /// resolved correctly.
    pub fn translate(&self, virt: u64) -> Option<u64> {
        self.translate_full(virt).map(|t| t.phys)
    }

    /// Translate a virtual address and return the leaf flags too.
    pub fn translate_full(&self, virt: u64) -> Option<Translation> {
        if !is_canonical(virt) {
            return None;
        }
        let idx = indices(virt);

        let e3 = self.entry(self.pml4, idx[0]).ok()?;
        if !e3.is_present() {
            return None;
        }
        if e3.is_huge() {
            // The huge-page bit is reserved at the PML4 level.
            return None;
        }

        let e2 = self.entry(e3.phys_addr(), idx[1]).ok()?;
        if !e2.is_present() {
            return None;
        }
        if e2.is_huge() {
            return Some(Translation {
                phys: e2.phys_addr() + (virt & (HUGE_1G - 1)),
                flags: e2.flags(),
            });
        }

        let e1 = self.entry(e2.phys_addr(), idx[2]).ok()?;
        if !e1.is_present() {
            return None;
        }
        if e1.is_huge() {
            return Some(Translation {
                phys: e1.phys_addr() + (virt & (HUGE_2M - 1)),
                flags: e1.flags(),
            });
        }

        let e0 = self.entry(e1.phys_addr(), idx[3]).ok()?;
        if !e0.is_present() {
            return None;
        }
        Some(Translation { phys: e0.phys_addr() + (virt % PAGE_SIZE), flags: e0.flags() })
    }

    /// Whether `virt` has a mapping.
    pub fn is_mapped(&self, virt: u64) -> bool {
        self.translate(virt).is_some()
    }

    /// PML4 entry at `index` (for diagnostics).
    pub fn pml4_entry(&self, index: usize) -> Option<PageTableEntry> {
        if index >= ENTRIES_PER_TABLE {
            return None;
        }
        self.entry(self.pml4, index).ok()
    }

    /// Identity map `[base, base + len)` with `flags`.
    ///
    /// Uses 2 MiB pages where the range allows it and 4 KiB pages at the
    /// edges (or where a huge page would conflict with an existing mapping).
    /// A nonempty range must start on a page boundary. Already mapped pages
    /// are skipped without changing their flags; use
    /// [`AddressSpace::remap_identity_range`] when existing mappings need
    /// updated attributes such as `CACHE_DISABLE`.
    pub fn identity_map_range(
        &mut self,
        base: u64,
        len: u64,
        flags: PageFlags,
    ) -> Result<(), PagingError> {
        if len == 0 {
            return Ok(());
        }
        if base % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let end = base.checked_add(len).ok_or(PagingError::AddressOverflow)?;
        let mut pos = base;
        while pos < end {
            if pos % HUGE_2M == 0 && end - pos >= HUGE_2M && is_canonical(pos) {
                match self.map_2m(pos, pos, flags) {
                    Ok(()) => {
                        pos += HUGE_2M;
                        continue;
                    }
                    Err(PagingError::HugePageConflict) | Err(PagingError::AlreadyMapped) => {}
                    Err(err) => return Err(err),
                }
            }
            if !self.is_mapped(pos) {
                self.map_page(pos, pos, flags)?;
            }
            pos += PAGE_SIZE;
        }
        Ok(())
    }

    /// Identity-map `[base, base + len)` using 4 KiB pages while updating
    /// flags on already mapped pages.
    ///
    /// This is the MMIO-safe counterpart to
    /// [`AddressSpace::identity_map_range`]: missing pages are mapped with
    /// `flags`, existing 4 KiB mappings have their leaf flags replaced, and
    /// existing 2 MiB huge pages are split when a page inside them is
    /// re-protected.
    ///
    /// Returns `Ok(true)` when any existing mapping was changed and therefore
    /// needs TLB invalidation by the caller. Returns `Ok(false)` when all
    /// pages were newly mapped or already had the requested flags.
    pub fn remap_identity_range(
        &mut self,
        base: u64,
        len: u64,
        flags: PageFlags,
    ) -> Result<bool, PagingError> {
        if len == 0 {
            return Ok(false);
        }
        if base % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let end = base.checked_add(len).ok_or(PagingError::AddressOverflow)?;
        let mut changed = false;
        let mut pos = base;
        while pos < end {
            if self.remap_page(pos, pos, flags)? {
                changed = true;
            }
            match pos.checked_add(PAGE_SIZE) {
                Some(next) => pos = next,
                None => break,
            }
        }
        Ok(changed)
    }

    /// Map a 2 MiB huge page. Returns [`PagingError::HugePageConflict`] when
    /// the PD entry is already in use, so callers can fall back to 4 KiB
    /// pages.
    fn map_2m(
        &mut self,
        virt: u64,
        phys: u64,
        flags: PageFlags,
    ) -> Result<(), PagingError> {
        if virt % HUGE_2M != 0 || phys % HUGE_2M != 0 {
            return Err(PagingError::NotAligned);
        }
        validate_virt(virt)?;
        validate_phys(phys)?;
        self.install_leaf(virt, phys, flags | PageFlags::HUGE_PAGE, 2)
    }

    /// Split one present 2 MiB huge entry into a freshly allocated 4 KiB
    /// page table and publish it in place of the huge PD entry.
    ///
    /// The new PT is fully initialized before the PD entry is changed, so an
    /// allocation failure leaves the original huge mapping untouched.
    fn split_2m_table(
        &mut self,
        pd: u64,
        pd_index: usize,
        huge: PageTableEntry,
    ) -> Result<u64, PagingError> {
        let huge_phys = huge.phys_addr();
        if huge_phys % HUGE_2M != 0 {
            return Err(PagingError::HugePageConflict);
        }
        let leaf_flags = PageFlags::from_bits(huge.flags().bits() & !PageFlags::HUGE_PAGE.bits())
            | PageFlags::PRESENT;
        let pt = self.alloc_table()?;
        for index in 0..ENTRIES_PER_TABLE {
            let page_phys = huge_phys + (index as u64) * PAGE_SIZE;
            let slot = match self.entry_ptr(pt, index) {
                Ok(slot) => slot,
                Err(error) => {
                    let _ = self.frames.free_frame(pt);
                    return Err(error);
                }
            };
            // SAFETY: `pt` is a newly allocated private page table owned by
            // this address space and `index` is in bounds.
            unsafe {
                *slot = PageTableEntry::new(page_phys, leaf_flags);
            }
        }
        let parent = match self.entry_ptr(pd, pd_index) {
            Ok(parent) => parent,
            Err(error) => {
                let _ = self.frames.free_frame(pt);
                return Err(error);
            }
        };
        // SAFETY: `parent` is the existing huge PD entry being replaced and
        // every entry of the new PT has been initialized above.
        unsafe {
            *parent = PageTableEntry::new(pt, intermediate_flags(leaf_flags));
        }
        Ok(pt)
    }

    // --- internals -----------------------------------------------------

    fn phys_to_virt(&self, phys: u64) -> Result<u64, PagingError> {
        self.phys_offset.checked_add(phys).ok_or(PagingError::AddressOverflow)
    }

    fn entry_ptr(&self, table: u64, index: usize) -> Result<*mut PageTableEntry, PagingError> {
        debug_assert!(index < ENTRIES_PER_TABLE);
        let virt = self.phys_to_virt(table)?;
        // SAFETY: `table` is a page-table frame owned by this address space
        // and `index` is in bounds; `phys_to_virt` is valid by contract.
        Ok(unsafe { &mut (*(virt as *mut PageTable)).entries[index] as *mut PageTableEntry })
    }

    fn entry(&self, table: u64, index: usize) -> Result<PageTableEntry, PagingError> {
        debug_assert!(index < ENTRIES_PER_TABLE);
        let virt = self.phys_to_virt(table)?;
        // SAFETY: same as `entry_ptr`; the entry is `Copy`.
        Ok(unsafe { (*(virt as *const PageTable)).entries[index] })
    }

    fn clear_entry(&self, table: u64, index: usize) -> Result<(), PagingError> {
        let ptr = self.entry_ptr(table, index)?;
        // SAFETY: entry_ptr returned a valid, uniquely used entry.
        unsafe { *ptr = PageTableEntry::empty() };
        Ok(())
    }

    fn table_is_empty(&self, table: u64) -> bool {
        let Ok(virt) = self.phys_to_virt(table) else {
            return false;
        };
        // SAFETY: `table` is a page-table frame owned by this address space.
        let entries = unsafe { &(*(virt as *const PageTable)).entries };
        entries.iter().all(|entry| !entry.is_present())
    }

    fn alloc_table(&mut self) -> Result<u64, PagingError> {
        let frame = self.frames.alloc_frame().ok_or(PagingError::OutOfFrames)?;
        if frame % PAGE_SIZE != 0 {
            let _ = self.frames.free_frame(frame);
            return Err(PagingError::NotAligned);
        }
        if frame & !PHYS_ADDR_MASK != 0 {
            let _ = self.frames.free_frame(frame);
            return Err(PagingError::InvalidPhysAddr);
        }
        let virt = self.phys_to_virt(frame).inspect_err(|_| {
            let _ = self.frames.free_frame(frame);
        })?;
        // SAFETY: the provider returned an owned 4 KiB frame and the
        // phys_offset contract makes `virt` valid and writable.
        unsafe { core::ptr::write_bytes(virt as *mut PageTable, 0, 1) };
        Ok(frame)
    }
}
