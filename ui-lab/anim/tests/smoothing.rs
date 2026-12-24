use rustos_ui_anim::{Fix, Smoother};

#[test]
fn smoother_is_settled_at_creation_until_retargeted() {
    let mut smoother = Smoother::new(Fix::saturating_from_int(10), 60);
    assert_eq!(smoother.value(), Fix::saturating_from_int(10));
    assert_eq!(smoother.target(), Fix::saturating_from_int(10));
    assert!(smoother.is_settled());
    assert!(!smoother.is_active());
    assert_eq!(smoother.step(100), Fix::saturating_from_int(10));

    smoother.set_target(Fix::saturating_from_int(20));
    assert_eq!(smoother.value(), Fix::saturating_from_int(10));
    assert_eq!(smoother.target(), Fix::saturating_from_int(20));
    assert!(smoother.is_active());
    assert_eq!(smoother.half_life_ms(), 60);
}

#[test]
fn half_life_halves_the_remaining_distance() {
    let mut smoother = Smoother::new(Fix::ZERO, 100);
    smoother.set_target(Fix::saturating_from_int(100));

    assert_eq!(smoother.step(0), Fix::ZERO);
    assert_eq!(smoother.step(100), Fix::saturating_from_int(50));
    assert_eq!(smoother.step(100), Fix::saturating_from_int(75));
    assert!(smoother.is_active());
    assert_eq!(smoother.step(10_000), Fix::saturating_from_int(100));
    assert!(smoother.is_settled());
}

#[test]
fn smoother_is_monotonic_in_both_directions_and_never_overshoots() {
    for (start, target) in [(0, 100), (100, 0), (-50, 75), (75, -50)] {
        let start = Fix::saturating_from_int(start);
        let target = Fix::saturating_from_int(target);
        let mut smoother = Smoother::new(start, 45);
        smoother.set_target(target);

        let rising = target > start;
        let mut previous = start;
        let mut settled_at = None;
        for step in 1..=200 {
            let current = smoother.step(10);
            if rising {
                assert!(current >= previous, "decreased while rising");
                assert!(current <= target, "overshot target while rising");
            } else {
                assert!(current <= previous, "increased while falling");
                assert!(current >= target, "overshot target while falling");
            }
            previous = current;
            if smoother.is_settled() {
                settled_at = Some(step);
                break;
            }
        }
        assert!(settled_at.is_some(), "smoother did not converge");
        assert_eq!(smoother.value(), target);
        assert_eq!(smoother.step(10), target);
    }
}

#[test]
fn tailored_half_life_and_extreme_inputs_are_safe() {
    let mut zero_half_life = Smoother::new(Fix::ZERO, 0);
    zero_half_life.set_target(Fix::ONE);
    assert!(zero_half_life.is_active());
    assert_eq!(zero_half_life.step(0), Fix::ONE);
    assert!(zero_half_life.is_settled());

    let mut snapping = Smoother::new(Fix::ZERO, 60);
    snapping.set_target(Fix::ONE);
    assert_eq!(snapping.step(959), Fix::from_raw(65_535));
    assert!(snapping.is_active());
    assert_eq!(snapping.step(1), Fix::ONE);
    assert!(snapping.is_settled());

    let mut haste = Smoother::new(Fix::from_raw(1), 60);
    haste.set_target(Fix::from_raw(0));
    assert_eq!(haste.step(10), Fix::ZERO);

    let mut huge = Smoother::new(Fix::ZERO, u64::MAX);
    huge.set_target(Fix::ONE);
    assert_eq!(huge.step(10), Fix::ZERO);
    assert!(huge.is_active());
    assert_eq!(huge.step(u64::MAX), Fix::from_raw(32_768));
    assert!(huge.is_active());

    huge.snap(Fix::saturating_from_int(7));
    assert_eq!(huge.value(), Fix::saturating_from_int(7));
    assert_eq!(huge.target(), Fix::saturating_from_int(7));
    assert!(huge.is_settled());
}

#[test]
fn smoothing_fixed_point_extremes_never_overflow() {
    let mut smoother = Smoother::new(Fix::MIN, 10);
    smoother.set_target(Fix::MAX);
    let first = smoother.step(10);
    assert!(first >= Fix::MIN && first <= Fix::MAX);
    assert!(first > Fix::MIN);
    assert_eq!(smoother.step(u64::MAX), Fix::MAX);
    assert!(smoother.is_settled());
}
