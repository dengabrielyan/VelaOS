//! Explicit errors for xHCI, descriptors and class transports.

use core::fmt;

/// Result alias used throughout the crate.
pub type Result<T> = core::result::Result<T, UsbError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbError {
    /// DMA memory is null, too small, misaligned or overlaps address space.
    InvalidDma,
    /// DMA arena cannot satisfy an allocation.
    OutOfDma,
    /// MMIO window is too small or invalid.
    InvalidMmio,
    /// Unsupported controller feature (for example context size or scratchpads).
    Unsupported(&'static str),
    /// Bounded poll expired waiting for a controller transition/event.
    Timeout,
    /// Controller reports Halted / Controller Not Ready / Host Controller Error.
    ControllerHalted(u32),
    /// Controller reset or run did not complete.
    ControllerReset,
    /// Command completion returned a non-success completion code.
    CommandFailed(u8),
    /// Transfer event returned a non-success completion code.
    TransferFailed(u8),
    /// No free xHCI device slot or internal slot entry.
    NoSlot,
    /// Port reset failed or the attached device did not become enabled.
    PortReset(u8),
    /// Port has no connected device.
    NotConnected,
    /// Device/slot does not exist.
    NoDevice,
    /// Endpoint is not configured or not present in the descriptor.
    NoEndpoint,
    /// Endpoint type is not supported by the request.
    UnsupportedEndpoint,
    /// Descriptor buffer malformed/truncated.
    InvalidDescriptor,
    /// Descriptor is valid but class is not handled by this path.
    UnsupportedClass,
    /// Transfer buffer larger than the implemented transport slice.
    BufferTooLarge,
    /// HID report does not match the active layout.
    InvalidReport,
}

impl UsbError {
    pub const fn as_str(self) -> &'static str {
        match self {
            UsbError::InvalidDma => "invalid DMA region",
            UsbError::OutOfDma => "DMA arena exhausted",
            UsbError::InvalidMmio => "invalid xHCI MMIO window",
            UsbError::Unsupported(what) => what,
            UsbError::Timeout => "xHCI poll timeout",
            UsbError::ControllerHalted(_) => "xHCI controller halted/error",
            UsbError::ControllerReset => "xHCI controller reset failed",
            UsbError::CommandFailed(_) => "xHCI command failed",
            UsbError::TransferFailed(_) => "USB transfer failed",
            UsbError::NoSlot => "no free USB slot",
            UsbError::PortReset(_) => "USB port reset failed",
            UsbError::NotConnected => "no USB device connected",
            UsbError::NoDevice => "USB device not found",
            UsbError::NoEndpoint => "USB endpoint not found",
            UsbError::UnsupportedEndpoint => "unsupported USB endpoint type",
            UsbError::InvalidDescriptor => "invalid USB descriptor",
            UsbError::UnsupportedClass => "unsupported USB class",
            UsbError::BufferTooLarge => "transfer buffer too large",
            UsbError::InvalidReport => "invalid HID report",
        }
    }

    pub const fn completion_code(self) -> Option<u8> {
        match self {
            UsbError::CommandFailed(code) | UsbError::TransferFailed(code) => Some(code),
            _ => None,
        }
    }
}

impl fmt::Display for UsbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UsbError::Unsupported(what) => write!(f, "unsupported: {what}"),
            UsbError::ControllerHalted(status) => {
                write!(f, "xHCI controller halted/error (USBSTS={status:#x})")
            }
            UsbError::CommandFailed(code) => write!(f, "xHCI command failed (code {code})"),
            UsbError::TransferFailed(code) => write!(f, "USB transfer failed (code {code})"),
            UsbError::PortReset(port) => write!(f, "USB port {port} reset failed"),
            other => f.write_str(other.as_str()),
        }
    }
}
