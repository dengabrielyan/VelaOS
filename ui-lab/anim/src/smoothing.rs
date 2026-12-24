//! Stateful fixed-point exponential smoothing.

use crate::fixed::{Fix, ONE_RAW, clamp_i128_to_i32};

// round(ln(2) * 2^32)
const LN2_Q32: i128 = 2_977_044_472;
const EXP_TERMS: u32 = 8;

/// `2^(-frac)` for a `frac` in `[0, 1)`, returned with 32 fractional bits.
fn exp2_neg_fraction_q32(frac_q16: u16) -> i64 {
    // a = frac * ln(2), in Q32.
    let a = (LN2_Q32 * frac_q16 as i128) >> 16;
    let mut term = 1i128 << 32;
    let mut sum = term;
    let mut n = 1u32;
    while n <= EXP_TERMS {
        term = -(term * a) / ((n as i128) << 32);
        sum += term;
        n += 1;
    }
    if sum < 0 { 0 } else { sum as i64 }
}

/// Remaining fraction after `elapsed_ms` for an exponential with
/// `half_life_ms`, expressed in Q16.16.
fn remaining_factor_q16(elapsed_ms: u64, half_life_ms: u64) -> u32 {
    if half_life_ms == 0 {
        return 0;
    }
    if elapsed_ms == 0 {
        return ONE_RAW as u32;
    }
    // At 16 half-lives the remaining fraction is below one Q16.16 unit.
    if elapsed_ms as u128 >= (half_life_ms as u128) * 16 {
        return 0;
    }

    // Number of half-lives in Q16.16, strictly less than 16.
    let ratio = (((elapsed_ms as u128) << 16) / half_life_ms as u128) as u64;
    let whole = (ratio >> 16) as u32;
    let frac = (ratio & 0xFFFF) as u16;
    let fraction = exp2_neg_fraction_q32(frac) as u64;
    (fraction >> (whole + 16)).min(ONE_RAW as u64) as u32
}

/// First-order exponential smoother for a [`Fix`] value.
///
/// The remaining distance to the target is multiplied by
/// `2^(-elapsed / half_life)` on every [`Smoother::step`]. It is monotonic,
/// never overshoots and settles exactly on the target. This is a lightweight
/// pointer/cursor filter rather than a spring simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Smoother {
    value: Fix,
    target: Fix,
    half_life_ms: u64,
}

impl Smoother {
    /// Create a settled smoother at `initial`.
    ///
    /// A `half_life_ms` of zero makes every step snap immediately to the
    /// target.
    pub const fn new(initial: Fix, half_life_ms: u64) -> Self {
        Self {
            value: initial,
            target: initial,
            half_life_ms,
        }
    }

    /// Current smoothed value.
    pub const fn value(&self) -> Fix {
        self.value
    }

    /// Current target value.
    pub const fn target(&self) -> Fix {
        self.target
    }

    /// Configured half-life in milliseconds.
    pub const fn half_life_ms(&self) -> u64 {
        self.half_life_ms
    }

    /// Set a new target without moving the current value.
    pub fn set_target(&mut self, target: Fix) {
        self.target = target;
    }

    /// Jump to `value` and make it the current target.
    pub fn snap(&mut self, value: Fix) {
        self.value = value;
        self.target = value;
    }

    /// True while the value differs from its target.
    pub fn is_active(&self) -> bool {
        self.value != self.target
    }

    /// True once the value has reached its target exactly.
    pub fn is_settled(&self) -> bool {
        self.value == self.target
    }

    /// Advance by `elapsed_ms` and return the new value.
    ///
    /// Passing zero leaves a non-zero half-life unchanged. Distances smaller
    /// than one Q16.16 unit snap to the target, so a smooth motion reaches
    /// its exact endpoint instead of stalling at a rounding remainder.
    pub fn step(&mut self, elapsed_ms: u64) -> Fix {
        if self.value == self.target {
            return self.value;
        }

        let factor = remaining_factor_q16(elapsed_ms, self.half_life_ms);
        if factor == 0 {
            self.value = self.target;
            return self.value;
        }

        let delta = self.value.raw() as i128 - self.target.raw() as i128;
        let abs_delta = if delta < 0 { -delta } else { delta };
        let remaining = (abs_delta * factor as i128) >> 16;
        if remaining == 0 {
            self.value = self.target;
        } else {
            let target_raw = self.target.raw() as i128;
            let raw = if delta > 0 {
                target_raw + remaining
            } else {
                target_raw - remaining
            };
            self.value = Fix::from_raw(clamp_i128_to_i32(raw));
        }
        self.value
    }
}
