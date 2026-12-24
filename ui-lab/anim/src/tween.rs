//! Deterministic time-based transitions.

use crate::easing::Easing;
use crate::fixed::{Fix, clamp_i128_to_i32};

/// A value that can be interpolated by a [`Tween`].
pub trait AnimValue: Copy {
    /// Interpolate from `from` to `to` by the fixed-point factor `t`.
    ///
    /// Most curves pass `t` in `[0, 1]`. Overshooting curves may pass a
    /// value slightly above one, in which case the result extrapolates and
    /// saturates at the type's numeric limits. Results are rounded to the
    /// nearest representable output unit.
    fn interpolate(from: Self, to: Self, t: Fix) -> Self;
}

impl AnimValue for i32 {
    fn interpolate(from: Self, to: Self, t: Fix) -> Self {
        let start = from as i128;
        let delta = to as i128 - start;
        let value = start + ((delta * t.raw() as i128 + (1 << 15)) >> 16);
        clamp_i128_to_i32(value)
    }
}

impl AnimValue for Fix {
    fn interpolate(from: Self, to: Self, t: Fix) -> Self {
        from.lerp(to, t)
    }
}

/// Playback direction of a [`Tween`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Start at the `from` value and finish at the `to` value.
    #[default]
    Forward,
    /// Start at the `to` value and finish at the `from` value.
    Reverse,
}

/// How a [`Tween`] behaves after its first duration has elapsed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Repeat {
    /// Stop at the final value.
    #[default]
    Once,
    /// Jump back to the starting value after each duration.
    Loop,
    /// Run forward, then backward, repeating without a pause.
    PingPong,
}

/// A deterministic transition between two values.
///
/// `value_at(elapsed_ms)` is a pure function of the tween configuration and
/// the supplied elapsed time. The delay is applied once at the start, not
/// between repeat cycles. A zero-duration tween settles at its final value
/// as soon as the delay elapses, even when configured to loop or ping-pong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tween<T> {
    from: T,
    to: T,
    duration_ms: u64,
    delay_ms: u64,
    easing: Easing,
    direction: Direction,
    repeat: Repeat,
}

/// Alias for [`Tween`], for code that prefers transition terminology.
pub type Transition<T> = Tween<T>;

impl<T: Copy> Tween<T> {
    /// Create a linear, forward, one-shot tween with no delay.
    pub const fn new(from: T, to: T, duration_ms: u64) -> Self {
        Self {
            from,
            to,
            duration_ms,
            delay_ms: 0,
            easing: Easing::Linear,
            direction: Direction::Forward,
            repeat: Repeat::Once,
        }
    }

    /// Set the initial delay in milliseconds.
    pub const fn delay(mut self, delay_ms: u64) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    /// Set the easing curve.
    pub const fn easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }

    /// Set the playback direction.
    pub const fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    /// Set the repeat behavior after the first duration.
    pub const fn repeat(mut self, repeat: Repeat) -> Self {
        self.repeat = repeat;
        self
    }

    /// Value passed to [`Tween::new`].
    pub const fn from_value(&self) -> T {
        self.from
    }

    /// Value passed to [`Tween::new`] as the destination.
    pub const fn to_value(&self) -> T {
        self.to
    }

    /// Duration of one cycle in milliseconds.
    pub const fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// Initial delay in milliseconds.
    pub const fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    /// Configured easing curve.
    pub const fn easing_kind(&self) -> Easing {
        self.easing
    }

    /// Configured playback direction.
    pub const fn play_direction(&self) -> Direction {
        self.direction
    }

    /// Configured repeat mode.
    pub const fn play_repeat(&self) -> Repeat {
        self.repeat
    }

    /// Value at the beginning, after applying the direction.
    pub const fn start_value(&self) -> T {
        match self.direction {
            Direction::Forward => self.from,
            Direction::Reverse => self.to,
        }
    }

    /// Value at the end of one cycle, after applying the direction.
    pub const fn final_value(&self) -> T {
        match self.direction {
            Direction::Forward => self.to,
            Direction::Reverse => self.from,
        }
    }
}

impl<T> Tween<T> {
    /// Linear clock progress in `[0, 1]` before easing is applied.
    ///
    /// Direction changes the endpoint values, not this clock. Before the
    /// delay elapses, progress is zero. For a non-zero loop it wraps back
    /// to zero at each duration boundary. For ping-pong it advances to one
    /// and then returns to zero over a full two-duration period.
    pub fn progress_at(&self, elapsed_ms: u64) -> Fix {
        if elapsed_ms < self.delay_ms {
            return Fix::ZERO;
        }
        if self.duration_ms == 0 {
            return Fix::ONE;
        }

        let active_ms = elapsed_ms - self.delay_ms;
        match self.repeat {
            Repeat::Once => {
                if active_ms >= self.duration_ms {
                    Fix::ONE
                } else {
                    Fix::from_fraction(active_ms, self.duration_ms)
                }
            }
            Repeat::Loop => {
                let position = active_ms % self.duration_ms;
                Fix::from_fraction(position, self.duration_ms)
            }
            Repeat::PingPong => {
                let duration = self.duration_ms as u128;
                let position = active_ms as u128 % (duration * 2);
                if position <= duration {
                    Fix::from_fraction(position as u64, self.duration_ms)
                } else {
                    Fix::ONE - Fix::from_fraction((position - duration) as u64, self.duration_ms)
                }
            }
        }
    }

    /// Eased progress, including any intentional overshoot.
    pub fn eased_progress_at(&self, elapsed_ms: u64) -> Fix {
        self.easing.eval(self.progress_at(elapsed_ms))
    }

    /// Value sampled at `elapsed_ms`.
    ///
    /// The delay is included in `elapsed_ms`; it is not subtracted by the
    /// caller. Values after a one-shot completion remain clamped at the
    /// final endpoint.
    pub fn value_at(&self, elapsed_ms: u64) -> T
    where
        T: AnimValue,
    {
        let eased = self.eased_progress_at(elapsed_ms);
        match self.direction {
            Direction::Forward => AnimValue::interpolate(self.from, self.to, eased),
            Direction::Reverse => AnimValue::interpolate(self.to, self.from, eased),
        }
    }

    /// True while this tween still needs future sampling.
    ///
    /// This includes a pending initial delay. It becomes false at the exact
    /// completion instant of a one-shot or zero-duration tween. A non-zero
    /// loop or ping-pong never finishes on its own, so this stays true after
    /// its delay has elapsed.
    pub fn is_active_at(&self, elapsed_ms: u64) -> bool {
        if elapsed_ms < self.delay_ms {
            return true;
        }
        if self.duration_ms == 0 {
            return false;
        }
        match self.repeat {
            Repeat::Once => elapsed_ms - self.delay_ms < self.duration_ms,
            Repeat::Loop | Repeat::PingPong => true,
        }
    }

    /// The inverse of [`Tween::is_active_at`].
    pub fn is_finished_at(&self, elapsed_ms: u64) -> bool {
        !self.is_active_at(elapsed_ms)
    }
}
