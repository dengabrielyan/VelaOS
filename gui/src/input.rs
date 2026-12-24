//! PS/2 input decoding: mouse packets and scan-code set 1 keys.
//!
//! Both decoders are pure state machines fed one byte at a time, so the
//! UEFI driver in `selftest/src/ps2.rs` only has to read the i8042 data port
//! and route aux bytes here / keyboard bytes to [`KeyDecoder`]. The same
//! decoders are exercised on the host with synthetic packets.

use rustos_console::keyboard::KeyState;

/// Button state of the mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    pub left: bool,
    pub right: bool,
    pub middle: bool,
}

impl Buttons {
    /// Any button held.
    pub fn any(&self) -> bool {
        self.left || self.right || self.middle
    }
}

/// How many bytes the mouse sends per packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseMode {
    /// Standard PS/2 mouse: 3-byte packets.
    ThreeByte,
    /// IntelliMouse (wheel): 4-byte packets, the last byte is the wheel.
    FourByte,
}

impl MouseMode {
    /// Bytes per packet.
    pub const fn packet_len(self) -> usize {
        match self {
            MouseMode::ThreeByte => 3,
            MouseMode::FourByte => 4,
        }
    }
}

/// One decoded mouse packet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MousePacket {
    /// Horizontal movement in pixels (positive is right).
    pub dx: i32,
    /// Vertical movement in pixels (positive is down, i.e. screen direction).
    pub dy: i32,
    /// Wheel movement, if the device is in 4-byte mode.
    pub wheel: i8,
    /// Button state at the time of the packet.
    pub buttons: Buttons,
    /// The packet had an X/Y overflow flag; movement was clamped.
    pub overflow: bool,
}

/// Assembles 3- or 4-byte PS/2 mouse packets.
#[derive(Clone, Copy, Debug)]
pub struct MouseParser {
    mode: MouseMode,
    packet: [u8; 4],
    index: usize,
}

impl MouseParser {
    /// A parser for the given packet format.
    pub const fn new(mode: MouseMode) -> Self {
        Self {
            mode,
            packet: [0; 4],
            index: 0,
        }
    }

    /// Switch packet format (after the IntelliMouse magic sequence).
    pub fn set_mode(&mut self, mode: MouseMode) {
        self.mode = mode;
        self.index = 0;
    }

    /// Current packet format.
    pub const fn mode(&self) -> MouseMode {
        self.mode
    }

    /// Feed one byte from the aux port. Returns a packet when one completes.
    ///
    /// The first byte of a PS/2 packet always has bit 3 set; anything else is
    /// treated as a desynchronised stream and dropped until a valid first
    /// byte arrives.
    pub fn feed(&mut self, byte: u8) -> Option<MousePacket> {
        if self.index == 0 && byte & 0x08 == 0 {
            return None;
        }
        self.packet[self.index] = byte;
        self.index += 1;
        if self.index < self.mode.packet_len() {
            return None;
        }
        self.index = 0;
        Some(decode_packet(&self.packet, self.mode))
    }
}

/// Decode a complete packet.
fn decode_packet(bytes: &[u8; 4], mode: MouseMode) -> MousePacket {
    let flags = bytes[0];
    let overflow = flags & 0x40 != 0 || flags & 0x80 != 0;

    // Bytes are 8-bit two's complement; the sign bits live in the flags.
    let mut dx = bytes[1] as i32;
    if flags & 0x10 != 0 {
        dx -= 256;
    }
    // PS/2 Y grows upwards; screen Y grows downwards.
    let mut dy = bytes[2] as i32;
    if flags & 0x20 != 0 {
        dy -= 256;
    }
    dy = -dy;

    if flags & 0x40 != 0 {
        dx = if dx < 0 { -127 } else { 127 };
    }
    if flags & 0x80 != 0 {
        dy = if dy < 0 { -127 } else { 127 };
    }

    MousePacket {
        dx,
        dy,
        wheel: if mode == MouseMode::FourByte {
            bytes[3] as i8
        } else {
            0
        },
        buttons: Buttons {
            left: flags & 0x01 != 0,
            right: flags & 0x02 != 0,
            middle: flags & 0x04 != 0,
        },
        overflow,
    }
}

/// A semantic key event (US layout).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// ASCII text (already shifted / caps-locked) or a Ctrl+letter byte.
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
}

/// Decodes PS/2 scan-code set 1 bytes into [`Key`] events.
///
/// ASCII and modifiers are delegated to `rustos_console`'s [`KeyState`]; this
/// wrapper adds the extended keys (arrows, Esc) that a text console ignores.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyDecoder {
    state: KeyState,
}

impl KeyDecoder {
    /// A decoder in its initial state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Shift held.
    pub fn shift(&self) -> bool {
        self.state.shift
    }

    /// Ctrl held.
    pub fn ctrl(&self) -> bool {
        self.state.ctrl
    }

    /// Alt held.
    pub fn alt(&self) -> bool {
        self.state.alt
    }

    /// Feed one byte read from the keyboard port.
    pub fn feed(&mut self, code: u8) -> Option<Key> {
        let press = self.state.press_key(code)?;
        // Classify non-text keys by their make code, never by the ASCII
        // value. Ctrl+letter may translate to a control byte such as LF.
        match (press.extended, press.code) {
            (false, 0x01) => Some(Key::Escape),
            (false, 0x0e) => Some(Key::Backspace),
            (false, 0x0f) => Some(Key::Tab),
            (_, 0x1c) => Some(Key::Enter), // main or keypad
            (false, 0x3b) | (true, 0x5b | 0x5c) => Some(Key::Start),
            (true, 0x48) => Some(Key::Up),
            (true, 0x50) => Some(Key::Down),
            (true, 0x4b) => Some(Key::Left),
            (true, 0x4d) => Some(Key::Right),
            (true, 0x49) => Some(Key::PageUp),
            (true, 0x51) => Some(Key::PageDown),
            (true, 0x47) => Some(Key::Home),
            (true, 0x4f) => Some(Key::End),
            (true, 0x53) => Some(Key::Delete),
            _ => press.ascii.map(Key::Char),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(flags: u8, x: u8, y: u8, wheel: u8) -> [u8; 4] {
        [flags, x, y, wheel]
    }

    #[test]
    fn three_byte_packet_assembles() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        assert_eq!(parser.feed(0x08), None);
        assert_eq!(parser.feed(10), None);
        let p = parser.feed(20).expect("packet");
        assert_eq!(p.dx, 10);
        // PS/2 +20 means up, the screen wants -20.
        assert_eq!(p.dy, -20);
        assert_eq!(p.wheel, 0);
        assert!(!p.overflow);
        assert_eq!(p.buttons, Buttons::default());
    }

    #[test]
    fn negative_movement_is_sign_extended() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        // x = -3, y = -1: 0xFD, 0xFF with both sign bits set.
        assert_eq!(parser.feed(0x08 | 0x10 | 0x20), None);
        assert_eq!(parser.feed(0xfd), None);
        let p = parser.feed(0xff).expect("packet");
        assert_eq!(p.dx, -3);
        assert_eq!(p.dy, 1);
    }

    #[test]
    fn buttons_decode() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        let p = packet(0x08 | 0x01 | 0x04 | 0x02, 0, 0, 0);
        assert_eq!(parser.feed(p[0]), None);
        assert_eq!(parser.feed(p[1]), None);
        let decoded = parser.feed(p[2]).expect("packet");
        assert!(decoded.buttons.left);
        assert!(decoded.buttons.middle);
        assert!(decoded.buttons.right);
    }

    #[test]
    fn overflow_clamps_movement() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        parser.feed(0x08 | 0x40 | 0x80);
        parser.feed(0x7f);
        let p = parser.feed(0x7f).expect("packet");
        assert!(p.overflow);
        assert_eq!(p.dx, 127);
        assert_eq!(p.dy, -127);
    }

    #[test]
    fn first_byte_resync_drops_garbage() {
        let mut parser = MouseParser::new(MouseMode::ThreeByte);
        // 0x10 lacks bit 3 and must be dropped.
        assert_eq!(parser.feed(0x10), None);
        assert_eq!(parser.feed(0x08), None);
        assert_eq!(parser.feed(1), None);
        let p = parser.feed(2).expect("packet");
        assert_eq!((p.dx, p.dy), (1, -2));
    }

    #[test]
    fn four_byte_packet_carries_wheel() {
        let mut parser = MouseParser::new(MouseMode::FourByte);
        parser.feed(0x08);
        parser.feed(0);
        parser.feed(0);
        let p = parser.feed(0xff).expect("packet");
        assert_eq!(p.wheel, -1);
        assert_eq!(parser.mode(), MouseMode::FourByte);
        parser.set_mode(MouseMode::ThreeByte);
        assert_eq!(parser.mode(), MouseMode::ThreeByte);
    }

    #[test]
    fn keys_letters_and_modifiers() {
        let mut d = KeyDecoder::new();
        assert_eq!(d.feed(0x23), Some(Key::Char(b'h')));
        assert_eq!(d.feed(0x2a), None); // shift down
        assert!(d.shift());
        assert_eq!(d.feed(0x23), Some(Key::Char(b'H')));
        assert_eq!(d.feed(0xaa), None); // shift up
        assert!(!d.shift());
        assert_eq!(d.feed(0x23), Some(Key::Char(b'h')));
    }

    #[test]
    fn keys_control_and_extended() {
        let mut d = KeyDecoder::new();
        assert_eq!(d.feed(0x1c), Some(Key::Enter));
        assert_eq!(d.feed(0x0e), Some(Key::Backspace));
        assert_eq!(d.feed(0x0f), Some(Key::Tab));
        assert_eq!(d.feed(0x01), Some(Key::Escape));
        assert_eq!(d.feed(0xe0), None);
        assert_eq!(d.feed(0x48), Some(Key::Up));
        assert_eq!(d.feed(0xe0), None);
        assert_eq!(d.feed(0x50), Some(Key::Down));
        assert_eq!(d.feed(0xe0), None);
        assert_eq!(d.feed(0x4b), Some(Key::Left));
        assert_eq!(d.feed(0xe0), None);
        assert_eq!(d.feed(0x4d), Some(Key::Right));
        // The extended flag must not leak into the next normal key.
        assert_eq!(d.feed(0x23), Some(Key::Char(b'h')));
    }

    #[test]
    fn ctrl_maps_to_control_code() {
        let mut d = KeyDecoder::new();
        assert_eq!(d.feed(0x1d), None);
        assert!(d.ctrl());
        assert_eq!(d.feed(0x10), Some(Key::Char(0x11))); // Ctrl+Q
        assert_eq!(d.feed(0x9d), None);
        assert!(!d.ctrl());
    }

    #[test]
    fn shortcuts_remain_distinct_from_editing_keys() {
        let mut d = KeyDecoder::new();
        assert_eq!(d.feed(0xe0), None);
        assert_eq!(d.feed(0x1d), None); // right Ctrl
        for (code, value) in [
            (0x32, 0x0d), // M
            (0x11, 0x17), // W
            (0x10, 0x11), // Q
            (0x23, 0x08), // H
            (0x17, 0x09), // I
            (0x24, 0x0a), // J
        ] {
            assert!(d.ctrl());
            assert_eq!(d.feed(code), Some(Key::Char(value)));
            assert_eq!(d.feed(code | 0x80), None);
        }
        assert_eq!(d.feed(0x01), Some(Key::Escape));
        assert!(d.ctrl());
        assert_eq!(d.feed(0x0e), Some(Key::Backspace));
        assert_eq!(d.feed(0x0f), Some(Key::Tab));
        assert_eq!(d.feed(0x1c), Some(Key::Enter));
        assert_eq!(d.feed(0xe0), None);
        assert_eq!(d.feed(0x9d), None);
        assert!(!d.ctrl());
        assert_eq!(d.feed(0x32), Some(Key::Char(b'm')));
    }

    #[test]
    fn launcher_and_page_navigation_require_correct_prefixes() {
        let mut d = KeyDecoder::new();
        assert_eq!(d.feed(0x3b), Some(Key::Start)); // F1
        assert_eq!(d.feed(0xbb), None);
        for (code, key) in [
            (0x5b, Key::Start),
            (0x5c, Key::Start),
            (0x49, Key::PageUp),
            (0x51, Key::PageDown),
        ] {
            assert_eq!(d.feed(code), None);
            assert_eq!(d.feed(0xe0), None);
            assert_eq!(d.feed(code), Some(key));
            assert_eq!(d.feed(0xe0), None);
            assert_eq!(d.feed(code | 0x80), None);
        }
    }

    #[test]
    fn special_sequences_do_not_trigger_shortcuts_or_leak_prefixes() {
        let mut d = KeyDecoder::new();
        for code in [
            0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5, 0xe0, 0x2a, 0xe0, 0x37, 0xe0, 0xb7, 0xe0, 0xaa,
        ] {
            assert_eq!(d.feed(code), None);
            assert!(!d.shift() && !d.ctrl() && !d.alt());
        }
        assert_eq!(d.feed(0x10), Some(Key::Char(b'q')));
    }

    #[test]
    fn release_codes_do_not_produce_keys() {
        let mut d = KeyDecoder::new();
        assert_eq!(d.feed(0x23), Some(Key::Char(b'h')));
        assert_eq!(d.feed(0xa3), None);
        // Extended release of an arrow.
        assert_eq!(d.feed(0xe0), None);
        assert_eq!(d.feed(0xc8), None);
    }
}
