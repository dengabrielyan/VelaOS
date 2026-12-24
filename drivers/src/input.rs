// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Input producer -> dispatcher contract for RustOS driver workers.
//!
//! Hardware drivers (PS/2, virtio-input, USB HID) own their device state and
//! must not be polled from the GUI thread. Instead each producer owns an
//! [`InputProducer`] endpoint and publishes normalized [`InputEvent`]s into a
//! bounded [`InputChannel`]. A dispatcher worker owns the matching
//! [`InputConsumer`], wakes on `take_wake()`, drains at most a fixed budget per
//! turn, and reports a completion record. The GUI only receives already
//! dispatched events/commands.
//!
//! This module is allocation-free and hardware-independent. The concrete
//! per-bus producer adapters in `kernel-v3` map their existing decoded events
//! into [`InputEventKind`]; `virtio-input` exposes the matching producer
//! publishing through `VirtioInput::poll_into`.

use core::fmt;

pub use crate::bounded::QueueError;
use crate::bounded::{AtomicWake, Channel, Consumer, DrainOutcome, Producer, QueueState};

/// Version of the input event/dispatcher contract.
pub const INPUT_CONTRACT_VERSION: u32 = 1;
/// Default bounded number of events a dispatcher may process per turn.
pub const DEFAULT_INPUT_BUDGET: usize = 64;

/// Bit masks used by the packed `buttons` field of pointer events.
pub const INPUT_BUTTON_LEFT: u8 = 1 << 0;
pub const INPUT_BUTTON_RIGHT: u8 = 1 << 1;
pub const INPUT_BUTTON_MIDDLE: u8 = 1 << 2;

/// Explicit name for the per-turn completion record returned by the dispatcher.
pub type InputCompletion = DrainOutcome;

/// Stable, hardware-neutral producer source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSource {
    Ps2Keyboard,
    Ps2Mouse,
    VirtioTablet,
    UsbHid,
    Other,
}

impl InputSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ps2Keyboard => "ps2-keyboard",
            Self::Ps2Mouse => "ps2-mouse",
            Self::VirtioTablet => "virtio-tablet",
            Self::UsbHid => "usb-hid",
            Self::Other => "other",
        }
    }
}

/// Neutral key representation for the dispatcher boundary.
///
/// `Char(u8)` carries an ASCII/control byte (the existing producers emit
/// 0x20..=0x7e and editing control bytes). `Other` preserves an unknown
/// hardware usage without pretending it has a GUI binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKey {
    Char(u8),
    Enter,
    Escape,
    Start,
    Tab,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Delete,
    Other(u16),
}

/// Normalized input payload. All variants are `Copy` so they can live in the
/// allocation-free bounded channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEventKind {
    Key {
        key: InputKey,
        pressed: bool,
        shift: bool,
        ctrl: bool,
        alt: bool,
    },
    PointerRelative {
        dx: i32,
        dy: i32,
        wheel: i32,
        buttons: u8,
    },
    PointerAbsolute {
        x: i32,
        y: i32,
        wheel: i32,
        buttons: u8,
    },
    /// Device-side synchronization drop (for example virtio `SYN_DROPPED`).
    SyncDropped,
}

impl InputEventKind {
    pub const fn key(
        key: InputKey,
        pressed: bool,
        shift: bool,
        ctrl: bool,
        alt: bool,
    ) -> Self {
        Self::Key {
            key,
            pressed,
            shift,
            ctrl,
            alt,
        }
    }

    pub const fn pointer_relative(dx: i32, dy: i32, wheel: i32, buttons: u8) -> Self {
        Self::PointerRelative {
            dx,
            dy,
            wheel,
            buttons,
        }
    }

    pub const fn pointer_absolute(x: i32, y: i32, wheel: i32, buttons: u8) -> Self {
        Self::PointerAbsolute {
            x,
            y,
            wheel,
            buttons,
        }
    }
}

/// Device identity attached to every event by its producer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputDeviceId {
    pub source: InputSource,
    pub instance: u8,
}

/// One event in the dispatcher ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub device: InputDeviceId,
    /// Per-producer sequence, wrapping at `u32::MAX`; lets the dispatcher
    /// detect a producer restart without changing the queue API.
    pub sequence: u32,
    pub kind: InputEventKind,
}

/// A bounded input ring with its owner/consumer claim and wake counter.
///
/// A `static INPUT: InputChannel<64> = InputChannel::new();` can be split once
/// into a producer and a dispatcher consumer. The channel is `Sync` for
/// `InputEvent`; endpoints are unique (not `Clone`/`Copy`).
pub struct InputChannel<const N: usize> {
    channel: Channel<InputEvent, N>,
    wake: AtomicWake,
}

impl<const N: usize> InputChannel<N> {
    pub const fn new() -> Self {
        Self {
            channel: Channel::new(),
            wake: AtomicWake::new(),
        }
    }

    /// Claim the unique producer/consumer pair. A second split while either
    /// endpoint is alive fails with [`QueueError::AlreadyClaimed`].
    pub fn split(
        &self,
        source: InputSource,
        instance: u8,
    ) -> Result<(InputProducer<'_, N>, InputConsumer<'_, N>), QueueError> {
        let (producer, consumer) = self.channel.split()?;
        // A previous worker may have left a coalesced shutdown wake behind.
        // The new pair owns a fresh, empty ring, so drop that stale signal
        // before either endpoint is handed to its new owner.
        self.wake.take();
        Ok((
            InputProducer {
                producer,
                source,
                instance,
                sequence: 0,
                wake: &self.wake,
            },
            InputConsumer {
                consumer,
                wake: &self.wake,
            },
        ))
    }

    pub fn state(&self) -> QueueState {
        self.channel.state()
    }

    pub fn capacity(&self) -> usize {
        N
    }

    /// Close the ring. Producers get `Closed`; the consumer can drain values
    /// already queued and then observes `Closed`. The consumer is woken so a
    /// blocked dispatcher worker can observe the shutdown.
    pub fn close(&self) {
        self.channel.close();
        self.wake.notify();
    }
}

impl<const N: usize> Default for InputChannel<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Driver-side producer endpoint. It owns no device registers itself; the
/// concrete PS/2/USB/virtio adapter calls [`InputProducer::publish`] after
/// decoding a hardware event.
pub struct InputProducer<'a, const N: usize> {
    producer: Producer<'a, InputEvent, N>,
    source: InputSource,
    instance: u8,
    sequence: u32,
    wake: &'a AtomicWake,
}

impl<'a, const N: usize> Drop for InputProducer<'a, N> {
    fn drop(&mut self) {
        self.producer.close();
        self.wake.notify();
    }
}

impl<'a, const N: usize> InputProducer<'a, N> {
    /// Try to publish one event. Success advances the producer sequence and
    /// emits a wakeup only after the event is visible to the consumer. Full or
    /// closed queues return an explicit error and do not advance sequence.
    pub fn publish(&mut self, kind: InputEventKind) -> Result<(), QueueError> {
        let event = InputEvent {
            device: InputDeviceId {
                source: self.source,
                instance: self.instance,
            },
            sequence: self.sequence,
            kind,
        };
        let wake = self.wake;
        self.producer.try_push_and_wake(event, wake)?;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(())
    }

    /// Signal worker shutdown and wake the consumer so it can observe it.
    pub fn close(&mut self) {
        self.producer.close();
        self.wake.notify();
    }

    pub fn source(&self) -> InputSource {
        self.source
    }

    pub fn instance(&self) -> u8 {
        self.instance
    }

    pub fn state(&self) -> QueueState {
        self.producer.state()
    }

    pub fn capacity(&self) -> usize {
        self.producer.capacity()
    }

    pub fn len(&self) -> usize {
        self.producer.len()
    }

    pub fn is_full(&self) -> bool {
        self.producer.is_full()
    }

    pub fn is_empty(&self) -> bool {
        self.producer.is_empty()
    }
}

/// Dispatcher-side consumer endpoint. It must be owned by the input worker,
/// never by the GUI thread.
pub struct InputConsumer<'a, const N: usize> {
    consumer: Consumer<'a, InputEvent, N>,
    wake: &'a AtomicWake,
}

impl<'a, const N: usize> Drop for InputConsumer<'a, N> {
    fn drop(&mut self) {
        self.consumer.close();
        self.wake.notify();
    }
}

impl<'a, const N: usize> InputConsumer<'a, N> {
    pub fn try_pop(&mut self) -> Result<InputEvent, QueueError> {
        self.consumer.try_pop()
    }

    /// Drain at most `budget` events and return the explicit completion record.
    /// `budget_exhausted` asks the worker to reschedule; `closed` reports
    /// shutdown after buffered values have drained.
    pub fn drain_budget<F: FnMut(InputEvent)>(
        &mut self,
        budget: usize,
        on_event: F,
    ) -> DrainOutcome {
        self.consumer.drain_budget(budget, on_event)
    }

    /// Consume pending wakeups before a bounded dispatcher turn.
    pub fn take_wake(&self) -> u32 {
        self.wake.take()
    }

    pub fn wake_pending(&self) -> bool {
        self.wake.is_pending()
    }

    /// One bounded worker turn: clear the wake counter, drain at most
    /// `budget` events, and return `(wake_count, completion)`.
    pub fn dispatcher_turn<F: FnMut(InputEvent)>(
        &mut self,
        budget: usize,
        on_event: F,
    ) -> (u32, DrainOutcome) {
        let wakes = self.take_wake();
        (wakes, self.drain_budget(budget, on_event))
    }

    pub fn close(&mut self) {
        self.consumer.close();
        self.wake.notify();
    }

    pub fn state(&self) -> QueueState {
        self.consumer.state()
    }

    pub fn capacity(&self) -> usize {
        self.consumer.capacity()
    }

    pub fn len(&self) -> usize {
        self.consumer.len()
    }

    pub fn is_empty(&self) -> bool {
        self.consumer.is_empty()
    }

    pub fn is_closed(&self) -> bool {
        self.consumer.is_closed()
    }
}

/// Trait for a dispatcher sink that receives normalized events.
pub trait InputSink {
    fn on_event(&mut self, event: InputEvent);
}

impl<F: FnMut(InputEvent)> InputSink for F {
    fn on_event(&mut self, event: InputEvent) {
        self(event);
    }
}

impl<'a, const N: usize> InputConsumer<'a, N> {
    /// Object-safe sink variant used by a dispatcher worker.
    pub fn drain_to<S: InputSink + ?Sized>(&mut self, budget: usize, sink: &mut S) -> DrainOutcome {
        self.consumer.drain_budget(budget, |event| sink.on_event(event))
    }
}

impl fmt::Display for InputDeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.source.as_str(), self.instance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn producer_publishes_device_sequence_and_wake() {
        let channel = InputChannel::<4>::new();
        let (mut producer, mut consumer) = channel
            .split(InputSource::VirtioTablet, 2)
            .expect("fresh channel");
        assert!(matches!(
            channel.split(InputSource::Other, 0),
            Err(QueueError::AlreadyClaimed)
        ));
        assert_eq!(
            producer.publish(InputEventKind::PointerAbsolute {
                x: 10,
                y: 20,
                wheel: 0,
                buttons: INPUT_BUTTON_LEFT,
            }),
            Ok(())
        );
        assert!(consumer.wake_pending());
        let mut seen: [Option<InputEvent>; 1] = [None];
        let (wakes, outcome) = consumer.dispatcher_turn(1, |event| seen[0] = Some(event));
        assert_eq!(wakes, 1);
        assert_eq!(outcome.popped, 1);
        let event = seen[0].unwrap();
        assert_eq!(event.device.source, InputSource::VirtioTablet);
        assert_eq!(event.device.instance, 2);
        assert_eq!(event.sequence, 0);
        assert_eq!(consumer.try_pop(), Err(QueueError::Empty));
    }

    #[test]
    fn full_queue_is_explicit_and_does_not_advance_sequence() {
        let channel = InputChannel::<1>::new();
        let (mut producer, mut consumer) = channel.split(InputSource::Ps2Keyboard, 0).unwrap();
        let key = InputEventKind::Key {
            key: InputKey::Char(b'a'),
            pressed: true,
            shift: false,
            ctrl: false,
            alt: false,
        };
        assert_eq!(producer.publish(key), Ok(()));
        assert_eq!(producer.publish(key), Err(QueueError::Full));
        assert_eq!(producer.state(), QueueState::Full);
        let first = consumer.try_pop().unwrap();
        assert_eq!(first.sequence, 0);
        assert_eq!(producer.publish(key), Ok(()));
        assert_eq!(consumer.try_pop().unwrap().sequence, 1);
    }

    #[test]
    fn close_wakes_and_drains_before_closed() {
        let channel = InputChannel::<4>::new();
        let (mut producer, mut consumer) = channel.split(InputSource::UsbHid, 0).unwrap();
        assert_eq!(producer.publish(InputEventKind::SyncDropped), Ok(()));
        producer.close();
        assert_eq!(producer.publish(InputEventKind::SyncDropped), Err(QueueError::Closed));
        assert!(consumer.wake_pending());
        let outcome = consumer.drain_budget(DEFAULT_INPUT_BUDGET, |_| {});
        assert_eq!(outcome.popped, 1);
        assert!(outcome.closed);
        assert_eq!(consumer.try_pop(), Err(QueueError::Closed));
    }

    #[test]
    fn channel_close_wakes_and_resets_after_both_endpoints_drop() {
        let channel = InputChannel::<4>::new();
        {
            let (mut producer, mut consumer) =
                channel.split(InputSource::Ps2Keyboard, 3).unwrap();
            assert_eq!(producer.publish(InputEventKind::SyncDropped), Ok(()));
            assert_eq!(consumer.take_wake(), 1);
            assert!(!consumer.wake_pending());
            channel.close();
            assert!(consumer.wake_pending());
            let mut seen = 0usize;
            let (wakes, outcome) = consumer.dispatcher_turn(4, |_| seen += 1);
            assert_eq!(wakes, 1);
            assert_eq!(seen, 1);
            assert_eq!(outcome.popped, 1);
            assert!(outcome.closed);
        }
        // Dropping both endpoints resets the ring and clears stale wakes.
        let (mut producer, mut consumer) =
            channel.split(InputSource::VirtioTablet, 1).unwrap();
        assert!(!consumer.wake_pending());
        assert_eq!(
            producer.publish(InputEventKind::pointer_absolute(5, 6, 0, 0)),
            Ok(())
        );
        let event = consumer.try_pop().unwrap();
        assert_eq!(event.device.source, InputSource::VirtioTablet);
        assert_eq!(event.device.instance, 1);
        assert_eq!(event.sequence, 0);
    }
}
