//! PS/2 mouse packet assembly and decoding.
//!
//! A PS/2 mouse sends one packet per movement/button update. The first byte
//! always has bit 3 set; the remaining bits carry button state, sign bits and
//! overflow flags. Standard mice send three bytes, IntelliMouse-compatible
//! devices send a fourth byte whose low nibble is the wheel delta.
//!
//! [`MouseParser`] is purely a state machine: it performs no I/O, which is
//! why every edge case here is covered by host tests.

/// Largest movement magnitude reported after an overflow.
///
/// The PS/2 movement field is 9-bit two's complement (-256..=255). An
/// overflow flag means the real movement no longer fits; clamping to the
/// symmetric 8-bit range is the usual driver behaviour and keeps a bad
/// packet from teleporting a cursor across the screen.
pub const OVERFLOW_CLAMP: i32 = 255;

/// How many bytes the mouse sends per packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseMode {
    /// Standard PS/2 mouse: 3-byte packets.
    ThreeByte,
    /// IntelliMouse-compatible wheel mouse: 4-byte packets.
    FourByte,
}

impl MouseMode {
    /// Number of bytes in a complete packet.
    pub const fn packet_len(self) -> usize {
        match self {
            Self::ThreeByte => 3,
            Self::FourByte => 4,
        }
    }
}

/// Button state at the time of a packet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseButtons {
    pub left: bool,
    pub right: bool,
    pub middle: bool,
}

impl MouseButtons {
    /// Any of the three standard buttons held.
    pub const fn any(self) -> bool {
        self.left || self.right || self.middle
    }
}

/// One decoded mouse packet.
///
/// `dx`/`dy` are the device's signed movement deltas in PS/2 convention:
/// positive X is right and positive Y is **up**. A GUI that uses screen
/// coordinates should negate `dy`. `wheel` is positive for wheel-up on
/// IntelliMouse packets and zero in 3-byte mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseEvent {
    pub dx: i32,
    pub dy: i32,
    pub buttons: MouseButtons,
    pub wheel: i8,
}

/// Assembles 3- or 4-byte packets from a byte stream.
///
/// Bytes arriving while idle are accepted only when bit 3 is set (the
/// protocol's "always 1" bit). Anything else is discarded and counted as a
/// resynchronisation, so a stray byte cannot permanently shift the stream.
#[derive(Clone, Copy, Debug)]
pub struct MouseParser {
    mode: MouseMode,
    bytes: [u8; 4],
    index: usize,
    resyncs: u64,
}

impl MouseParser {
    /// A parser in its initial state for `mode`.
    pub const fn new(mode: MouseMode) -> Self {
        Self {
            mode,
            bytes: [0; 4],
            index: 0,
            resyncs: 0,
        }
    }

    /// Switch packet format, discarding any partially received packet.
    pub fn set_mode(&mut self, mode: MouseMode) {
        self.mode = mode;
        self.index = 0;
    }

    /// Current packet format.
    pub const fn mode(&self) -> MouseMode {
        self.mode
    }

    /// True when no partial packet is buffered.
    pub const fn is_idle(&self) -> bool {
        self.index == 0
    }

    /// Number of bytes discarded because they could not start a packet.
    pub const fn resyncs(&self) -> u64 {
        self.resyncs
    }

    /// Drop a partial packet (for example after a device reset).
    pub fn resync(&mut self) {
        self.index = 0;
        self.resyncs = self.resyncs.saturating_add(1);
    }

    /// Feed one byte from the auxiliary port.
    ///
    /// Returns a [`MouseEvent`] exactly when the byte completed a packet.
    pub fn feed(&mut self, byte: u8) -> Option<MouseEvent> {
        if self.index == 0 && byte & 0x08 == 0 {
            self.resyncs = self.resyncs.saturating_add(1);
            return None;
        }
        self.bytes[self.index] = byte;
        self.index += 1;
        if self.index < self.mode.packet_len() {
            return None;
        }
        self.index = 0;
        Some(decode_packet(&self.bytes, self.mode))
    }
}

/// Sign-extend an 8-bit movement byte using the sign bit stored in flags.
const fn extend(value: u8, negative: bool) -> i32 {
    if negative {
        value as i32 - 256
    } else {
        value as i32
    }
}

/// Clamp an overflowing movement to a safe magnitude.
const fn clamp(value: i32, negative: bool) -> i32 {
    if negative {
        -OVERFLOW_CLAMP
    } else {
        if value < 0 {
            -OVERFLOW_CLAMP
        } else {
            OVERFLOW_CLAMP
        }
    }
}

/// Sign-extend the low wheel nibble (upper bits are extra-button state).
const fn wheel_nibble(byte: u8) -> i8 {
    let nibble = (byte & 0x0F) as i8;
    if nibble & 0x08 != 0 {
        nibble - 16
    } else {
        nibble
    }
}

fn decode_packet(bytes: &[u8; 4], mode: MouseMode) -> MouseEvent {
    let flags = bytes[0];
    let x_negative = flags & 0x10 != 0;
    let y_negative = flags & 0x20 != 0;
    let x_overflow = flags & 0x40 != 0;
    let y_overflow = flags & 0x80 != 0;

    let raw_dx = extend(bytes[1], x_negative);
    let raw_dy = extend(bytes[2], y_negative);
    MouseEvent {
        dx: if x_overflow {
            clamp(raw_dx, x_negative)
        } else {
            raw_dx
        },
        dy: if y_overflow {
            clamp(raw_dy, y_negative)
        } else {
            raw_dy
        },
        buttons: MouseButtons {
            left: flags & 0x01 != 0,
            right: flags & 0x02 != 0,
            middle: flags & 0x04 != 0,
        },
        wheel: if mode == MouseMode::FourByte {
            wheel_nibble(bytes[3])
        } else {
            0
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(parser: &mut MouseParser, bytes: &[u8]) -> Option<MouseEvent> {
        let mut event = None;
        for &byte in bytes {
            if let Some(next) = parser.feed(byte) {
                event = Some(next);
            }
        }
        event
    }

    #[test]
    fn packet_lengths() {
        assert_eq!(MouseMode::ThreeByte.packet_len(), 3);
        assert_eq!(MouseMode::FourByte.packet_len(), 4);
    }

    #[test]
    fn first_byte_must_have_bit_three() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        assert_eq!(parser.feed(0x00), None);
        assert_eq!(parser.feed(0x10), None);
        assert_eq!(parser.resyncs(), 2);
        let event = feed_all(&mut parser, &[0x08, 1, 2]).expect("valid packet");
        assert_eq!((event.dx, event.dy), (1, 2));
    }

    #[test]
    fn positive_movement() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        let event = feed_all(&mut parser, &[0x08, 10, 20]).expect("packet");
        assert_eq!((event.dx, event.dy), (10, 20));
        assert_eq!(event.wheel, 0);
        assert!(!event.buttons.any());
    }

    #[test]
    fn negative_movement_is_sign_extended() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        // x = 0xFD (-3), y = 0xFF (-1), both sign bits in the flags.
        let event = feed_all(&mut parser, &[0x08 | 0x10 | 0x20, 0xFD, 0xFF]).expect("packet");
        assert_eq!((event.dx, event.dy), (-3, -1));
        // The most negative 8-bit payload is -128, not -127.
        let event = feed_all(&mut parser, &[0x08 | 0x10 | 0x20, 0x80, 0x80]).expect("packet");
        assert_eq!((event.dx, event.dy), (-128, -128));
    }

    #[test]
    fn buttons_decode() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        let event = feed_all(&mut parser, &[0x08 | 0x01 | 0x02 | 0x04, 0, 0]).expect("packet");
        assert!(event.buttons.left);
        assert!(event.buttons.right);
        assert!(event.buttons.middle);
        assert!(event.buttons.any());
    }

    #[test]
    fn overflow_clamps_both_signs() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        // Both overflow flags and both sign bits: clamp to -255.
        let event =
            feed_all(&mut parser, &[0x08 | 0x40 | 0x80 | 0x10 | 0x20, 0x7F, 0x80]).expect("packet");
        assert_eq!((event.dx, event.dy), (-OVERFLOW_CLAMP, -OVERFLOW_CLAMP));

        // Overflow without sign bits: clamp to +255.
        let event = feed_all(&mut parser, &[0x08 | 0x40 | 0x80, 0x80, 0x7F]).expect("packet");
        assert_eq!((event.dx, event.dy), (OVERFLOW_CLAMP, OVERFLOW_CLAMP));
    }

    #[test]
    fn packet_resync_after_garbage() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        assert_eq!(parser.feed(0x01), None); // garbage first byte
        assert_eq!(parser.feed(0x08), None); // real packet starts
        assert_eq!(parser.feed(4), None);
        let event = parser.feed(5).expect("packet");
        assert_eq!((event.dx, event.dy), (4, 5));
        assert_eq!(parser.resyncs(), 1);
    }

    #[test]
    fn four_byte_wheel_is_a_signed_nibble() {
        let mut parser = MouseParser::new(MouseMode::FourByte);
        let event = feed_all(&mut parser, &[0x08, 0, 0, 0x0F]).expect("packet");
        assert_eq!(event.wheel, -1);
        let event = feed_all(&mut parser, &[0x08, 0, 0, 0x07]).expect("packet");
        assert_eq!(event.wheel, 7);
        let event = feed_all(&mut parser, &[0x08, 0, 0, 0xF8]).expect("packet");
        assert_eq!(event.wheel, -8);
        // Upper nibble (extra buttons) must not leak into the wheel.
        let event = feed_all(&mut parser, &[0x08, 0, 0, 0x31]).expect("packet");
        assert_eq!(event.wheel, 1);
    }

    #[test]
    fn mode_switch_discards_partial_packet() {
        let mut parser = MouseParser::new(MouseMode::FourByte);
        assert_eq!(parser.feed(0x08), None);
        parser.set_mode(MouseMode::ThreeByte);
        let event = feed_all(&mut parser, &[0x08, 9, 8]).expect("packet");
        assert_eq!((event.dx, event.dy), (9, 8));
        assert_eq!(parser.mode(), MouseMode::ThreeByte);
    }

    #[test]
    fn explicit_resync_drops_partial_packet() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        assert_eq!(parser.feed(0x08), None);
        parser.resync();
        assert!(parser.is_idle());
        let event = feed_all(&mut parser, &[0x08, 1, 1]).expect("packet");
        assert_eq!((event.dx, event.dy), (1, 1));
    }
}
