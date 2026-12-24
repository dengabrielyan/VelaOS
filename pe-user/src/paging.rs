//! 4-level x86-64 paging: address decoding, a page-table builder and the
//! user/kernel memory layout used by the PE user-mode selftest.
//!
//! The builder walks (and, when needed, allocates) PML4 -> PDPT -> PD -> PT
//! tables through a [`FrameAllocator`]. The kernel identity-maps physical
//! memory as supervisor-only 2 MiB pages and maps the PE image, the thunk page
//! and the user stack with `U/S = 1` (and `U/S = 1` on every intermediate
//! entry, as the CPU requires).
//!
//! The pure address math and the table walker are covered by host tests.

use core::arch::asm;

/// Size of a 4 KiB page.
pub const PAGE_SIZE: u64 = 4096;

/// Number of entries in a page table.
pub const PAGE_ENTRIES: usize = 512;

/// Mask selecting the physical address bits of a page-table entry.
pub const PHYS_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

// Page-table entry flags.
pub const PRESENT: u64 = 1 << 0;
pub const WRITABLE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
pub const WRITE_THROUGH: u64 = 1 << 3;
pub const CACHE_DISABLE: u64 = 1 << 4;
pub const ACCESSED: u64 = 1 << 5;
pub const DIRTY: u64 = 1 << 6;
pub const HUGE: u64 = 1 << 7;
pub const GLOBAL: u64 = 1 << 8;
pub const NO_EXECUTE: u64 = 1 << 63;

/// Flags for kernel (supervisor-only) mappings.
pub const KERNEL_RW: u64 = PRESENT | WRITABLE;
/// Flags for user-accessible writable mappings.
pub const USER_RW: u64 = PRESENT | WRITABLE | USER;
/// Flags for user-accessible read-only mappings.
pub const USER_RO: u64 = PRESENT | USER;

/// Size covered by one PDPT huge entry (1 GiB).
pub const HUGE_1G: u64 = 1 << 30;
/// Size covered by one PD huge entry (2 MiB).
pub const HUGE_2M: u64 = 1 << 21;

/// First byte of the user address region (PML4 slot 255).
pub const USER_BASE: u64 = 0x0000_7FFF_0000_0000;
/// Exclusive end of the canonical lower half.
pub const USER_TOP: u64 = 0x0000_8000_0000_0000;

// --- address decoding ------------------------------------------------------

/// PML4 (level 4) index of `va`.
pub const fn pml4_index(va: u64) -> usize {
    ((va >> 39) & 0x1FF) as usize
}

/// PDPT (level 3) index of `va`.
pub const fn pdpt_index(va: u64) -> usize {
    ((va >> 30) & 0x1FF) as usize
}

/// PD (level 2) index of `va`.
pub const fn pd_index(va: u64) -> usize {
    ((va >> 21) & 0x1FF) as usize
}

/// PT (level 1) index of `va`.
pub const fn pt_index(va: u64) -> usize {
    ((va >> 12) & 0x1FF) as usize
}

/// Offset inside the 4 KiB page containing `va`.
pub const fn page_offset(va: u64) -> u64 {
    va & (PAGE_SIZE - 1)
}

/// True when `va` is canonical for 48-bit virtual addresses: bits 63..47 are
/// all copies of bit 47.
pub const fn is_canonical(va: u64) -> bool {
    let sign = (va >> 47) & 1;
    let upper = va >> 48;
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xFFFF
    }
}

/// Round `addr` down to a 4 KiB boundary.
pub const fn align_down(addr: u64) -> u64 {
    addr & !(PAGE_SIZE - 1)
}

/// Round `addr` up to a 4 KiB boundary; `None` on overflow.
pub const fn align_up(addr: u64) -> Option<u64> {
    match addr.checked_add(PAGE_SIZE - 1) {
        Some(v) => Some(v & !(PAGE_SIZE - 1)),
        None => None,
    }
}

/// Number of 4 KiB pages needed to cover `len` bytes starting at `start`.
pub const fn pages_for_range(start: u64, len: u64) -> Option<u64> {
    match start.checked_add(len) {
        Some(end) => match align_up(end) {
            Some(end) => Some((end - align_down(start)) / PAGE_SIZE),
            None => None,
        },
        None => None,
    }
}

// --- user memory ranges ----------------------------------------------------

/// A half-open virtual-address range `[start, end)` inside the user region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserRange {
    start: u64,
    end: u64,
}

impl UserRange {
    /// Create a range, rejecting empty, inverted or non-user ranges.
    pub const fn new(start: u64, end: u64) -> Option<Self> {
        if start < end && start >= USER_BASE && end <= USER_TOP {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// First address in the range.
    pub const fn start(&self) -> u64 {
        self.start
    }

    /// One past the last address in the range.
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// Length in bytes.
    pub const fn len(&self) -> u64 {
        self.end - self.start
    }

    /// True when the range is empty. Values built with [`UserRange::new`] are
    /// never empty; the method exists for completeness.
    pub const fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// True when `[addr, addr + len)` lies completely inside this range.
    /// Overflow of `addr + len` is rejected.
    pub const fn contains(&self, addr: u64, len: u64) -> bool {
        let Some(end) = addr.checked_add(len) else {
            return false;
        };
        addr >= self.start && end <= self.end
    }
}

// --- page-table builder ----------------------------------------------------

/// Source of zeroed 4 KiB frames for the page-table builder.
pub trait FrameAllocator {
    /// Allocate one zeroed 4 KiB frame and return the address at which the
    /// kernel can access it (identity-mapped on RustOS).
    fn alloc_frame(&mut self) -> Option<u64>;
}

/// Errors returned by the mapping routines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    /// The frame allocator ran out of memory.
    OutOfFrames,
    /// Virtual or physical address not aligned to the mapping granularity.
    Misaligned,
    /// The virtual address is not canonical.
    NotCanonical,
    /// A page-table entry already maps this address.
    AlreadyMapped,
    /// An existing entry (huge page or different U/S setting) conflicts.
    Conflict,
    /// The address is not mapped yet.
    NotMapped,
}

/// A set of 4-level page tables rooted at one PML4 frame.
pub struct PageTables {
    root: u64,
}

impl PageTables {
    /// Create an empty PML4.
    pub fn new(alloc: &mut dyn FrameAllocator) -> Result<Self, MapError> {
        let root = alloc.alloc_frame().ok_or(MapError::OutOfFrames)?;
        Ok(Self {
            root: root & PHYS_ADDR_MASK,
        })
    }

    /// Physical address of the PML4 (the value to load into `cr3`).
    pub const fn root(&self) -> u64 {
        self.root
    }

    /// Map the 4 KiB page `va` to the 4 KiB frame `pa` with `flags`.
    ///
    /// # Safety
    ///
    /// The frames returned by the allocator must stay valid and exclusively
    /// owned by these page tables for their whole lifetime.
    pub unsafe fn map_page(
        &mut self,
        alloc: &mut dyn FrameAllocator,
        va: u64,
        pa: u64,
        flags: u64,
    ) -> Result<(), MapError> {
        if va & (PAGE_SIZE - 1) != 0 || pa & (PAGE_SIZE - 1) != 0 {
            return Err(MapError::Misaligned);
        }
        if !is_canonical(va) {
            return Err(MapError::NotCanonical);
        }
        let user = flags & USER != 0;
        // SAFETY: `self.root` is a live PML4 frame owned by this builder.
        unsafe {
            let pdpt = next_table(alloc, entry(self.root, pml4_index(va)), user)?;
            let pd = next_table(alloc, entry(pdpt, pdpt_index(va)), user)?;
            let pt = next_table(alloc, entry(pd, pd_index(va)), user)?;
            let pte = entry(pt, pt_index(va));
            if *pte & PRESENT != 0 {
                return Err(MapError::AlreadyMapped);
            }
            *pte = (pa & PHYS_ADDR_MASK) | flags | PRESENT;
        }
        Ok(())
    }

    /// Map the 2 MiB region at `va` to the 2 MiB physical region at `pa`.
    ///
    /// # Safety
    ///
    /// Same contract as [`PageTables::map_page`].
    pub unsafe fn map_2m(
        &mut self,
        alloc: &mut dyn FrameAllocator,
        va: u64,
        pa: u64,
        flags: u64,
    ) -> Result<(), MapError> {
        if va & (HUGE_2M - 1) != 0 || pa & (HUGE_2M - 1) != 0 {
            return Err(MapError::Misaligned);
        }
        if !is_canonical(va) {
            return Err(MapError::NotCanonical);
        }
        let user = flags & USER != 0;
        // SAFETY: `self.root` is a live PML4 frame owned by this builder.
        unsafe {
            let pdpt = next_table(alloc, entry(self.root, pml4_index(va)), user)?;
            let pd = next_table(alloc, entry(pdpt, pdpt_index(va)), user)?;
            let pde = entry(pd, pd_index(va));
            if *pde & PRESENT != 0 {
                return Err(MapError::AlreadyMapped);
            }
            *pde = (pa & PHYS_ADDR_MASK) | flags | PRESENT | HUGE;
        }
        Ok(())
    }

    /// Identity-map `[start, start + len)` with 2 MiB pages and `flags`.
    ///
    /// # Safety
    ///
    /// Same contract as [`PageTables::map_page`].
    pub unsafe fn identity_map_2m(
        &mut self,
        alloc: &mut dyn FrameAllocator,
        start: u64,
        len: u64,
        flags: u64,
    ) -> Result<(), MapError> {
        if len == 0 {
            return Ok(());
        }
        let end = start.checked_add(len).ok_or(MapError::Misaligned)?;
        let mut addr = align_down(start);
        let last = align_down(end - 1);
        while addr <= last {
            // SAFETY: forwarding the caller's contract.
            unsafe { self.map_2m(alloc, addr, addr, flags)? };
            addr += HUGE_2M;
        }
        Ok(())
    }

    /// Translate `va` through these tables. Returns the mapped physical
    /// address (plus the page offset).
    ///
    /// # Safety
    ///
    /// The page-table frames must be readable by the caller.
    pub unsafe fn translate(&self, va: u64) -> Option<u64> {
        // SAFETY: the caller guarantees the tables are readable.
        unsafe {
            let pml4e = *entry(self.root, pml4_index(va));
            if pml4e & PRESENT == 0 {
                return None;
            }
            let pdpte = *entry(pml4e & PHYS_ADDR_MASK, pdpt_index(va));
            if pdpte & PRESENT == 0 {
                return None;
            }
            if pdpte & HUGE != 0 {
                return Some((pdpte & PHYS_ADDR_MASK & !(HUGE_1G - 1)) | (va & (HUGE_1G - 1)));
            }
            let pde = *entry(pdpte & PHYS_ADDR_MASK, pd_index(va));
            if pde & PRESENT == 0 {
                return None;
            }
            if pde & HUGE != 0 {
                return Some((pde & PHYS_ADDR_MASK & !(HUGE_2M - 1)) | (va & (HUGE_2M - 1)));
            }
            let pte = *entry(pde & PHYS_ADDR_MASK, pt_index(va));
            if pte & PRESENT == 0 {
                return None;
            }
            Some((pte & PHYS_ADDR_MASK) | page_offset(va))
        }
    }

    /// Flags of the 4 KiB page table entry mapping `va`.
    ///
    /// # Safety
    ///
    /// The page-table frames must be readable by the caller.
    pub unsafe fn entry_flags(&self, va: u64) -> Option<u64> {
        // SAFETY: the caller guarantees the tables are readable.
        unsafe {
            let pml4e = *entry(self.root, pml4_index(va));
            if pml4e & PRESENT == 0 || pml4e & HUGE != 0 {
                return None;
            }
            let pdpte = *entry(pml4e & PHYS_ADDR_MASK, pdpt_index(va));
            if pdpte & PRESENT == 0 || pdpte & HUGE != 0 {
                return None;
            }
            let pde = *entry(pdpte & PHYS_ADDR_MASK, pd_index(va));
            if pde & PRESENT == 0 || pde & HUGE != 0 {
                return None;
            }
            let pte = *entry(pde & PHYS_ADDR_MASK, pt_index(va));
            if pte & PRESENT == 0 {
                return None;
            }
            Some(pte & !PHYS_ADDR_MASK)
        }
    }

    /// Set and clear flag bits on the 4 KiB page table entry mapping `va`.
    /// `PRESENT` is never changed.
    ///
    /// # Safety
    ///
    /// The page-table frames must be live and exclusively owned by the
    /// caller. Call [`invalidate`] afterwards when changing a live mapping.
    pub unsafe fn set_flags(&self, va: u64, set: u64, clear: u64) -> Result<(), MapError> {
        if !is_canonical(va) {
            return Err(MapError::NotCanonical);
        }
        // SAFETY: the caller guarantees the tables are live.
        unsafe {
            let pml4e = *entry(self.root, pml4_index(va));
            if pml4e & PRESENT == 0 || pml4e & HUGE != 0 {
                return Err(MapError::NotMapped);
            }
            let pdpte = *entry(pml4e & PHYS_ADDR_MASK, pdpt_index(va));
            if pdpte & PRESENT == 0 || pdpte & HUGE != 0 {
                return Err(MapError::NotMapped);
            }
            let pde = *entry(pdpte & PHYS_ADDR_MASK, pd_index(va));
            if pde & PRESENT == 0 {
                return Err(MapError::NotMapped);
            }
            if pde & HUGE != 0 {
                // A 2 MiB page cannot be protected per 4 KiB page.
                return Err(MapError::Conflict);
            }
            let pte = entry(pde & PHYS_ADDR_MASK, pt_index(va));
            if *pte & PRESENT == 0 {
                return Err(MapError::NotMapped);
            }
            // PRESENT is never changed by this operation.
            let set = set & !PRESENT;
            let clear = clear & !PRESENT;
            *pte = (*pte & !clear) | set;
        }
        Ok(())
    }
}

/// Invalidate the TLB entry for `va`.
pub fn invalidate(va: u64) {
    // SAFETY: `invlpg` is a ring 0 instruction with no memory side effects
    // beyond the TLB entry for `va`.
    unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
}

// --- NX support ------------------------------------------------------------

/// `IA32_EFER` model-specific register.
pub const IA32_EFER: u32 = 0xC000_0080;
/// EFER no-execute enable bit.
pub const EFER_NXE: u64 = 1 << 11;

/// Read a model-specific register.
///
/// # Safety
///
/// Ring 0 only; `msr` must be a readable MSR.
pub unsafe fn read_msr(msr: u32) -> u64 {
    let hi: u32;
    let lo: u32;
    // SAFETY: ring 0 executes rdmsr; the caller named a valid MSR.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi,
             options(nomem, nostack, preserves_flags));
    }
    ((hi as u64) << 32) | lo as u64
}

/// Write a model-specific register.
///
/// # Safety
///
/// Ring 0 only; `msr` must be a writable MSR and `value` a valid value.
pub unsafe fn write_msr(msr: u32, value: u64) {
    // SAFETY: ring 0 executes wrmsr; the caller named a valid MSR.
    unsafe {
        asm!("wrmsr",
             in("ecx") msr,
             in("eax") value as u32,
             in("edx") (value >> 32) as u32,
             options(nomem, nostack, preserves_flags));
    }
}

/// True when the CPU implements the no-execute bit (CPUID.80000001H:EDX.NX).
pub fn nx_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        // CPUID is available on every x86_64 CPU.
        let leaf = core::arch::x86_64::__cpuid(0x8000_0001);
        leaf.edx & (1 << 20) != 0
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// Make sure `EFER.NXE` is enabled and report whether NX can be used.
///
/// # Safety
///
/// Ring 0 only. Enabling NXE is safe when the CPU reports NX support; the
/// current page tables must not contain reserved bit 63.
pub unsafe fn ensure_nxe() -> bool {
    if !nx_supported() {
        return false;
    }
    // SAFETY: ring 0 and a CPU with NX support.
    let efer = unsafe { read_msr(IA32_EFER) };
    if efer & EFER_NXE == 0 {
        // SAFETY: NX is supported by the CPU; setting NXE is then legal.
        unsafe { write_msr(IA32_EFER, efer | EFER_NXE) };
    }
    true
}

/// Raw pointer to entry `index` of the table at `table`.
#[inline]
unsafe fn entry(table: u64, index: usize) -> *mut u64 {
    // SAFETY: the caller guarantees `table` points to a full page table and
    // `index < 512`.
    unsafe { (table as *mut u64).add(index) }
}

/// Return the next-level table for `e`, allocating and installing one when
/// the entry is empty.
///
/// # Safety
///
/// `e` must point into a live page table and the allocator must return frames
/// the kernel can write.
unsafe fn next_table(
    alloc: &mut dyn FrameAllocator,
    e: *mut u64,
    user: bool,
) -> Result<u64, MapError> {
    // SAFETY: `e` points into a live page table.
    let value = unsafe { *e };
    if value & PRESENT == 0 {
        let frame = alloc.alloc_frame().ok_or(MapError::OutOfFrames)?;
        let mut flags = PRESENT | WRITABLE;
        if user {
            flags |= USER;
        }
        // SAFETY: `e` is a live entry; the allocator returns a zeroed frame.
        unsafe { *e = (frame & PHYS_ADDR_MASK) | flags };
        Ok(frame & PHYS_ADDR_MASK)
    } else {
        if value & HUGE != 0 {
            return Err(MapError::Conflict);
        }
        if (value & USER != 0) != user {
            return Err(MapError::Conflict);
        }
        Ok(value & PHYS_ADDR_MASK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    use std::vec::Vec;

    struct TestAllocator {
        frames: Vec<*mut u8>,
    }

    impl TestAllocator {
        fn new() -> Self {
            Self { frames: Vec::new() }
        }

        fn layout() -> Layout {
            Layout::from_size_align(PAGE_SIZE as usize, PAGE_SIZE as usize).unwrap()
        }
    }

    impl FrameAllocator for TestAllocator {
        fn alloc_frame(&mut self) -> Option<u64> {
            // SAFETY: valid layout, null-checked below.
            let ptr = unsafe { alloc_zeroed(Self::layout()) };
            if ptr.is_null() {
                return None;
            }
            self.frames.push(ptr);
            Some(ptr as u64)
        }
    }

    impl Drop for TestAllocator {
        fn drop(&mut self) {
            for &ptr in &self.frames {
                // SAFETY: allocated above with the same layout.
                unsafe { dealloc(ptr, Self::layout()) };
            }
        }
    }

    fn entry_at(table: u64, index: usize) -> u64 {
        // SAFETY: the test allocator returns real, zeroed 4 KiB frames.
        unsafe { *(table as *const u64).add(index) }
    }

    #[test]
    fn address_indices() {
        let va = USER_BASE;
        assert_eq!(pml4_index(va), 255);
        assert_eq!(pdpt_index(va), 0x1FC);
        assert_eq!(pd_index(va), 0);
        assert_eq!(pt_index(va), 0);

        assert_eq!(pml4_index(0), 0);
        assert_eq!(pdpt_index(0), 0);
        assert_eq!(pd_index(0), 0);
        assert_eq!(pt_index(0), 0);

        assert_eq!(pml4_index(0xFFFF_8000_0000_0000), 256);
        assert_eq!(pd_index(0x0000_0000_0020_0000), 1);
        assert_eq!(pt_index(0x0000_0000_0000_1000), 1);
        assert_eq!(page_offset(0x1234), 0x234);
    }

    #[test]
    fn canonical_addresses() {
        assert!(is_canonical(0));
        assert!(is_canonical(USER_BASE));
        assert!(is_canonical(0x0000_7FFF_FFFF_FFFF));
        assert!(is_canonical(0xFFFF_8000_0000_0000));
        assert!(is_canonical(0xFFFF_FFFF_FFFF_FFFF));
        assert!(!is_canonical(0x0000_8000_0000_0000));
        assert!(!is_canonical(0x0001_0000_0000_0000));
        assert!(!is_canonical(0xFFFF_7FFF_FFFF_FFFF));
    }

    #[test]
    fn alignment_helpers() {
        assert_eq!(align_down(0x1234), 0x1000);
        assert_eq!(align_up(0x1234), Some(0x2000));
        assert_eq!(align_up(0x2000), Some(0x2000));
        assert_eq!(align_up(u64::MAX), None);
        assert_eq!(pages_for_range(0x1000, 0x1000), Some(1));
        assert_eq!(pages_for_range(0x1001, 0x1000), Some(2));
        assert_eq!(pages_for_range(0, 0), Some(0));
        assert_eq!(pages_for_range(u64::MAX, 2), None);
    }

    #[test]
    fn user_range_validation() {
        let range = UserRange::new(USER_BASE, USER_BASE + 0x1000).unwrap();
        assert!(range.contains(USER_BASE, 0));
        assert!(range.contains(USER_BASE, 0x1000));
        assert!(range.contains(USER_BASE + 0xFFF, 1));
        assert!(!range.contains(USER_BASE, 0x1001));
        assert!(!range.contains(USER_BASE - 1, 1));
        assert!(!range.contains(USER_BASE + 0x1000, 1));
        assert!(!range.contains(u64::MAX, 2));
        assert!(UserRange::new(0, 0x1000).is_none()); // outside the user region
        assert!(UserRange::new(0x2000, 0x1000).is_none()); // inverted
        assert!(UserRange::new(USER_TOP, USER_TOP).is_none());
        assert!(UserRange::new(USER_TOP - 0x1000, USER_TOP).is_some());
    }

    #[test]
    fn identity_map_walks_all_levels() {
        let mut alloc = TestAllocator::new();
        let mut tables = PageTables::new(&mut alloc).unwrap();
        // SAFETY: the test allocator provides valid frames.
        unsafe {
            tables
                .identity_map_2m(&mut alloc, 0, 4 * 1024 * 1024, KERNEL_RW)
                .unwrap();
        }
        let root = tables.root();
        let pml4e = entry_at(root, 0);
        assert_eq!(pml4e & PRESENT, PRESENT);
        assert_eq!(pml4e & USER, 0);
        let pdpt = pml4e & PHYS_ADDR_MASK;
        let pdpte = entry_at(pdpt, 0);
        assert_eq!(pdpte & PRESENT, PRESENT);
        assert_eq!(pdpte & USER, 0);
        let pd = pdpte & PHYS_ADDR_MASK;
        assert_eq!(entry_at(pd, 0) & PHYS_ADDR_MASK, 0);
        assert_eq!(entry_at(pd, 0) & HUGE, HUGE);
        assert_eq!(entry_at(pd, 1) & PHYS_ADDR_MASK, HUGE_2M);
        // SAFETY: the tables are valid.
        assert_eq!(unsafe { tables.translate(0x1234) }, Some(0x1234));
        // SAFETY: the tables are valid.
        assert_eq!(
            unsafe { tables.translate(HUGE_2M + 0x10) },
            Some(HUGE_2M + 0x10)
        );
    }

    #[test]
    fn user_mapping_sets_user_bit_on_every_level() {
        let mut alloc = TestAllocator::new();
        let mut tables = PageTables::new(&mut alloc).unwrap();
        // SAFETY: the test allocator provides valid frames.
        unsafe {
            tables
                .map_page(&mut alloc, USER_BASE, 0x2000, USER_RW)
                .unwrap();
        }
        let root = tables.root();
        let pml4e = entry_at(root, pml4_index(USER_BASE));
        assert_eq!(pml4e & USER, USER);
        let pdpte = entry_at(pml4e & PHYS_ADDR_MASK, pdpt_index(USER_BASE));
        assert_eq!(pdpte & USER, USER);
        let pde = entry_at(pdpte & PHYS_ADDR_MASK, pd_index(USER_BASE));
        assert_eq!(pde & USER, USER);
        let pte = entry_at(pde & PHYS_ADDR_MASK, pt_index(USER_BASE));
        assert_eq!(pte & PHYS_ADDR_MASK, 0x2000);
        assert_eq!(pte & USER, USER);
        assert_eq!(pte & WRITABLE, WRITABLE);
        // SAFETY: the tables are valid.
        assert_eq!(
            unsafe { tables.translate(USER_BASE + 0x42) },
            Some(0x2042)
        );
    }

    #[test]
    fn set_flags_protects_a_user_page() {
        let mut alloc = TestAllocator::new();
        let mut tables = PageTables::new(&mut alloc).unwrap();
        // SAFETY: the test allocator provides valid frames.
        unsafe {
            tables
                .map_page(&mut alloc, USER_BASE, 0x2000, USER_RW)
                .unwrap();
            // Make it read-only and non-executable.
            tables
                .set_flags(USER_BASE, NO_EXECUTE, WRITABLE)
                .unwrap();
            let flags = tables.entry_flags(USER_BASE).unwrap();
            assert_eq!(flags & WRITABLE, 0);
            assert_eq!(flags & NO_EXECUTE, NO_EXECUTE);
            assert_eq!(flags & USER, USER);
            assert_eq!(flags & PRESENT, PRESENT);
            // Clearing NX again works.
            tables.set_flags(USER_BASE, 0, NO_EXECUTE).unwrap();
            assert_eq!(tables.entry_flags(USER_BASE).unwrap() & NO_EXECUTE, 0);
            // Unmapped addresses are reported, not silently ignored.
            assert_eq!(
                tables.set_flags(USER_BASE + 0x1000, 0, WRITABLE),
                Err(MapError::NotMapped)
            );
        }
    }

    #[test]
    fn rejects_double_map_and_usr_conflicts() {
        let mut alloc = TestAllocator::new();
        let mut tables = PageTables::new(&mut alloc).unwrap();
        // SAFETY: the test allocator provides valid frames.
        unsafe {
            tables
                .map_page(&mut alloc, USER_BASE, 0x2000, USER_RW)
                .unwrap();
            assert_eq!(
                tables.map_page(&mut alloc, USER_BASE, 0x3000, USER_RW),
                Err(MapError::AlreadyMapped)
            );
            // The PML4 slot is already user-accessible: a supervisor mapping
            // through it must be refused rather than silently downgraded.
            assert_eq!(
                tables.map_page(&mut alloc, USER_BASE + 0x2000, 0x4000, KERNEL_RW),
                Err(MapError::Conflict)
            );
            // Misaligned and non-canonical addresses are rejected.
            assert_eq!(
                tables.map_page(&mut alloc, USER_BASE + 1, 0x4000, USER_RW),
                Err(MapError::Misaligned)
            );
            assert_eq!(
                tables.map_page(&mut alloc, 0x0000_8000_0000_0000, 0x4000, USER_RW),
                Err(MapError::NotCanonical)
            );
        }
    }

    #[test]
    fn kernel_mapping_is_supervisor_only() {
        let mut alloc = TestAllocator::new();
        let mut tables = PageTables::new(&mut alloc).unwrap();
        // SAFETY: the test allocator provides valid frames.
        unsafe {
            tables.map_page(&mut alloc, 0x1000, 0x1000, KERNEL_RW).unwrap();
        }
        let root = tables.root();
        let pml4e = entry_at(root, 0);
        let pdpte = entry_at(pml4e & PHYS_ADDR_MASK, 0);
        let pde = entry_at(pdpte & PHYS_ADDR_MASK, 0);
        let pte = entry_at(pde & PHYS_ADDR_MASK, 1);
        assert_eq!(pte & USER, 0);
        assert_eq!(pte & PRESENT, PRESENT);
    }
}
