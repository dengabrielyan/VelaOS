//! Signed Q16.16 fixed-point arithmetic.
//!
//! A [`Fix`] stores a signed 32-bit integer whose low 16 bits are the
//! fractional part. The representable range is `-32768.0` through
//! `32767.99998474121`. All checked operations saturate rather than wrap.

use core::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// Number of fractional bits in [`Fix`].
pub const FRAC_BITS: u32 = 16;

/// Raw value of [`Fix::ONE`].
pub const ONE_RAW: i32 = 1 << FRAC_BITS;

const HALF_RAW: i64 = 1 << (FRAC_BITS - 1);

/// Signed Q16.16 fixed-point number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fix(i32);

/// Clamp a wide integer to the range of an `i32`.
pub(crate) const fn clamp_i128_to_i32(value: i128) -> i32 {
    if value < i32::MIN as i128 {
        i32::MIN
    } else if value > i32::MAX as i128 {
        i32::MAX
    } else {
        value as i32
    }
}

impl Fix {
    /// Zero (`0.0`).
    pub const ZERO: Self = Self(0);
    /// One (`1.0`).
    pub const ONE: Self = Self(ONE_RAW);
    /// One half (`0.5`).
    pub const HALF: Self = Self(ONE_RAW / 2);
    /// Smallest representable value.
    pub const MIN: Self = Self(i32::MIN);
    /// Largest representable value.
    pub const MAX: Self = Self(i32::MAX);

    /// Construct a value from its raw Q16.16 bit pattern.
    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    /// Return the raw Q16.16 bit pattern.
    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Convert an integer to fixed point if it fits in the Q16.16 range.
    pub const fn from_int(value: i32) -> Option<Self> {
        let raw = (value as i64) << FRAC_BITS;
        if raw < i32::MIN as i64 || raw > i32::MAX as i64 {
            None
        } else {
            Some(Self(raw as i32))
        }
    }

    /// Convert an integer to fixed point, saturating if it is out of range.
    pub const fn saturating_from_int(value: i32) -> Self {
        Self(clamp_i128_to_i32((value as i128) << FRAC_BITS))
    }

    /// Convert an unsigned fraction to fixed point, saturating at
    /// [`Fix::MAX`].
    ///
    /// A zero denominator yields zero for a zero numerator and [`Fix::MAX`]
    /// otherwise. This function never divides by zero and never wraps.
    pub const fn from_fraction(numerator: u64, denominator: u64) -> Self {
        if denominator == 0 {
            return if numerator == 0 {
                Self::ZERO
            } else {
                Self::MAX
            };
        }
        let raw = ((numerator as u128) << FRAC_BITS) / denominator as u128;
        if raw > i32::MAX as u128 {
            Self::MAX
        } else {
            Self(raw as i32)
        }
    }

    /// Clamp to the inclusive range `[min, max]`.
    ///
    /// The caller is expected to pass `min <= max`.
    pub const fn clamp(self, min: Self, max: Self) -> Self {
        if self.0 < min.0 {
            min
        } else if self.0 > max.0 {
            max
        } else {
            self
        }
    }

    /// Clamp to the unit interval `[0, 1]`.
    pub const fn clamp_unit(self) -> Self {
        if self.0 < 0 {
            Self::ZERO
        } else if self.0 > ONE_RAW {
            Self::ONE
        } else {
            self
        }
    }

    /// Saturating absolute value.
    pub const fn abs(self) -> Self {
        if self.0 == i32::MIN {
            Self::MAX
        } else if self.0 < 0 {
            Self(-self.0)
        } else {
            self
        }
    }

    /// Saturating addition.
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }

    /// Saturating subtraction.
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }

    /// Saturating multiplication with Q16.16 rescaling.
    pub const fn saturating_mul(self, rhs: Self) -> Self {
        let product = ((self.0 as i64) * (rhs.0 as i64)) >> FRAC_BITS;
        Self(clamp_i128_to_i32(product as i128))
    }

    /// Saturating division with Q16.16 rescaling.
    ///
    /// Division by zero saturates to [`Fix::MAX`] for a positive dividend,
    /// [`Fix::MIN`] for a negative dividend and zero for a zero dividend.
    pub const fn saturating_div(self, rhs: Self) -> Self {
        if rhs.0 == 0 {
            return if self.0 > 0 {
                Self::MAX
            } else if self.0 < 0 {
                Self::MIN
            } else {
                Self::ZERO
            };
        }
        let quotient = ((self.0 as i128) << FRAC_BITS) / rhs.0 as i128;
        Self(clamp_i128_to_i32(quotient))
    }

    /// Saturating negation.
    pub const fn saturating_neg(self) -> Self {
        Self(self.0.saturating_neg())
    }

    /// Linear interpolation from `self` to `to` by `t`, rounded to the
    /// nearest Q16.16 unit.
    ///
    /// `t = 0` returns `self` and `t = 1` returns `to` exactly. Values of
    /// `t` outside the unit interval extrapolate and saturate at the Q16.16
    /// limits.
    pub const fn lerp(self, to: Self, t: Self) -> Self {
        let delta = to.0 as i128 - self.0 as i128;
        let offset = (delta * t.0 as i128 + HALF_RAW as i128) >> FRAC_BITS;
        Self(clamp_i128_to_i32(self.0 as i128 + offset))
    }

    /// Floor to an integer.
    ///
    /// Negative half values round toward negative infinity, so `-0.5`
    /// becomes `-1`.
    pub const fn to_int_floor(self) -> i32 {
        clamp_i128_to_i32((self.0 as i128) >> FRAC_BITS)
    }

    /// Round to the nearest integer, with halves away from zero.
    pub const fn to_int_round(self) -> i32 {
        self.scale_round(1)
    }

    /// Multiply by an integer and round the result to the nearest integer.
    ///
    /// This is useful for scaling pixel dimensions and for converting a
    /// unit-interval fade into an 8-bit alpha value.
    pub const fn scale_round(self, value: i32) -> i32 {
        let product = self.0 as i128 * value as i128;
        let rounded = if product >= 0 {
            (product + HALF_RAW as i128) >> FRAC_BITS
        } else {
            -(((-product) + HALF_RAW as i128) >> FRAC_BITS)
        };
        clamp_i128_to_i32(rounded)
    }
}

impl Add for Fix {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        self.saturating_add(rhs)
    }
}

impl AddAssign for Fix {
    fn add_assign(&mut self, rhs: Self) {
        *self = self.saturating_add(rhs);
    }
}

impl Sub for Fix {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        self.saturating_sub(rhs)
    }
}

impl SubAssign for Fix {
    fn sub_assign(&mut self, rhs: Self) {
        *self = self.saturating_sub(rhs);
    }
}

impl Mul for Fix {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self {
        self.saturating_mul(rhs)
    }
}

impl Mul<i32> for Fix {
    type Output = Self;

    fn mul(self, rhs: i32) -> Self {
        let raw = ((self.0 as i128) * rhs as i128) >> FRAC_BITS;
        Self(clamp_i128_to_i32(raw))
    }
}

impl Div for Fix {
    type Output = Self;

    fn div(self, rhs: Self) -> Self {
        self.saturating_div(rhs)
    }
}

impl Neg for Fix {
    type Output = Self;

    fn neg(self) -> Self {
        self.saturating_neg()
    }
}
