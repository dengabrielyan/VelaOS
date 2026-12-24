//! Timekeeping after ExitBootServices: TSC calibrated against the PIT, plus
//! the CMOS real-time clock.

use rustos_console::port::{inb, outb};
use rustos_gui::clock::{decode_time, WallTime};

/// Fallback TSC frequency if PIT calibration fails (QEMU is ~3 GHz).
const FALLBACK_TSC_HZ: u64 = 3_000_000_000;

fn rdtsc() -> u64 {
    // SAFETY: RDTSC is unconditionally available on x86_64.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Monotonic clock: 100 Hz ticks and milliseconds derived from the TSC.
#[derive(Clone, Copy)]
pub struct Clock {
    base: u64,
    hz: u64,
}

impl Clock {
    /// Capture the TSC base and calibrate the frequency against PIT channel 2.
    pub fn new() -> Self {
        let hz = calibrate_tsc().unwrap_or(FALLBACK_TSC_HZ);
        Self {
            base: rdtsc(),
            hz,
        }
    }

    /// Calibrated TSC frequency in Hz.
    pub fn hz(&self) -> u64 {
        self.hz
    }

    fn elapsed_tsc(&self) -> u64 {
        rdtsc().saturating_sub(self.base)
    }

    /// Milliseconds since the clock was created.
    pub fn uptime_ms(&self) -> u64 {
        self.elapsed_tsc().saturating_mul(1000) / self.hz.max(1)
    }

    /// 100 Hz ticks since the clock was created.
    pub fn ticks(&self) -> u64 {
        self.elapsed_tsc().saturating_mul(100) / self.hz.max(1)
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

/// Measure the TSC against a 50 ms one-shot on PIT channel 2.
fn calibrate_tsc() -> Option<u64> {
    // Speaker off, gate on.
    // SAFETY: port 0x61 is the PIT gate/speaker control on PCs.
    let port61 = unsafe { inb(0x61) };
    // SAFETY: same fixed port; only the gate/speaker bits are changed.
    unsafe {
        outb(0x61, (port61 & !0x02) | 0x01);
        outb(0x43, 0xb0); // channel 2, mode 0 (one-shot), binary
        let divisor: u16 = 59_659; // 50 ms at 1.193182 MHz
        outb(0x42, divisor as u8);
        outb(0x42, (divisor >> 8) as u8);
    }
    // Mode 0 drives OUT2 low until the count expires.
    for _ in 0..10_000 {
        // SAFETY: reading the fixed PIT gate/OUT port.
        if unsafe { inb(0x61) } & 0x20 == 0 {
            break;
        }
        core::hint::spin_loop();
    }
    let start = rdtsc();
    let mut finished = false;
    for _ in 0..200_000_000u64 {
        // SAFETY: reading the fixed PIT gate/OUT port.
        if unsafe { inb(0x61) } & 0x20 != 0 {
            finished = true;
            break;
        }
        core::hint::spin_loop();
    }
    let end = rdtsc();
    // SAFETY: restore the original gate/speaker bits.
    unsafe { outb(0x61, port61) };
    if !finished {
        return None;
    }
    let hz = end.saturating_sub(start).saturating_mul(20); // 50 ms -> x20
    if hz < 100_000_000 {
        None
    } else {
        Some(hz)
    }
}

fn cmos_read(register: u8) -> u8 {
    // SAFETY: CMOS index/data ports are fixed; ring 0.
    unsafe {
        outb(0x70, register);
        inb(0x71)
    }
}

/// Read the CMOS real-time clock (handles BCD/binary and 12/24-hour modes).
pub fn read_wall_time() -> WallTime {
    let mut last = WallTime::default();
    for _ in 0..8 {
        // Wait for the update-in-progress flag to clear.
        for _ in 0..1_000_000 {
            if cmos_read(0x0a) & 0x80 == 0 {
                break;
            }
        }
        let second = cmos_read(0x00);
        let minute = cmos_read(0x02);
        let hour = cmos_read(0x04);
        let status_b = cmos_read(0x0b);
        let time = decode_time(
            second,
            minute,
            hour,
            status_b & 0x02 != 0,
            status_b & 0x04 != 0,
        );
        if time == last {
            return time;
        }
        last = time;
    }
    last
}
