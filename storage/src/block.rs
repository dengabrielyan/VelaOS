//! The block-device boundary between the AHCI driver and the FAT32 reader.

/// A random-access, read-only block device.
pub trait BlockDevice {
    /// Logical sector size in bytes (a power of two, 512..=4096).
    fn sector_size(&self) -> u32;

    /// Device capacity in logical sectors.
    fn capacity_sectors(&self) -> u64;

    /// Read `count` logical sectors starting at `lba` into `buf`.
    ///
    /// `buf.len()` must be at least `count * sector_size()`.
    fn read_sectors(&mut self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), BlockError>;
}

/// Errors reported by [`BlockDevice`] implementations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockError {
    /// The requested range does not fit in `buf`.
    BufferTooSmall { buffer: usize, needed: usize },
    /// The requested range is past the end of the device.
    OutOfRange { lba: u64, count: u32, capacity: u64 },
    /// The underlying transfer failed.
    Io { lba: u64, count: u32 },
}

impl core::fmt::Display for BlockError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BlockError::BufferTooSmall { buffer, needed } => {
                write!(
                    f,
                    "buffer too small: {} bytes for {} needed",
                    buffer, needed
                )
            }
            BlockError::OutOfRange {
                lba,
                count,
                capacity,
            } => write!(
                f,
                "read of {} sector(s) at LBA {} past capacity {}",
                count, lba, capacity
            ),
            BlockError::Io { lba, count } => {
                write!(f, "I/O error reading {} sector(s) at LBA {}", count, lba)
            }
        }
    }
}

/// A mutable reference to a block device is itself a block device, which lets
/// a filesystem borrow a driver instead of consuming it.
impl<T: BlockDevice + ?Sized> BlockDevice for &mut T {
    fn sector_size(&self) -> u32 {
        (**self).sector_size()
    }

    fn capacity_sectors(&self) -> u64 {
        (**self).capacity_sectors()
    }

    fn read_sectors(&mut self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), BlockError> {
        (**self).read_sectors(lba, count, buf)
    }
}
