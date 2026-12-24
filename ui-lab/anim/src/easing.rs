//! Easing curves evaluated with Q16.16 integer arithmetic.
//!
//! All curves take a [`Fix`] progress value and return a [`Fix`] value.
//! Inputs are clamped to `[0, 1]`, so every curve has exact endpoints at
//! zero and one. Every curve except [`Easing::BackOut`] stays inside the
//! unit interval and is monotonic. [`Easing::BackOut`] intentionally
//! overshoots to about `1.09999` before settling back to one.

use crate::fixed::{Fix, ONE_RAW, clamp_i128_to_i32};

const SCALE: i128 = ONE_RAW as i128;
const HALF: i128 = SCALE / 2;

// round(1.70158 * 65536) and c3 = c1 + 1. Deriving c3 from c1 keeps both
// endpoints exact after Q16.16 rounding.
const BACK_C1_RAW: i128 = 111_515;
const BACK_C3_RAW: i128 = BACK_C1_RAW + SCALE;

/// Available easing curves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Easing {
    /// Constant speed.
    Linear,
    /// Quadratic acceleration from zero velocity.
    QuadIn,
    /// Quadratic deceleration to zero velocity.
    QuadOut,
    /// Quadratic acceleration followed by symmetric deceleration.
    QuadInOut,
    /// Cubic acceleration from zero velocity.
    CubicIn,
    /// Cubic deceleration to zero velocity.
    CubicOut,
    /// Cubic acceleration followed by symmetric deceleration.
    CubicInOut,
    /// Quadratic ease-out that overshoots the target and returns.
    BackOut,
    /// Classic cubic smoothstep, `3t^2 - 2t^3`.
    Smoothstep,
    /// Quintic smootherstep, `6t^5 - 15t^4 + 10t^3`.
    Smootherstep,
}

impl Easing {
    /// Every easing curve, useful for tests and option lists.
    pub const ALL: [Self; 10] = [
        Self::Linear,
        Self::QuadIn,
        Self::QuadOut,
        Self::QuadInOut,
        Self::CubicIn,
        Self::CubicOut,
        Self::CubicInOut,
        Self::BackOut,
        Self::Smoothstep,
        Self::Smootherstep,
    ];

    /// Evaluate the curve at `t`.
    ///
    /// `t` is clamped to `[0, 1]`. Endpoints are exact for every curve.
    pub const fn eval(self, t: Fix) -> Fix {
        let x = t.raw() as i128;
        let x = if x < 0 {
            0
        } else if x > SCALE {
            SCALE
        } else {
            x
        };

        let raw = match self {
            Self::Linear => x,
            Self::QuadIn => (x * x) >> 16,
            Self::QuadOut => {
                let u = SCALE - x;
                SCALE - ((u * u) >> 16)
            }
            Self::QuadInOut => {
                if x < HALF {
                    (2 * x * x) >> 16
                } else {
                    let u = SCALE - x;
                    SCALE - ((2 * u * u) >> 16)
                }
            }
            Self::CubicIn => (x * x * x) >> 32,
            Self::CubicOut => {
                let u = SCALE - x;
                SCALE - ((u * u * u) >> 32)
            }
            Self::CubicInOut => {
                if x < HALF {
                    (4 * x * x * x) >> 32
                } else {
                    let u = SCALE - x;
                    SCALE - ((4 * u * u * u) >> 32)
                }
            }
            Self::BackOut => {
                let u = x - SCALE;
                let u2 = u * u;
                let u3 = u2 * u;
                let numerator =
                    BACK_C3_RAW * u3 + BACK_C1_RAW * u2 * SCALE + SCALE * SCALE * SCALE * SCALE;
                numerator >> 48
            }
            Self::Smoothstep => (3 * x * x * SCALE - 2 * x * x * x) >> 32,
            Self::Smootherstep => {
                let x2 = x * x;
                let x3 = x2 * x;
                let x4 = x3 * x;
                let x5 = x4 * x;
                (6 * x5 - 15 * x4 * SCALE + 10 * x3 * SCALE * SCALE) >> 64
            }
        };

        Fix::from_raw(clamp_i128_to_i32(raw))
    }
}

/// Evaluate [`Easing::Linear`].
pub const fn linear(t: Fix) -> Fix {
    Easing::Linear.eval(t)
}

/// Evaluate [`Easing::QuadIn`].
pub const fn quad_in(t: Fix) -> Fix {
    Easing::QuadIn.eval(t)
}

/// Evaluate [`Easing::QuadOut`].
pub const fn quad_out(t: Fix) -> Fix {
    Easing::QuadOut.eval(t)
}

/// Evaluate [`Easing::QuadInOut`].
pub const fn quad_in_out(t: Fix) -> Fix {
    Easing::QuadInOut.eval(t)
}

/// Evaluate [`Easing::CubicIn`].
pub const fn cubic_in(t: Fix) -> Fix {
    Easing::CubicIn.eval(t)
}

/// Evaluate [`Easing::CubicOut`].
pub const fn cubic_out(t: Fix) -> Fix {
    Easing::CubicOut.eval(t)
}

/// Evaluate [`Easing::CubicInOut`].
pub const fn cubic_in_out(t: Fix) -> Fix {
    Easing::CubicInOut.eval(t)
}

/// Evaluate [`Easing::BackOut`].
pub const fn ease_out_back(t: Fix) -> Fix {
    Easing::BackOut.eval(t)
}

/// Evaluate [`Easing::Smoothstep`].
pub const fn smoothstep(t: Fix) -> Fix {
    Easing::Smoothstep.eval(t)
}

/// Evaluate [`Easing::Smootherstep`].
pub const fn smootherstep(t: Fix) -> Fix {
    Easing::Smootherstep.eval(t)
}
