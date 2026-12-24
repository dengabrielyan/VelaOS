//! PS/2 keyboard through the i8042 controller.
//!
//! The controller is programmed with translation enabled, so the guest sees
//! scan code set 1 regardless of what the keyboard itself speaks. IRQ1 is
//! disabled and the keyboard is polled, which needs no IDT and keeps working
//! after `ExitBootServices`.
//!
//! **Hardware note:** this drives a legacy PS/2 keyboard. That is what QEMU
//! emulates and what many PCs expose through legacy emulation, but a USB-only
//! machine may need `EFI_SIMPLE_TEXT_INPUT_PROTOCOL` before
//! `ExitBootServices` instead.

use core::fmt;

use crate::port::{inb, outb};

/// i8042 data port.
pub const I8042_DATA: u16 = 0x60;
/// i8042 status/command port.
pub const I8042_STATUS: u16 = 0x64;

const STATUS_OUTPUT_FULL: u8 = 1 << 0;
const STATUS_INPUT_FULL: u8 = 1 << 1;
const STATUS_AUX_DATA: u8 = 1 << 5;

const CMD_READ_CONFIG: u8 = 0x20;
const CMD_WRITE_CONFIG: u8 = 0x60;
const CMD_DISABLE_KEYBOARD: u8 = 0xad;
const CMD_ENABLE_KEYBOARD: u8 = 0xae;
const CMD_DISABLE_MOUSE: u8 = 0xa7;
const KBD_RESET: u8 = 0xff;
const KBD_ENABLE_SCANNING: u8 = 0xf4;
const KBD_ACK: u8 = 0xfa;
const KBD_RESEND: u8 = 0xfe;
const KBD_SELF_TEST_OK: u8 = 0xaa;

/// Config byte bits.
const CFG_IRQ1: u8 = 1 << 0;
const CFG_IRQ12: u8 = 1 << 1;
const CFG_KEYBOARD_CLOCK_DISABLE: u8 = 1 << 4;
const CFG_TRANSLATION: u8 = 1 << 6;

const POLL_LIMIT: usize = 100_000;

/// Why the keyboard could not be initialised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardError {
    /// The i8042 controller never accepted/returned a byte.
    ControllerTimeout,
    /// The keyboard did not acknowledge `Enable scanning`.
    EnableScanningFailed(u8),
    /// The keyboard rejected `Enable scanning` (kept sending resend).
    Resend,
}

impl fmt::Display for KeyboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyboardError::ControllerTimeout => f.write_str("i8042 controller timeout"),
            KeyboardError::EnableScanningFailed(byte) => {
                write!(
                    f,
                    "keyboard did not ACK enable-scanning (got {:#04x})",
                    byte
                )
            }
            KeyboardError::Resend => f.write_str("keyboard kept requesting resend"),
        }
    }
}

/// A single make code with its optional text translation. GUI consumers
/// use the physical key to distinguish Ctrl+I from Tab, Ctrl+J from Enter,
/// and Ctrl+H from Backspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    pub code: u8,
    pub extended: bool,
    pub ascii: Option<u8>,
}

/// Modifier state and scan code decoding, independent of the hardware.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyState {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub caps: bool,
    extended: bool,
    pause: Pause,
    held: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pause {
    #[default]
    Idle,
    Prefix,
    Tail(u8),
}

impl KeyState {
    /// Feed one scan code byte and return its text translation, if any.
    pub fn press(&mut self, code: u8) -> Option<u8> {
        self.press_key(code)?.ascii
    }

    /// Feed one set 1 byte and report a physical key press. Modifiers,
    /// releases and special sequences update state without emitting text.
    pub fn press_key(&mut self, code: u8) -> Option<KeyPress> {
        // Pause consists of E1 1D 45 and E1 9D C5. Neither the make nor
        // the release embedded in it should affect a real Ctrl key.
        // Resume normal decoding immediately on a malformed sequence.
        match core::mem::take(&mut self.pause) {
            Pause::Prefix if matches!(code, 0x1d | 0x9d) => {
                self.pause = Pause::Tail(0x45 | (code & 0x80));
                return None;
            }
            Pause::Tail(expected) if code == expected => return None,
            _ => {}
        }
        let extended = core::mem::take(&mut self.extended);
        match code {
            0xe0 => {
                self.extended = true;
                return None;
            }
            0xe1 => {
                self.pause = Pause::Prefix;
                return None;
            }
            _ => {}
        }

        const LEFT_SHIFT: u8 = 1;
        const RIGHT_SHIFT: u8 = 2;
        const LEFT_CTRL: u8 = 4;
        const RIGHT_CTRL: u8 = 8;
        const LEFT_ALT: u8 = 16;
        const RIGHT_ALT: u8 = 32;
        const CAPS_LOCK: u8 = 64;

        let released = code & 0x80 != 0;
        let modifier = match (extended, code & 0x7f) {
            // E0 2A / E0 AA are synthetic Shift bytes around Print Screen
            // and some keypad sequences. Never release a real Shift here.
            (true, 0x2a | 0x36 | 0x37) => return None,
            (false, 0x2a) => LEFT_SHIFT,
            (false, 0x36) => RIGHT_SHIFT,
            (false, 0x1d) => LEFT_CTRL,
            (true, 0x1d) => RIGHT_CTRL,
            (false, 0x38) => LEFT_ALT,
            (true, 0x38) => RIGHT_ALT,
            (false, 0x3a) => CAPS_LOCK,
            _ => 0,
        };
        if modifier != 0 {
            if released {
                self.held &= !modifier;
            } else {
                if modifier == CAPS_LOCK && self.held & CAPS_LOCK == 0 {
                    self.caps = !self.caps;
                }
                self.held |= modifier;
            }
            self.shift = self.held & (LEFT_SHIFT | RIGHT_SHIFT) != 0;
            self.ctrl = self.held & (LEFT_CTRL | RIGHT_CTRL) != 0;
            self.alt = self.held & (LEFT_ALT | RIGHT_ALT) != 0;
            return None;
        }
        if released {
            return None;
        }
        let ascii = if extended {
            match code {
                0x1c => Some(b'\n'), // keypad Enter
                0x35 => Some(b'/'),  // keypad slash
                _ => None,
            }
        } else {
            base_char(code).map(|base| apply_modifiers(base, self.shift, self.caps, self.ctrl))
        };
        Some(KeyPress {
            code,
            extended,
            ascii,
        })
    }
}

/// Unshifted character of a scan code (letters are lowercase).
fn base_char(code: u8) -> Option<u8> {
    const ROW_Q: &[u8] = b"qwertyuiop[]";
    const ROW_A: &[u8] = b"asdfghjkl;'`";
    const ROW_Z: &[u8] = b"zxcvbnm,./";
    match code {
        0x02..=0x0d => b"1234567890-=".get((code - 0x02) as usize).copied(),
        0x0e => Some(0x08), // Backspace
        0x0f => Some(b'\t'),
        0x10..=0x1b => ROW_Q.get((code - 0x10) as usize).copied(),
        0x1c => Some(b'\n'),
        0x1e..=0x29 => ROW_A.get((code - 0x1e) as usize).copied(),
        0x2b => Some(b'\\'),
        0x2c..=0x35 => ROW_Z.get((code - 0x2c) as usize).copied(),
        0x37 => Some(b'*'), // keypad *
        0x39 => Some(b' '),
        0x4a => Some(b'-'), // keypad -
        0x4e => Some(b'+'), // keypad +
        _ => None,
    }
}

/// Apply Shift/Caps Lock (letters) or Shift (symbols) and Ctrl (letters).
fn apply_modifiers(ch: u8, shift: bool, caps: bool, ctrl: bool) -> u8 {
    if ch.is_ascii_alphabetic() {
        let lower = ch.to_ascii_lowercase();
        if ctrl {
            return lower & 0x1f;
        }
        return if shift ^ caps {
            lower.to_ascii_uppercase()
        } else {
            lower
        };
    }
    if shift {
        return shifted_symbol(ch);
    }
    ch
}

/// US layout Shift mapping for non-letter keys.
fn shifted_symbol(ch: u8) -> u8 {
    match ch {
        b'1' => b'!',
        b'2' => b'@',
        b'3' => b'#',
        b'4' => b'$',
        b'5' => b'%',
        b'6' => b'^',
        b'7' => b'&',
        b'8' => b'*',
        b'9' => b'(',
        b'0' => b')',
        b'-' => b'_',
        b'=' => b'+',
        b'[' => b'{',
        b']' => b'}',
        b'\\' => b'|',
        b';' => b':',
        b'\'' => b'"',
        b'`' => b'~',
        b',' => b'<',
        b'.' => b'>',
        b'/' => b'?',
        other => other,
    }
}

/// A polled PS/2 keyboard.
pub struct Keyboard {
    state: KeyState,
}

impl Keyboard {
    /// Reset and enable the i8042 keyboard, with translation on and IRQ1 off.
    pub fn init() -> Result<Self, KeyboardError> {
        let mut keyboard = Self {
            state: KeyState::default(),
        };
        keyboard.hardware_init()?;
        Ok(keyboard)
    }

    fn hardware_init(&mut self) -> Result<(), KeyboardError> {
        // All accesses target the fixed i8042 ports; ring 0 is required.
        unsafe {
            // Disable both devices while reconfiguring.
            write_command(CMD_DISABLE_KEYBOARD)?;
            write_command(CMD_DISABLE_MOUSE)?;
            flush_output();

            // Enable translation (set 1 to the guest), enable the keyboard
            // clock, and keep both IRQs masked: we poll.
            write_command(CMD_READ_CONFIG)?;
            let config = read_data()?;
            let config =
                (config | CFG_TRANSLATION) & !CFG_IRQ1 & !CFG_IRQ12 & !CFG_KEYBOARD_CLOCK_DISABLE;
            write_command(CMD_WRITE_CONFIG)?;
            write_data(config)?;

            write_command(CMD_ENABLE_KEYBOARD)?;
            flush_output();

            // Best-effort keyboard reset: 0xFF -> ACK -> self-test result.
            // Some controllers do not answer; a timeout is not fatal.
            write_data(KBD_RESET)?;
            let _ = wait_self_test();
            flush_output();

            // Enable scanning and wait for the ACK.
            write_data(KBD_ENABLE_SCANNING)?;
            let ack = read_data()?;
            if ack == KBD_RESEND {
                return Err(KeyboardError::Resend);
            }
            if ack != KBD_ACK {
                return Err(KeyboardError::EnableScanningFailed(ack));
            }
            flush_output();
        }
        Ok(())
    }

    /// Modifier state.
    pub fn state(&self) -> &KeyState {
        &self.state
    }

    /// Poll for one key press (non-blocking).
    pub fn read_char(&mut self) -> Option<u8> {
        loop {
            // SAFETY: the i8042 status port is fixed on PCs and we run in
            // ring 0.
            let status = unsafe { inb(I8042_STATUS) };
            if status & STATUS_OUTPUT_FULL == 0 {
                return None;
            }
            // SAFETY: output buffer full, so reading the data port is safe.
            let data = unsafe { inb(I8042_DATA) };
            if status & STATUS_AUX_DATA != 0 {
                continue; // mouse byte, discard
            }
            if let Some(ch) = self.state.press(data) {
                return Some(ch);
            }
        }
    }

    /// Block until `buffer` is full or Enter was pressed.
    ///
    /// Returns the number of bytes stored (Enter is stored as `\n`).
    pub fn read_line(&mut self, buffer: &mut [u8]) -> usize {
        let mut len = 0;
        while len < buffer.len() {
            if let Some(ch) = self.read_char() {
                match ch {
                    b'\n' => {
                        buffer[len] = b'\n';
                        return len + 1;
                    }
                    0x08 => len = len.saturating_sub(1), // line editing
                    _ => {
                        buffer[len] = ch;
                        len += 1;
                    }
                }
            } else {
                core::hint::spin_loop();
            }
        }
        len
    }
}

/// Wait for the keyboard self-test result after a reset.
///
/// The BAT can take hundreds of milliseconds on real hardware, so this uses a
/// larger poll budget than the controller helpers.
unsafe fn wait_self_test() -> Result<(), KeyboardError> {
    for _ in 0..POLL_LIMIT * 10 {
        // SAFETY: fixed i8042 ports, ring 0 guaranteed by the caller chain.
        let status = unsafe { inb(I8042_STATUS) };
        if status & STATUS_OUTPUT_FULL != 0 {
            // SAFETY: output buffer full.
            let byte = unsafe { inb(I8042_DATA) };
            if byte == KBD_SELF_TEST_OK {
                return Ok(());
            }
        }
        core::hint::spin_loop();
    }
    Err(KeyboardError::ControllerTimeout)
}

/// Wait until the controller can accept a byte.
unsafe fn wait_input_clear() -> Result<(), KeyboardError> {
    for _ in 0..POLL_LIMIT {
        // SAFETY: caller guarantees ring 0 and the fixed i8042 ports.
        if unsafe { inb(I8042_STATUS) } & STATUS_INPUT_FULL == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(KeyboardError::ControllerTimeout)
}

/// Wait until a byte is available.
unsafe fn wait_output_full() -> Result<(), KeyboardError> {
    for _ in 0..POLL_LIMIT {
        // SAFETY: caller guarantees ring 0 and the fixed i8042 ports.
        if unsafe { inb(I8042_STATUS) } & STATUS_OUTPUT_FULL != 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(KeyboardError::ControllerTimeout)
}

unsafe fn write_command(command: u8) -> Result<(), KeyboardError> {
    // SAFETY: fixed i8042 ports, ring 0 guaranteed by the caller.
    unsafe {
        wait_input_clear()?;
        outb(I8042_STATUS, command);
    }
    Ok(())
}

unsafe fn write_data(data: u8) -> Result<(), KeyboardError> {
    // SAFETY: fixed i8042 ports, ring 0 guaranteed by the caller.
    unsafe {
        wait_input_clear()?;
        outb(I8042_DATA, data);
    }
    Ok(())
}

unsafe fn read_data() -> Result<u8, KeyboardError> {
    // SAFETY: fixed i8042 ports, ring 0 guaranteed by the caller.
    unsafe {
        wait_output_full()?;
        Ok(inb(I8042_DATA))
    }
}

/// Discard everything the controller has buffered.
unsafe fn flush_output() {
    for _ in 0..64 {
        // SAFETY: fixed i8042 ports, ring 0 guaranteed by the caller.
        if unsafe { inb(I8042_STATUS) } & STATUS_OUTPUT_FULL == 0 {
            return;
        }
        // SAFETY: output buffer full.
        unsafe { inb(I8042_DATA) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press_codes(state: &mut KeyState, codes: &[u8]) -> Option<u8> {
        let mut last = None;
        for &code in codes {
            last = state.press(code);
        }
        last
    }

    #[test]
    fn letters() {
        let mut s = KeyState::default();
        assert_eq!(s.press(0x23), Some(b'h'));
        assert_eq!(s.press(0x17), Some(b'i'));
        assert_eq!(s.press(0x1e), Some(b'a'));
    }

    #[test]
    fn shift_and_release() {
        let mut s = KeyState::default();
        assert_eq!(press_codes(&mut s, &[0x2a, 0x23]), Some(b'H'));
        assert_eq!(press_codes(&mut s, &[0xaa]), None); // release Shift
        assert_eq!(s.press(0x23), Some(b'h'));
        assert_eq!(s.press(0x36), None); // right Shift makes
        assert_eq!(s.press(0x23), Some(b'H'));
    }

    #[test]
    fn caps_lock() {
        let mut s = KeyState::default();
        assert_eq!(s.press(0x3a), None); // Caps on
        assert_eq!(s.press(0x23), Some(b'H'));
        assert_eq!(s.press(0x3a), None); // held key repeating
        assert!(s.caps);
        assert_eq!(s.press(0xba), None);
        assert_eq!(s.press(0x3a), None); // Caps off
        assert_eq!(s.press(0x23), Some(b'h'));
        // Shift inverts Caps Lock.
        assert_eq!(s.press(0xba), None);
        assert_eq!(s.press(0x3a), None);
        assert_eq!(press_codes(&mut s, &[0x2a, 0x23]), Some(b'h'));
    }

    #[test]
    fn releasing_one_modifier_does_not_cancel_its_twin() {
        let mut s = KeyState::default();
        press_codes(&mut s, &[0x2a, 0x36, 0xaa]);
        assert_eq!(s.press(0x23), Some(b'H'));
        press_codes(&mut s, &[0x1d, 0xe0, 0x1d, 0xe0, 0x9d]);
        assert_eq!(s.press(0x23), Some(8));
        press_codes(&mut s, &[0x38, 0xe0, 0x38, 0xb8]);
        assert!(s.shift && s.ctrl && s.alt);
        press_codes(&mut s, &[0xb6, 0x9d, 0xe0, 0xb8]);
        assert_eq!(s, KeyState::default());
    }

    #[test]
    fn pause_and_print_screen_preserve_real_modifiers() {
        for held in [false, true] {
            let mut s = KeyState::default();
            if held {
                press_codes(&mut s, &[0x2a, 0x1d]);
            }
            for code in [
                0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5, // Pause
                0xe0, 0x2a, 0xe0, 0x37, 0xe0, 0xb7, 0xe0, 0xaa, // Print Screen
            ] {
                assert_eq!(s.press_key(code), None);
                assert_eq!((s.ctrl, s.shift), (held, held));
            }
            assert_eq!(s.press(0x10), Some(if held { 0x11 } else { b'q' }));
        }
    }

    #[test]
    fn broken_pause_prefix_does_not_eat_the_next_key() {
        let mut s = KeyState::default();
        assert_eq!(press_codes(&mut s, &[0xe1, 0x1d, 0x23]), Some(b'h'));
        assert_eq!(press_codes(&mut s, &[0xe1, 0xe0, 0x35]), Some(b'/'));
        assert_eq!(s, KeyState::default());
    }

    #[test]
    fn digits_and_symbols() {
        let mut s = KeyState::default();
        assert_eq!(s.press(0x02), Some(b'1'));
        assert_eq!(s.press(0x0c), Some(b'-'));
        assert_eq!(s.press(0x35), Some(b'/'));
        assert_eq!(press_codes(&mut s, &[0x2a, 0x02]), Some(b'!'));
        assert_eq!(press_codes(&mut s, &[0xaa, 0x2a, 0x28]), Some(b'"'));
    }

    #[test]
    fn control_keys() {
        let mut s = KeyState::default();
        assert_eq!(s.press(0x1c), Some(b'\n'));
        assert_eq!(s.press(0x0e), Some(0x08));
        assert_eq!(s.press(0x0f), Some(b'\t'));
        assert_eq!(s.press(0x39), Some(b' '));
    }

    #[test]
    fn ctrl_maps_letters_to_control_codes() {
        let mut s = KeyState::default();
        assert_eq!(press_codes(&mut s, &[0x1d, 0x2e]), Some(0x03)); // Ctrl+C
        assert_eq!(press_codes(&mut s, &[0x9d]), None); // Ctrl release
        assert_eq!(s.press(0x2e), Some(b'c'));
    }

    #[test]
    fn extended_codes() {
        let mut s = KeyState::default();
        assert_eq!(press_codes(&mut s, &[0xe0, 0x48]), None); // Up arrow
        assert_eq!(press_codes(&mut s, &[0xe0, 0x1c]), Some(b'\n'));
        assert_eq!(press_codes(&mut s, &[0xe0, 0x35]), Some(b'/'));
        // The extended flag must not leak into the next normal key.
        assert_eq!(s.press(0x23), Some(b'h'));
    }

    #[test]
    fn unknown_and_release_codes_are_ignored() {
        let mut s = KeyState::default();
        assert_eq!(s.press(0x7f), None);
        assert_eq!(s.press(0x9e), None);
        assert_eq!(s.press(0xfa), None);
    }

    #[test]
    fn all_letters_are_reachable() {
        let mut s = KeyState::default();
        let expected = b"qwertyuiop[]asdfghjkl;'`\\zxcvbnm,./";
        let codes: &[u8] = &[
            0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1e, 0x1f,
            0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2b, 0x2c, 0x2d, 0x2e,
            0x2f, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35,
        ];
        for (i, &code) in codes.iter().enumerate() {
            assert_eq!(s.press(code), Some(expected[i]), "scan code {:#04x}", code);
        }
    }
}
