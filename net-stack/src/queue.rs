// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Fixed-capacity, thread-safe queues for the network worker pipeline.
//!
//! Every queue reports overflow/empty/closed explicitly. A closed queue keeps
//! draining already queued items and only then reports `Closed`, so shutdown
//! never silently drops work that was accepted before `close()`.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct SpinLock<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: access to `value` is serialized by `locked`; guards release with
// Release ordering and acquisition uses Acquire ordering.
unsafe impl<T: Send> Send for SpinLock<T> {}
// SAFETY: same invariant as Send; shared access only yields guarded access.
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    pub(crate) fn lock(&self) -> SpinGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        SpinGuard { lock: self }
    }
}

pub(crate) struct SpinGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the guard holds the spin lock for its whole lifetime.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the guard holds the spin lock exclusively.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

/// Result of a non-blocking push. On failure the caller gets its value back,
/// which lets worker loops retry without cloning completions or frames.
#[derive(Debug, PartialEq, Eq)]
pub enum QueuePush<T> {
    Enqueued,
    Full(T),
    Closed(T),
}

impl<T> QueuePush<T> {
    pub fn is_enqueued(&self) -> bool {
        matches!(self, Self::Enqueued)
    }

    pub fn into_result(self) -> Result<(), PushError> {
        match self {
            Self::Enqueued => Ok(()),
            Self::Full(_) => Err(PushError::Full),
            Self::Closed(_) => Err(PushError::Closed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    Full,
    Closed,
}

/// Result of a non-blocking pop. Items accepted before `close()` are returned
/// before `Closed`; `Empty` is only reported for an open, empty queue.
#[derive(Debug, PartialEq, Eq)]
pub enum QueuePop<T> {
    Item(T),
    Empty,
    Closed,
}

impl<T> QueuePop<T> {
    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Item(item) => Some(item),
            Self::Empty | Self::Closed => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoundedQueueStats {
    pub capacity: usize,
    pub len: usize,
    pub high_water: usize,
    pub rejected_full: u64,
    pub rejected_closed: u64,
    pub closed: bool,
}

struct BoundedQueueState<T> {
    items: VecDeque<T>,
    capacity: usize,
    closed: bool,
    high_water: usize,
    rejected_full: u64,
    rejected_closed: u64,
}

/// Capacity-bounded FIFO safe for producer/consumer threads.
pub struct BoundedQueue<T> {
    state: SpinLock<BoundedQueueState<T>>,
}

impl<T> BoundedQueue<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            state: SpinLock::new(BoundedQueueState {
                // Preallocation is capped so a bad configuration cannot abort
                // the kernel at boot; the hard limit is still `capacity`.
                items: VecDeque::with_capacity(capacity.min(4096)),
                capacity,
                closed: false,
                high_water: 0,
                rejected_full: 0,
                rejected_closed: 0,
            }),
        }
    }

    /// Non-blocking bounded enqueue. On `Full`/`Closed` the item is returned.
    pub fn push(&self, item: T) -> QueuePush<T> {
        let mut state = self.state.lock();
        if state.closed {
            state.rejected_closed = state.rejected_closed.saturating_add(1);
            return QueuePush::Closed(item);
        }
        if state.items.len() >= state.capacity {
            state.rejected_full = state.rejected_full.saturating_add(1);
            return QueuePush::Full(item);
        }
        state.items.push_back(item);
        let len = state.items.len();
        if len > state.high_water {
            state.high_water = len;
        }
        QueuePush::Enqueued
    }

    /// Non-blocking dequeue. Never spins on a producer and never waits.
    pub fn pop(&self) -> QueuePop<T> {
        let mut state = self.state.lock();
        if let Some(item) = state.items.pop_front() {
            QueuePop::Item(item)
        } else if state.closed {
            QueuePop::Closed
        } else {
            QueuePop::Empty
        }
    }

    pub fn close(&self) {
        self.state.lock().closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().closed
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().items.is_empty()
    }

    pub fn is_full(&self) -> bool {
        let state = self.state.lock();
        state.items.len() >= state.capacity
    }

    pub fn len(&self) -> usize {
        self.state.lock().items.len()
    }

    pub fn capacity(&self) -> usize {
        self.state.lock().capacity
    }

    pub fn stats(&self) -> BoundedQueueStats {
        let state = self.state.lock();
        BoundedQueueStats {
            capacity: state.capacity,
            len: state.items.len(),
            high_water: state.high_water,
            rejected_full: state.rejected_full,
            rejected_closed: state.rejected_closed,
            closed: state.closed,
        }
    }

    /// Drop all queued items. Returns how many were removed.
    pub fn clear(&self) -> usize {
        let mut state = self.state.lock();
        let removed = state.items.len();
        state.items.clear();
        removed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePushError {
    Full,
    Closed,
    TooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePop {
    Frame(usize),
    /// The next frame was left in the queue because `out` was too small.
    BufferTooSmall(usize),
    Empty,
    Closed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameQueueStats {
    pub max_frames: usize,
    pub max_bytes: usize,
    pub max_frame_len: usize,
    pub frames: usize,
    pub bytes: usize,
    pub high_water_frames: usize,
    pub high_water_bytes: usize,
    pub dropped_full: u64,
    pub dropped_too_large: u64,
    pub rejected_closed: u64,
    pub closed: bool,
}

struct FrameQueueState {
    frames: VecDeque<Vec<u8>>,
    bytes: usize,
    max_frames: usize,
    max_bytes: usize,
    max_frame_len: usize,
    closed: bool,
    high_water_frames: usize,
    high_water_bytes: usize,
    dropped_full: u64,
    dropped_too_large: u64,
    rejected_closed: u64,
}

/// Bounded queue of complete Ethernet frames, bounded by both count and bytes.
pub struct FrameQueue {
    state: SpinLock<FrameQueueState>,
}

impl FrameQueue {
    pub fn new(max_frames: usize, max_bytes: usize, max_frame_len: usize) -> Self {
        Self {
            state: SpinLock::new(FrameQueueState {
                frames: VecDeque::with_capacity(max_frames.min(256)),
                bytes: 0,
                max_frames,
                max_bytes,
                max_frame_len,
                closed: false,
                high_water_frames: 0,
                high_water_bytes: 0,
                dropped_full: 0,
                dropped_too_large: 0,
                rejected_closed: 0,
            }),
        }
    }

    pub fn push_frame(&self, frame: &[u8]) -> Result<(), FramePushError> {
        let mut state = self.state.lock();
        if state.closed {
            state.rejected_closed = state.rejected_closed.saturating_add(1);
            return Err(FramePushError::Closed);
        }
        if frame.len() > state.max_frame_len {
            state.dropped_too_large = state.dropped_too_large.saturating_add(1);
            return Err(FramePushError::TooLarge);
        }
        if state.frames.len() >= state.max_frames
            || state.bytes.saturating_add(frame.len()) > state.max_bytes
        {
            state.dropped_full = state.dropped_full.saturating_add(1);
            return Err(FramePushError::Full);
        }
        state.frames.push_back(frame.to_vec());
        state.bytes += frame.len();
        let frames = state.frames.len();
        if frames > state.high_water_frames {
            state.high_water_frames = frames;
        }
        if state.bytes > state.high_water_bytes {
            state.high_water_bytes = state.bytes;
        }
        Ok(())
    }

    pub fn pop_frame(&self, out: &mut [u8]) -> FramePop {
        let mut state = self.state.lock();
        let Some(frame) = state.frames.pop_front() else {
            return if state.closed {
                FramePop::Closed
            } else {
                FramePop::Empty
            };
        };
        let len = frame.len();
        if out.len() < len {
            // Leave the frame at the head so the caller can retry with a
            // larger buffer without losing a packet.
            state.frames.push_front(frame);
            return FramePop::BufferTooSmall(len);
        }
        state.bytes = state.bytes.saturating_sub(len);
        out[..len].copy_from_slice(&frame);
        FramePop::Frame(len)
    }

    /// Move the next frame out without copying it (used by the NIC TX owner).
    pub fn pop_owned(&self) -> QueuePop<Vec<u8>> {
        let mut state = self.state.lock();
        if let Some(frame) = state.frames.pop_front() {
            state.bytes = state.bytes.saturating_sub(frame.len());
            QueuePop::Item(frame)
        } else if state.closed {
            QueuePop::Closed
        } else {
            QueuePop::Empty
        }
    }

    pub fn close(&self) {
        self.state.lock().closed = true;
    }

    pub fn clear(&self) -> usize {
        let mut state = self.state.lock();
        let removed = state.frames.len();
        state.frames.clear();
        state.bytes = 0;
        removed
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().closed
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().frames.is_empty()
    }

    pub fn is_full(&self) -> bool {
        let state = self.state.lock();
        state.frames.len() >= state.max_frames || state.bytes >= state.max_bytes
    }

    pub fn len(&self) -> usize {
        self.state.lock().frames.len()
    }

    pub fn stats(&self) -> FrameQueueStats {
        let state = self.state.lock();
        FrameQueueStats {
            max_frames: state.max_frames,
            max_bytes: state.max_bytes,
            max_frame_len: state.max_frame_len,
            frames: state.frames.len(),
            bytes: state.bytes,
            high_water_frames: state.high_water_frames,
            high_water_bytes: state.high_water_bytes,
            dropped_full: state.dropped_full,
            dropped_too_large: state.dropped_too_large,
            rejected_closed: state.rejected_closed,
            closed: state.closed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_queue_reports_full_empty_closed_without_losing_item() {
        let queue = BoundedQueue::new(1);
        assert_eq!(queue.push(10), QueuePush::Enqueued);
        assert_eq!(queue.push(20), QueuePush::Full(20));
        assert_eq!(queue.stats().rejected_full, 1);
        assert_eq!(queue.pop(), QueuePop::Item(10));
        assert_eq!(queue.pop(), QueuePop::Empty);
        queue.push(30);
        queue.close();
        assert_eq!(queue.push(40), QueuePush::Closed(40));
        assert_eq!(queue.pop(), QueuePop::Item(30));
        assert_eq!(queue.pop(), QueuePop::Closed);
        assert_eq!(queue.pop(), QueuePop::Closed);
    }

    #[test]
    fn frame_queue_enforces_count_byte_and_frame_limits() {
        let queue = FrameQueue::new(2, 12, 8);
        assert_eq!(queue.push_frame(&[0u8; 9]), Err(FramePushError::TooLarge));
        assert_eq!(queue.push_frame(b"12345678"), Ok(()));
        assert_eq!(queue.push_frame(b"1234"), Ok(()));
        assert_eq!(queue.push_frame(b"Z"), Err(FramePushError::Full));
        let stats = queue.stats();
        assert_eq!((stats.frames, stats.bytes), (2, 12));
        assert_eq!((stats.high_water_frames, stats.high_water_bytes), (2, 12));
        let mut small = [0u8; 4];
        assert_eq!(queue.pop_frame(&mut small), FramePop::BufferTooSmall(8));
        assert_eq!(queue.len(), 2);
        let mut out = [0u8; 8];
        assert_eq!(queue.pop_frame(&mut out), FramePop::Frame(8));
        assert_eq!(queue.pop_owned(), QueuePop::Item(b"1234".to_vec()));
        assert_eq!(queue.pop_frame(&mut out), FramePop::Empty);
        queue.close();
        assert_eq!(queue.pop_frame(&mut out), FramePop::Closed);
    }

    #[test]
    fn zero_capacity_queue_is_always_full_and_clear_drops_items() {
        let queue = BoundedQueue::new(0);
        assert!(queue.is_full());
        assert_eq!(queue.push(1), QueuePush::Full(1));
        let frames = FrameQueue::new(2, 8, 8);
        assert_eq!(frames.push_frame(b"abcd"), Ok(()));
        assert_eq!(frames.clear(), 1);
        assert_eq!(frames.stats().bytes, 0);
    }
}
