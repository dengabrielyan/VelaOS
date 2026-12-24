//! x86 port I/O, MMIO helpers and a TSC-based deadline.
//!
//! The storage stack runs after `ExitBootServices`, so it cannot use UEFI
//! timers or boot services: timeouts are measured in TSC cycles with a
//! deliberately generous budget (see [`Deadline`]).

use core::arch::asm;

/// Read one byte from an x86 I/O port.
#[inline]
pub fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: port I/O is always available in ring 0; the caller is
    // responsible for using a port that belongs to the device it drives.
    unsafe { asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack)) };
    value
}

/// Write one byte to an x86 I/O port.
#[inline]
pub fn outb(port: u16, value: u8) {
    // SAFETY: see `inb`.
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) };
}

/// Read a 16-bit word from an x86 I/O port.
#[inline]
pub fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: see `inb`.
    unsafe { asm!("in ax, dx", out("ax") value, in("dx") port, options(nomem, nostack)) };
    value
}

/// Write a 16-bit word to an x86 I/O port.
#[inline]
pub fn outw(port: u16, value: u16) {
    // SAFETY: see `inb`.
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack)) };
}

/// Read a 32-bit dword from an x86 I/O port.
#[inline]
pub fn inl(port: u16) -> u32 {
    let value: u32;
    // SAFETY: see `inb`.
    unsafe { asm!("in eax, dx", out("eax") value, in("dx") port, options(nomem, nostack)) };
    value
}

/// Write a 32-bit dword to an x86 I/O port.
#[inline]
pub fn outl(port: u16, value: u32) {
    // SAFETY: see `inb`.
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack)) };
}

/// Read the time-stamp counter.
#[inline]
pub fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: RDTSC is unconditionally available on x86_64.
    unsafe {
        asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack));
    }
    ((hi as u64) << 32) | lo as u64
}

/// Spin for at least `cycles` TSC cycles.
///
/// Used for the AHCI COMRESET timing (>= 1 ms). The TSC frequency is unknown
/// after `ExitBootServices`; assuming at most 5 GHz, 5_000_000 cycles is at
/// least 1 ms, and we ask for twice that.
pub fn delay_cycles(cycles: u64) {
    let start = rdtsc();
    while rdtsc().wrapping_sub(start) < cycles {
        core::hint::spin_loop();
    }
}

/// A TSC-based deadline for poll loops.
///
/// The TSC frequency is unknown, so the budget is expressed in cycles and
/// chosen to be generous: 4_000_000_000 cycles is 4 s at 1 GHz and 0.8 s at
/// 5 GHz. AHCI commands normally complete in microseconds.
#[derive(Clone, Copy, Debug)]
pub struct Deadline {
    start: u64,
    budget: u64,
}

impl Deadline {
    /// Default poll budget (4 billion cycles).
    pub const DEFAULT_BUDGET: u64 = 4_000_000_000;

    /// Start a deadline that expires after `budget` TSC cycles.
    pub fn after_cycles(budget: u64) -> Self {
        Self {
            start: rdtsc(),
            budget,
        }
    }

    /// Start a deadline with the default budget.
    pub fn new() -> Self {
        Self::after_cycles(Self::DEFAULT_BUDGET)
    }

    /// Returns true once the budget is exhausted.
    pub fn expired(&self) -> bool {
        rdtsc().wrapping_sub(self.start) >= self.budget
    }

    /// Number of cycles elapsed since the deadline was created.
    pub fn elapsed(&self) -> u64 {
        rdtsc().wrapping_sub(self.start)
    }
}

impl Default for Deadline {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_expires_with_a_tiny_budget() {
        let deadline = Deadline::after_cycles(0);
        assert!(deadline.expired());
        let long = Deadline::after_cycles(u64::MAX);
        assert!(!long.expired());
    }
}
