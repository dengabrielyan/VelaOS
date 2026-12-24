//! i8042 controller and PS/2 auxiliary-port bring-up.
//!
//! The sequence follows the classic PC/AT controller protocol:
//!
//! 1. disable both device ports and drain the output buffer;
//! 2. enable both ports, enable the auxiliary clock and set the IRQ12 bit in
//!    the controller configuration byte;
//! 3. reset the auxiliary device, restore defaults and enable reporting;
//! 4. send the IntelliMouse magic sample-rate sequence and read the device
//!    ID to decide between 3-byte and 4-byte (wheel) packets.
//!
//! Every device command is acknowledged with `0xFA`. `0xFE` (resend) and
//! `0xFC` (error/NAK) are retried a bounded number of times; every wait is
//! bounded too, so a missing or broken mouse cannot hang the kernel.

use core::fmt;

use crate::parser::MouseMode;
use crate::port::{inb, outb};

/// i8042 data port.
pub const DATA: u16 = 0x60;
/// i8042 status/command port.
pub const STATUS: u16 = 0x64;

const STATUS_OUTPUT_FULL: u8 = 1 << 0;
const STATUS_INPUT_FULL: u8 = 1 << 1;
const STATUS_AUX_DATA: u8 = 1 << 5;

const CMD_READ_CONFIG: u8 = 0x20;
const CMD_WRITE_CONFIG: u8 = 0x60;
const CMD_DISABLE_KEYBOARD: u8 = 0xAD;
const CMD_ENABLE_KEYBOARD: u8 = 0xAE;
const CMD_DISABLE_AUX: u8 = 0xA7;
const CMD_ENABLE_AUX: u8 = 0xA8;
const CMD_WRITE_AUX: u8 = 0xD4;

/// Controller configuration byte: keyboard interrupt enabled.
pub const CFG_IRQ1: u8 = 1 << 0;
/// Controller configuration byte: auxiliary (mouse) interrupt enabled.
pub const CFG_IRQ12: u8 = 1 << 1;
/// Controller configuration byte: keyboard clock disabled.
pub const CFG_KEYBOARD_CLOCK_DISABLE: u8 = 1 << 4;
/// Controller configuration byte: auxiliary clock disabled.
pub const CFG_AUX_CLOCK_DISABLE: u8 = 1 << 5;
/// Controller configuration byte: scan-code translation enabled.
pub const CFG_TRANSLATION: u8 = 1 << 6;

const DEVICE_RESET: u8 = 0xFF;
const SET_DEFAULTS: u8 = 0xF6;
const ENABLE_REPORTING: u8 = 0xF4;
const SET_SAMPLE_RATE: u8 = 0xF3;
const GET_DEVICE_ID: u8 = 0xF2;
const SET_SCALING_1_1: u8 = 0xE6;

const ACK: u8 = 0xFA;
const RESEND: u8 = 0xFE;
const NAK: u8 = 0xFC;
const BAT_OK: u8 = 0xAA;

/// Bound for every controller/device poll. Large enough for real hardware's
/// slow responses, small enough that a dead controller is detected quickly.
const POLL_LIMIT: usize = 1_000_000;
/// How often a device command is retried after `0xFE`/`0xFC`.
const MAX_RETRIES: usize = 4;

/// Why PS/2 mouse initialisation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseError {
    /// The i8042 controller never accepted or produced a byte.
    ControllerTimeout,
    /// The auxiliary device never produced the expected byte.
    DeviceTimeout,
    /// A device command returned an unexpected byte.
    UnexpectedResponse(u8),
    /// The device kept asking for a resend or reporting an error.
    RetryLimitExceeded,
    /// `install_irq12_handler` was given a null IDT pointer.
    InvalidIdt,
}

impl fmt::Display for MouseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ControllerTimeout => f.write_str("i8042 controller timeout"),
            Self::DeviceTimeout => f.write_str("PS/2 mouse timeout"),
            Self::UnexpectedResponse(byte) => {
                write!(f, "unexpected PS/2 response {:#04x}", byte)
            }
            Self::RetryLimitExceeded => f.write_str("PS/2 mouse kept requesting resend"),
            Self::InvalidIdt => f.write_str("null IDT base"),
        }
    }
}

/// Classification of a byte sent by the auxiliary device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyResponse {
    /// Command accepted.
    Ack,
    /// Command should be sent again.
    Resend,
    /// Device reported an error; the command may be retried.
    Nak,
    /// Anything else (data, BAT result, device ID, ...).
    Data(u8),
}

/// Classify one device byte.
pub const fn classify_response(byte: u8) -> LegacyResponse {
    match byte {
        ACK => LegacyResponse::Ack,
        RESEND => LegacyResponse::Resend,
        NAK => LegacyResponse::Nak,
        other => LegacyResponse::Data(other),
    }
}

/// The raw controller/device port operations, abstracted so the bring-up
/// logic can be driven by a host test double.
pub trait I8042 {
    fn read_status(&mut self) -> u8;
    fn read_data(&mut self) -> u8;
    fn write_data(&mut self, value: u8);
    fn write_command(&mut self, value: u8);
}

/// The real i8042 at ports `0x60`/`0x64`.
#[derive(Clone, Copy, Debug, Default)]
pub struct PortI8042;

impl I8042 for PortI8042 {
    fn read_status(&mut self) -> u8 {
        // SAFETY: the i8042 status port is fixed; ring 0 is required by the
        // driver's contract.
        unsafe { inb(STATUS) }
    }

    fn read_data(&mut self) -> u8 {
        // SAFETY: caller reads only after OUTPUT_FULL.
        unsafe { inb(DATA) }
    }

    fn write_data(&mut self, value: u8) {
        // SAFETY: caller waited for the input buffer to be empty.
        unsafe { outb(DATA, value) }
    }

    fn write_command(&mut self, value: u8) {
        // SAFETY: caller waited for the input buffer to be empty.
        unsafe { outb(STATUS, value) }
    }
}

/// Configure the controller byte for IRQ12: enable the auxiliary clock,
/// enable the keyboard clock and set the auxiliary interrupt bit.
///
/// Other bits (translation, keyboard IRQ, system flag) are preserved.
pub const fn configure_irq12(config: u8) -> u8 {
    (config | CFG_IRQ12) & !CFG_AUX_CLOCK_DISABLE & !CFG_KEYBOARD_CLOCK_DISABLE
}

/// Initialise the PS/2 mouse on the legacy ports.
///
/// # Safety
/// Ring 0, interrupts disabled (or IRQ12 masked), legacy i8042 present.
pub unsafe fn init() -> Result<MouseMode, MouseError> {
    let mut io = PortI8042;
    init_with(&mut io)
}

/// Bring-up logic with injectable port access.
///
/// This configures the controller and auxiliary device but does not install
/// an interrupt handler or unmask IRQ12.
pub fn init_with(io: &mut impl I8042) -> Result<MouseMode, MouseError> {
    // Start from a quiet controller and take both devices offline while the
    // configuration byte is changed.
    flush(io);
    write_command(io, CMD_DISABLE_KEYBOARD)?;
    write_command(io, CMD_DISABLE_AUX)?;
    flush(io);

    // IRQ12 on, auxiliary clock on, keyboard clock on.
    write_command(io, CMD_READ_CONFIG)?;
    let config = read_data(io)?;
    write_command(io, CMD_WRITE_CONFIG)?;
    write_data(io, configure_irq12(config))?;

    write_command(io, CMD_ENABLE_KEYBOARD)?;
    write_command(io, CMD_ENABLE_AUX)?;
    flush(io);

    // Reset the auxiliary device: ACK, BAT result, device ID.
    aux_command(io, DEVICE_RESET)?;
    let bat = read_aux_byte(io)?;
    if bat != BAT_OK {
        return Err(MouseError::UnexpectedResponse(bat));
    }
    // The device ID after reset is normally 0; its exact value is not
    // interesting here because the IntelliMouse probe below re-reads it.
    let _reset_id = read_aux_byte(io)?;

    aux_command(io, SET_DEFAULTS)?;

    // IntelliMouse magic: 200, 100, 80 Hz then GET_ID. A failure here is not
    // fatal - the device simply stays in 3-byte compatibility mode.
    let mode = match probe_intellimouse(io) {
        Ok(true) => MouseMode::FourByte,
        Ok(false) => MouseMode::ThreeByte,
        Err(_) => {
            // Restore a known state after a half-completed probe.
            let _ = aux_command(io, SET_DEFAULTS);
            MouseMode::ThreeByte
        }
    };

    // 1:1 scaling and start streaming packets.
    let _ = aux_command(io, SET_SCALING_1_1);
    aux_command(io, ENABLE_REPORTING)?;
    flush(io);
    Ok(mode)
}

/// Send a command to the auxiliary device and require an ACK.
fn aux_command(io: &mut impl I8042, command: u8) -> Result<(), MouseError> {
    for _ in 0..MAX_RETRIES {
        write_command(io, CMD_WRITE_AUX)?;
        write_data(io, command)?;
        match classify_response(read_aux_byte(io)?) {
            LegacyResponse::Ack => return Ok(()),
            LegacyResponse::Resend | LegacyResponse::Nak => continue,
            LegacyResponse::Data(byte) => return Err(MouseError::UnexpectedResponse(byte)),
        }
    }
    Err(MouseError::RetryLimitExceeded)
}

/// Probe for IntelliMouse/wheel support. Returns true for a 4-byte device.
fn probe_intellimouse(io: &mut impl I8042) -> Result<bool, MouseError> {
    for rate in [200u8, 100, 80] {
        aux_command(io, SET_SAMPLE_RATE)?;
        aux_command(io, rate)?;
    }
    aux_command(io, GET_DEVICE_ID)?;
    let id = read_aux_byte(io)?;

    // Leave the device at a conventional rate for normal operation.
    let _ = aux_command(io, SET_SAMPLE_RATE);
    let _ = aux_command(io, 100);

    // 3 = IntelliMouse with wheel, 4 = wheel plus extra buttons. Both use a
    // fourth packet byte; the parser only consumes its low wheel nibble.
    Ok(id == 3 || id == 4)
}

fn wait_input_clear(io: &mut impl I8042) -> Result<(), MouseError> {
    for _ in 0..POLL_LIMIT {
        if io.read_status() & STATUS_INPUT_FULL == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(MouseError::ControllerTimeout)
}

fn wait_output_full(io: &mut impl I8042) -> Result<(), MouseError> {
    for _ in 0..POLL_LIMIT {
        if io.read_status() & STATUS_OUTPUT_FULL != 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(MouseError::ControllerTimeout)
}

fn write_command(io: &mut impl I8042, command: u8) -> Result<(), MouseError> {
    wait_input_clear(io)?;
    io.write_command(command);
    Ok(())
}

fn write_data(io: &mut impl I8042, data: u8) -> Result<(), MouseError> {
    wait_input_clear(io)?;
    io.write_data(data);
    Ok(())
}

fn read_data(io: &mut impl I8042) -> Result<u8, MouseError> {
    wait_output_full(io)?;
    Ok(io.read_data())
}

/// Read one byte that came from the auxiliary port.
///
/// Keyboard bytes (when sharing the controller) are discarded; the driver
/// owns the auxiliary stream and must not stall behind them.
fn read_aux_byte(io: &mut impl I8042) -> Result<u8, MouseError> {
    for _ in 0..POLL_LIMIT {
        let status = io.read_status();
        if status & STATUS_OUTPUT_FULL == 0 {
            core::hint::spin_loop();
            continue;
        }
        let data = io.read_data();
        if status & STATUS_AUX_DATA != 0 {
            return Ok(data);
        }
    }
    Err(MouseError::DeviceTimeout)
}

/// Discard everything currently in the controller's output buffer.
fn flush(io: &mut impl I8042) {
    for _ in 0..64 {
        if io.read_status() & STATUS_OUTPUT_FULL == 0 {
            return;
        }
        let _ = io.read_data();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irq12_config_enables_irq_and_clocks() {
        let base = CFG_TRANSLATION | CFG_IRQ1 | CFG_AUX_CLOCK_DISABLE | CFG_KEYBOARD_CLOCK_DISABLE;
        let configured = configure_irq12(base);
        assert_eq!(configured & CFG_IRQ12, CFG_IRQ12);
        assert_eq!(configured & CFG_AUX_CLOCK_DISABLE, 0);
        assert_eq!(configured & CFG_KEYBOARD_CLOCK_DISABLE, 0);
        // Unrelated bits are preserved.
        assert_eq!(configured & CFG_TRANSLATION, CFG_TRANSLATION);
        assert_eq!(configured & CFG_IRQ1, CFG_IRQ1);
    }

    #[test]
    fn response_classification() {
        assert_eq!(classify_response(0xFA), LegacyResponse::Ack);
        assert_eq!(classify_response(0xFE), LegacyResponse::Resend);
        assert_eq!(classify_response(0xFC), LegacyResponse::Nak);
        assert_eq!(classify_response(0xAA), LegacyResponse::Data(0xAA));
        assert_eq!(classify_response(0x03), LegacyResponse::Data(3));
    }

    #[test]
    fn mode_packet_lengths() {
        assert_eq!(MouseMode::ThreeByte.packet_len(), 3);
        assert_eq!(MouseMode::FourByte.packet_len(), 4);
    }
}
