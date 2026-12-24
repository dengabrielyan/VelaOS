//! IRQ and polling share one packet assembler under the interrupt guard.
//! A full queue must never drop an individual byte and shift the packet
//! boundary. Keep the latest button state even during a long repaint.

use rustos_gui::input::{MouseMode, MousePacket, MouseParser};

pub struct MouseQueue<const N: usize> {
    parser: MouseParser,
    packets: [Option<MousePacket>; N],
    head: usize,
    len: usize,
}

impl<const N: usize> MouseQueue<N> {
    pub const fn new() -> Self {
        assert!(N > 0);
        Self {
            parser: MouseParser::new(MouseMode::ThreeByte),
            packets: [None; N],
            head: 0,
            len: 0,
        }
    }

    pub fn set_mode(&mut self, mode: MouseMode) {
        self.parser.set_mode(mode);
        self.head = 0;
        self.len = 0;
    }

    pub fn feed(&mut self, byte: u8) {
        let Some(packet) = self.parser.feed(byte) else { return };
        if self.len == N {
            // Discard the oldest complete sample, never a newer release.
            self.pop();
        }
        self.packets[(self.head + self.len) % N] = Some(packet);
        self.len += 1;
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn pop(&mut self) -> Option<MousePacket> {
        if self.len == 0 {
            return None;
        }
        let packet = self.packets[self.head].take();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        packet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irq_burst_keeps_alignment_and_release_in_both_modes() {
        for mode in [MouseMode::ThreeByte, MouseMode::FourByte] {
            let mut queue = MouseQueue::<3>::new();
            queue.set_mode(mode);
            for i in 1..=100 {
                for &byte in &[if i < 100 { 9 } else { 8 }, i, 8, 0][..mode.packet_len()] {
                    queue.feed(byte);
                }
            }
            for i in 98..=100 {
                let packet = queue.pop().unwrap();
                assert_eq!((packet.dx, packet.dy, packet.buttons.left), (i, -8, i < 100));
            }
            assert!(queue.pop().is_none());
        }
    }
}
