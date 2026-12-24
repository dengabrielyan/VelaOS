#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Integer-only UI animation primitives for RustOS.
//!
//! The crate is `no_std`, has no dependencies and deliberately uses only
//! integer types. Coordinates, lengths and colours are represented with
//! [`i32`] or Q16.16 [`Fix`] values so the kernel can sample animations
//! without saving any floating-point processor state.
//!
//! The API is split into small, composable pieces:
//!
//! * [`time`] converts between 100 Hz PIT ticks and milliseconds.
//! * [`fixed`] provides the signed Q16.16 [`Fix`] type.
//! * [`easing`] evaluates timing curves at fixed-point inputs.
//! * [`tween`] maps elapsed milliseconds through a curve to an `i32` or
//!   [`Fix`] value, with delay, direction, looping and ping-pong support.
//! * [`timeline`] combines several [`Track`]s and answers whether anything
//!   still needs repainting.
//! * [`smoothing`] provides a stateful exponential [`Smoother`] for values
//!   such as the pointer position.
//!
//! Sampling is deterministic: [`Tween::value_at`] and [`Track::value_at`]
//! depend only on their receiver and the supplied elapsed milliseconds.

pub mod easing;
pub mod fixed;
pub mod smoothing;
pub mod time;
pub mod timeline;
pub mod tween;

pub use easing::{
    Easing, cubic_in, cubic_in_out, cubic_out, ease_out_back, linear, quad_in, quad_in_out,
    quad_out, smootherstep, smoothstep,
};
pub use fixed::{FRAC_BITS, Fix, ONE_RAW};
pub use smoothing::Smoother;
pub use time::{
    MS_PER_TICK, Millis, PIT_HZ, PitTicks, elapsed_ms, ms_to_ticks_ceil, ms_to_ticks_floor,
    ticks_to_ms,
};
pub use timeline::{Group, Timeline, Track};
pub use tween::{AnimValue, Direction, Repeat, Transition, Tween};
