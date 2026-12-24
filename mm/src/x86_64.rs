//! x86_64 control-register and TLB helpers.
//!
//! These are privileged instructions: they must only be executed in ring 0
//! (a kernel or a UEFI application), never from a user-space test process.
//! Host unit tests compile this module but never call it.

use core::arch::asm;

/// Mask of the physical address bits in CR3 (bits 12..51).
pub const CR3_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Read CR3 (the physical address of the current PML4 plus flags).
///
/// # Safety
///
/// Executing `mov ..., cr3` requires ring 0.
#[inline]
pub unsafe fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: the caller guarantees ring 0.
    unsafe {
        asm!(
            "mov {}, cr3",
            out(reg) value,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}

/// Load CR3, switching the active page table.
///
/// # Safety
///
/// `value` must be the physical address of a valid PML4 (4 KiB aligned) that
/// maps the code, stack and data that will execute after the switch.
#[inline]
pub unsafe fn write_cr3(value: u64) {
    // SAFETY: the caller guarantees a valid PML4 and ring 0.
    unsafe {
        asm!("mov cr3, {}", in(reg) value, options(nostack));
    }
}

/// Invalidate the TLB entry for one virtual page.
///
/// # Safety
///
/// `virt` must be a canonical virtual address and the caller must run in
/// ring 0.
#[inline]
pub unsafe fn invlpg(virt: u64) {
    // SAFETY: the caller guarantees ring 0 and a canonical address.
    unsafe {
        asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
    }
}

/// Invalidate the whole TLB by reloading CR3.
///
/// # Safety
///
/// Requires ring 0.
#[inline]
pub unsafe fn flush_tlb_all() {
    // SAFETY: the caller guarantees ring 0.
    unsafe {
        let cr3 = read_cr3();
        write_cr3(cr3);
    }
}

/// Read the current CR3 value.
///
/// This is a convenience wrapper for callers that already know they run in
/// ring 0 (a kernel or a UEFI application).
///
/// # Panics
///
/// Never panics; in user mode the instruction faults.
#[inline]
pub fn current_cr3() -> u64 {
    // SAFETY: documented in `x86_64` module: only valid in ring 0.
    unsafe { read_cr3() }
}
