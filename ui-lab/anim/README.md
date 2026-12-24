# rustos-ui-anim

A small, standalone UI animation crate for RustOS. It is:

* `no_std`, with no dependencies and no `unsafe`;
* integer-only: Q16.16 fixed point (`Fix`) and `i32` arithmetic, with no
  binary floating-point types anywhere in `src/`;
* deterministic: `Tween::value_at(elapsed_ms)` and `Track::value_at(elapsed_ms)`
  depend only on their configuration and the supplied time;
* allocation-free: timelines use fixed-size arrays `[Track<T>; N]`;
* tuned for the 100 Hz PIT: tick/millisecond conversions are built in and all
  animation times are expressed in milliseconds.

It was developed and tested with Rust 1.98.1 and edition 2024.

```text
cd outputs/rustos/ui-lab/anim
cargo test
cargo check --lib --target x86_64-unknown-uefi
```

## Semantics

* `elapsed_ms` passed to a tween or track **includes** its delay. A tween with
  `delay(50)` is still at its start value during `0..50` ms and begins moving
  at 50 ms.
* `Direction::Forward` runs `from -> to`. `Direction::Reverse` runs `to -> from`
  (the clock still runs forward; only the endpoints are swapped).
* `Repeat::Loop` jumps back to the start after each duration.
  `Repeat::PingPong` has a period of `2 * duration`: it advances to the end
  and returns to the start.
* Duration zero settles immediately at the end value once the delay expires,
  even for `Loop` and `PingPong`. This prevents an animation with no time base
  from staying active forever.
* `is_active_at(elapsed_ms)` is true while a tween/track still has a pending
  delay, future start or unfinished cycle. A non-zero `Loop` or `PingPong`
  stays active indefinitely. The inverted predicate is `is_finished_at`.
  `Track::is_active_at` also returns true before its `start_ms`, so a scheduler
  knows a future track has not been retired yet.
* Every pacing curve clamps its input to `[0, 1]` and has exact endpoints.
  `BackOut` intentionally overshoots to `1.09999...`; every other curve stays
  inside `[0, 1]` and is monotonic.
* `Fix` is signed Q16.16 with raw range `i32::MIN..=i32::MAX`
  (`-32768.0..=32767.99998`). Arithmetic and interpolation saturate instead of
  wrapping. Interpolation of `i32` and `Fix` output rounds to the nearest
  output unit, while preserving exact endpoints.

## API tour

### Time units and fixed point

```rust
use rustos_ui_anim::{
    Fix, MS_PER_TICK, PIT_HZ, elapsed_ms, ms_to_ticks_ceil, ms_to_ticks_floor,
    ticks_to_ms,
};

const _: (u64, u64) = (PIT_HZ, MS_PER_TICK); // 100 Hz, 10 ms per tick

let start_tick = 1_000u64;
let now_tick = 1_007u64;
let elapsed = elapsed_ms(start_tick, now_tick); // 70 ms, saturating

let rounded_up = ms_to_ticks_ceil(71);   // 8 ticks: never wake early
let rounded_down = ms_to_ticks_floor(71); // 7 ticks: elapsed time only
let now_ms = ticks_to_ms(now_tick);      // 10_070 ms, saturating

let scale = Fix::from_fraction(4, 5);       // 0.8
let alpha_255 = scale.scale_round(255);     // 204, rounded
let pixel_w = scale.scale_round(320);       // 256
let half = Fix::HALF;                       // 0.5
let one_plus = Fix::ONE + Fix::HALF;        // 1.5, operators saturate
```

### Easing

`Easing` has `Linear`, `QuadIn`, `QuadOut`, `QuadInOut`, `CubicIn`,
`CubicOut`, `CubicInOut`, `BackOut`, `Smoothstep` and `Smootherstep`.
Free functions (`linear`, `quad_in`, `ease_out_back`, `smoothstep`, ...) wrap
the same evaluators.

```rust
use rustos_ui_anim::{Easing, Fix};

let t = Fix::HALF;
assert_eq!(Easing::Linear.eval(t), Fix::HALF);
assert_eq!(Easing::QuadIn.eval(t), Fix::from_raw(16_384));
assert_eq!(Easing::CubicOut.eval(t), Fix::from_raw(57_344));
assert_eq!(Easing::Smoothstep.eval(Fix::ZERO), Fix::ZERO);
assert_eq!(Easing::Smoothstep.eval(Fix::ONE), Fix::ONE);
```

### Tweens and transitions

`Transition<T>` is an alias for `Tween<T>`. `AnimValue` is implemented for
`i32` and `Fix`, so no conversion layer is needed for pixel offsets, alpha
values or fixed-point scale factors.

```rust
use rustos_ui_anim::{
    Direction, Easing, Fix, Repeat, Transition, Tween,
};

let window_open: Transition<Fix> =
    Tween::new(Fix::from_fraction(4, 5), Fix::ONE, 160)
        .easing(Easing::CubicOut);
let window_close = window_open.direction(Direction::Reverse);

let menu_slide = Tween::new(-12, 0, 120).easing(Easing::QuadOut);
let hover_fade = Tween::new(Fix::ZERO, Fix::ONE, 80).easing(Easing::QuadOut);
let spinner = Tween::new(0, 360, 1_000).repeat(Repeat::Loop);
let breathe = Tween::new(0, 100, 500).repeat(Repeat::PingPong);

assert_eq!(menu_slide.value_at(0), -12);
assert_eq!(menu_slide.value_at(60), -3);
assert_eq!(menu_slide.value_at(120), 0);
assert_eq!(menu_slide.value_at(10_000), 0);

assert_eq!(window_close.value_at(0), Fix::ONE);
assert_eq!(window_close.value_at(160), Fix::from_fraction(4, 5));

assert!(spinner.is_active_at(1_000_000));
assert!(breathe.is_active_at(1_000_000));
assert!(!window_open.is_active_at(160));
```

Useful configuration methods are `delay`, `easing`, `direction` and `repeat`.
Useful getters are `duration_ms`, `delay_ms`, `easing_kind`,
`play_direction`, `play_repeat`, `start_value`, `final_value`,
`progress_at` and `eased_progress_at`.

### Tracks, groups and timelines

`Track<T>` puts a `Tween<T>` at a timeline-relative start offset.
`Timeline<T, N>` (also exported as `Group<T, N>`) combines `N` parallel tracks
without an allocator.

```rust
use rustos_ui_anim::{Easing, Fix, Group, Track, Tween};

let window_open = Group::<Fix, 2>::new([
    // 0: scale
    Track::new(
        Tween::new(Fix::from_fraction(4, 5), Fix::ONE, 160)
            .easing(Easing::CubicOut),
    ),
    // 1: fade in after a 20 ms delay
    Track::new(
        Tween::new(Fix::ZERO, Fix::ONE, 120)
            .delay(20)
            .easing(Easing::QuadOut),
    ),
]);

assert_eq!(
    window_open.values_at(0),
    [Fix::from_fraction(4, 5), Fix::ZERO]
);
assert!(window_open.is_active_at(159));
assert_eq!(window_open.values_at(160), [Fix::ONE, Fix::ONE]);
assert!(window_open.is_finished_at(160));
assert_eq!(window_open.active_count(140), 1);

// A track can start later on the shared timeline.
let menu = Group::<i32, 2>::new([
    Track::new(Tween::new(-12, 0, 120).easing(Easing::QuadOut)),
    Track::starting_at(Tween::new(0, 255, 90).delay(30), 40),
]);
assert!(menu.is_active_at(0)); // future track keeps the group active
assert_eq!(menu.values_at(240), [0, 255]);
assert!(menu.is_finished_at(240));
```

The script-tested equivalent of these groups, covering windows, menu, hover
and cursor smoothing together, is in `tests/ui_group.rs`.

### Stateful cursor smoothing

`Smoother` is a first-order exponential filter with a half-life. It is driven
by frame deltas rather than absolute elapsed time, never overshoots and snaps
exactly to the target.

```rust
use rustos_ui_anim::{Fix, Smoother};

let mut cursor_x = Smoother::new(Fix::saturating_from_int(640), 50);
cursor_x.set_target(Fix::saturating_from_int(720));

assert_eq!(cursor_x.step(0), Fix::saturating_from_int(640));
assert_eq!(cursor_x.step(50), Fix::saturating_from_int(680)); // half the distance
assert!(cursor_x.is_active());
let after_16 = cursor_x.step(16);
assert!(after_16 > Fix::saturating_from_int(680));
assert!(after_16 < Fix::saturating_from_int(720)); // about 688
assert_eq!(cursor_x.step(10_000), Fix::saturating_from_int(720));
assert!(cursor_x.is_settled());
```

## Integrating with `outputs/rustos/gui/src/ui.rs`

`Ui` is deliberately independent of hardware, so all of its motion can reuse
the existing `Ui::ticks` counter and be tested by calling `Ui::tick` with fake
values. Add the crate to `outputs/rustos/gui/Cargo.toml` (and to
`outputs/rustos/kernel-v3/Cargo.toml` if `gui.rs` also imports its types):

```toml
[dependencies]
rustos-ui-anim = { path = "../ui-lab/anim" }
```

### Motion state and transitions

Keep hit-testing and drawing coordinates separate for the pointer: `Ui.cursor`
must remain the immediate logical pointer used by hit tests, while the
`UiMotion` smoothers are only the rendered cursor position. Likewise, keep
the existing `window.rect` / `menu_rect` geometry unchanged and apply scale,
offset and alpha at draw time.

```rust
use rustos_ui_anim::{
    Direction, Easing, Fix, Group, Smoother, Timeline, Track, Tween,
};

pub struct UiMotion {
    pub window: Group<Fix, 2>,   // [scale, fade]
    pub menu: Timeline<i32, 2>,  // [slide_dx, opacity 0..=255]
    pub hover: Track<Fix>,       // hover fade
    pub cursor_x: Smoother,      // rendered pointer only
    pub cursor_y: Smoother,
}

impl UiMotion {
    pub fn window_transition(opening: bool) -> Group<Fix, 2> {
        let direction = if opening {
            Direction::Forward
        } else {
            Direction::Reverse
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

    pub fn menu_transition() -> Timeline<i32, 2> {
        Timeline::new([
            Track::new(Tween::new(-12, 0, 120).easing(Easing::QuadOut)),
            Track::new(Tween::new(0, 255, 90).delay(30)),
        ])
    }

    pub fn hover_transition(appearing: bool) -> Track<Fix> {
        let direction = if appearing {
            Direction::Forward
        } else {
            Direction::Reverse
        };
        Track::new(
            Tween::new(Fix::ZERO, Fix::ONE, 80)
                .direction(direction)
                .easing(Easing::QuadOut),
        )
    }
}
```

Add fields to `Ui`:

```rust
pub motion: UiMotion,
window_started_tick: u64,
menu_started_tick: u64,
hover_started_tick: u64,
last_motion_tick: u64,
```

Initialize `motion` with `UiMotion::window_transition(true)`,
`UiMotion::menu_transition()`, `Track::new(Tween::new(Fix::ZERO, Fix::ZERO, 0))`
for the initially-unhovered `hover` track, and two
`Smoother::new(Fix::saturating_from_int(initial_cursor), 50)` values. In
`ui.rs` event handlers, when `Effect::WindowOpened`, `Effect::MenuOpened` or a
hover change is detected, replace the corresponding `Timeline`/`Track` with a
fresh transition and record `self.ticks` in its `*_started_tick`.

In `Ui::tick(&mut self, ticks, uptime_ms, wall)`, advance the state and damage
only regions whose animation is still active:

```rust
use rustos_ui_anim::elapsed_ms;

// Frame delta in milliseconds (0 on non-monotonic test input).
let dt_ms = elapsed_ms(self.last_motion_tick, ticks);
self.last_motion_tick = ticks;

// Keep Ui::cursor logical; smooth only the drawn pointer.
self.motion.cursor_x.set_target(Fix::saturating_from_int(self.cursor.x));
self.motion.cursor_y.set_target(Fix::saturating_from_int(self.cursor.y));
self.motion.cursor_x.step(dt_ms);
self.motion.cursor_y.step(dt_ms);

let window_ms = elapsed_ms(self.window_started_tick, ticks);
if self.motion.window.is_active_at(window_ms) {
    if let Some(window) = self.wm.focused_window() {
        let rect = window.rect;
        self.damage_outer(rect);
    }
}

let menu_ms = elapsed_ms(self.menu_started_tick, ticks);
if self.motion.menu.is_active_at(menu_ms) {
    self.damage_menu();
}

let hover_ms = elapsed_ms(self.hover_started_tick, ticks);
if self.motion.hover.is_active_at(hover_ms) {
    // Damage the hovered item's rectangle here.
}

if self.motion.cursor_x.is_active() || self.motion.cursor_y.is_active() {
    // Damage the old and new rendered cursor rectangles.
}

// In paint_scene:
let [scale, fade] = self.motion.window.values_at(window_ms);
let [slide_dx, opacity] = self.motion.menu.values_at(menu_ms);
let hover_alpha = self.motion.hover.value_at(hover_ms).scale_round(255) as u8;
```

Because `Track`/`Timeline` take elapsed time from their own start, use
`elapsed_ms(started_tick, ticks)` for the local time passed to `is_active_at`
and `values_at`. Do not pass an absolute uptime unless the timeline really
started at tick zero.

Deterministic state-machine test (no hardware, no wall clock):

```rust
#[test]
fn motion_is_exact_at_100hz_boundaries() {
    use rustos_ui_anim::{Fix, Smoother, elapsed_ms};

    let motion = UiMotion::window_transition(true);
    let start = 500u64; // arbitrary fake PIT tick

    assert_eq!(
        motion.values_at(elapsed_ms(start, 500)),
        [Fix::from_fraction(4, 5), Fix::ZERO]
    );
    assert!(motion.is_active_at(elapsed_ms(start, 515))); // 150 ms
    assert_eq!(
        motion.values_at(elapsed_ms(start, 516)),          // 160 ms
        [Fix::ONE, Fix::ONE]
    );
    assert!(!motion.is_active_at(elapsed_ms(start, 516)));

    let mut cursor = Smoother::new(Fix::saturating_from_int(10), 50);
    cursor.set_target(Fix::saturating_from_int(110));
    assert_eq!(cursor.step(50), Fix::saturating_from_int(60));
}
```

## Integrating with `outputs/rustos/kernel-v3/src/gui.rs`

The kernel's main loop already runs from `pit::ticks()` and idles with
`arch::hlt()`, so it is the right place to supply the 100 Hz frame timestamp.
The important change is to update `ui` on every frame instead of only when
the clock/About fields refresh:

```rust
// Once near the top of the loop:
let ticks = pit::ticks();
let now_ms = rustos_ui_anim::ticks_to_ms(ticks);

// Keep the existing 10 Hz CMOS/About cadence, but tick motion every frame.
let wall = if ticks / 10 != last_clock / 10 {
    last_clock = ticks;
    rtc::wall_time()
} else {
    ui.wall
};
ui.tick(ticks, now_ms, wall);
```

The existing 10 Hz throttle inside `Ui::tick` for About remains effective,
while `UiMotion` receives a 10 ms delta on every PIT wake-up. Keep the
`drain_pending`, `paint_and_present` and `arch::hlt()` sequence unchanged.
Animated damage is recorded by `Ui::tick` only while the active predicate is
true, so a settled desktop does no extra repaint work.

If an animation is owned directly by `gui.rs`, derive its local time from the
PIT tick at which it started:

```rust
use rustos_ui_anim::{Easing, Fix, Group, Track, Tween, elapsed_ms, ms_to_ticks_ceil};

let window_open = Group::<Fix, 2>::new([
    Track::new(
        Tween::new(Fix::from_fraction(4, 5), Fix::ONE, 160)
            .easing(Easing::CubicOut),
    ),
    Track::new(
        Tween::new(Fix::ZERO, Fix::ONE, 120)
            .delay(20)
            .easing(Easing::QuadOut),
    ),
]);

let opened_at_tick = pit::ticks();
let elapsed = elapsed_ms(opened_at_tick, pit::ticks());
let [scale, fade] = window_open.values_at(elapsed);

if window_open.is_active_at(elapsed) {
    // `rect` is the window's screen rectangle.
    ui.damage(rustos_gui::geom::shadow_outer(rect));
}

// For a deadline-driven scheduler: 160 ms is exactly 16 ticks at 100 Hz.
let done_tick = opened_at_tick.saturating_add(ms_to_ticks_ceil(160));
```

`is_active_at` including pending delays is what keeps the damaged rectangle
alive during a delayed fade. Once it returns false, stop adding that rect to
the dirty set; input and other UI state can still damage the same rect.

The same scenario can be tested on the host without booting the kernel:

```rust
#[test]
fn window_open_finishes_on_the_16th_pit_tick() {
    let open = Group::<Fix, 2>::new([
        Track::new(
            Tween::new(Fix::from_fraction(4, 5), Fix::ONE, 160)
                .easing(Easing::CubicOut),
        ),
        Track::new(
            Tween::new(Fix::ZERO, Fix::ONE, 120)
                .delay(20)
                .easing(Easing::QuadOut),
        ),
    ]);
    let start = 1_000u64;

    assert_eq!(
        open.values_at(elapsed_ms(start, 1_000)),
        [Fix::from_fraction(4, 5), Fix::ZERO]
    );
    assert!(open.is_active_at(elapsed_ms(start, 1_015)));
    assert_eq!(
        open.values_at(elapsed_ms(start, 1_016)),
        [Fix::ONE, Fix::ONE]
    );
    assert!(!open.is_active_at(elapsed_ms(start, 1_016)));
}
```

The kernel test should pass tick values directly to `elapsed_ms` and never
read `pit::ticks()` inside the animation library. That keeps the same code
deterministic on the host and in the guest.

## Limitations and design notes

* **100 Hz timing granularity.** `pit::ticks()` advances in 10 ms steps.
  Durations not divisible by 10 ms are sampled at the next tick. Use
  `ms_to_ticks_ceil` for deadlines; animations themselves still accept exact
  millisecond durations.
* **Q16.16 range.** `Fix` covers about `-32768..32768`; coordinates or
  dimensions outside that range saturate. Typical framebuffer coordinates are
  well within it. Keep very large geometry in `i32` and apply only a scale
  factor in `Fix`.
* **No allocator, callbacks or rendering.** `Timeline` is a fixed array of
  tracks with homogeneous `T`; use several timelines for heterogeneous values
  (as the `UiMotion` example does). The crate returns scalar values only and
  never touches a framebuffer, dirty-rectangle list or clock.
* **Looping is intentionally endless.** `is_active_at` stays true forever for
  non-zero `Loop`/`PingPong` animations, including after delay. Replace or
  drop the track when the UI no longer wants it.
* **No spring solver.** Cursor smoothing is a first-order exponential filter
  with an exact half-life and monotonic approach, not a second-order or
  critically damped spring. Use easing curves/tweens for overshoot effects.
* **Fixed-point quantization.** Easing and arithmetic use integer rounding;
  results are deterministic and exact at endpoints, but intermediate values
  can differ from real-number results by roughly one Q16.16 unit. `BackOut`
  uses rounded constants for `1.70158` and `2.70158` and peaks at raw
  `72_089` (`1.0999908...`).
* **No floating-point state.** Library sources contain no binary
  floating-point types; only `core` integer operations are used. The library
  is `no_std` and `#![forbid(unsafe_code)]`.

