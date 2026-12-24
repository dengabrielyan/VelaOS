//! x86 port I/O and a few privileged instructions.
//!
//! Everything here is `unsafe`: the caller is responsible for using a valid
//! I/O port and for running in ring 0 (a UEFI application and our kernel both
//! do).

use core::arch::asm;

/// Write one byte to an I/O port.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: caller guarantees the port is valid for this access.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
             options(nomem, nostack, preserves_flags));
    }
}

/// Write one 16-bit word to an I/O port.
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: caller guarantees the port is valid for this access.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value,
             options(nomem, nostack, preserves_flags));
    }
}

/// Read one byte from an I/O port.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: caller guarantees the port is valid for this access.
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Small delay by reading an unused port (the traditional POST delay).
#[inline]
pub fn io_wait() {
    // SAFETY: port 0x80 is the POST diagnostic port on PCs; reading it has no
    // side effects we depend on. On machines without it reads return 0xff.
    unsafe {
        let _ = inb(0x80);
    }
}

/// Disable maskable interrupts.
#[inline]
pub fn cli() {
    // SAFETY: privileged instruction, ring 0 only.
    unsafe { asm!("cli", options(nomem, nostack)) };
}

/// Enable maskable interrupts.
#[inline]
pub fn sti() {
    // SAFETY: privileged instruction, ring 0 only.
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Halt until the next interrupt (interrupts must be enabled to wake).
#[inline]
pub fn hlt() {
    // SAFETY: privileged instruction, ring 0 only.
    unsafe { asm!("hlt", options(nomem, nostack)) };
}

/// Read CR2 (the faulting linear address of the last page fault).
#[inline]
pub fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading a control register is ring 0 only.
    unsafe { asm!("mov {}, cr2", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Read CR3 (the current page-table root).
#[inline]
pub fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading a control register is ring 0 only.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Load CR3, switching the active page table.
///
/// # Safety
///
/// `value` must be the physical address of a valid PML4 (4 KiB aligned) that
/// maps the code, stack and data that will execute after the switch, and the
/// caller must run in ring 0.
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

/// Read `EFER` and enable `NXE` (bit 11) if it is not set yet. Returns
/// `(before, after)`.
///
/// The NX page-table bit is illegal until `EFER.NXE` is set, so this must run
/// before a page with `PageFlags::NO_EXECUTE` is installed.
pub fn enable_nxe() -> (u64, u64) {
    const EFER: u32 = 0xC000_0080;
    const NXE: u64 = 1 << 11;
    let low: u32;
    let high: u32;
    // SAFETY: RDMSR/WRMSR are ring-0 instructions; EFER is a standard MSR.
    unsafe {
        asm!("rdmsr", in("ecx") EFER, out("eax") low, out("edx") high,
             options(nomem, nostack, preserves_flags));
    }
    let before = ((high as u64) << 32) | low as u64;
    let after = before | NXE;
    if after != before {
        // SAFETY: same as above; setting NXE is architecturally valid.
        unsafe {
            asm!(
                "wrmsr",
                in("ecx") EFER,
                in("eax") after as u32,
                in("edx") (after >> 32) as u32,
                options(nomem, nostack, preserves_flags)
            );
        }
    }
    (before, after)
}

/// Flush the whole TLB by reloading CR3.
#[allow(dead_code)] // kept for future address-space teardown paths
#[inline]
pub fn flush_tlb_all() {
    let cr3 = read_cr3();
    // SAFETY: reloading the currently active CR3 is always valid in ring 0.
    unsafe { write_cr3(cr3) };
}

/// Read RFLAGS.
#[inline]
pub fn read_rflags() -> u64 {
    let value: u64;
    // SAFETY: reading flags is always allowed in ring 0.
    unsafe { asm!("pushfq; pop {}", out(reg) value, options(nomem)) };
    value
}

/// Read RSP (for diagnostics inside exception handlers).
#[inline]
pub fn read_rsp() -> u64 {
    let value: u64;
    // SAFETY: reading the stack pointer is always valid.
    unsafe { asm!("mov {}, rsp", out(reg) value, options(nomem, nostack)) };
    value
}

/// Interrupts enabled in RFLAGS?
#[inline]
pub fn interrupts_enabled() -> bool {
    read_rflags() & (1 << 9) != 0
}
