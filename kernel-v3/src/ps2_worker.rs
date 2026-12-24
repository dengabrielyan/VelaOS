// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Owned PS/2 input producer for SMP and single-core boots.
//!
//! IRQ12 still arrives on the BSP, but the BSP no longer decodes or routes
//! PS/2 input itself. One bounded worker turn runs on an AP when SMP is
//! available (or inline on a single-core boot), owns [`Ps2`], publishes
//! normalized keyboard/mouse events through two bounded [`InputChannel`]s,
//! drains those channels and forwards already-decoded descriptors to
//! [`GuiQueues`]. The GUI only consumes the resulting `GuiQueues::InputEvent`s.
//!
//! The i8042 has one output buffer, so only one component may drain it at a
//! time. [`crate::ps2_irq`] uses an `IrqSpinLock` around the IRQ12 queue and
//! register reads; this worker is the unique `Ps2` owner. `Ps2` contains only
//! plain decoders/state and is moved into a `SpinLock` once during init.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustos_cpu::smp::sync::SpinLock;
use rustos_cpu::smp::WorkItem;
use rustos_drivers::input::{
    InputChannel, InputConsumer, InputEvent, InputEventKind, InputKey, InputProducer, InputSource,
    QueueError, INPUT_BUTTON_LEFT, INPUT_BUTTON_MIDDLE, INPUT_BUTTON_RIGHT,
};
use rustos_gui::input::{Buttons, Key, MousePacket};
use rustos_gui::runtime::{GuiQueues, InputEvent as GuiInputEvent};

use crate::ps2::{Event as Ps2Event, Ps2};

const CHANNEL_CAP: usize = 128;
const POLL_BUDGET: usize = 32;
const DRAIN_BUDGET: usize = 64;

static KEYBOARD_CHANNEL: InputChannel<CHANNEL_CAP> = InputChannel::new();
static MOUSE_CHANNEL: InputChannel<CHANNEL_CAP> = InputChannel::new();

static KEYBOARD_PRODUCER: SpinLock<Option<InputProducer<'static, CHANNEL_CAP>>> =
    SpinLock::new(None);
static KEYBOARD_CONSUMER: SpinLock<Option<InputConsumer<'static, CHANNEL_CAP>>> =
    SpinLock::new(None);
static MOUSE_PRODUCER: SpinLock<Option<InputProducer<'static, CHANNEL_CAP>>> = SpinLock::new(None);
static MOUSE_CONSUMER: SpinLock<Option<InputConsumer<'static, CHANNEL_CAP>>> = SpinLock::new(None);
static INPUT: SpinLock<Option<Ps2>> = SpinLock::new(None);
static QUEUES: SpinLock<Option<&'static GuiQueues>> = SpinLock::new(None);

static ACTIVE: AtomicBool = AtomicBool::new(false);
static INFLIGHT: AtomicBool = AtomicBool::new(false);
static HAS_MOUSE: AtomicBool = AtomicBool::new(false);
static KEYBOARD_ENABLED: AtomicBool = AtomicBool::new(true);
static MOUSE_ENABLED: AtomicBool = AtomicBool::new(true);
static DROPPED_PRODUCER_FULL: AtomicU64 = AtomicU64::new(0);
static BUDGET_HITS: AtomicU64 = AtomicU64::new(0);
static AP_TURNS: AtomicU64 = AtomicU64::new(0);
static EVENTS_DELIVERED: AtomicU64 = AtomicU64::new(0);

fn buttons_mask(buttons: Buttons) -> u8 {
    let mut mask = 0u8;
    if buttons.left {
        mask |= INPUT_BUTTON_LEFT;
    }
    if buttons.right {
        mask |= INPUT_BUTTON_RIGHT;
    }
    if buttons.middle {
        mask |= INPUT_BUTTON_MIDDLE;
    }
    mask
}

fn buttons_from_mask(mask: u8) -> Buttons {
    Buttons {
        left: mask & INPUT_BUTTON_LEFT != 0,
        right: mask & INPUT_BUTTON_RIGHT != 0,
        middle: mask & INPUT_BUTTON_MIDDLE != 0,
    }
}

fn input_key(key: Key) -> InputKey {
    match key {
        Key::Char(byte) => InputKey::Char(byte),
        Key::Enter => InputKey::Enter,
        Key::Escape => InputKey::Escape,
        Key::Start => InputKey::Start,
        Key::Tab => InputKey::Tab,
        Key::Backspace => InputKey::Backspace,
        Key::Up => InputKey::Up,
        Key::Down => InputKey::Down,
        Key::Left => InputKey::Left,
        Key::Right => InputKey::Right,
        Key::PageUp => InputKey::PageUp,
        Key::PageDown => InputKey::PageDown,
        Key::Home => InputKey::Home,
        Key::End => InputKey::End,
        Key::Delete => InputKey::Delete,
    }
}

fn gui_key(key: InputKey) -> Option<Key> {
    Some(match key {
        InputKey::Char(byte) => Key::Char(byte),
        InputKey::Enter => Key::Enter,
        InputKey::Escape => Key::Escape,
        InputKey::Start => Key::Start,
        InputKey::Tab => Key::Tab,
        InputKey::Backspace => Key::Backspace,
        InputKey::Up => Key::Up,
        InputKey::Down => Key::Down,
        InputKey::Left => Key::Left,
        InputKey::Right => Key::Right,
        InputKey::PageUp => Key::PageUp,
        InputKey::PageDown => Key::PageDown,
        InputKey::Home => Key::Home,
        InputKey::End => Key::End,
        InputKey::Delete => Key::Delete,
        InputKey::Other(_) => return None,
    })
}

fn publish_to_gui(queues: &GuiQueues, event: InputEvent) {
    let mapped = match event.kind {
        InputEventKind::Key {
            key,
            pressed: _,
            shift,
            ctrl,
            alt: _,
        } => gui_key(key).map(|key| GuiInputEvent::Key { key, shift, ctrl }),
        InputEventKind::PointerRelative {
            dx,
            dy,
            wheel,
            buttons,
        } => Some(GuiInputEvent::Pointer(MousePacket {
            dx,
            dy,
            wheel: wheel.clamp(i8::MIN as i32, i8::MAX as i32) as i8,
            buttons: buttons_from_mask(buttons),
            overflow: false,
        })),
        InputEventKind::PointerAbsolute {
            x,
            y,
            wheel,
            buttons,
        } => Some(GuiInputEvent::PointerAbsolute {
            x: x.max(0) as u32,
            y: y.max(0) as u32,
            buttons: buttons_from_mask(buttons),
            wheel: wheel.clamp(i8::MIN as i32, i8::MAX as i32) as i8,
        }),
        InputEventKind::SyncDropped => Some(GuiInputEvent::SyncDropped),
    };
    if let Some(event) = mapped {
        // Full GuiQueues is explicit backpressure; BoundedRing counts drops.
        if queues.push_input(event).is_ok() {
            EVENTS_DELIVERED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn record_producer_result(result: Result<(), QueueError>) {
    match result {
        Ok(()) | Err(QueueError::Closed) => {}
        Err(QueueError::Full) => {
            DROPPED_PRODUCER_FULL.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {}
    }
}

fn drain_to_gui() {
    let queues = *QUEUES.lock();
    let Some(queues) = queues else {
        return;
    };

    let mut keyboard = KEYBOARD_CONSUMER.lock();
    if let Some(consumer) = keyboard.as_mut() {
        let _ = consumer.take_wake();
        consumer.drain_budget(DRAIN_BUDGET, |event| publish_to_gui(queues, event));
    }
    drop(keyboard);

    let mut mouse = MOUSE_CONSUMER.lock();
    if let Some(consumer) = mouse.as_mut() {
        let _ = consumer.take_wake();
        consumer.drain_budget(DRAIN_BUDGET, |event| publish_to_gui(queues, event));
    }
}

fn ps2_poll_job(arg: usize) {
    if arg != 0 {
        AP_TURNS.fetch_add(1, Ordering::Relaxed);
    }
    {
        let mut input = INPUT.lock();
        if let Some(input) = input.as_mut() {
            let keyboard_enabled = KEYBOARD_ENABLED.load(Ordering::Acquire);
            let mouse_enabled = MOUSE_ENABLED.load(Ordering::Acquire);
            let mut keyboard_producer = KEYBOARD_PRODUCER.lock();
            let mut mouse_producer = MOUSE_PRODUCER.lock();
            let mut processed = 0usize;
            while processed < POLL_BUDGET {
                let Some(event) = input.poll() else {
                    break;
                };
                processed += 1;
                match event {
                    Ps2Event::Key(key) => {
                        if keyboard_enabled {
                            // KeyDecoder keeps modifier state on releases too;
                            // sample it after feeding the event that produced key.
                            let kind = InputEventKind::Key {
                                key: input_key(key),
                                pressed: true,
                                shift: input.shift(),
                                ctrl: input.ctrl(),
                                // Ps2 currently has no public alt() getter.
                                alt: false,
                            };
                            if let Some(producer) = keyboard_producer.as_mut() {
                                record_producer_result(producer.publish(kind));
                            }
                        }
                    }
                    Ps2Event::Mouse(packet) => {
                        if mouse_enabled {
                            if let Some(producer) = mouse_producer.as_mut() {
                                if packet.overflow {
                                    // Never synthesize a teleport/click from an
                                    // overflowed packet; resynchronize the GUI.
                                    record_producer_result(
                                        producer.publish(InputEventKind::SyncDropped),
                                    );
                                } else {
                                    record_producer_result(producer.publish(
                                        InputEventKind::PointerRelative {
                                            dx: packet.dx,
                                            dy: packet.dy,
                                            wheel: i32::from(packet.wheel),
                                            buttons: buttons_mask(packet.buttons),
                                        },
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            if processed == POLL_BUDGET {
                BUDGET_HITS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    drain_to_gui();
    INFLIGHT.store(false, Ordering::Release);
}

/// Take ownership of the PS/2 pump and split both bounded input channels.
/// Returns whether keyboard/mouse polling is now active.
pub fn init(input: Ps2, queues: &'static GuiQueues) -> bool {
    *QUEUES.lock() = Some(queues);
    HAS_MOUSE.store(input.mode().is_some(), Ordering::Release);

    let (keyboard_producer, keyboard_consumer) = match KEYBOARD_CHANNEL
        .split(InputSource::Ps2Keyboard, 0)
    {
        Ok(pair) => pair,
        Err(error) => {
            rustos_console::serial_println!("[input] PS/2 keyboard channel unavailable: {}", error);
            ACTIVE.store(false, Ordering::Release);
            return false;
        }
    };
    let (mouse_producer, mouse_consumer) = match MOUSE_CHANNEL.split(InputSource::Ps2Mouse, 0) {
        Ok(pair) => pair,
        Err(error) => {
            drop(keyboard_producer);
            drop(keyboard_consumer);
            rustos_console::serial_println!("[input] PS/2 mouse channel unavailable: {}", error);
            ACTIVE.store(false, Ordering::Release);
            return false;
        }
    };

    *KEYBOARD_PRODUCER.lock() = Some(keyboard_producer);
    *KEYBOARD_CONSUMER.lock() = Some(keyboard_consumer);
    *MOUSE_PRODUCER.lock() = Some(mouse_producer);
    *MOUSE_CONSUMER.lock() = Some(mouse_consumer);
    *INPUT.lock() = Some(input);
    KEYBOARD_ENABLED.store(true, Ordering::Release);
    MOUSE_ENABLED.store(HAS_MOUSE.load(Ordering::Acquire), Ordering::Release);
    INFLIGHT.store(false, Ordering::Release);
    ACTIVE.store(true, Ordering::Release);
    true
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub fn has_mouse() -> bool {
    HAS_MOUSE.load(Ordering::Acquire)
}

/// While a USB keyboard is active, keep decoding PS/2 state (including
/// modifier releases) but stop publishing duplicate key events.
pub fn set_keyboard_enabled(enabled: bool) {
    KEYBOARD_ENABLED.store(enabled, Ordering::Release);
}

/// While virtio-tablet or USB pointer owns the cursor, suppress relative PS/2
/// mouse publication without stopping i8042 draining/state maintenance.
pub fn set_mouse_enabled(enabled: bool) {
    MOUSE_ENABLED.store(
        enabled && HAS_MOUSE.load(Ordering::Acquire),
        Ordering::Release,
    );
}

pub fn keyboard_enabled() -> bool {
    KEYBOARD_ENABLED.load(Ordering::Acquire)
}

pub fn mouse_enabled() -> bool {
    MOUSE_ENABLED.load(Ordering::Acquire)
}

/// Queue one bounded PS/2 worker turn on an online AP.
///
/// Returns `true` when the turn is queued/running (or already in flight).
/// Returns `false` when no AP is online so the caller runs [`poll_inline`].
pub fn schedule_on_ap() -> bool {
    if !is_active() {
        return false;
    }
    if !rustos_kernel_v3::smp::ap_workers_available() {
        return false;
    }
    if INFLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return true;
    }
    if rustos_kernel_v3::smp::submit_work(WorkItem::new(ps2_poll_job, 1)) {
        true
    } else {
        INFLIGHT.store(false, Ordering::Release);
        false
    }
}

/// Single-core / shared-queue-full fallback: exactly one bounded worker turn
/// executed inline on the caller CPU.
pub fn poll_inline() {
    if !is_active() {
        return;
    }
    if INFLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    ps2_poll_job(0);
}

/// Stop accepting input and release the endpoint claims/device owner. All
/// shared slots are protected by `SpinLock`, so a queued turn that runs after
/// this simply observes empty slots and drains nothing.
pub fn disable() {
    while INFLIGHT.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    ACTIVE.store(false, Ordering::Release);
    KEYBOARD_CHANNEL.close();
    MOUSE_CHANNEL.close();
    drop(KEYBOARD_CONSUMER.lock().take());
    drop(MOUSE_CONSUMER.lock().take());
    drop(KEYBOARD_PRODUCER.lock().take());
    drop(MOUSE_PRODUCER.lock().take());
    drop(INPUT.lock().take());
    HAS_MOUSE.store(false, Ordering::Release);
    KEYBOARD_ENABLED.store(true, Ordering::Release);
    MOUSE_ENABLED.store(true, Ordering::Release);
    INFLIGHT.store(false, Ordering::Release);
}

/// Number of events rejected because a bounded input channel was full.
pub fn producer_dropped() -> u64 {
    DROPPED_PRODUCER_FULL.load(Ordering::Relaxed)
}

/// Number of worker turns that hit the fixed per-turn event budget.
pub fn budget_hits() -> u64 {
    BUDGET_HITS.load(Ordering::Relaxed)
}

pub fn ap_turns() -> u64 {
    AP_TURNS.load(Ordering::Relaxed)
}

pub fn events_delivered() -> u64 {
    EVENTS_DELIVERED.load(Ordering::Relaxed)
}
