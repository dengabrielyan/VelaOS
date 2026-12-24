//! Minimal 4-level paging for the selftest host harness.
//!
//! This is the *host's* page-table implementation: the selftest builds one
//! PML4, identity-maps physical memory as supervisor 2 MiB pages and maps the
//! PE's user pages into PML4 slot 255. `rustos-pe-kernel` never sees the
//! tables; it only calls the host trait.
//!
//! Adapted from the sibling `pe-user` selftest kernel.

use core::arch::asm;

/// Size of a 4 KiB page.
pub const PAGE_SIZE: u64 = 4096;

/// Mask selecting the physical address bits of a page-table entry.
pub const PHYS_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Present entry.
pub const PRESENT: u64 = 1 << 0;
/// Writable entry.
pub const WRITABLE: u64 = 1 << 1;
/// User-accessible entry.
pub const USER: u64 = 1 << 2;
/// Huge-page entry.
pub const HUGE: u64 = 1 << 7;
/// No-execute entry.
pub const NO_EXECUTE: u64 = 1 << 63;

/// Flags for kernel (supervisor-only) writable mappings.
pub const KERNEL_RW: u64 = PRESENT | WRITABLE;

const HUGE_2M: u64 = 1 << 21;

fn pml4_index(va: u64) -> usize {
    ((va >> 39) & 0x1FF) as usize
}

fn pdpt_index(va: u64) -> usize {
    ((va >> 30) & 0x1FF) as usize
}

fn pd_index(va: u64) -> usize {
    ((va >> 21) & 0x1FF) as usize
}

fn pt_index(va: u64) -> usize {
    ((va >> 12) & 0x1FF) as usize
}

fn is_canonical(va: u64) -> bool {
    let sign = (va >> 47) & 1;
    let upper = va >> 48;
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xFFFF
    }
}

/// Source of zeroed 4 KiB frames.
pub trait FrameAllocator {
    /// Allocate one zeroed 4 KiB frame, returning a kernel-accessible address.
    fn alloc_frame(&mut self) -> Option<u64>;
}

/// Bump allocator over a contiguous, zeroed UEFI allocation.
pub struct BumpAllocator {
    next: u64,
    end: u64,
}

impl BumpAllocator {
    /// Allocate frames from `[start, end)`, which must be zeroed.
    pub const fn new(start: u64, end: u64) -> Self {
        Self { next: start, end }
    }
}

impl FrameAllocator for BumpAllocator {
    fn alloc_frame(&mut self) -> Option<u64> {
        if self.next.checked_add(PAGE_SIZE)? > self.end {
            return None;
        }
        let frame = self.next;
        self.next += PAGE_SIZE;
        Some(frame)
    }
}

/// Errors from the mapping routines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    /// The frame allocator ran out of memory.
    OutOfFrames,
    /// Virtual or physical address not aligned.
    Misaligned,
    /// The virtual address is not canonical.
    NotCanonical,
    /// A page-table entry already maps this address.
    AlreadyMapped,
    /// An existing entry conflicts (huge page or different U/S setting).
    Conflict,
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

    /// Physical address of the PML4 (the value loaded into `cr3`).
    pub const fn root(&self) -> u64 {
        self.root
    }

    /// Map the 4 KiB page `va` to the frame `pa` with `flags`.
    ///
    /// # Safety
    ///
    /// Frames from the allocator must stay valid and exclusively owned by
    /// these tables.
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
        // SAFETY: the root is a live PML4 owned by this builder.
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

    /// Identity-map `[start, start + len)` with 2 MiB pages.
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
        let mut addr = start & !(HUGE_2M - 1);
        let last = (end - 1) & !(HUGE_2M - 1);
        while addr <= last {
            if addr & (HUGE_2M - 1) != 0 {
                return Err(MapError::Misaligned);
            }
            let user = flags & USER != 0;
            // SAFETY: the root is a live PML4 owned by this builder.
            unsafe {
                let pdpt = next_table(alloc, entry(self.root, pml4_index(addr)), user)?;
                let pd = next_table(alloc, entry(pdpt, pdpt_index(addr)), user)?;
                let pde = entry(pd, pd_index(addr));
                if *pde & PRESENT != 0 {
                    return Err(MapError::AlreadyMapped);
                }
                *pde = (addr & PHYS_ADDR_MASK) | flags | PRESENT | HUGE;
            }
            addr += HUGE_2M;
        }
        Ok(())
    }

    /// Translate `va` through these tables (2 MiB and 4 KiB pages).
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
            Some((pte & PHYS_ADDR_MASK) | (va & (PAGE_SIZE - 1)))
        }
    }
}

/// Invalidate the TLB entry for `va`.
pub fn invalidate(va: u64) {
    // SAFETY: ring 0 instruction with no side effects beyond the TLB entry.
    unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
}

/// Read `cr4`.
pub fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: reading cr4 is allowed in ring 0.
    unsafe { asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Write `cr4`.
///
/// # Safety
///
/// Ring 0; `value` must keep every bit the CPU requires for the current mode.
pub unsafe fn write_cr4(value: u64) {
    // SAFETY: forwarded to the caller.
    unsafe { asm!("mov cr4, {}", in(reg) value, options(nomem, nostack, preserves_flags)) };
}

/// Read `cr3`.
pub fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading cr3 is allowed in ring 0.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Write `cr3`.
///
/// # Safety
///
/// Ring 0; `value` must be a valid page-table root (or the current one).
pub unsafe fn write_cr3(value: u64) {
    // SAFETY: forwarded to the caller.
    unsafe { asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags)) };
}

/// `IA32_EFER`.
pub const IA32_EFER: u32 = 0xC000_0080;
/// `EFER.NXE` (no-execute enable).
pub const EFER_NXE: u64 = 1 << 11;

/// Read a model-specific register.
///
/// # Safety
///
/// Ring 0; `msr` must be readable.
pub unsafe fn read_msr(msr: u32) -> u64 {
    let hi: u32;
    let lo: u32;
    // SAFETY: forwarded to the caller.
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
/// Ring 0; `msr` must be writable and `value` valid.
pub unsafe fn write_msr(msr: u32, value: u64) {
    // SAFETY: forwarded to the caller.
    unsafe {
        asm!("wrmsr",
             in("ecx") msr,
             in("eax") value as u32,
             in("edx") (value >> 32) as u32,
             options(nomem, nostack, preserves_flags));
    }
}

/// True when the CPU implements the no-execute bit.
pub fn nx_supported() -> bool {
    // CPUID is available on every x86_64 CPU.
    let leaf = core::arch::x86_64::__cpuid(0x8000_0001);
    leaf.edx & (1 << 20) != 0
}

/// Enable `EFER.NXE` when the CPU supports NX and report whether NX can be
/// used.
///
/// # Safety
///
/// Ring 0; the current page tables must not use reserved bit 63.
pub unsafe fn ensure_nxe() -> bool {
    if !nx_supported() {
        return false;
    }
    // SAFETY: ring 0 and a CPU with NX support.
    let efer = unsafe { read_msr(IA32_EFER) };
    if efer & EFER_NXE == 0 {
        // SAFETY: NX is supported, so setting NXE is legal.
        unsafe { write_msr(IA32_EFER, efer | EFER_NXE) };
    }
    true
}

// SAFETY: `table` points to a live page table and `index < 512`.
unsafe fn entry(table: u64, index: usize) -> *mut u64 {
    // SAFETY: forwarded from the caller.
    unsafe { (table as *mut u64).add(index) }
}

// SAFETY: `e` points into a live page table; the allocator returns usable
// frames.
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
