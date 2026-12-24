use rustos_ui_anim::{AnimValue, Direction, Easing, Fix, Repeat, Transition, Tween};

fn ix(value: i32) -> i32 {
    value
}

#[test]
fn i32_tween_is_deterministic_and_reaches_exact_endpoints() {
    let tween = Tween::new(ix(0), ix(100), 1_000);
    assert_eq!(tween.value_at(0), 0);
    assert_eq!(tween.value_at(250), 25);
    assert_eq!(tween.value_at(500), 50);
    assert!((99..=100).contains(&tween.value_at(999)));
    assert_eq!(tween.value_at(1_000), 100);
    assert_eq!(tween.value_at(1_001), 100);
    assert_eq!(tween.value_at(u64::MAX), 100);

    let first: Vec<_> = (0..=1_000).step_by(37).map(|t| tween.value_at(t)).collect();
    let second: Vec<_> = (0..=1_000).step_by(37).map(|t| tween.value_at(t)).collect();
    assert_eq!(first, second);
}

#[test]
fn fixed_tween_interpolates_and_honors_easing() {
    let linear_tween = Tween::new(Fix::ZERO, Fix::ONE, 100);
    assert_eq!(linear_tween.value_at(0), Fix::ZERO);
    assert_eq!(linear_tween.value_at(50), Fix::HALF);
    assert_eq!(linear_tween.value_at(100), Fix::ONE);
    assert_eq!(linear_tween.value_at(500), Fix::ONE);

    let eased = Tween::new(Fix::ZERO, Fix::ONE, 100).easing(Easing::QuadIn);
    assert_eq!(eased.value_at(50), Fix::from_raw(16_384));
    assert_eq!(eased.value_at(100), Fix::ONE);
}

#[test]
fn delay_keeps_start_pose_and_shifts_completion_boundaries() {
    let tween = Tween::new(0, 100, 100).delay(50);
    assert_eq!(tween.value_at(0), 0);
    assert_eq!(tween.value_at(49), 0);
    assert_eq!(tween.value_at(50), 0);
    assert_eq!(tween.value_at(100), 50);
    assert_eq!(tween.value_at(149), 99);
    assert_eq!(tween.value_at(150), 100);
    assert!(tween.is_active_at(0));
    assert!(tween.is_active_at(49));
    assert!(tween.is_active_at(50));
    assert!(tween.is_active_at(149));
    assert!(tween.is_finished_at(150));
    assert!(tween.is_finished_at(151));
}

#[test]
fn reverse_swaps_endpoints_but_not_the_progress_clock() {
    let forward = Tween::new(0, 100, 100);
    let reversed = Tween::new(0, 100, 100).direction(Direction::Reverse);

    assert_eq!(reversed.value_at(0), 100);
    assert_eq!(reversed.value_at(25), 75);
    assert_eq!(reversed.value_at(50), 50);
    assert_eq!(reversed.value_at(100), 0);
    assert_eq!(reversed.value_at(100), 0);
    assert_eq!(forward.progress_at(37), reversed.progress_at(37));
    assert_eq!(reversed.start_value(), 100);
    assert_eq!(reversed.final_value(), 0);

    let delayed = reversed.delay(40);
    assert_eq!(delayed.value_at(0), 100);
    assert_eq!(delayed.value_at(40), 100);
    assert_eq!(delayed.value_at(90), 50);
    assert_eq!(delayed.value_at(140), 0);
}

#[test]
fn zero_duration_settles_at_delay_for_every_repeat_mode() {
    for repeat in [Repeat::Once, Repeat::Loop, Repeat::PingPong] {
        let tween = Tween::new(0, 100, 0).delay(50).repeat(repeat);
        assert_eq!(tween.value_at(0), 0);
        assert_eq!(tween.value_at(49), 0);
        assert!(tween.is_active_at(49));
        assert_eq!(tween.value_at(50), 100);
        assert_eq!(tween.value_at(500), 100);
        assert!(!tween.is_active_at(50));
        assert!(tween.is_finished_at(50));
    }
}

#[test]
fn loop_wraps_and_pingpong_reverses_monotonically() {
    let looping = Tween::new(0, 100, 100).repeat(Repeat::Loop);
    assert_eq!(looping.value_at(0), 0);
    assert_eq!(looping.value_at(50), 50);
    assert_eq!(looping.value_at(99), 99);
    assert_eq!(looping.value_at(100), 0);
    assert_eq!(looping.value_at(125), 25);
    assert_eq!(looping.value_at(150), 50);
    assert!(looping.is_active_at(10_000_000));
    assert!(!looping.is_finished_at(u64::MAX));

    let pingpong = Tween::new(0, 100, 100).repeat(Repeat::PingPong);
    assert_eq!(pingpong.value_at(0), 0);
    assert_eq!(pingpong.value_at(50), 50);
    assert_eq!(pingpong.value_at(100), 100);
    assert_eq!(pingpong.value_at(125), 75);
    assert_eq!(pingpong.value_at(150), 50);
    assert_eq!(pingpong.value_at(175), 25);
    assert_eq!(pingpong.value_at(200), 0);
    assert_eq!(pingpong.value_at(250), 50);
    assert!(pingpong.is_active_at(u64::MAX));

    let reversed = pingpong.direction(Direction::Reverse);
    assert_eq!(reversed.value_at(0), 100);
    assert_eq!(reversed.value_at(100), 0);
    assert_eq!(reversed.value_at(200), 100);
    assert_eq!(reversed.value_at(150), 50);
}

#[test]
fn delay_is_applied_once_not_to_each_repeat_cycle() {
    let looping = Tween::new(0, 100, 100).delay(50).repeat(Repeat::Loop);
    assert_eq!(looping.value_at(50), 0);
    assert_eq!(looping.value_at(100), 50);
    assert_eq!(looping.value_at(150), 0);
    assert_eq!(looping.value_at(200), 50);

    let pingpong = Tween::new(0, 100, 100).delay(50).repeat(Repeat::PingPong);
    assert_eq!(pingpong.value_at(50), 0);
    assert_eq!(pingpong.value_at(150), 100);
    assert_eq!(pingpong.value_at(250), 0);
}

#[test]
fn back_out_may_overshoot_but_endpoints_stay_exact() {
    let tween = Tween::new(100, 0, 1_000).easing(Easing::BackOut);
    assert_eq!(tween.value_at(0), 100);
    assert_eq!(tween.value_at(500), -9);
    assert!(tween.value_at(500) < 0);
    assert_eq!(tween.value_at(1_000), 0);
    assert!(tween.eased_progress_at(500) > Fix::ONE);
}

#[test]
fn extreme_values_and_times_are_clamped_without_overflow() {
    let full_i32 = Tween::new(i32::MIN, i32::MAX, 100);
    assert_eq!(full_i32.value_at(0), i32::MIN);
    assert_eq!(full_i32.value_at(50), 0);
    assert_eq!(full_i32.value_at(100), i32::MAX);
    assert_eq!(full_i32.value_at(u64::MAX), i32::MAX);

    let overshooting = full_i32.easing(Easing::BackOut);
    assert_eq!(overshooting.value_at(0), i32::MIN);
    assert_eq!(overshooting.value_at(100), i32::MAX);
    assert_eq!(overshooting.value_at(50), i32::MAX);

    let huge_delay = Tween::new(0, 100, 10).delay(u64::MAX - 5);
    assert_eq!(huge_delay.value_at(u64::MAX), 50);
    assert!(huge_delay.is_active_at(u64::MAX));

    let at_max_delay = Tween::new(0, 100, 1).delay(u64::MAX);
    assert_eq!(at_max_delay.value_at(u64::MAX), 0);
    assert!(at_max_delay.is_active_at(u64::MAX));

    let huge_pingpong = Tween::new(0, 100, u64::MAX).repeat(Repeat::PingPong);
    assert_eq!(huge_pingpong.value_at(u64::MAX), 100);
    assert!(huge_pingpong.is_active_at(u64::MAX));

    assert_eq!(
        AnimValue::interpolate(i32::MIN, i32::MAX, Fix::ZERO),
        i32::MIN
    );
    assert_eq!(
        AnimValue::interpolate(i32::MIN, i32::MAX, Fix::ONE),
        i32::MAX
    );
    assert_eq!(
        AnimValue::interpolate(Fix::MIN, Fix::MAX, Fix::saturating_from_int(2)),
        Fix::MAX
    );
}

#[test]
fn defaults_builders_getters_and_transition_alias_match() {
    let tween: Transition<i32> = Tween::new(-10, 10, 250);
    assert_eq!(tween.from_value(), -10);
    assert_eq!(tween.to_value(), 10);
    assert_eq!(tween.duration_ms(), 250);
    assert_eq!(tween.delay_ms(), 0);
    assert_eq!(tween.easing_kind(), Easing::Linear);
    assert_eq!(tween.play_direction(), Direction::Forward);
    assert_eq!(tween.play_repeat(), Repeat::Once);
    assert_eq!(tween.start_value(), -10);
    assert_eq!(tween.final_value(), 10);

    let configured = tween
        .delay(30)
        .easing(Easing::CubicOut)
        .direction(Direction::Reverse)
        .repeat(Repeat::Loop);
    assert_eq!(configured.delay_ms(), 30);
    assert_eq!(configured.easing_kind(), Easing::CubicOut);
    assert_eq!(configured.play_direction(), Direction::Reverse);
    assert_eq!(configured.play_repeat(), Repeat::Loop);
}
