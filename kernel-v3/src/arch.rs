// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! The few privileged operations the kernel needs beyond `rustos-cpu`'s
//! assembly helpers.

use core::arch::asm;

/// Read CR3 (the physical address of the active PML4).
#[inline]
pub fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading a control register is ring-0 only; this kernel runs in
    // ring 0.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Load CR3. Physical memory must be identity mapped in the new tables so
/// this code, its stack and the IDT/GDT stay reachable.
///
/// # Safety
/// `value` must be a 4 KiB-aligned physical PML4 that maps all live kernel
/// code, stacks, data and the console framebuffer.
#[inline]
pub unsafe fn write_cr3(value: u64) {
    // SAFETY: the caller guarantees a complete address space.
    unsafe { asm!("mov cr3, {}", in(reg) value, options(nostack)) };
}

/// Invalidate one TLB entry.
///
/// # Safety
/// `virt` must be canonical; ring 0.
#[inline]
pub unsafe fn invlpg(virt: u64) {
    // SAFETY: caller guarantees ring 0 and a canonical address.
    unsafe { asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags)) };
}

/// Enable EFER.NXE if needed. Returns `(before, after)`.
pub fn enable_nxe() -> (u64, u64) {
    const EFER: u32 = 0xC000_0080;
    const NXE: u64 = 1 << 11;
    let low: u32;
    let high: u32;
    // SAFETY: RDMSR/WRMSR are ring-0 instructions and EFER is an architectural
    // MSR.
    unsafe {
        asm!("rdmsr", in("ecx") EFER, out("eax") low, out("edx") high,
             options(nomem, nostack, preserves_flags));
    }
    let before = ((high as u64) << 32) | low as u64;
    let after = before | NXE;
    if after != before {
        // SAFETY: same as above; setting NXE is valid in long mode.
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

/// Halt until the next interrupt. Interrupts must be enabled to wake.
#[inline]
pub fn hlt() {
    // SAFETY: ring 0; IF is left untouched.
    unsafe { asm!("hlt", options(nomem, nostack)) };
}
