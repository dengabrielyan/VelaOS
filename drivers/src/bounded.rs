// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Bounded, allocation-free SPSC channels for driver worker pipelines.
//!
//! A [`Channel`] is split exactly once into an owned [`Producer`] and an
//! owned [`Consumer`]. The handles cannot be cloned, so the single-producer /
//! single-consumer invariant is enforced by Rust ownership. Dropping both
//! endpoints releases the claim and allows the channel to be split again.
//!
//! The ring is lock-free: the producer publishes a slot with a release store
//! to `tail`, and the consumer observes it with an acquire load of `tail`.
//! Capacity is fixed at compile time; overflow and shutdown are explicit
//! errors, never silent overwrites. This module never allocates and never
//! touches hardware.

use core::cell::UnsafeCell;
use core::fmt;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};

/// Version of the bounded worker-queue contract.
pub const WORKER_QUEUE_VERSION: u32 = 1;

const CLAIM_FREE: u8 = 0;
const CLAIM_PRODUCER: u8 = 1;
const CLAIM_CONSUMER: u8 = 2;
const CLAIM_BOTH: u8 = 3;
const CLAIM_RESETTING: u8 = 4;

/// Explicit queue outcome/error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    Full,
    Empty,
    Closed,
    InvalidCapacity,
    AlreadyClaimed,
}

impl QueueError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Empty => "empty",
            Self::Closed => "closed",
            Self::InvalidCapacity => "invalid-capacity",
            Self::AlreadyClaimed => "already-claimed",
        }
    }
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Snapshot of the observable ring state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueState {
    Empty,
    Partial,
    Full,
    Closed,
}

/// Completion record returned by [`Consumer::drain_budget`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrainOutcome {
    /// Events delivered to the dispatcher in this turn.
    pub popped: u32,
    /// More work remains after the caller-supplied budget was exhausted.
    pub budget_exhausted: bool,
    /// The ring was closed; buffered events are drained before `Closed` is
    /// returned by a later pop.
    pub closed: bool,
}

/// Wakeup sink invoked by a producer after a value became visible.
///
/// Implementations must be safe to call from a driver/worker context. The
/// concrete [`AtomicWake`] is lock-free and coalesces wakeups by a counter;
/// a scheduler-backed implementation can enqueue a worker runnable here.
pub trait WakeSignal: Sync {
    fn wake(&self);
}

/// Small no-allocation wake counter for workers that are not yet bound to a
/// hardware interrupt or scheduler primitive.
#[derive(Debug)]
pub struct AtomicWake {
    pending: AtomicU32,
}

impl AtomicWake {
    pub const fn new() -> Self {
        Self {
            pending: AtomicU32::new(0),
        }
    }

    /// Record one wakeup. Multiple calls may coalesce into a non-zero count.
    pub fn notify(&self) {
        self.pending.fetch_add(1, Ordering::Release);
    }

    /// Consume all pending wakeups and return how many were recorded.
    pub fn take(&self) -> u32 {
        self.pending.swap(0, Ordering::AcqRel)
    }

    pub fn is_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire) != 0
    }
}

impl Default for AtomicWake {
    fn default() -> Self {
        Self::new()
    }
}

impl WakeSignal for AtomicWake {
    fn wake(&self) {
        self.notify();
    }
}

struct SpscRing<T: Copy, const N: usize> {
    /// Monotonic index of the next slot the consumer will read.
    head: AtomicUsize,
    /// Monotonic index of the next slot the producer will write.
    tail: AtomicUsize,
    closed: AtomicBool,
    slots: [UnsafeCell<MaybeUninit<T>>; N],
}

// SAFETY: only the unique Producer writes slots before publishing `tail`,
// only the unique Consumer reads a published slot before advancing `head`,
// and Acquire/Release pairs order both accesses. `T: Send` is required because
// values cross from the producer thread to the consumer thread.
unsafe impl<T: Copy + Send, const N: usize> Sync for SpscRing<T, N> {}

impl<T: Copy, const N: usize> SpscRing<T, N> {
    const fn new() -> Self {
        Self {
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            slots: [const { UnsafeCell::new(MaybeUninit::<T>::uninit()) }; N],
        }
    }

    fn try_push(&self, value: T) -> Result<(), QueueError> {
        if N == 0 {
            return Err(QueueError::InvalidCapacity);
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(QueueError::Closed);
        }
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= N {
            return Err(QueueError::Full);
        }
        let slot = tail % N;
        // SAFETY: the producer owns the tail slot; `head` observation proves
        // the previous occupant was consumed or the slot is unused.
        unsafe {
            (*self.slots[slot].get()).write(value);
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    fn try_pop(&self) -> Result<T, QueueError> {
        if N == 0 {
            return Err(QueueError::InvalidCapacity);
        }
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return if self.closed.load(Ordering::Acquire) {
                Err(QueueError::Closed)
            } else {
                Err(QueueError::Empty)
            };
        }
        let slot = head % N;
        // SAFETY: the acquire load of `tail` observed a slot written by the
        // producer before its release store; the unique consumer owns this
        // slot until it advances `head` below.
        let value = unsafe { (*self.slots[slot].get()).assume_init_read() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Ok(value)
    }

    fn len(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        let used = tail.wrapping_sub(head);
        if used > N {
            N
        } else {
            used
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn is_full(&self) -> bool {
        N == 0 || self.len() >= N
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn state(&self) -> QueueState {
        if self.is_closed() {
            return QueueState::Closed;
        }
        if self.is_empty() {
            return QueueState::Empty;
        }
        if self.is_full() {
            return QueueState::Full;
        }
        QueueState::Partial
    }

    /// Reset the ring after both endpoint claims have been released.
    ///
    /// The caller proves exclusivity with the final claim transition to
    /// [`CLAIM_RESETTING`]; no endpoint can access the ring until the claim
    /// is published back as [`CLAIM_FREE`].
    fn reset(&self) {
        self.head.store(0, Ordering::Relaxed);
        self.tail.store(0, Ordering::Relaxed);
        self.closed.store(false, Ordering::Release);
    }
}

/// Owns a fixed-capacity SPSC ring and its one-time endpoint claim.
pub struct Channel<T: Copy, const N: usize> {
    ring: SpscRing<T, N>,
    claims: AtomicU8,
}

// SAFETY: Channel exposes only the safe endpoint API; SpscRing is Sync for
// Send payloads and claims is atomic.
unsafe impl<T: Copy + Send, const N: usize> Sync for Channel<T, N> {}

impl<T: Copy, const N: usize> Channel<T, N> {
    pub const fn new() -> Self {
        Self {
            ring: SpscRing::new(),
            claims: AtomicU8::new(0),
        }
    }

    /// Split into the unique producer and consumer endpoints.
    ///
    /// While either endpoint is alive a second split returns
    /// [`QueueError::AlreadyClaimed`]. Dropping both handles permits a later
    /// split of the same channel and resets the ring (useful for a worker
    /// restart).
    pub fn split(&self) -> Result<(Producer<'_, T, N>, Consumer<'_, T, N>), QueueError> {
        if N == 0 {
            return Err(QueueError::InvalidCapacity);
        }
        self.claims
            .compare_exchange(CLAIM_FREE, CLAIM_BOTH, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| QueueError::AlreadyClaimed)?;
        Ok((
            Producer {
                ring: &self.ring,
                claims: &self.claims,
            },
            Consumer {
                ring: &self.ring,
                claims: &self.claims,
            },
        ))
    }

    pub fn state(&self) -> QueueState {
        self.ring.state()
    }

    pub fn capacity(&self) -> usize {
        N
    }

    /// Close the channel. Buffered values remain readable until drained; a
    /// subsequent pop on an empty closed ring returns `Closed`.
    pub fn close(&self) {
        self.ring.close();
    }
}

impl<T: Copy, const N: usize> Default for Channel<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Release one endpoint claim. The final endpoint resets the ring before it
/// publishes [`CLAIM_FREE`], so a concurrent `split()` can never observe a
/// half-reset channel.
fn release_claim<T: Copy, const N: usize>(
    ring: &SpscRing<T, N>,
    claims: &AtomicU8,
    producer: bool,
) {
    let mut state = claims.load(Ordering::Acquire);
    loop {
        let next = if producer {
            match state {
                CLAIM_BOTH => CLAIM_CONSUMER,
                CLAIM_PRODUCER => CLAIM_RESETTING,
                _ => return,
            }
        } else {
            match state {
                CLAIM_BOTH => CLAIM_PRODUCER,
                CLAIM_CONSUMER => CLAIM_RESETTING,
                _ => return,
            }
        };
        match claims.compare_exchange_weak(state, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                if next == CLAIM_RESETTING {
                    ring.reset();
                    claims.store(CLAIM_FREE, Ordering::Release);
                }
                return;
            }
            Err(actual) => state = actual,
        }
    }
}

/// Unique producer endpoint of a [`Channel`].
pub struct Producer<'a, T: Copy, const N: usize> {
    ring: &'a SpscRing<T, N>,
    claims: &'a AtomicU8,
}

impl<T: Copy, const N: usize> Producer<'_, T, N> {
    pub fn try_push(&mut self, value: T) -> Result<(), QueueError> {
        self.ring.try_push(value)
    }

    /// Push a value and wake the consumer only when the value was accepted.
    pub fn try_push_and_wake<W: WakeSignal + ?Sized>(
        &mut self,
        value: T,
        wake: &W,
    ) -> Result<(), QueueError> {
        self.try_push(value)?;
        wake.wake();
        Ok(())
    }

    pub fn close(&mut self) {
        self.ring.close();
    }

    pub fn state(&self) -> QueueState {
        self.ring.state()
    }

    pub fn capacity(&self) -> usize {
        N
    }

    pub fn len(&self) -> usize {
        self.ring.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.ring.is_full()
    }
}

impl<'a, T: Copy, const N: usize> Drop for Producer<'a, T, N> {
    fn drop(&mut self) {
        release_claim(self.ring, self.claims, true);
    }
}

/// Unique consumer endpoint of a [`Channel`].
pub struct Consumer<'a, T: Copy, const N: usize> {
    ring: &'a SpscRing<T, N>,
    claims: &'a AtomicU8,
}

impl<T: Copy, const N: usize> Consumer<'_, T, N> {
    pub fn try_pop(&mut self) -> Result<T, QueueError> {
        self.ring.try_pop()
    }

    /// Drain at most `budget` values. The callback runs after the value has
    /// been removed from the ring, so a blocked/slow sink cannot hold the ring
    /// lock (the ring has no lock). The returned [`DrainOutcome`] is the
    /// completion record for this worker turn.
    pub fn drain_budget<F: FnMut(T)>(&mut self, budget: usize, mut on_item: F) -> DrainOutcome {
        let mut outcome = DrainOutcome::default();
        let limit = budget.min(u32::MAX as usize) as u32;
        while outcome.popped < limit {
            match self.try_pop() {
                Ok(item) => {
                    outcome.popped += 1;
                    on_item(item);
                }
                Err(QueueError::Empty) => break,
                Err(QueueError::Closed) => {
                    outcome.closed = true;
                    break;
                }
                Err(_) => break,
            }
        }
        outcome.budget_exhausted = !self.is_empty();
        // A closed ring is reported as `closed` only after its buffered
        // values have drained, so a worker cannot exit while events remain.
        outcome.closed = self.is_closed() && self.is_empty();
        outcome
    }

    pub fn close(&mut self) {
        self.ring.close();
    }

    pub fn state(&self) -> QueueState {
        self.ring.state()
    }

    pub fn capacity(&self) -> usize {
        N
    }

    pub fn len(&self) -> usize {
        self.ring.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.ring.is_full()
    }

    pub fn is_closed(&self) -> bool {
        self.ring.is_closed()
    }
}

impl<'a, T: Copy, const N: usize> Drop for Consumer<'a, T, N> {
    fn drop(&mut self) {
        release_claim(self.ring, self.claims, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_is_unique_and_reusable() {
        let channel = Channel::<u32, 4>::new();
        let (mut producer, mut consumer) = channel.split().unwrap();
        assert!(matches!(channel.split(), Err(QueueError::AlreadyClaimed)));
        assert_eq!(producer.try_push(11), Ok(()));
        drop(producer);
        // One endpoint is still alive: the claim must remain held.
        assert!(matches!(channel.split(), Err(QueueError::AlreadyClaimed)));
        assert_eq!(consumer.try_pop(), Ok(11));
        drop(consumer);

        assert_eq!(channel.state(), QueueState::Empty);
        let (mut producer, mut consumer) = channel.split().unwrap();
        assert_eq!(producer.try_push(99), Ok(()));
        assert_eq!(consumer.try_pop(), Ok(99));
    }

    #[test]
    fn re_split_after_drop_resets_closed_ring_and_discards_stale_items() {
        let channel = Channel::<u32, 2>::new();
        let (mut producer, mut consumer) = channel.split().unwrap();
        assert_eq!(producer.try_push(1), Ok(()));
        producer.close();
        drop(producer);
        drop(consumer);

        assert_eq!(channel.state(), QueueState::Empty);
        let (mut producer, mut consumer) = channel.split().unwrap();
        assert_eq!(producer.state(), QueueState::Empty);
        assert_eq!(producer.try_push(7), Ok(()));
        assert_eq!(consumer.try_pop(), Ok(7));
    }

    #[test]
    fn fifo_full_empty_and_budget_completion() {
        let channel = Channel::<u32, 3>::new();
        let (mut producer, mut consumer) = channel.split().unwrap();
        assert_eq!(producer.state(), QueueState::Empty);
        assert_eq!(producer.try_push(10), Ok(()));
        assert_eq!(producer.try_push(20), Ok(()));
        assert_eq!(producer.try_push(30), Ok(()));
        assert_eq!(producer.state(), QueueState::Full);
        assert_eq!(producer.try_push(40), Err(QueueError::Full));
        let mut seen = [0u32; 3];
        let mut index = 0usize;
        let outcome = consumer.drain_budget(2, |value| {
            seen[index] = value;
            index += 1;
        });
        assert_eq!(outcome.popped, 2);
        assert!(outcome.budget_exhausted);
        assert!(!outcome.closed);
        assert_eq!(&seen[..2], &[10, 20]);
        assert_eq!(producer.state(), QueueState::Partial);
        let outcome = consumer.drain_budget(4, |value| {
            seen[index] = value;
            index += 1;
        });
        assert_eq!(outcome.popped, 1);
        assert!(!outcome.budget_exhausted);
        assert_eq!(&seen[..3], &[10, 20, 30]);
        assert_eq!(consumer.try_pop(), Err(QueueError::Empty));
        assert_eq!(producer.state(), QueueState::Empty);
    }

    #[test]
    fn close_drains_then_reports_closed() {
        let channel = Channel::<u32, 4>::new();
        let (mut producer, mut consumer) = channel.split().unwrap();
        assert_eq!(producer.try_push(7), Ok(()));
        consumer.close();
        assert_eq!(consumer.state(), QueueState::Closed);
        assert_eq!(producer.try_push(8), Err(QueueError::Closed));
        let outcome = consumer.drain_budget(4, |_| {});
        assert_eq!(outcome.popped, 1);
        assert!(outcome.closed);
        assert_eq!(consumer.try_pop(), Err(QueueError::Closed));
    }

    #[test]
    fn wake_is_only_emitted_for_accepted_values() {
        let channel = Channel::<u32, 1>::new();
        let (mut producer, _consumer) = channel.split().unwrap();
        let wake = AtomicWake::new();
        assert_eq!(producer.try_push_and_wake(1, &wake), Ok(()));
        assert!(wake.is_pending());
        assert_eq!(wake.take(), 1);
        assert!(!wake.is_pending());
        assert_eq!(producer.try_push_and_wake(2, &wake), Err(QueueError::Full));
        assert!(!wake.is_pending());
    }
}
