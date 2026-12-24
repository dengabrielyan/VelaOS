use rustos_ui_anim::{Direction, Easing, Fix, Group, Smoother, Timeline, Track, Tween, elapsed_ms};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowPose {
    Opening,
    Closing,
}

struct UiMotion {
    window: Group<Fix, 2>,
    menu: Timeline<i32, 2>,
    hover: Track<Fix>,
    cursor_x: Smoother,
    cursor_y: Smoother,
}

impl UiMotion {
    fn new() -> Self {
        Self {
            window: window_group(WindowPose::Opening),
            menu: Timeline::new([
                Track::new(Tween::new(-12, 0, 120).easing(Easing::QuadOut)),
                Track::new(Tween::new(0, 255, 90).delay(30)),
            ]),
            hover: Track::new(Tween::new(Fix::ZERO, Fix::ONE, 80).easing(Easing::QuadOut)),
            cursor_x: Smoother::new(Fix::ZERO, 50),
            cursor_y: Smoother::new(Fix::ZERO, 50),
        }
    }

    fn window_pose(&self, elapsed_ms: u64) -> (Fix, Fix) {
        let values = self.window.values_at(elapsed_ms);
        (values[0], values[1])
    }

    fn is_active(&self, now_ms: u64) -> bool {
        self.window.is_active_at(now_ms)
            || self.menu.is_active_at(now_ms)
            || self.hover.is_active_at(now_ms)
            || self.cursor_x.is_active()
            || self.cursor_y.is_active()
    }
}

fn window_group(pose: WindowPose) -> Group<Fix, 2> {
    let direction = match pose {
        WindowPose::Opening => Direction::Forward,
        WindowPose::Closing => Direction::Reverse,
    };
    Group::new([
        Track::new(
            Tween::new(Fix::from_fraction(4, 5), Fix::ONE, 160)
                .direction(direction)
                .easing(Easing::CubicOut),
        ),
        Track::new(
            Tween::new(Fix::ZERO, Fix::ONE, 120)
                .delay(20)
                .direction(direction)
                .easing(Easing::QuadOut),
        ),
    ])
}

#[test]
fn combined_ui_group_covers_window_menu_hover_and_cursor() {
    let mut motion = UiMotion::new();
    assert!(motion.is_active(0));
    assert_eq!(motion.window_pose(0), (Fix::from_fraction(4, 5), Fix::ZERO));
    assert_eq!(motion.menu.values_at(0), [-12, 0]);
    assert_eq!(motion.hover.value_at(0), Fix::ZERO);

    assert_eq!(motion.window_pose(160), (Fix::ONE, Fix::ONE));
    assert_eq!(motion.menu.values_at(120), [0, 255]);
    assert_eq!(motion.hover.value_at(80), Fix::ONE);

    // The cursor is an independent stateful filter driven by frame deltas.
    motion.cursor_x.set_target(Fix::saturating_from_int(640));
    motion.cursor_y.set_target(Fix::saturating_from_int(400));
    let start_tick = 1_000u64;
    let mut last_tick = start_tick;
    let mut now_tick = start_tick;
    for _ in 0..120 {
        now_tick += 1;
        let delta_ms = elapsed_ms(last_tick, now_tick);
        last_tick = now_tick;
        motion.cursor_x.step(delta_ms);
        motion.cursor_y.step(delta_ms);
    }

    assert_eq!(motion.cursor_x.value(), Fix::saturating_from_int(640));
    assert_eq!(motion.cursor_y.value(), Fix::saturating_from_int(400));
    assert!(!motion.is_active(elapsed_ms(start_tick, now_tick)));
}

#[test]
fn closing_reuses_the_same_window_group_in_reverse() {
    let closing = window_group(WindowPose::Closing);
    assert_eq!(closing.values_at(0), [Fix::ONE, Fix::ONE]);
    assert_eq!(
        closing.values_at(160),
        [Fix::from_fraction(4, 5), Fix::ZERO]
    );
    assert_eq!(
        closing.values_at(1_000),
        [Fix::from_fraction(4, 5), Fix::ZERO]
    );
    assert!(closing.is_active_at(159));
    assert!(closing.is_finished_at(160));
}

#[test]
fn readme_menu_and_cursor_examples_match_the_implementation() {
    let menu = Group::<i32, 2>::new([
        Track::new(Tween::new(-12, 0, 120).easing(Easing::QuadOut)),
        Track::starting_at(Tween::new(0, 255, 90).delay(30), 40),
    ]);
    assert!(menu.is_active_at(0));
    assert_eq!(menu.values_at(240), [0, 255]);
    assert!(menu.is_finished_at(240));

    let mut cursor = Smoother::new(Fix::saturating_from_int(640), 50);
    cursor.set_target(Fix::saturating_from_int(720));
    assert_eq!(cursor.step(0), Fix::saturating_from_int(640));
    assert_eq!(cursor.step(50), Fix::saturating_from_int(680));
    let after_16 = cursor.step(16);
    assert!(after_16 > Fix::saturating_from_int(680));
    assert!(after_16 < Fix::saturating_from_int(720));
    assert_eq!(cursor.step(10_000), Fix::saturating_from_int(720));
    assert!(cursor.is_settled());
}
