//! One nonblocking CMOS attempt per GUI refresh. Keep the last coherent
//! value during RTC updates, or midnight until the first valid sample.

use core::sync::atomic::{AtomicU32, Ordering};
use rustos_console::port::{inb, outb};
use rustos_cpu::rtc::try_snapshot;
use rustos_gui::clock::{decode_time, WallTime};


const DAY: u8 = 0x07;
const MONTH: u8 = 0x08;
const YEAR: u8 = 0x09;

fn decode_native(value: u8, binary: bool) -> u8 {
    if binary { value } else { (value & 0x0f).saturating_add((value >> 4).saturating_mul(10)) }
}

/// Read day/month/year from the same CMOS bank as `try_snapshot`.
fn read_date(binary: bool) -> (u8, u8, u16) {
    if read(0x0a) & 0x80 != 0 { return (0, 0, 0); }
    let day = decode_native(read(DAY), binary);
    let month = decode_native(read(MONTH) & 0x7f, binary);
    let year = decode_native(read(YEAR), binary) as u16;
    if read(0x0a) & 0x80 != 0 || day == 0 || day > 31 || month == 0 || month > 12 {
        return (0, 0, 0);
    }
    (day, month, 2000 + year)
}

static LAST_TIME: AtomicU32 = AtomicU32::new(0);

fn read(register: u8) -> u8 {
    // SAFETY: ring 0, fixed CMOS address/data pair. Only the desktop
    // controller reads CMOS, and none of the interrupt handlers use it.
    unsafe {
        outb(0x70, register);
        inb(0x71)
    }
}

pub fn wall_time() -> WallTime {
    if let Some(rtc) = try_snapshot(read) {
        let mut time = decode_time(rtc.second, rtc.minute, rtc.hour, rtc.is_24h, rtc.binary);
        let (day, month, year) = read_date(rtc.binary);
        time = time.with_date(day, month, year);
        let packed = u32::from_le_bytes([time.hour, time.minute, time.second, 0]);
        LAST_TIME.store(packed, Ordering::Relaxed);
        time
    } else {
        let [hour, minute, second, _] = LAST_TIME.load(Ordering::Relaxed).to_le_bytes();
        WallTime::new(hour, minute, second)
    }
}
