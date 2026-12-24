//! Wall-clock and uptime helpers.
//!
//! The UEFI selftest reads CMOS RTC registers through ports 0x70/0x71 and
//! calibrates the TSC against the PIT; this module keeps the byte-twiddling
//! (BCD, 12/24-hour) and formatting pure and testable.

/// A time of day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WallTime {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// Calendar date from the platform RTC. Zero means the backend has not
    /// supplied a real date yet; the shell then shows `--.--.----` honestly.
    pub day: u8,
    pub month: u8,
    pub year: u16,
}

impl WallTime {
    /// Build a time (values are clamped to a valid range).
    pub const fn new(hour: u8, minute: u8, second: u8) -> Self {
        Self {
            hour: hour % 24,
            minute: minute % 60,
            second: second % 60,
            day: 0,
            month: 0,
            year: 0,
        }
    }

    /// Attach a real calendar date decoded by the platform RTC.
    pub const fn with_date(mut self, day: u8, month: u8, year: u16) -> Self {
        self.day = day;
        self.month = month;
        self.year = year;
        self
    }

    /// True when the backend supplied a plausible Gregorian date.
    pub const fn has_date(&self) -> bool {
        self.day >= 1 && self.day <= 31 && self.month >= 1 && self.month <= 12 && self.year >= 1
    }

    /// Format as `DD.MM.YYYY`; unknown date is shown as `--.--.----`.
    pub fn format_date<'a>(&self, buf: &'a mut [u8; 10]) -> &'a str {
        if !self.has_date() {
            return "--.--.----";
        }
        let write2 = |slot: &mut [u8], value: u8| {
            slot[0] = b'0' + (value / 10).min(9);
            slot[1] = b'0' + (value % 10).min(9);
        };
        write2(&mut buf[0..2], self.day);
        buf[2] = b'.';
        write2(&mut buf[3..5], self.month);
        buf[5] = b'.';
        let year = self.year.min(9999);
        buf[6] = b'0' + (year / 1000) as u8;
        buf[7] = b'0' + ((year / 100) % 10) as u8;
        buf[8] = b'0' + ((year / 10) % 10) as u8;
        buf[9] = b'0' + (year % 10) as u8;
        core::str::from_utf8(buf).unwrap_or("--.--.----")
    }

    /// Format as `HH:MM:SS` in a caller-provided buffer.
    pub fn format<'a>(&self, buf: &'a mut [u8; 8]) -> &'a str {
        let h = self.hour.min(23);
        let m = self.minute.min(59);
        let s = self.second.min(59);
        buf[0] = b'0' + h / 10;
        buf[1] = b'0' + h % 10;
        buf[2] = b':';
        buf[3] = b'0' + m / 10;
        buf[4] = b'0' + m % 10;
        buf[5] = b':';
        buf[6] = b'0' + s / 10;
        buf[7] = b'0' + s % 10;
        core::str::from_utf8(&buf[..]).unwrap_or("--:--:--")
    }
}

/// Decode a binary-coded decimal byte.
pub const fn bcd_to_bin(value: u8) -> u8 {
    (value & 0x0f) + ((value >> 4) * 10)
}

/// Decode the RTC hour register, honouring the 12-hour bit.
///
/// `hour` is the raw register value, `is_24h` comes from RTC status B bit 1
/// and `binary` from status B bit 2.
pub fn decode_hour(hour: u8, is_24h: bool, binary: bool) -> u8 {
    let pm = !is_24h && hour & 0x80 != 0;
    let mut value = hour & 0x7f;
    if !binary {
        value = bcd_to_bin(value);
    }
    if is_24h {
        value % 24
    } else {
        let hour = value % 12;
        if pm {
            hour + 12
        } else {
            hour
        }
    }
}

/// Decode second/minute/hour registers into a [`WallTime`].
pub fn decode_time(
    second: u8,
    minute: u8,
    hour: u8,
    is_24h: bool,
    binary: bool,
) -> WallTime {
    let conv = |v: u8| if binary { v } else { bcd_to_bin(v) };
    WallTime::new(
        decode_hour(hour, is_24h, binary),
        conv(minute) % 60,
        conv(second) % 60,
    )
}

/// Format milliseconds as seconds with one decimal (`1234` -> `1.2s`).
pub fn format_uptime<'a>(ms: u64, buf: &'a mut [u8; 12]) -> &'a str {
    let seconds = ms / 1000;
    let tenths = (ms % 1000) / 100;
    let mut digits = [0u8; 20];
    let mut n = 0;
    let mut value = seconds;
    if value == 0 {
        digits[0] = b'0';
        n = 1;
    }
    while value > 0 && n < digits.len() {
        digits[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
    }
    let mut len = 0;
    while n > 0 && len < buf.len() {
        n -= 1;
        buf[len] = digits[n];
        len += 1;
    }
    if len + 3 <= buf.len() {
        buf[len] = b'.';
        buf[len + 1] = b'0' + tenths as u8;
        buf[len + 2] = b's';
        len += 3;
    }
    core::str::from_utf8(&buf[..len]).unwrap_or("?s")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcd_conversion() {
        assert_eq!(bcd_to_bin(0x00), 0);
        assert_eq!(bcd_to_bin(0x09), 9);
        assert_eq!(bcd_to_bin(0x10), 10);
        assert_eq!(bcd_to_bin(0x59), 59);
        assert_eq!(bcd_to_bin(0x23), 23);
    }

    #[test]
    fn hour_decoding_24h_bcd() {
        assert_eq!(decode_hour(0x00, true, false), 0);
        assert_eq!(decode_hour(0x23, true, false), 23);
        assert_eq!(decode_hour(0x12, true, false), 12);
    }

    #[test]
    fn hour_decoding_12h_bcd() {
        // 12 AM is midnight, 12 PM is noon.
        assert_eq!(decode_hour(0x12, false, false), 0);
        assert_eq!(decode_hour(0x12 | 0x80, false, false), 12);
        assert_eq!(decode_hour(0x01, false, false), 1);
        assert_eq!(decode_hour(0x11 | 0x80, false, false), 23);
    }

    #[test]
    fn hour_decoding_binary() {
        assert_eq!(decode_hour(23, true, true), 23);
        assert_eq!(decode_hour(12, false, true), 0);
        assert_eq!(decode_hour(12 | 0x80, false, true), 12);
    }

    #[test]
    fn time_decoding_and_formatting() {
        let t = decode_time(0x59, 0x59, 0x23, true, false);
        assert_eq!(t, WallTime::new(23, 59, 59));
        let mut buf = [0u8; 8];
        assert_eq!(t.format(&mut buf), "23:59:59");
        assert_eq!(WallTime::new(1, 2, 3).format(&mut buf), "01:02:03");
    }

    #[test]
    fn calendar_date_formats_real_date_and_is_honest_when_unknown() {
        let mut date = [0u8; 10];
        assert_eq!(WallTime::new(0, 0, 0).format_date(&mut date), "--.--.----");
        let real = WallTime::new(15, 51, 2).with_date(24, 12, 2026);
        assert!(real.has_date());
        assert_eq!(real.format_date(&mut date), "24.12.2026");
        let invalid = WallTime::new(0, 0, 0).with_date(32, 13, 2026);
        assert!(!invalid.has_date());
        assert_eq!(invalid.format_date(&mut date), "--.--.----");
    }

    #[test]
    fn uptime_formatting() {
        let mut buf = [0u8; 12];
        assert_eq!(format_uptime(0, &mut buf), "0.0s");
        assert_eq!(format_uptime(1234, &mut buf), "1.2s");
        assert_eq!(format_uptime(59_999, &mut buf), "59.9s");
        assert_eq!(format_uptime(123_456, &mut buf), "123.4s");
    }
}
