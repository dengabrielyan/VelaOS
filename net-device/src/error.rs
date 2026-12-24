//! Errors reported by the e1000 network driver.

use core::fmt;

/// Errors returned by probing and frame I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A supported PCI function exists but its BAR0 is missing or invalid.
    MissingBar,
    /// The kernel/identity mapper rejected the BAR range.
    MmioMapping,
    /// The supplied DMA workspace is null, misaligned or overflows.
    InvalidDma,
    /// The e1000 reset bit did not clear within the bounded wait.
    ResetTimeout,
    /// The device did not expose a valid unicast MAC address.
    InvalidMac,
    /// Ethernet frame is shorter than 14 bytes or longer than the driver cap.
    InvalidFrame,
    /// The caller's receive buffer cannot hold the next frame.
    BufferTooSmall,
    /// The link is down; transmission was not submitted.
    LinkDown,
    /// The controller did not report TX descriptor completion in time.
    TxTimeout,
    /// Controller state invalidates the requested operation.
    DeviceStatus,
    /// No initialized network device is available.
    NoDevice,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingBar => "e1000 memory BAR0 is missing or invalid",
            Self::MmioMapping => "e1000 BAR0 MMIO mapping failed",
            Self::InvalidDma => "invalid identity-mapped network DMA workspace",
            Self::ResetTimeout => "e1000 reset timed out",
            Self::InvalidMac => "e1000 did not provide a valid unicast MAC address",
            Self::InvalidFrame => "invalid Ethernet frame length",
            Self::BufferTooSmall => "receive buffer is smaller than the next frame",
            Self::LinkDown => "network link is down",
            Self::TxTimeout => "e1000 transmit completion timed out",
            Self::DeviceStatus => "e1000 device is not in a usable state",
            Self::NoDevice => "no initialized network device",
        })
    }
}
