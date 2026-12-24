use rustos_ui_anim::{
    Fix, MS_PER_TICK, ONE_RAW, PIT_HZ, elapsed_ms, ms_to_ticks_ceil, ms_to_ticks_floor, ticks_to_ms,
};

#[test]
fn fixed_constants_and_conversions_are_exact() {
    assert_eq!(ONE_RAW, 65_536);
    assert_eq!(Fix::ZERO.raw(), 0);
    assert_eq!(Fix::HALF.raw(), 32_768);
    assert_eq!(Fix::ONE.raw(), 65_536);
    assert_eq!(Fix::MIN.raw(), i32::MIN);
    assert_eq!(Fix::MAX.raw(), i32::MAX);

    assert_eq!(Fix::from_int(0), Some(Fix::ZERO));
    assert_eq!(Fix::from_int(1), Some(Fix::ONE));
    assert_eq!(Fix::from_int(-1), Some(Fix::from_raw(-ONE_RAW)));
    assert_eq!(Fix::from_int(32_767).unwrap().to_int_floor(), 32_767);
    assert_eq!(Fix::from_int(-32_768).unwrap().raw(), i32::MIN);
    assert_eq!(Fix::from_int(32_768), None);
    assert_eq!(Fix::from_int(-32_769), None);
    assert_eq!(Fix::saturating_from_int(32_768), Fix::MAX);
    assert_eq!(Fix::saturating_from_int(-32_769), Fix::MIN);

    assert_eq!(Fix::from_raw(1234).raw(), 1234);
    assert_eq!(Fix::from_raw(1234).raw(), 1234);
}

#[test]
fn fixed_fraction_conversion_is_overflow_safe() {
    assert_eq!(Fix::from_fraction(0, 7), Fix::ZERO);
    assert_eq!(Fix::from_fraction(1, 2), Fix::HALF);
    assert_eq!(Fix::from_fraction(1, 1), Fix::ONE);
    assert_eq!(Fix::from_fraction(2, 1), Fix::saturating_from_int(2));
    assert_eq!(Fix::from_fraction(1, 3).raw(), 21_845);

    assert_eq!(Fix::from_fraction(u64::MAX, u64::MAX), Fix::ONE);
    assert_eq!(Fix::from_fraction(u64::MAX, 1), Fix::MAX);
    assert_eq!(Fix::from_fraction(0, 0), Fix::ZERO);
    assert_eq!(Fix::from_fraction(1, 0), Fix::MAX);
}

#[test]
fn fixed_clamping_and_rounding_are_predictable() {
    assert_eq!(Fix::from_raw(-50).clamp_unit(), Fix::ZERO);
    assert_eq!(Fix::from_raw(70_000).clamp_unit(), Fix::ONE);
    assert_eq!(Fix::HALF.clamp_unit(), Fix::HALF);

    assert_eq!(
        Fix::from_raw(300).clamp(Fix::ZERO, Fix::ONE),
        Fix::from_raw(300)
    );
    assert_eq!(Fix::from_raw(-300).clamp(Fix::ZERO, Fix::ONE), Fix::ZERO);
    assert_eq!(Fix::from_raw(70_000).clamp(Fix::ZERO, Fix::ONE), Fix::ONE);

    assert_eq!(Fix::from_raw(32_767).to_int_round(), 0);
    assert_eq!(Fix::from_raw(32_768).to_int_round(), 1);
    assert_eq!(Fix::from_raw(-32_767).to_int_round(), 0);
    assert_eq!(Fix::from_raw(-32_768).to_int_round(), -1);
    assert_eq!(Fix::from_raw(-32_768).to_int_floor(), -1);
    assert_eq!(Fix::from_raw(-1).to_int_floor(), -1);

    assert_eq!(Fix::ONE.scale_round(255), 255);
    assert_eq!(Fix::HALF.scale_round(255), 128);
    assert_eq!(Fix::ZERO.scale_round(i32::MAX), 0);
    assert_eq!(Fix::ONE.scale_round(i32::MAX), i32::MAX);
    assert_eq!(Fix::ONE.scale_round(i32::MIN), i32::MIN);
    assert_eq!(Fix::MIN.scale_round(i32::MIN), i32::MAX);
}

#[test]
fn fixed_arithmetic_saturates_instead_of_wrapping() {
    let one = Fix::ONE;
    let two = Fix::saturating_from_int(2);
    assert_eq!(one + two, Fix::saturating_from_int(3));
    assert_eq!(two - one, one);
    assert_eq!(two * Fix::HALF, one);
    assert_eq!(two / Fix::saturating_from_int(4), Fix::HALF);
    assert_eq!(-one, Fix::from_raw(-ONE_RAW));

    assert_eq!(Fix::MAX + one, Fix::MAX);
    assert_eq!(Fix::MIN - one, Fix::MIN);
    assert_eq!(Fix::MAX * Fix::MAX, Fix::MAX);
    assert_eq!(Fix::MIN * Fix::MIN, Fix::MAX);
    assert_eq!(Fix::MIN / Fix::from_raw(-1), Fix::MAX);
    assert_eq!(Fix::MIN.saturating_neg(), Fix::MAX);
    assert_eq!(Fix::MIN.abs(), Fix::MAX);

    assert_eq!(one / Fix::ZERO, Fix::MAX);
    assert_eq!((-one) / Fix::ZERO, Fix::MIN);
    assert_eq!(Fix::ZERO / Fix::ZERO, Fix::ZERO);

    let mut value = Fix::MAX;
    value += one;
    assert_eq!(value, Fix::MAX);
    value -= one;
    assert_eq!(value, Fix::MAX - one);
}

#[test]
fn fixed_lerp_has_exact_endpoints_and_clamps_extremes() {
    let a = Fix::from_raw(-12_345);
    let b = Fix::from_raw(98_765);
    assert_eq!(a.lerp(b, Fix::ZERO), a);
    assert_eq!(a.lerp(b, Fix::ONE), b);
    assert_eq!(a.lerp(b, Fix::HALF), Fix::from_raw(43_210));

    assert_eq!(
        Fix::MAX.lerp(Fix::MIN, Fix::saturating_from_int(2)),
        Fix::MIN
    );
    assert_eq!(
        Fix::MIN.lerp(Fix::MAX, Fix::saturating_from_int(-2)),
        Fix::MIN
    );
    assert_eq!(
        Fix::ZERO.lerp(Fix::ONE, Fix::from_fraction(11, 10)),
        Fix::from_raw(72_089)
    );
}

#[test]
fn pit_time_conversions_handle_rounding_and_overflow() {
    assert_eq!(PIT_HZ, 100);
    assert_eq!(MS_PER_TICK, 10);

    assert_eq!(ticks_to_ms(0), 0);
    assert_eq!(ticks_to_ms(1), 10);
    assert_eq!(ticks_to_ms(123), 1_230);
    assert_eq!(ticks_to_ms(u64::MAX), u64::MAX);

    assert_eq!(ms_to_ticks_floor(0), 0);
    assert_eq!(ms_to_ticks_floor(9), 0);
    assert_eq!(ms_to_ticks_floor(10), 1);
    assert_eq!(ms_to_ticks_floor(19), 1);
    assert_eq!(ms_to_ticks_floor(20), 2);
    assert_eq!(ms_to_ticks_floor(u64::MAX), u64::MAX / 10);

    assert_eq!(ms_to_ticks_ceil(0), 0);
    assert_eq!(ms_to_ticks_ceil(1), 1);
    assert_eq!(ms_to_ticks_ceil(9), 1);
    assert_eq!(ms_to_ticks_ceil(10), 1);
    assert_eq!(ms_to_ticks_ceil(11), 2);
    assert_eq!(ms_to_ticks_ceil(u64::MAX), u64::MAX / 10 + 1);

    assert_eq!(elapsed_ms(100, 100), 0);
    assert_eq!(elapsed_ms(100, 99), 0);
    assert_eq!(elapsed_ms(100, 101), 10);
    assert_eq!(elapsed_ms(0, 25), 250);
    assert_eq!(elapsed_ms(0, u64::MAX), u64::MAX);
    assert_eq!(elapsed_ms(u64::MAX, 0), 0);
}
