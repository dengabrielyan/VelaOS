//! Conversion helpers for the RustOS 100 Hz PIT time base.

/// Milliseconds.
pub type Millis = u64;

/// PIT timer ticks.
pub type PitTicks = u64;

/// Nominal PIT interrupt frequency used by the RustOS compositor.
pub const PIT_HZ: u64 = 100;

/// Milliseconds represented by one tick at [`PIT_HZ`].
pub const MS_PER_TICK: u64 = 10;

/// Convert PIT ticks to milliseconds, saturating at [`u64::MAX`].
pub const fn ticks_to_ms(ticks: PitTicks) -> Millis {
    ticks.saturating_mul(MS_PER_TICK)
}

/// Convert milliseconds to whole PIT ticks, rounding down.
///
/// Use this when converting an already elapsed duration: a frame that has
/// reached 9 ms has not yet reached its first 10 ms PIT tick.
pub const fn ms_to_ticks_floor(ms: Millis) -> PitTicks {
    ms / MS_PER_TICK
}

/// Convert milliseconds to PIT ticks, rounding up.
///
/// Use this when scheduling a deadline. Rounding up guarantees that the
/// requested duration has elapsed before the sampled tick is accepted.
pub const fn ms_to_ticks_ceil(ms: Millis) -> PitTicks {
    let whole = ms / MS_PER_TICK;
    if ms.is_multiple_of(MS_PER_TICK) {
        whole
    } else {
        whole + 1
    }
}

/// Milliseconds elapsed between two PIT tick readings.
///
/// If `now_tick` is not ahead of `start_tick`, the result is zero. The
/// multiplication saturates instead of wrapping.
pub const fn elapsed_ms(start_tick: PitTicks, now_tick: PitTicks) -> Millis {
    now_tick
        .saturating_sub(start_tick)
        .saturating_mul(MS_PER_TICK)
}
