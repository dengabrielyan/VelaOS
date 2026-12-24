//! Errors returned by the memory-management library.

use core::fmt;

/// Everything that can go wrong in `rustos-mm`.
///
/// The variants are deliberately fine grained: a kernel that handles an
/// error needs to distinguish "the allocator is exhausted" (recoverable by
/// reclaiming memory) from "the caller passed a bogus address" (a bug).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmError {
    /// No free physical frame is left in the allocator.
    OutOfFrames,
    /// An address is not aligned to [`crate::PAGE_SIZE`].
    NotAligned,
    /// An address lies outside the range tracked by the allocator.
    OutOfRange,
    /// The frame is inside the tracked range but is not usable RAM
    /// (a hole in the physical memory map).
    NotUsable,
    /// The frame was reserved by the caller and must never be freed or
    /// handed out.
    Reserved,
    /// `free_frame` was called for a frame that is not currently allocated
    /// (this includes freeing the same frame twice).
    DoubleFree,
    /// The frame or page was already reserved/allocated.
    AlreadyAllocated,
    /// The virtual page already has a mapping.
    AlreadyMapped,
    /// No mapping exists for the virtual page.
    NotMapped,
    /// The virtual address is not canonical for 4-level paging.
    NonCanonical,
    /// Arithmetic on a physical or virtual address overflowed `u64`.
    AddressOverflow,
    /// A physical address has bits set above the supported physical width.
    InvalidPhysAddr,
    /// The caller-provided bitmap storage is too small.
    StorageTooSmall,
    /// A memory region has `base + len > u64::MAX`.
    InvalidRegion,
    /// The memory map contains no usable RAM at all.
    NoUsableMemory,
    /// A 4 KiB operation would have to split an existing 2 MiB/1 GiB page.
    HugePageConflict,
}

impl fmt::Display for MmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            MmError::OutOfFrames => "out of physical frames",
            MmError::NotAligned => "address is not page aligned",
            MmError::OutOfRange => "address is outside the tracked range",
            MmError::NotUsable => "frame is not usable RAM",
            MmError::Reserved => "frame is reserved",
            MmError::DoubleFree => "frame is not allocated (double free?)",
            MmError::AlreadyAllocated => "frame or page is already allocated",
            MmError::AlreadyMapped => "virtual page is already mapped",
            MmError::NotMapped => "virtual page is not mapped",
            MmError::NonCanonical => "virtual address is not canonical",
            MmError::AddressOverflow => "address arithmetic overflowed",
            MmError::InvalidPhysAddr => "physical address is too wide",
            MmError::StorageTooSmall => "bitmap storage is too small",
            MmError::InvalidRegion => "memory region overflows the address space",
            MmError::NoUsableMemory => "memory map has no usable RAM",
            MmError::HugePageConflict => "operation conflicts with a huge page mapping",
        };
        f.write_str(text)
    }
}

impl core::error::Error for MmError {}
