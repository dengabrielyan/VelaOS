//! Errors reported by discovery, validation and block I/O.

use core::fmt;

/// Error returned by the RustOS data-disk driver.
///
/// All failures are represented as values; the driver never panics on a
/// malformed device, an invalid buffer, a protected sector or a timeout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The PCI function has no complete modern virtio capability set.
    MissingCapability,
    /// A PCI capability or BAR is malformed.
    MalformedCapability,
    /// A capability range overflowed its BAR or the physical address space.
    CapabilityRange,
    /// `MmioMapper` rejected or returned a null pointer for a BAR range.
    MmioMapping,
    /// The DMA region is not identity-mapped page-aligned memory of the
    /// required size.
    InvalidDma,
    /// Device reset did not reach status zero within the bounded wait.
    ResetTimeout,
    /// Device configuration did not yield a stable generation.
    ConfigTimeout,
    /// `VIRTIO_F_VERSION_1` was not offered by a modern function.
    UnsupportedVersion,
    /// `VIRTIO_BLK_F_FLUSH` was not offered, so `flush()` cannot be honest.
    MissingFlushFeature,
    /// The device rejected `FEATURES_OK`.
    FeatureNegotiationFailed,
    /// Queue 0 is missing or has an unusable maximum size.
    QueueUnavailable,
    /// Queue 0 could not be configured or its notify offset is invalid.
    QueueSetupFailed,
    /// PCI or device status did not match the negotiated state.
    DeviceStatus,
    /// A bounded poll for used-ring progress expired.
    IoTimeout,
    /// The device completed a request with `VIRTIO_BLK_S_IOERR`.
    DeviceIoError,
    /// The device completed a request with `VIRTIO_BLK_S_UNSUPP`.
    DeviceUnsupported,
    /// The device returned an unknown or invalid completion status byte.
    InvalidDeviceStatus(u8),
    /// The used-ring index jumped by more than the single in-flight request.
    CorruptUsedRing,
    /// A completion referenced the wrong descriptor or transfer length.
    CorruptCompletion,
    /// `read`/`write` requires a slice of exactly 512 bytes.
    InvalidBufferSize,
    /// The requested LBA is outside the validated disk.
    OutOfRange,
    /// LBA 0 owns the validated disk marker/header and is never writable.
    WriteToReservedSector,
    /// The device advertised `VIRTIO_BLK_F_RO`; writes are rejected before I/O.
    ReadOnly,
    /// A prior fatal transport error stopped the device.
    NotActive,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::MissingCapability => "missing modern virtio PCI capability",
            Self::MalformedCapability => "malformed PCI/virtio capability",
            Self::CapabilityRange => "virtio capability range is invalid",
            Self::MmioMapping => "MMIO mapping failed",
            Self::InvalidDma => "invalid identity-mapped DMA region",
            Self::ResetTimeout => "device reset timed out",
            Self::ConfigTimeout => "device config did not become stable",
            Self::UnsupportedVersion => "device does not offer VIRTIO_F_VERSION_1",
            Self::MissingFlushFeature => "device does not offer VIRTIO_BLK_F_FLUSH",
            Self::FeatureNegotiationFailed => "device rejected FEATURES_OK",
            Self::QueueUnavailable => "virtqueue 0 is unavailable",
            Self::QueueSetupFailed => "virtqueue 0 setup failed",
            Self::DeviceStatus => "unexpected device status",
            Self::IoTimeout => "virtio-blk request timed out",
            Self::DeviceIoError => "device reported VIRTIO_BLK_S_IOERR",
            Self::DeviceUnsupported => "device reported VIRTIO_BLK_S_UNSUPP",
            Self::InvalidDeviceStatus(status) => {
                return write!(f, "invalid virtio-blk status {status:#x}");
            }
            Self::CorruptUsedRing => "used ring index is corrupt",
            Self::CorruptCompletion => "virtio-blk completion is corrupt",
            Self::InvalidBufferSize => "buffer must be exactly 512 bytes",
            Self::OutOfRange => "LBA is outside the disk capacity",
            Self::WriteToReservedSector => "LBA 0 is reserved and cannot be written",
            Self::ReadOnly => "disk is read-only",
            Self::NotActive => "data-disk transport is no longer active",
        };
        f.write_str(text)
    }
}
