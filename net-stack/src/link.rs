use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::types::MacAddr;

/// Result of a non-blocking Ethernet frame transmission attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxResult {
    Sent,
    WouldBlock,
}

/// Raw Ethernet II frame boundary. Frames never include the Ethernet FCS.
pub trait Link {
    /// Permanent unicast MAC of the interface.
    fn mac(&self) -> MacAddr;
    /// Physical link state sampled without sleeping.
    fn link_up(&self) -> bool;
    /// Pop one complete Ethernet II frame into `out`.
    ///
    /// `Ok(None)` means the receive ring is currently empty.
    fn recv(&mut self, out: &mut [u8]) -> Result<Option<usize>, crate::types::NetError>;
    /// Queue one complete Ethernet II frame. `WouldBlock` must not consume
    /// or corrupt the frame; the stack keeps it and retries on a later poll.
    fn send(&mut self, frame: &[u8]) -> Result<TxResult, crate::types::NetError>;
}

/// Bounded queue of complete Ethernet frames waiting for TX ring space.
#[derive(Debug)]
pub(crate) struct FrameQueue {
    frames: VecDeque<Vec<u8>>,
    bytes: usize,
    max_frames: usize,
    max_bytes: usize,
}

impl FrameQueue {
    pub(crate) fn new(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            bytes: 0,
            max_frames,
            max_bytes,
        }
    }

    pub(crate) fn push(&mut self, frame: Vec<u8>) -> bool {
        if self.frames.len() >= self.max_frames || self.bytes + frame.len() > self.max_bytes {
            return false;
        }
        self.bytes += frame.len();
        self.frames.push_back(frame);
        true
    }

    pub(crate) fn front(&self) -> Option<&[u8]> {
        self.frames.front().map(Vec::as_slice)
    }

    pub(crate) fn pop(&mut self) -> Option<Vec<u8>> {
        let frame = self.frames.pop_front()?;
        self.bytes = self.bytes.saturating_sub(frame.len());
        Some(frame)
    }

    pub(crate) fn clear(&mut self) {
        self.frames.clear();
        self.bytes = 0;
    }

    pub(crate) fn len(&self) -> usize {
        self.frames.len()
    }
}
