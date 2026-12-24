//! i8042 / PS/2 keyboard + mouse driver.
//!
//! Both devices are polled (IRQ1/IRQ12 masked) because this UEFI application
//! does not own an IDT. One pump drains the controller's output buffer and
//! routes each byte by the "aux data" status bit: mouse bytes go to the packet
//! parser, keyboard bytes to the scan-code decoder. Keeping a single reader is
//! important - the 8042 has one output buffer, so a second reader would steal
//! the other device's bytes.
//!
//! The controller programming follows `rustos-console`'s proven PS/2 keyboard
//! driver; the aux-port init, IntelliMouse detection and packet assembly are
//! the GUI addition.

use rustos_console::port::{inb, outb};
use rustos_gui::input::{Key, KeyDecoder, MouseMode, MousePacket, MouseParser};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;

const ST_OUTPUT_FULL: u8 = 1 << 0;
const ST_INPUT_FULL: u8 = 1 << 1;
const ST_AUX_DATA: u8 = 1 << 5;

const CMD_READ_CONFIG: u8 = 0x20;
const CMD_WRITE_CONFIG: u8 = 0x60;
const CMD_DISABLE_KEYBOARD: u8 = 0xad;
const CMD_ENABLE_KEYBOARD: u8 = 0xae;
const CMD_DISABLE_AUX: u8 = 0xa7;
const CMD_ENABLE_AUX: u8 = 0xa8;
const CMD_WRITE_AUX: u8 = 0xd4;

const KBD_ENABLE_SCANNING: u8 = 0xf4;
const KBD_ACK: u8 = 0xfa;
const KBD_RESEND: u8 = 0xfe;

const CFG_IRQ1: u8 = 1 << 0;
const CFG_IRQ12: u8 = 1 << 1;
const CFG_KEYBOARD_CLOCK_DISABLE: u8 = 1 << 4;
const CFG_AUX_CLOCK_DISABLE: u8 = 1 << 5;
const CFG_TRANSLATION: u8 = 1 << 6;

const POLL_LIMIT: usize = 100_000;

/// Why PS/2 initialisation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ps2Error {
    /// The controller never accepted or produced a byte.
    Timeout,
    /// A device command was not acknowledged.
    NoAck,
}

/// One input event decoded from the PS/2 stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Mouse(MousePacket),
}

/// Polled PS/2 keyboard + mouse.
pub struct Ps2 {
    keys: KeyDecoder,
    mouse: MouseParser,
}

impl Ps2 {
    /// Mouse packet format negotiated with the device.
    pub fn mode(&self) -> MouseMode {
        self.mouse.mode()
    }

    /// Modifier state of the keyboard.
    pub fn shift(&self) -> bool {
        self.keys.shift()
    }

    /// Ctrl state of the keyboard.
    pub fn ctrl(&self) -> bool {
        self.keys.ctrl()
    }

    /// Drain buffered bytes and return the next decoded event.
    ///
    /// Bytes that do not complete an event (modifier presses, partial mouse
    /// packets, stray ACKs) are consumed and the loop continues. Returns
    /// `None` when the controller has nothing pending.
    pub fn poll(&mut self) -> Option<Event> {
        for _ in 0..64 {
            let status = status();
            if status & ST_OUTPUT_FULL == 0 {
                return None;
            }
            let byte = data();
            if status & ST_AUX_DATA != 0 {
                if let Some(packet) = self.mouse.feed(byte) {
                    return Some(Event::Mouse(packet));
                }
            } else if let Some(key) = self.keys.feed(byte) {
                return Some(Event::Key(key));
            }
        }
        None
    }
}

/// Reset and enable both PS/2 devices, negotiating 4-byte packets when the
/// mouse supports a wheel.
pub fn init() -> Result<Ps2, Ps2Error> {
    command(CMD_DISABLE_KEYBOARD)?;
    command(CMD_DISABLE_AUX)?;
    flush();

    // Translation on (scan code set 1 in the guest), both IRQs masked, both
    // clocks enabled: we poll.
    command(CMD_READ_CONFIG)?;
    let mut config = read_data()?;
    config |= CFG_TRANSLATION;
    config &= !CFG_IRQ1 & !CFG_IRQ12 & !CFG_KEYBOARD_CLOCK_DISABLE & !CFG_AUX_CLOCK_DISABLE;
    command(CMD_WRITE_CONFIG)?;
    write_data(config)?;
    flush();

    // Keyboard: enable the port and start scanning.
    command(CMD_ENABLE_KEYBOARD)?;
    flush();
    write_data(KBD_ENABLE_SCANNING)?;
    expect_ack()?;
    flush();

    // Mouse: enable the aux port, restore defaults, probe for a wheel.
    command(CMD_ENABLE_AUX)?;
    flush();
    aux_write(0xf6)?; // set defaults
    expect_ack()?;

    let mut mode = MouseMode::ThreeByte;
    if probe_wheel().unwrap_or(false) {
        mode = MouseMode::FourByte;
    } else {
        // Leave the device in a known state after a failed probe.
        let _ = aux_write(0xf6);
        let _ = expect_ack();
    }

    aux_write(0xe6)?; // 1:1 scaling
    let _ = expect_ack();
    aux_write(0xf4)?; // enable data reporting
    expect_ack()?;
    flush();

    Ok(Ps2 {
        keys: KeyDecoder::new(),
        mouse: MouseParser::new(mode),
    })
}

/// IntelliMouse magic: sample rates 200, 100, 80 then GET_ID. A device id of
/// 3 (wheel) or 4 (wheel + extra buttons) means 4-byte packets.
fn probe_wheel() -> Result<bool, Ps2Error> {
    for rate in [200u8, 100, 80] {
        aux_write(0xf3)?; // set sample rate
        expect_ack()?;
        aux_write(rate)?;
        expect_ack()?;
    }
    aux_write(0xf2)?; // get device id
    expect_ack()?;
    let id = read_aux_byte()?;
    // Restore a sane sample rate.
    aux_write(0xf3)?;
    expect_ack()?;
    aux_write(100)?;
    expect_ack()?;
    Ok(id == 3 || id == 4)
}

fn status() -> u8 {
    // SAFETY: fixed i8042 status port, ring 0.
    unsafe { inb(STATUS) }
}

fn data() -> u8 {
    // SAFETY: fixed i8042 data port, ring 0.
    unsafe { inb(DATA) }
}

fn wait_input_clear() -> Result<(), Ps2Error> {
    for _ in 0..POLL_LIMIT {
        if status() & ST_INPUT_FULL == 0 {
            return Ok(());
        }
    }
    Err(Ps2Error::Timeout)
}

fn wait_output_full() -> Result<(), Ps2Error> {
    for _ in 0..POLL_LIMIT {
        if status() & ST_OUTPUT_FULL != 0 {
            return Ok(());
        }
    }
    Err(Ps2Error::Timeout)
}

fn command(value: u8) -> Result<(), Ps2Error> {
    wait_input_clear()?;
    // SAFETY: input buffer is empty; the command port is fixed.
    unsafe { outb(COMMAND, value) };
    Ok(())
}

fn write_data(value: u8) -> Result<(), Ps2Error> {
    wait_input_clear()?;
    // SAFETY: input buffer is empty; the data port is fixed.
    unsafe { outb(DATA, value) };
    Ok(())
}

fn read_data() -> Result<u8, Ps2Error> {
    wait_output_full()?;
    Ok(data())
}

fn aux_write(value: u8) -> Result<(), Ps2Error> {
    command(CMD_WRITE_AUX)?;
    write_data(value)
}

fn expect_ack() -> Result<(), Ps2Error> {
    for _ in 0..64 {
        match read_data()? {
            KBD_ACK => return Ok(()),
            KBD_RESEND => continue,
            _ => continue,
        }
    }
    Err(Ps2Error::NoAck)
}

fn read_aux_byte() -> Result<u8, Ps2Error> {
    for _ in 0..256 {
        let status = status();
        if status & ST_OUTPUT_FULL == 0 {
            continue;
        }
        let byte = data();
        if status & ST_AUX_DATA != 0 {
            return Ok(byte);
        }
    }
    Err(Ps2Error::Timeout)
}

fn flush() {
    for _ in 0..64 {
        if status() & ST_OUTPUT_FULL == 0 {
            return;
        }
        let _ = data();
    }
}
