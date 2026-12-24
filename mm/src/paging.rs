//! x86_64 4-level paging.
//!
//! [`AddressSpace`] owns the physical frames that make up its page tables.
//! Tables are obtained through the [`FrameProvider`] trait, which
//! [`crate::FrameAllocator`] implements, so an address space can be built on
//! top of the physical frame allocator or on a test double.
//!
//! Page-table frames are stored in *physical* memory. The address space
//! accesses them through a constant `phys_offset`: `0` means physical memory
//! is identity mapped (true in UEFI before and after ExitBootServices as long
//! as the identity map is kept, and in host tests). A kernel that maps
//! physical memory at a higher-half window uses
//! [`AddressSpace::new_with_phys_offset`].

use core::fmt;
use core::ops::{BitOr, BitOrAssign};

use crate::error::MmError;
use crate::frame::{FrameAllocator, PAGE_SIZE};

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

/// Source of 4 KiB physical frames for page tables.
///
/// Implementations must return 4 KiB aligned, writable, zeroable frames and
/// must not hand out the same frame twice. [`FrameAllocator`] implements
/// this trait; so does `&mut T` for any `T: FrameProvider`.
pub trait FrameProvider {
    /// Allocate one 4 KiB frame, returning its physical address.
    fn alloc_frame(&mut self) -> Option<u64>;

    /// Release a frame previously returned by [`FrameProvider::alloc_frame`].
    fn free_frame(&mut self, frame: u64) -> Result<(), MmError>;
}

impl<T: FrameProvider + ?Sized> FrameProvider for &mut T {
    fn alloc_frame(&mut self) -> Option<u64> {
        (**self).alloc_frame()
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), MmError> {
        (**self).free_frame(frame)
    }
}

impl FrameProvider for FrameAllocator<'_> {
    fn alloc_frame(&mut self) -> Option<u64> {
        FrameAllocator::alloc_frame(self)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), MmError> {
        FrameAllocator::free_frame(self, frame)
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

    /// Return these flags with [`PageFlags::USER`] added.
    pub const fn user(self) -> Self {
        self.union(Self::USER)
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
    ///
    /// Address bits outside [`PHYS_ADDR_MASK`] are dropped; callers that
    /// accept untrusted addresses validate them first.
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
        Self {
            entries: [PageTableEntry::empty(); ENTRIES_PER_TABLE],
        }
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
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xFFFF
    }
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

fn validate_virt(virt: u64) -> Result<(), MmError> {
    if virt % PAGE_SIZE != 0 {
        return Err(MmError::NotAligned);
    }
    if !is_canonical(virt) {
        return Err(MmError::NonCanonical);
    }
    Ok(())
}

fn validate_phys(phys: u64) -> Result<(), MmError> {
    if phys % PAGE_SIZE != 0 {
        return Err(MmError::NotAligned);
    }
    if phys & !PHYS_ADDR_MASK != 0 {
        return Err(MmError::InvalidPhysAddr);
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
    /// This constructor assumes physical memory is identity mapped in the
    /// currently active address space (true for UEFI and for host tests).
    pub fn new(frames: F) -> Result<Self, MmError> {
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
    pub unsafe fn new_with_phys_offset(frames: F, phys_offset: u64) -> Result<Self, MmError> {
        Self::new_inner(frames, phys_offset)
    }

    fn new_inner(frames: F, phys_offset: u64) -> Result<Self, MmError> {
        let mut space = Self {
            pml4: 0,
            frames,
            phys_offset,
        };
        let pml4 = space.alloc_table()?;
        space.pml4 = pml4;
        Ok(space)
    }

    /// Physical address of this address space's PML4 (the value loaded into
    /// CR3).
    pub fn pml4_phys(&self) -> u64 {
        self.pml4
    }

    /// Borrow the frame provider (e.g. to allocate data frames or read frame
    /// statistics).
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
    /// added automatically; `PageFlags::USER` is propagated to every level
    /// (x86 requires it on the whole path).
    ///
    /// # Errors
    ///
    /// * [`MmError::NotAligned`] / [`MmError::NonCanonical`] /
    ///   [`MmError::InvalidPhysAddr`] for invalid addresses,
    /// * [`MmError::AlreadyMapped`] if the page already has a mapping,
    /// * [`MmError::HugePageConflict`] if a huge page already covers it,
    /// * [`MmError::OutOfFrames`] if a table cannot be allocated.
    pub fn map_page(&mut self, virt: u64, phys: u64, flags: PageFlags) -> Result<(), MmError> {
        validate_virt(virt)?;
        validate_phys(phys)?;
        let idx = indices(virt);
        let mid = intermediate_flags(flags);

        let e3 = unsafe { &mut *self.entry_ptr(self.pml4, idx[0])? };
        let pdpt = self.child_table(e3, mid)?;
        let e2 = unsafe { &mut *self.entry_ptr(pdpt, idx[1])? };
        let pd = self.child_table(e2, mid)?;
        let e1 = unsafe { &mut *self.entry_ptr(pd, idx[2])? };
        let pt = self.child_table(e1, mid)?;
        let leaf = unsafe { &mut *self.entry_ptr(pt, idx[3])? };
        if leaf.is_present() {
            return Err(MmError::AlreadyMapped);
        }
        *leaf = PageTableEntry::new(phys, flags | PageFlags::PRESENT);
        Ok(())
    }

    /// Remove the 4 KiB mapping at `virt`, returning the physical frame that
    /// was mapped.
    ///
    /// Empty intermediate tables are returned to the frame provider. The TLB
    /// is **not** flushed: call [`AddressSpace::flush_tlb_page`] (or reload
    /// CR3) before relying on the removal.
    pub fn unmap_page(&mut self, virt: u64) -> Result<u64, MmError> {
        validate_virt(virt)?;
        let idx = indices(virt);

        let e3 = self.entry(self.pml4, idx[0])?;
        if !e3.is_present() {
            return Err(MmError::NotMapped);
        }
        if e3.is_huge() {
            return Err(MmError::HugePageConflict);
        }
        let pdpt = e3.phys_addr();
        let e2 = self.entry(pdpt, idx[1])?;
        if !e2.is_present() {
            return Err(MmError::NotMapped);
        }
        if e2.is_huge() {
            return Err(MmError::HugePageConflict);
        }
        let pd = e2.phys_addr();
        let e1 = self.entry(pd, idx[2])?;
        if !e1.is_present() {
            return Err(MmError::NotMapped);
        }
        if e1.is_huge() {
            return Err(MmError::HugePageConflict);
        }
        let pt = e1.phys_addr();
        let phys = {
            let leaf = unsafe { &mut *self.entry_ptr(pt, idx[3])? };
            if !leaf.is_present() {
                return Err(MmError::NotMapped);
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
        Some(Translation {
            phys: e0.phys_addr() + (virt % PAGE_SIZE),
            flags: e0.flags(),
        })
    }

    /// Whether `virt` has a mapping.
    pub fn is_mapped(&self, virt: u64) -> bool {
        self.translate(virt).is_some()
    }

    /// Identity map `[base, base + len)` with `flags`.
    ///
    /// Uses 2 MiB pages where the range allows it and 4 KiB pages at the
    /// edges (or where a huge page would conflict with an existing mapping).
    /// Already mapped pages are skipped, so overlapping calls are harmless.
    ///
    /// This is what a boot stub uses to keep the code, stack, firmware data
    /// and device MMIO reachable after switching CR3.
    pub fn identity_map_range(
        &mut self,
        base: u64,
        len: u64,
        flags: PageFlags,
    ) -> Result<(), MmError> {
        if len == 0 {
            return Ok(());
        }
        let end = base.checked_add(len).ok_or(MmError::AddressOverflow)?;
        let mut pos = base;
        while pos < end {
            if pos % HUGE_2M == 0 && end - pos >= HUGE_2M && is_canonical(pos) {
                match self.map_2m(pos, pos, flags) {
                    Ok(()) => {
                        pos += HUGE_2M;
                        continue;
                    }
                    Err(MmError::HugePageConflict) | Err(MmError::AlreadyMapped) => {}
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

    /// Load this address space's PML4 into CR3.
    ///
    /// # Safety
    ///
    /// The new address space must map the code, stack and data that continue
    /// executing after the switch, and the caller must run in ring 0.
    #[cfg(target_arch = "x86_64")]
    pub unsafe fn switch_to(&self) {
        // SAFETY: forwarded from the caller.
        unsafe { crate::x86_64::write_cr3(self.pml4) }
    }

    /// Invalidate the TLB entry for one page of this address space.
    ///
    /// # Safety
    ///
    /// Requires ring 0.
    #[cfg(target_arch = "x86_64")]
    pub unsafe fn flush_tlb_page(&self, virt: u64) {
        // SAFETY: forwarded from the caller.
        unsafe { crate::x86_64::invlpg(virt) }
    }

    /// Map a 2 MiB huge page. Returns [`MmError::HugePageConflict`] when the
    /// PD entry is already in use, so callers can fall back to 4 KiB pages.
    fn map_2m(&mut self, virt: u64, phys: u64, flags: PageFlags) -> Result<(), MmError> {
        if virt % HUGE_2M != 0 || phys % HUGE_2M != 0 {
            return Err(MmError::NotAligned);
        }
        validate_virt(virt)?;
        validate_phys(phys)?;
        let idx = indices(virt);
        let mid = intermediate_flags(flags);

        let e3 = unsafe { &mut *self.entry_ptr(self.pml4, idx[0])? };
        let pdpt = self.child_table(e3, mid)?;
        let e2 = unsafe { &mut *self.entry_ptr(pdpt, idx[1])? };
        let pd = self.child_table(e2, mid)?;
        let e1 = unsafe { &mut *self.entry_ptr(pd, idx[2])? };
        if e1.is_present() {
            return Err(MmError::HugePageConflict);
        }
        *e1 = PageTableEntry::new(
            phys,
            flags | PageFlags::PRESENT | PageFlags::HUGE_PAGE,
        );
        Ok(())
    }

    // --- internals -----------------------------------------------------

    fn phys_to_virt(&self, phys: u64) -> Result<u64, MmError> {
        self.phys_offset
            .checked_add(phys)
            .ok_or(MmError::AddressOverflow)
    }

    fn entry_ptr(&self, table: u64, index: usize) -> Result<*mut PageTableEntry, MmError> {
        debug_assert!(index < ENTRIES_PER_TABLE);
        let virt = self.phys_to_virt(table)?;
        // SAFETY: `table` is a page-table frame owned by this address space
        // and `index` is in bounds; `phys_to_virt` is valid by contract.
        Ok(unsafe { &mut (*(virt as *mut PageTable)).entries[index] as *mut PageTableEntry })
    }

    fn entry(&self, table: u64, index: usize) -> Result<PageTableEntry, MmError> {
        debug_assert!(index < ENTRIES_PER_TABLE);
        let virt = self.phys_to_virt(table)?;
        // SAFETY: same as `entry_ptr`; the entry is `Copy`.
        Ok(unsafe { (*(virt as *const PageTable)).entries[index] })
    }

    fn clear_entry(&self, table: u64, index: usize) -> Result<(), MmError> {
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

    fn alloc_table(&mut self) -> Result<u64, MmError> {
        let frame = self.frames.alloc_frame().ok_or(MmError::OutOfFrames)?;
        if frame % PAGE_SIZE != 0 {
            let _ = self.frames.free_frame(frame);
            return Err(MmError::NotAligned);
        }
        if frame & !PHYS_ADDR_MASK != 0 {
            let _ = self.frames.free_frame(frame);
            return Err(MmError::InvalidPhysAddr);
        }
        let virt = self.phys_to_virt(frame)?;
        // SAFETY: the provider returned an owned 4 KiB frame and the
        // phys_offset contract makes `virt` valid and writable.
        unsafe { core::ptr::write_bytes(virt as *mut PageTable, 0, 1) };
        Ok(frame)
    }

    fn child_table(
        &mut self,
        entry: &mut PageTableEntry,
        flags: PageFlags,
    ) -> Result<u64, MmError> {
        if entry.is_present() {
            if entry.is_huge() {
                return Err(MmError::HugePageConflict);
            }
            return Ok(entry.phys_addr());
        }
        let frame = self.alloc_table()?;
        *entry = PageTableEntry::new(frame, flags | PageFlags::PRESENT);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(4096))]
    struct AlignedPage([u8; TABLE_BYTES]);

    struct TestProvider {
        pages: std::vec::Vec<std::boxed::Box<AlignedPage>>,
        freed: std::vec::Vec<u64>,
        capacity: usize,
    }

    impl TestProvider {
        fn new(capacity: usize) -> Self {
            Self {
                pages: std::vec::Vec::new(),
                freed: std::vec::Vec::new(),
                capacity,
            }
        }

        fn allocated(&self) -> usize {
            self.pages.len()
        }

        fn live(&self) -> usize {
            self.pages.len() - self.freed.len()
        }

        fn freed(&self) -> &[u64] {
            &self.freed
        }
    }

    impl FrameProvider for TestProvider {
        fn alloc_frame(&mut self) -> Option<u64> {
            if self.pages.len() >= self.capacity {
                return None;
            }
            let page = std::boxed::Box::new(AlignedPage([0; TABLE_BYTES]));
            let addr = page.0.as_ptr() as u64;
            self.pages.push(page);
            Some(addr)
        }

        fn free_frame(&mut self, frame: u64) -> Result<(), MmError> {
            if frame % PAGE_SIZE != 0 {
                return Err(MmError::NotAligned);
            }
            if !self
                .pages
                .iter()
                .any(|page| page.0.as_ptr() as u64 == frame)
            {
                return Err(MmError::OutOfRange);
            }
            if self.freed.contains(&frame) {
                return Err(MmError::DoubleFree);
            }
            self.freed.push(frame);
            Ok(())
        }
    }

    fn new_space(capacity: usize) -> AddressSpace<TestProvider> {
        AddressSpace::new(TestProvider::new(capacity)).unwrap()
    }

    fn entry_at(space: &AddressSpace<TestProvider>, level: usize, virt: u64) -> PageTableEntry {
        let idx = indices(virt);
        let mut table = space.pml4_phys();
        for index in idx.iter().take(level) {
            // SAFETY: on the host physical addresses are ordinary pointers
            // and every table was allocated by the provider.
            let entry = unsafe { (*(table as *const PageTable)).entries[*index] };
            assert!(entry.is_present());
            table = entry.phys_addr();
        }
        // SAFETY: as above.
        unsafe { (*(table as *const PageTable)).entries[idx[level]] }
    }

    #[test]
    fn canonical_address_rules() {
        assert!(is_canonical(0));
        assert!(is_canonical(0x0000_7FFF_FFFF_FFFF));
        assert!(is_canonical(0x0000_0000_0000_1000));
        assert!(is_canonical(0xFFFF_8000_0000_0000));
        assert!(is_canonical(0xFFFF_FFFF_FFFF_FFFF));
        assert!(!is_canonical(0x0000_8000_0000_0000));
        assert!(!is_canonical(0x0000_9000_0000_0000));
        assert!(!is_canonical(0xFFFF_7FFF_FFFF_FFFF));
        assert_eq!(indices(0)[0], 0);
        assert_eq!(indices(0xFFFF_8000_0000_0000)[0], 256);
        assert_eq!(indices(0x0000_7FFF_FFFF_F000)[2], 511);
    }

    #[test]
    fn new_address_space() {
        let space = new_space(16);
        assert_eq!(space.pml4_phys() % PAGE_SIZE, 0);
        assert!(space.translate(0x1000).is_none());
        assert_eq!(space.frames().allocated(), 1);
    }

    #[test]
    fn map_translate_unmap() {
        let mut space = new_space(16);
        space
            .map_page(
                0x1000,
                0x2000,
                PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
            )
            .unwrap();
        let translation = space.translate_full(0x1000).unwrap();
        assert_eq!(translation.phys, 0x2000);
        assert!(translation.flags.contains(PageFlags::PRESENT));
        assert!(translation.flags.contains(PageFlags::WRITABLE));
        assert!(translation.flags.contains(PageFlags::NO_EXECUTE));
        assert!(!translation.flags.contains(PageFlags::USER));
        assert_eq!(space.translate(0x1234), Some(0x2234));

        assert_eq!(space.unmap_page(0x1000).unwrap(), 0x2000);
        assert!(space.translate(0x1000).is_none());
        assert_eq!(space.unmap_page(0x1000), Err(MmError::NotMapped));
    }

    #[test]
    fn duplicate_mapping_is_rejected() {
        let mut space = new_space(16);
        space.map_page(0x1000, 0x2000, PageFlags::WRITABLE).unwrap();
        assert_eq!(
            space.map_page(0x1000, 0x3000, PageFlags::WRITABLE),
            Err(MmError::AlreadyMapped)
        );
        assert_eq!(space.translate(0x1000), Some(0x2000));
    }

    #[test]
    fn invalid_addresses() {
        let mut space = new_space(16);
        assert_eq!(
            space.map_page(0x1001, 0x2000, PageFlags::WRITABLE),
            Err(MmError::NotAligned)
        );
        assert_eq!(
            space.map_page(0x1000, 0x2001, PageFlags::WRITABLE),
            Err(MmError::NotAligned)
        );
        assert_eq!(
            space.map_page(0x0000_8000_0000_0000, 0x2000, PageFlags::WRITABLE),
            Err(MmError::NonCanonical)
        );
        assert!(space.translate(0x0000_8000_0000_0000).is_none());
        assert_eq!(space.unmap_page(0x0000_8000_0000_0000), Err(MmError::NonCanonical));
    }

    #[test]
    fn user_flag_propagates_to_all_levels() {
        let mut space = new_space(16);
        let virt = 0xFFFF_8000_1234_5000;
        space
            .map_page(virt, 0x3000, PageFlags::WRITABLE | PageFlags::USER)
            .unwrap();
        assert_eq!(space.translate(virt), Some(0x3000));
        for level in 0..4 {
            let entry = entry_at(&space, level, virt);
            assert!(entry.is_present(), "level {level}");
            assert!(entry.is_user(), "level {level}");
        }
        assert!(entry_at(&space, 3, virt).is_writable());
        // Intermediate levels are always writable but never NX.
        for level in 0..3 {
            assert!(entry_at(&space, level, virt).is_writable());
            assert!(!entry_at(&space, level, virt).is_no_execute());
        }
    }

    #[test]
    fn read_only_leaf_keeps_writable_intermediates() {
        let mut space = new_space(16);
        let virt = 0xFFFF_8000_0000_2000;
        space.map_page(virt, 0x7000, PageFlags::NONE).unwrap();
        assert!(!entry_at(&space, 3, virt).is_writable());
        assert!(entry_at(&space, 0, virt).is_writable());
        assert!(entry_at(&space, 1, virt).is_writable());
        assert!(entry_at(&space, 2, virt).is_writable());
    }

    #[test]
    fn nx_bit_roundtrip() {
        let mut space = new_space(16);
        space
            .map_page(0x4000, 0x8000, PageFlags::WRITABLE | PageFlags::NO_EXECUTE)
            .unwrap();
        assert!(space.translate_full(0x4000).unwrap().flags.contains(PageFlags::NO_EXECUTE));
        assert_eq!(
            PageTableEntry::new(0x8000, PageFlags::NO_EXECUTE).bits() >> 63,
            1
        );
    }

    #[test]
    fn identity_map_uses_huge_pages() {
        let mut space = new_space(16);
        space
            .identity_map_range(0, 4 * HUGE_2M, PageFlags::WRITABLE)
            .unwrap();
        for addr in [0, 0xFFF, 0x1000, 0x1F_FFFF, HUGE_2M, 0x3F_F000] {
            assert_eq!(space.translate(addr), Some(addr), "{addr:#x}");
        }
        assert!(space.translate(4 * HUGE_2M).is_none());
        // PML4 + one PDPT + one PD, no page tables.
        assert_eq!(space.frames().allocated(), 3);
    }

    #[test]
    fn identity_map_unaligned_edges() {
        let mut space = new_space(64);
        space
            .identity_map_range(0x1000, 0x3000, PageFlags::WRITABLE)
            .unwrap();
        assert_eq!(space.translate(0x1000), Some(0x1000));
        assert_eq!(space.translate(0x3FFF), Some(0x3FFF));
        assert!(space.translate(0x4000).is_none());
        assert!(space.translate(0x0FFF).is_none());
    }

    #[test]
    fn identity_map_is_idempotent() {
        let mut space = new_space(64);
        space
            .identity_map_range(0, 3 * PAGE_SIZE, PageFlags::WRITABLE)
            .unwrap();
        space
            .identity_map_range(0x1000, 2 * PAGE_SIZE, PageFlags::WRITABLE)
            .unwrap();
        for addr in [0, 0x1000, 0x2000] {
            assert_eq!(space.translate(addr), Some(addr));
        }
    }

    #[test]
    fn huge_page_conflicts() {
        let mut space = new_space(16);
        space
            .identity_map_range(0, HUGE_2M, PageFlags::WRITABLE)
            .unwrap();
        assert_eq!(
            space.map_page(0x1000, 0x9000, PageFlags::WRITABLE),
            Err(MmError::HugePageConflict)
        );
        assert_eq!(space.unmap_page(0x1000), Err(MmError::HugePageConflict));
    }

    #[test]
    fn unmap_reclaims_empty_tables() {
        let mut space = new_space(16);
        let baseline = space.frames().allocated();
        let virt = 0xFFFF_8000_0000_1000;
        space.map_page(virt, 0x5000, PageFlags::WRITABLE).unwrap();
        assert_eq!(space.frames().allocated(), baseline + 3);
        space.unmap_page(virt).unwrap();
        assert_eq!(space.frames().freed().len(), 3);
        assert_eq!(space.frames().live(), 1);
        assert_eq!(space.frames().allocated(), baseline + 3);
        assert!(space.translate(virt).is_none());
    }

    #[test]
    fn out_of_frames() {
        let result = AddressSpace::new(TestProvider::new(0));
        assert!(matches!(result, Err(MmError::OutOfFrames)));
    }

    #[test]
    fn table_geometry() {
        assert_eq!(core::mem::size_of::<PageTable>(), TABLE_BYTES);
        assert_eq!(core::mem::align_of::<PageTable>(), TABLE_BYTES);
        assert_eq!(core::mem::size_of::<PageTableEntry>(), 8);
    }
}
