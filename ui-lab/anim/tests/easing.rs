use rustos_ui_anim::{
    Easing, Fix, ONE_RAW, cubic_in, cubic_in_out, cubic_out, ease_out_back, linear, quad_in,
    quad_in_out, quad_out, smootherstep, smoothstep,
};

#[test]
fn every_curve_has_exact_clamped_endpoints() {
    let below = Fix::from_raw(-50_000);
    let above = Fix::from_raw(ONE_RAW + 50_000);

    for curve in Easing::ALL {
        assert_eq!(curve.eval(Fix::ZERO).raw(), 0, "{curve:?}");
        assert_eq!(curve.eval(Fix::ONE).raw(), ONE_RAW, "{curve:?}");
        assert_eq!(curve.eval(below).raw(), 0, "{curve:?}");
        assert_eq!(curve.eval(above).raw(), ONE_RAW, "{curve:?}");
    }
}

#[test]
fn non_overshooting_curves_are_monotonic_over_the_whole_grid() {
    for curve in Easing::ALL {
        if curve == Easing::BackOut {
            continue;
        }
        let mut previous = curve.eval(Fix::from_raw(0)).raw();
        assert_eq!(previous, 0, "{curve:?}");
        for raw in 1..=ONE_RAW {
            let value = curve.eval(Fix::from_raw(raw)).raw();
            assert!(
                value >= previous,
                "{curve:?} decreased at raw {raw}: {previous} -> {value}"
            );
            assert!((0..=ONE_RAW).contains(&value), "{curve:?} left unit range");
            previous = value;
        }
        assert_eq!(previous, ONE_RAW, "{curve:?}");
    }
}

#[test]
fn known_midpoint_values_and_in_out_symmetry() {
    assert_eq!(linear(Fix::HALF).raw(), 32_768);
    assert_eq!(quad_in(Fix::HALF).raw(), 16_384);
    assert_eq!(quad_out(Fix::HALF).raw(), 49_152);
    assert_eq!(quad_in_out(Fix::HALF).raw(), 32_768);
    assert_eq!(cubic_in(Fix::HALF).raw(), 8_192);
    assert_eq!(cubic_out(Fix::HALF).raw(), 57_344);
    assert_eq!(cubic_in_out(Fix::HALF).raw(), 32_768);
    assert_eq!(smoothstep(Fix::HALF).raw(), 32_768);
    assert_eq!(smootherstep(Fix::HALF).raw(), 32_768);

    for raw in (0..=ONE_RAW).step_by(17) {
        let t = Fix::from_raw(raw);
        let complement = Fix::from_raw(ONE_RAW - raw);
        assert_eq!(quad_in(t).raw() + quad_out(complement).raw(), ONE_RAW);
        assert_eq!(cubic_in(t).raw() + cubic_out(complement).raw(), ONE_RAW);
        assert_eq!(
            quad_in_out(t).raw() + quad_in_out(complement).raw(),
            ONE_RAW
        );
        assert_eq!(
            cubic_in_out(t).raw() + cubic_in_out(complement).raw(),
            ONE_RAW
        );
    }

    for raw in (0..=ONE_RAW).step_by(13) {
        let t = Fix::from_raw(raw);
        let complement = Fix::from_raw(ONE_RAW - raw);
        let smooth_error = (smoothstep(t).raw() + smoothstep(complement).raw() - ONE_RAW).abs();
        let smoother_error =
            (smootherstep(t).raw() + smootherstep(complement).raw() - ONE_RAW).abs();
        assert!(smooth_error <= 1);
        assert!(smoother_error <= 1);
    }
}

#[test]
fn back_out_has_bounded_overshoot_and_returns_to_one() {
    let mut values = Vec::with_capacity((ONE_RAW + 1) as usize);
    let mut max_value = 0;
    let mut decreases = 0usize;
    let mut previous = i32::MIN;

    for raw in 0..=ONE_RAW {
        let value = ease_out_back(Fix::from_raw(raw)).raw();
        values.push(value);
        max_value = max_value.max(value);
        if value < previous {
            decreases += 1;
        }
        previous = value;
    }

    assert_eq!(values[0], 0);
    assert_eq!(values[ONE_RAW as usize], ONE_RAW);
    assert_eq!(values[ONE_RAW as usize - 1], ONE_RAW);
    assert_eq!(max_value, 72_089);
    assert!(max_value > ONE_RAW);
    assert!(max_value <= Fix::from_fraction(110, 100).raw());
    assert!(decreases > 0, "ease-out-back must overshoot and come back");
    assert!(values.iter().all(|value| *value >= 0));
    assert!(values.iter().all(|value| *value <= max_value));
}

#[test]
fn free_functions_match_enum_variants() {
    for raw in (0..=ONE_RAW).step_by(97) {
        let t = Fix::from_raw(raw);
        assert_eq!(linear(t), Easing::Linear.eval(t));
        assert_eq!(quad_in(t), Easing::QuadIn.eval(t));
        assert_eq!(quad_out(t), Easing::QuadOut.eval(t));
        assert_eq!(quad_in_out(t), Easing::QuadInOut.eval(t));
        assert_eq!(cubic_in(t), Easing::CubicIn.eval(t));
        assert_eq!(cubic_out(t), Easing::CubicOut.eval(t));
        assert_eq!(cubic_in_out(t), Easing::CubicInOut.eval(t));
        assert_eq!(ease_out_back(t), Easing::BackOut.eval(t));
        assert_eq!(smoothstep(t), Easing::Smoothstep.eval(t));
        assert_eq!(smootherstep(t), Easing::Smootherstep.eval(t));
    }
}
