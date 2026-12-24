//! Single-producer/single-consumer lock-free ring buffer for mouse events.
//!
//! The IRQ12 handler is the only producer and the main loop is the only
//! consumer. `head`/`tail` are published with release/acquire ordering, so no
//! lock (and therefore no interrupt-disabling critical section) is needed in
//! either path.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Fixed event-ring capacity (one slot is kept empty to distinguish full
/// from empty, so at most `CAPACITY - 1` events are buffered).
pub const CAPACITY: usize = 64;

/// A bounded SPSC queue.
pub struct EventRing {
    slots: UnsafeCell<[MaybeUninit<MouseEvent>; CAPACITY]>,
    head: AtomicUsize,
    tail: AtomicUsize,
}

// SAFETY: the ring is SPSC. The producer touches only `head` and the slot at
// the current head; the consumer touches only `tail` and the slot at the
// current tail. The one-empty-slot invariant means they never touch the same
// slot concurrently.
unsafe impl Sync for EventRing {}

use crate::parser::MouseEvent;

impl EventRing {
    /// An empty ring.
    pub const fn new() -> Self {
        Self {
            slots: UnsafeCell::new([const { MaybeUninit::uninit() }; CAPACITY]),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// Push one event. Returns it back when the ring is full.
    pub fn push(&self, event: MouseEvent) -> Result<(), MouseEvent> {
        let head = self.head.load(Ordering::Relaxed);
        let next = (head + 1) % CAPACITY;
        if next == self.tail.load(Ordering::Acquire) {
            return Err(event);
        }
        // SAFETY: this slot is between head and tail, so the consumer cannot
        // be reading it. The producer is single.
        unsafe {
            (*self.slots.get())[head].write(event);
        }
        self.head.store(next, Ordering::Release);
        Ok(())
    }

    /// Pop the oldest event.
    pub fn pop(&self) -> Option<MouseEvent> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: the slot was published by the producer and is not touched
        // again until tail advances. The consumer is single.
        let event = unsafe { (*self.slots.get())[tail].assume_init_read() };
        self.tail.store((tail + 1) % CAPACITY, Ordering::Release);
        Some(event)
    }

    /// Number of buffered events (only meaningful when quiescent).
    #[cfg(test)]
    pub fn len(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        (head + CAPACITY - tail) % CAPACITY
    }

    /// True when no event is buffered.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for EventRing {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::MouseButtons;

    fn event(value: i32) -> MouseEvent {
        MouseEvent {
            dx: value,
            dy: -value,
            buttons: MouseButtons::default(),
            wheel: 0,
        }
    }

    #[test]
    fn fifo_order() {
        let ring = EventRing::new();
        for value in 0..5 {
            ring.push(event(value)).unwrap();
        }
        for value in 0..5 {
            assert_eq!(ring.pop().unwrap().dx, value);
        }
        assert_eq!(ring.pop(), None);
    }

    #[test]
    fn holds_capacity_minus_one() {
        let ring = EventRing::new();
        for value in 0..(CAPACITY as i32 - 1) {
            ring.push(event(value)).unwrap();
        }
        assert_eq!(ring.push(event(99)), Err(event(99)));
        assert_eq!(ring.len(), CAPACITY - 1);
        assert!(!ring.is_empty());
        assert_eq!(ring.pop().unwrap().dx, 0);
        ring.push(event(100)).unwrap();
        assert_eq!(ring.pop().unwrap().dx, 1);
    }
}
