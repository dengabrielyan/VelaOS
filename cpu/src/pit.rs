//! 8254 programmable interval timer: IRQ0 at ~100 Hz.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::asm::outb;

/// Frequency of the PIT's input clock (Hz).
pub const PIT_FREQUENCY: u32 = 1_193_182;

const CHANNEL0: u16 = 0x40;
const COMMAND: u16 = 0x43;

static TICKS: AtomicU64 = AtomicU64::new(0);
static FREQUENCY: AtomicU32 = AtomicU32::new(0);

/// PIT divisor for a requested frequency, clamped to 2..=65536 for mode 3
/// (0 encodes 65536 in hardware).
pub const fn divisor_for(hz: u32) -> u16 {
    if hz == 0 {
        return 0;
    }
    let divisor = (PIT_FREQUENCY + hz / 2) / hz;
    if divisor < 2 {
        2 // mode 3 requires a reload of at least 2
    } else if divisor > 0xFFFF {
        0 // 65536: the slowest the PIT can go
    } else {
        divisor as u16
    }
}

/// The frequency actually produced by `divisor`, rounded to nearest.
pub const fn actual_hz(divisor: u16) -> u32 {
    let divisor = if divisor == 0 { 65_536 } else { divisor as u32 };
    (PIT_FREQUENCY + divisor / 2) / divisor
}

/// Milliseconds elapsed after `ticks` timer ticks at `hz`.
pub const fn millis_for_ticks(ticks: u64, hz: u32) -> u64 {
    if hz == 0 {
        return 0;
    }
    (ticks as u128 * 1000 / hz as u128) as u64
}

/// Program channel 0 in mode 3 (square wave) at `hz` and reset the counter.
///
/// # Safety
/// Ring 0. The PIT is a global resource; call once.
pub unsafe fn init(hz: u32) {
    let divisor = divisor_for(hz);
    FREQUENCY.store(actual_hz(divisor), Ordering::Relaxed);
    TICKS.store(0, Ordering::Relaxed);
    // SAFETY: the PIT's ports are fixed and the caller is ring 0.
    unsafe {
        // Channel 0, lobyte/hibyte access, mode 3, binary.
        outb(COMMAND, 0x36);
        outb(CHANNEL0, (divisor & 0xFF) as u8);
        outb(CHANNEL0, (divisor >> 8) as u8);
    }
}

/// Called from the IRQ0 handler: one more tick.
pub fn on_timer_interrupt() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Number of timer ticks since [`init`].
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Configured tick frequency (Hz), 0 before init.
pub fn frequency() -> u32 {
    FREQUENCY.load(Ordering::Relaxed)
}

/// Milliseconds since [`init`].
pub fn millis() -> u64 {
    millis_for_ticks(ticks(), frequency())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divisor_math() {
        assert_eq!(divisor_for(100), 11_932);
        assert_eq!(actual_hz(11_932), 100);
        assert_eq!(divisor_for(1000), 1_193);
        assert_eq!(actual_hz(1_193), 1_000);
        assert_eq!(divisor_for(0), 0);
        assert_eq!(divisor_for(PIT_FREQUENCY), 2);
        assert_eq!(divisor_for(u32::MAX), 2);
        // Clamped at the PIT's slowest rate.
        assert_eq!(divisor_for(1), 0);
        assert_eq!(actual_hz(0), 18);
    }

    #[test]
    fn tick_math() {
        assert_eq!(millis_for_ticks(0, 100), 0);
        assert_eq!(millis_for_ticks(1, 100), 10);
        assert_eq!(millis_for_ticks(300, 100), 3_000);
        assert_eq!(millis_for_ticks(100, 0), 0);
        // No overflow at large tick counts.
        assert_eq!(
            millis_for_ticks(u64::MAX, 100),
            (u64::MAX as u128 * 10) as u64
        );
    }
}
