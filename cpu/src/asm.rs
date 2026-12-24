//! Thin, documented wrappers around the few x86_64 instructions the CPU
//! layer needs. All of them are privileged and only valid in ring 0.

use core::arch::asm;

/// Write `value` to 8-bit I/O port `port`.
///
/// # Safety
/// Ring 0 only; the port must be safe to write.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: caller guarantees ring 0 and a safe port.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
             options(nomem, nostack, preserves_flags))
    }
}

/// Write `value` to 16-bit I/O port `port`.
///
/// # Safety
/// Ring 0 only; the port must be safe to write.
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: caller guarantees ring 0 and a safe port.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value,
             options(nomem, nostack, preserves_flags))
    }
}

/// Read a byte from 8-bit I/O port `port`.
///
/// # Safety
/// Ring 0 only; the port must be safe to read.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: caller guarantees ring 0 and a safe port.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value,
             options(nomem, nostack, preserves_flags))
    }
    value
}

/// Short delay for slow legacy chips (write to the unused POST port).
///
/// # Safety
/// Ring 0 only.
#[inline]
pub unsafe fn io_wait() {
    // SAFETY: port 0x80 is the POST diagnostic port, safe to write.
    unsafe { outb(0x80, 0) }
}

/// Disable maskable interrupts.
///
/// # Safety
/// Ring 0 only. Must be paired with [`sti`] or a saved-flags restore.
#[inline]
pub unsafe fn cli() {
    // SAFETY: ring 0 only.
    unsafe { asm!("cli", options(nostack)) }
}

/// Enable maskable interrupts.
///
/// # Safety
/// The IDT and all interrupt sources must be ready before calling this.
#[inline]
pub unsafe fn sti() {
    // SAFETY: caller guarantees the IDT is installed.
    unsafe { asm!("sti", options(nostack)) }
}

/// Halt until the next interrupt (usually paired with `sti`).
///
/// # Safety
/// Ring 0 only.
#[inline]
pub unsafe fn hlt() {
    // SAFETY: ring 0 only; `hlt` is a privileged instruction.
    unsafe { asm!("hlt", options(nomem, nostack)) }
}

/// True when maskable interrupts are currently enabled (RFLAGS.IF).
#[inline]
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: pushfq/pop are unprivileged and balanced.
    unsafe { asm!("pushfq", "pop {0}", out(reg) flags) }
    flags & (1 << 9) != 0
}

/// Read the current CR2 (page-fault linear address).
///
/// # Safety
/// Ring 0 only.
#[inline]
pub unsafe fn cr2() -> u64 {
    let value: u64;
    // SAFETY: ring 0 only, CR2 is readable.
    unsafe { asm!("mov {0}, cr2", out(reg) value, options(nomem, nostack)) }
    value
}

/// Read the current CR3 (page-table root).
///
/// # Safety
/// Ring 0 only.
#[inline]
pub unsafe fn cr3() -> u64 {
    let value: u64;
    // SAFETY: ring 0 only, CR3 is readable.
    unsafe { asm!("mov {0}, cr3", out(reg) value, options(nomem, nostack)) }
    value
}

/// Spin forever with interrupts disabled. Used after a fatal exception when
/// nothing better (e.g. ACPI shutdown) is available.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: halting the CPU is always a valid last resort.
        unsafe {
            asm!("cli", "hlt");
        }
    }
}

/// RAII guard that disables interrupts and restores the previous IF state
/// on drop.
///
/// This is the kernel's "lock" for scheduler/TSS/PIC critical sections on a
/// single core.
#[must_use = "keep the guard alive until the critical section ends"]
pub struct InterruptGuard {
    flags: u64,
}

impl InterruptGuard {
    /// Disable interrupts and remember whether they were enabled.
    pub fn new() -> Self {
        let flags: u64;
        // SAFETY: reading and clearing IF is legal in ring 0; the flags are
        // restored on drop.
        unsafe { asm!("pushfq", "pop {0}", "cli", out(reg) flags) }
        Self { flags }
    }

    /// Whether interrupts were enabled before the guard was created.
    pub fn interrupts_were_enabled(&self) -> bool {
        self.flags & (1 << 9) != 0
    }
}

impl Default for InterruptGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        if self.interrupts_were_enabled() {
            // Omitting nomem makes this a compiler barrier for writes that
            // an interrupt handler could observe as soon as IF is restored.
            // SAFETY: this guard observed IF set on entry.
            unsafe {
                asm!("sti", options(nostack));
            }
        }
    }
}
