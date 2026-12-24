//! Error types for the virtio-input driver.

use core::fmt;

/// Errors reported by device discovery, initialisation and queue polling.
///
/// None of these errors panic.  In particular, a missing tablet is reported as
/// `Ok(None)` by [`crate::VirtioInput::probe`], so callers can keep using PS/2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The device did not expose a modern virtio PCI capability set.
    MissingCapability,
    /// A PCI capability was truncated, malformed, or had an invalid BAR.
    MalformedCapability,
    /// A capability range overflowed its BAR or the address space.
    CapabilityRange,
    /// The MMIO mapper refused a physical range.
    MmioMapping,
    /// A DMA region was null, too small, misaligned, or overflowed.
    InvalidDmaRegion,
    /// A display dimension was zero.
    InvalidDisplaySize,
    /// The requested or device-reported queue size is invalid.
    InvalidQueueSize,
    /// Waiting for the device reset bounded spin limit timed out.
    ResetTimeout,
    /// Device configuration read did not settle to a stable generation.
    ConfigTimeout,
    /// The device does not offer VIRTIO_F_VERSION_1.
    UnsupportedVersion,
    /// Feature negotiation did not stick (FEATURES_OK was cleared).
    FeatureNegotiationFailed,
    /// Queue 0 was absent or could not be enabled.
    QueueUnavailable,
    /// A queue address or notification offset overflowed.
    QueueSetupFailed,
    /// The device status readback did not match what the driver wrote.
    DeviceStatus,
    /// The driver has not been initialised or has been shut down.
    NotReady,
    /// The used ring index jumped by more than the queue capacity.
    CorruptUsedRing,
    /// The used ring referenced a descriptor outside the queue.
    CorruptDescriptor,
    /// The scanned virtio-input candidate did not expose absolute X/Y axes.
    NotAbsolutePointer,
    /// A decoded pointer event could not enter the bounded dispatcher ring.
    EventQueueFull,
    /// The bounded dispatcher ring was closed by its consumer.
    EventQueueClosed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::MissingCapability => "missing modern virtio PCI capability",
            Self::MalformedCapability => "malformed PCI capability",
            Self::CapabilityRange => "PCI capability range is invalid",
            Self::MmioMapping => "MMIO mapping failed",
            Self::InvalidDmaRegion => "invalid DMA region",
            Self::InvalidDisplaySize => "invalid display size",
            Self::InvalidQueueSize => "invalid queue size",
            Self::ResetTimeout => "device reset timed out",
            Self::ConfigTimeout => "device config did not become stable",
            Self::UnsupportedVersion => "device does not offer VIRTIO_F_VERSION_1",
            Self::FeatureNegotiationFailed => "FEATURES_OK was rejected",
            Self::QueueUnavailable => "virtqueue 0 is unavailable",
            Self::QueueSetupFailed => "virtqueue setup overflowed",
            Self::DeviceStatus => "unexpected device status readback",
            Self::NotReady => "driver is not initialised",
            Self::CorruptUsedRing => "used ring index is corrupt",
            Self::CorruptDescriptor => "used ring descriptor id is invalid",
            Self::NotAbsolutePointer => "virtio-input device is not an absolute pointer",
            Self::EventQueueFull => "input event queue is full (backpressure)",
            Self::EventQueueClosed => "input event queue is closed",
        };
        f.write_str(text)
    }
}
