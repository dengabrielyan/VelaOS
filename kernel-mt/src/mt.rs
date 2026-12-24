//! Pure helpers for the multithreading self-test.
//!
//! The scheduler itself lives in `rustos-cpu`; this module only turns the
//! per-thread counters into an explicit starvation/monopoly verdict so the
//! kernel's decision logic is testable on the host.

/// A thread holding less than this percentage of the total work is treated
/// as starved.
pub const MIN_SHARE_PERCENT: u64 = 10;

/// A thread holding more than this percentage of the total work is treated
/// as monopolizing the CPU.
pub const MAX_SHARE_PERCENT: u64 = 50;

/// Summary of how evenly the worker threads progressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fairness {
    pub total: u64,
    pub min: u64,
    pub max: u64,
    /// A worker did no work, or held less than [`MIN_SHARE_PERCENT`].
    pub starved: bool,
    /// A worker held more than [`MAX_SHARE_PERCENT`].
    pub monopolized: bool,
}

impl Fairness {
    /// Share of the smallest worker, rounded down, in percent.
    pub fn min_share_percent(self) -> u64 {
        if self.total == 0 {
            0
        } else {
            (self.min as u128 * 100 / self.total as u128) as u64
        }
    }

    /// Share of the largest worker, rounded down, in percent.
    pub fn max_share_percent(self) -> u64 {
        if self.total == 0 {
            0
        } else {
            (self.max as u128 * 100 / self.total as u128) as u64
        }
    }

    /// True only when every worker ran and none of them was starved or
    /// monopolized the CPU.
    pub fn is_ok(self) -> bool {
        self.total > 0 && !self.starved && !self.monopolized
    }
}

/// Classify the worker counters.
///
/// An empty set is a failure (`total == 0` and `starved == true`), because it
/// proves nothing about preemption.
pub fn check_fairness(counters: &[u64]) -> Fairness {
    let total = counters
        .iter()
        .copied()
        .fold(0u64, u64::saturating_add);
    let min = counters.iter().copied().min().unwrap_or(0);
    let max = counters.iter().copied().max().unwrap_or(0);
    let starved = total == 0
        || counters
            .iter()
            .any(|&count| count as u128 * 100 < total as u128 * MIN_SHARE_PERCENT as u128);
    let monopolized = total > 0
        && counters
            .iter()
            .any(|&count| count as u128 * 100 > total as u128 * MAX_SHARE_PERCENT as u128);
    Fairness {
        total,
        min,
        max,
        starved,
        monopolized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_counters_pass() {
        let fairness = check_fairness(&[100, 100, 100]);
        assert!(fairness.is_ok());
        assert!(!fairness.starved);
        assert!(!fairness.monopolized);
        assert_eq!(fairness.total, 300);
        assert_eq!(fairness.min_share_percent(), 33);
        assert_eq!(fairness.max_share_percent(), 33);
    }

    #[test]
    fn zero_counter_is_starvation() {
        let fairness = check_fairness(&[0, 50, 50]);
        assert!(!fairness.is_ok());
        assert!(fairness.starved);
        assert_eq!(fairness.min, 0);
    }

    #[test]
    fn tiny_counter_is_starvation() {
        let fairness = check_fairness(&[1, 100, 100]);
        assert!(fairness.starved);
    }

    #[test]
    fn dominant_counter_is_monopoly() {
        let fairness = check_fairness(&[1000, 50, 50]);
        assert!(fairness.monopolized);
        assert!(!fairness.is_ok());
    }

    #[test]
    fn starvation_threshold_is_inclusive() {
        // Exactly 10% is not starved, exactly 50% is not a monopoly.
        let fairness = check_fairness(&[1, 9]);
        assert!(!fairness.starved);
        assert!(fairness.monopolized);
        let fairness = check_fairness(&[1, 1]);
        assert!(fairness.is_ok());
    }

    #[test]
    fn empty_set_fails() {
        let fairness = check_fairness(&[]);
        assert_eq!(fairness.total, 0);
        assert!(fairness.starved);
        assert!(!fairness.is_ok());
    }

    #[test]
    fn saturating_total_does_not_wrap() {
        let fairness = check_fairness(&[u64::MAX, u64::MAX]);
        assert_eq!(fairness.total, u64::MAX);
        assert!(!fairness.starved);
        assert!(fairness.monopolized);
    }
}
