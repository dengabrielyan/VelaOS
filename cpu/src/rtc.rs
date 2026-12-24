//! Nonblocking CMOS clock snapshots. The caller supplies the indexed port
//! reader and may keep the previous time until the next GUI refresh.

const SECONDS: u8 = 0x00;
const MINUTES: u8 = 0x02;
const HOURS: u8 = 0x04;
const STATUS_A: u8 = 0x0a;
const STATUS_B: u8 = 0x0b;
const UIP: u8 = 0x80;

/// Validated register values, still in the RTC's native format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub second: u8,
    pub minute: u8,
    pub hour: u8,
    pub is_24h: bool,
    pub binary: bool,
}

fn valid(value: u8, binary: bool, max: u8) -> bool {
    if binary {
        value <= max
    } else {
        (value & 15) < 10 && (value >> 4) * 10 + (value & 15) <= max
    }
}

/// Perform a single read attempt. A busy clock costs one read and a valid
/// sample costs seven. Detect a rollover even if UIP went high and low
/// while we were preempted between the individual register reads.
pub fn try_snapshot(mut read: impl FnMut(u8) -> u8) -> Option<Snapshot> {
    if read(STATUS_A) & UIP != 0 {
        return None;
    }
    let status = read(STATUS_B);
    let second = read(SECONDS);
    let minute = read(MINUTES);
    let hour = read(HOURS);
    if second != read(SECONDS) || read(STATUS_A) & UIP != 0 {
        return None;
    }
    let binary = status & 4 != 0;
    let is_24h = status & 2 != 0;
    let valid_hour = if is_24h {
        valid(hour, binary, 23)
    } else {
        let value = hour & 0x7f;
        value != 0 && valid(value, binary, 12)
    };
    if !valid_hour || !valid(minute, binary, 59) || !valid(second, binary, 59) {
        return None;
    }
    Some(Snapshot {
        second,
        minute,
        hour,
        is_24h,
        binary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_or_busy_clock_never_spins() {
        for value in [0xff, UIP] {
            let mut reads = 0;
            assert!(try_snapshot(|reg| {
                assert_eq!(reg, STATUS_A);
                reads += 1;
                value
            })
            .is_none());
            assert_eq!(reads, 1);
        }
    }

    fn sample(values: [u8; 7]) -> Option<Snapshot> {
        let mut sequence = [
            STATUS_A, STATUS_B, SECONDS, MINUTES, HOURS, SECONDS, STATUS_A,
        ]
        .into_iter()
        .zip(values);
        try_snapshot(|reg| {
            let (expected, value) = sequence.next().unwrap();
            assert_eq!(reg, expected);
            value
        })
    }

    #[test]
    fn rejects_rollover_or_update_in_progress() {
        assert!(sample([0, 2, 0x59, 0, 0, 0, 0]).is_none());
        assert!(sample([0, 2, 0x59, 0, 0, 0x59, UIP]).is_none());
    }

    #[test]
    fn checks_native_time_ranges() {
        assert!(sample([0, 2, 0x59, 0x59, 0x23, 0x59, 0]).is_some());
        assert!(sample([0, 0, 0, 0, 0x92, 0, 0]).is_some());
        assert!(sample([0, 6, 59, 59, 23, 59, 0]).is_some());
        assert!(sample([0, 2, 0, 0x1f, 0, 0, 0]).is_none());
        assert!(sample([0, 0, 0, 0, 0x80, 0, 0]).is_none());
        assert!(sample([0, 6, 0, 0, 24, 0, 0]).is_none());
        assert!(sample([0, 6, 60, 0, 0, 60, 0]).is_none());
    }
}
