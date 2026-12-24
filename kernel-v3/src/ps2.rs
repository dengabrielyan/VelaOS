// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! i8042 bring-up for the mouse and the combined PS/2 pump.
//!
//! `rustos-console`'s keyboard driver ran first and left the controller with
//! translation on, IRQ1 masked and the aux port disabled. This module
//! re-enables the aux port, negotiates IntelliMouse packets when the device
//! supports a wheel and leaves IRQ12 unmasked for [`crate::ps2_irq`].
//!
//! The controller has one output buffer, so there is exactly one reader:
//! [`Ps2::poll`] drains the IRQ queue and the controller, routing aux bytes to
//! the mouse parser and everything else to the keyboard decoder. The IRQ12
//! handler also consumes aux bytes (and only aux bytes), so no byte is stolen
//! from the other device.

use rustos_console::port::{inb, outb};
use rustos_gui::input::{Key, KeyDecoder, MouseMode, MousePacket};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;

const ST_OUTPUT_FULL: u8 = 1 << 0;
const ST_INPUT_FULL: u8 = 1 << 1;
const ST_AUX_DATA: u8 = 1 << 5;

const CMD_READ_CONFIG: u8 = 0x20;
const CMD_WRITE_CONFIG: u8 = 0x60;
const CMD_DISABLE_AUX: u8 = 0xa7;
const CMD_ENABLE_AUX: u8 = 0xa8;
const CMD_WRITE_AUX: u8 = 0xd4;

const KBD_ACK: u8 = 0xfa;
const KBD_RESEND: u8 = 0xfe;

const CFG_IRQ1: u8 = 1 << 0;
const CFG_IRQ12: u8 = 1 << 1;
const CFG_AUX_CLOCK_DISABLE: u8 = 1 << 5;
const CFG_TRANSLATION: u8 = 1 << 6;

const POLL_LIMIT: usize = 100_000;

/// Why PS/2 mouse initialisation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ps2Error {
    /// The controller never accepted or produced a byte.
    Timeout,
    /// A device command was not acknowledged.
    NoAck,
}

/// One decoded input event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Mouse(MousePacket),
}

/// The GUI's PS/2 input state.
pub struct Ps2 {
    keys: KeyDecoder,
    mode: Option<MouseMode>,
}

impl Ps2 {
    /// Mouse packet format negotiated with the device.
    pub fn mode(&self) -> Option<MouseMode> {
        self.mode
    }

    pub fn keyboard_only() -> Self {
        Self { keys: KeyDecoder::new(), mode: None }
    }

    /// Shift held.
    pub fn shift(&self) -> bool {
        self.keys.shift()
    }

    /// Ctrl held.
    pub fn ctrl(&self) -> bool {
        self.keys.ctrl()
    }

    /// Drain queued/controller bytes and return the next decoded event.
    pub fn poll(&mut self) -> Option<Event> {
        for _ in 0..64 {
            match crate::ps2_irq::poll(self.mode.is_some())? {
                Ok(packet) => return Some(Event::Mouse(packet)),
                Err(byte) => {
                    if let Some(key) = self.keys.feed(byte) {
                        return Some(Event::Key(key));
                    }
                }
            }
        }
        None
    }
}

/// Program the aux port and return the pump.
///
/// The keyboard was already enabled by `rustos-console`; this keeps it
/// working (polled, IRQ1 masked) while adding the mouse.
pub fn init() -> Result<Ps2, Ps2Error> {
    command(CMD_DISABLE_AUX)?;
    flush();

    command(CMD_READ_CONFIG)?;
    let mut config = read_data()?;
    // IRQ12 on, aux clock on, translation on, IRQ1 stays masked (polled).
    config |= CFG_TRANSLATION | CFG_IRQ12;
    config &= !CFG_IRQ1 & !CFG_AUX_CLOCK_DISABLE;
    command(CMD_WRITE_CONFIG)?;
    write_data(config)?;
    flush();

    command(CMD_ENABLE_AUX)?;
    flush();
    aux_write(0xf6)?; // restore defaults

    let mut mode = MouseMode::ThreeByte;
    if probe_wheel().unwrap_or(false) {
        mode = MouseMode::FourByte;
    } else {
        aux_write(0xf6)?;
    }
    aux_write(0xe6)?; // 1:1 scaling
    aux_write(0xf4)?; // enable data reporting
    // Reporting is live. Flushing now could consume half of the first packet.

    Ok(Ps2 {
        keys: KeyDecoder::new(),
        mode: Some(mode),
    })
}

/// IntelliMouse magic: sample rates 200/100/80 then GET_ID. Id 3 or 4 means
/// 4-byte packets with a wheel.
fn probe_wheel() -> Result<bool, Ps2Error> {
    for rate in [200u8, 100, 80] {
        aux_write(0xf3)?; // set sample rate
        aux_write(rate)?;
    }
    aux_write(0xf2)?; // get device id
    let id = read_aux_byte()?;
    aux_write(0xf3)?;
    aux_write(100)?;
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
    for _ in 0..3 {
        command(CMD_WRITE_AUX)?;
        write_data(value)?;
        match read_aux_byte()? {
            KBD_ACK => return Ok(()),
            KBD_RESEND => continue,
            _ => break,
        }
    }
    Err(Ps2Error::NoAck)
}

/// Read the next aux byte, skipping keyboard bytes.
fn read_aux_byte() -> Result<u8, Ps2Error> {
    for _ in 0..POLL_LIMIT {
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
