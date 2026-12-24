use rustos_ui_anim::{Easing, Fix, Group, Repeat, Timeline, Track, Tween};

#[test]
fn window_scale_and_fade_group_reports_exact_completion() {
    let window = Group::<Fix, 2>::new([
        Track::new(Tween::new(Fix::from_fraction(4, 5), Fix::ONE, 160).easing(Easing::CubicOut)),
        Track::new(
            Tween::new(Fix::ZERO, Fix::ONE, 120)
                .delay(20)
                .easing(Easing::QuadOut),
        ),
    ]);

    assert_eq!(window.values_at(0), [Fix::from_fraction(4, 5), Fix::ZERO]);
    assert_eq!(window.values_at(20), [Fix::from_raw(56_755), Fix::ZERO]);
    assert_eq!(
        window.values_at(80),
        [Fix::from_raw(63_898), Fix::from_raw(49_152),]
    );
    assert_eq!(window.values_at(160), [Fix::ONE, Fix::ONE]);
    assert_eq!(window.values_at(1_000), [Fix::ONE, Fix::ONE]);

    assert!(window.is_active_at(0));
    assert!(window.is_active_at(20));
    assert!(window.is_active_at(80));
    assert!(window.is_active_at(159));
    assert!(window.is_finished_at(160));
    assert_eq!(window.active_count(0), 2);
    assert_eq!(window.active_count(140), 1);
    assert_eq!(window.active_count(160), 0);
}

#[test]
fn menu_slide_and_fade_use_i32_tracks_without_alloc() {
    let menu = Timeline::<i32, 2>::new([
        Track::new(Tween::new(-12, 0, 120).easing(Easing::QuadOut)),
        Track::new(Tween::new(0, 255, 90).delay(30)),
    ]);

    assert_eq!(menu.values_at(0), [-12, 0]);
    assert_eq!(menu.values_at(60), [-3, 85]);
    assert_eq!(menu.values_at(100), [0, 198]);
    assert_eq!(menu.values_at(120), [0, 255]);
    assert!(menu.is_active_at(119));
    assert!(!menu.is_active_at(120));
    assert_eq!(menu.value_at(0, 60), Some(-3));
    assert_eq!(menu.value_at(1, 60), Some(85));
    assert_eq!(menu.value_at(2, 60), None);
    assert!(menu.track(2).is_none());
}

#[test]
fn track_start_offsets_are_pending_before_they_begin() {
    let track = Track::new(Tween::new(0, 100, 100)).with_start(50);
    assert_eq!(track.start_ms(), 50);
    assert_eq!(track.value_at(0), 0);
    assert_eq!(track.value_at(49), 0);
    assert_eq!(track.value_at(50), 0);
    assert_eq!(track.value_at(100), 50);
    assert_eq!(track.value_at(149), 99);
    assert_eq!(track.value_at(150), 100);

    assert!(track.is_active_at(0));
    assert!(track.is_active_at(49));
    assert!(track.is_active_at(50));
    assert!(track.is_active_at(149));
    assert!(track.is_finished_at(150));
    assert_eq!(track.tween().duration_ms(), 100);

    let explicit = Track::starting_at(Tween::new(0, 100, 100), 50);
    assert_eq!(explicit, track);
    assert_eq!(explicit.into_tween().duration_ms(), 100);
}

#[test]
fn future_tracks_keep_the_group_active_until_everything_settles() {
    let timeline = Timeline::<i32, 2>::new([
        Track::new(Tween::new(0, 10, 50)),
        Track::new(Tween::new(100, 200, 50)).with_start(100),
    ]);

    assert!(timeline.is_active_at(0));
    assert!(timeline.is_active_at(60));
    assert!(timeline.is_active_at(99));
    assert_eq!(timeline.values_at(60), [10, 100]);
    assert!(timeline.is_active_at(100));
    assert_eq!(timeline.values_at(125), [10, 150]);
    assert!(timeline.is_active_at(149));
    assert!(!timeline.is_active_at(150));
    assert_eq!(timeline.active_count(60), 1);
    assert_eq!(timeline.active_count(100), 1);
    assert_eq!(timeline.active_count(150), 0);
}

#[test]
fn infinite_and_empty_timelines_have_clear_activity_predicates() {
    let looping =
        Timeline::<i32, 1>::new([Track::new(Tween::new(0, 100, 100).repeat(Repeat::Loop))]);
    assert!(looping.is_active_at(u64::MAX));
    assert!(!looping.is_finished_at(u64::MAX));
    assert_eq!(looping.values_at(250), [50]);

    let empty = Timeline::<i32, 0>::new([]);
    assert!(!empty.is_active_at(0));
    assert!(!empty.is_active_at(u64::MAX));
    assert!(empty.is_finished_at(0));
    assert_eq!(empty.values_at(123), [0i32; 0]);
    assert_eq!(empty.active_count(123), 0);
}

#[test]
fn timeline_mutation_and_single_track_sampling_work() {
    let mut timeline = Timeline::<Fix, 1>::new([Track::new(Tween::new(Fix::ZERO, Fix::ONE, 100))]);
    assert_eq!(timeline.track_mut(0).map(|track| track.start_ms()), Some(0));
    *timeline.track_mut(0).unwrap() = Track::starting_at(Tween::new(Fix::ZERO, Fix::ONE, 100), 40);
    assert_eq!(timeline.tracks()[0].start_ms(), 40);
    assert_eq!(timeline.value_at(0, 90), Some(Fix::HALF));

    let refreshed: Vec<_> = timeline.values_at(140).to_vec();
    assert_eq!(refreshed, vec![Fix::ONE]);
}
