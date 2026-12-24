//! Parsing of the UEFI memory map saved before `ExitBootServices`.
//!
//! This module is deliberately hardware-free (`core` only): the kernel feeds it
//! the static copy of the map, and the host unit tests feed it synthetic maps.
//! The firmware's descriptor size may be larger than `EFI_MEMORY_DESCRIPTOR`
//! (the spec allows future extensions), so descriptors are read at
//! `descriptor_size` strides and only the documented 40-byte prefix is used.

/// `EfiConventionalMemory`.
pub const EFI_CONVENTIONAL_MEMORY: u32 = 7;
/// `EfiMemoryMappedIO`.
pub const EFI_MEMORY_MAPPED_IO: u32 = 11;
/// `EfiMemoryMappedIOPortSpace`.
pub const EFI_MEMORY_MAPPED_IO_PORT_SPACE: u32 = 12;

/// The fixed prefix of an `EFI_MEMORY_DESCRIPTOR`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryDescriptor {
    pub type_: u32,
    pub pad: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);

/// Size of the documented `EFI_MEMORY_DESCRIPTOR` prefix.
pub const MIN_DESCRIPTOR_SIZE: usize = core::mem::size_of::<MemoryDescriptor>();

/// Page size used by the UEFI memory map (`number_of_pages * 4096`).
pub const UEFI_PAGE_SIZE: u64 = 4096;

/// Read descriptor `index` from a raw memory map, returning `None` if the
/// index is out of bounds or `descriptor_size` is too small.
pub fn descriptor(map: &[u8], descriptor_size: usize, index: usize) -> Option<MemoryDescriptor> {
    if descriptor_size < MIN_DESCRIPTOR_SIZE {
        return None;
    }
    let offset = index.checked_mul(descriptor_size)?;
    if offset.checked_add(MIN_DESCRIPTOR_SIZE)? > map.len() {
        return None;
    }
    // SAFETY: the range was bounds-checked; `read_unaligned` accepts the
    // arbitrary alignment of a packed firmware buffer. All fields of
    // `MemoryDescriptor` are plain integers with an explicit `pad`.
    Some(unsafe { core::ptr::read_unaligned(map.as_ptr().add(offset) as *const MemoryDescriptor) })
}

/// Number of complete descriptors in a map buffer.
pub fn entry_count(map_len: usize, descriptor_size: usize) -> usize {
    if descriptor_size < MIN_DESCRIPTOR_SIZE {
        0
    } else {
        map_len / descriptor_size
    }
}

/// Iterate over the descriptors of a raw memory map.
pub struct Descriptors<'a> {
    map: &'a [u8],
    descriptor_size: usize,
    index: usize,
    count: usize,
}

impl<'a> Descriptors<'a> {
    pub fn new(map: &'a [u8], descriptor_size: usize) -> Self {
        Self { map, descriptor_size, index: 0, count: entry_count(map.len(), descriptor_size) }
    }
}

impl Iterator for Descriptors<'_> {
    type Item = MemoryDescriptor;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.count {
            return None;
        }
        let item = descriptor(self.map, self.descriptor_size, self.index);
        self.index += 1;
        item
    }
}

/// Aggregate facts about a memory map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub entries: usize,
    /// Bytes in `EfiConventionalMemory` descriptors.
    pub conventional_bytes: u64,
    pub conventional_ranges: usize,
    /// End address of the highest conventional range (0 if none).
    pub highest_conventional_end: u64,
    /// Bytes described by all descriptors (physical address space covered).
    pub described_bytes: u64,
    /// Bytes in MMIO / MMIO port-space descriptors.
    pub mmio_bytes: u64,
    /// Descriptors whose page count overflowed when converted to bytes.
    pub malformed_descriptors: usize,
}

/// Walk every descriptor and accumulate a [`Summary`].
pub fn summarize(map: &[u8], descriptor_size: usize) -> Summary {
    let mut summary = Summary::default();
    for descriptor in Descriptors::new(map, descriptor_size) {
        summary.entries += 1;
        let Some(bytes) = descriptor.number_of_pages.checked_mul(UEFI_PAGE_SIZE) else {
            summary.malformed_descriptors += 1;
            continue;
        };
        let end = descriptor.physical_start.saturating_add(bytes);
        summary.described_bytes = summary.described_bytes.saturating_add(bytes);
        match descriptor.type_ {
            EFI_CONVENTIONAL_MEMORY => {
                summary.conventional_bytes = summary.conventional_bytes.saturating_add(bytes);
                summary.conventional_ranges += 1;
                summary.highest_conventional_end = summary.highest_conventional_end.max(end);
            }
            EFI_MEMORY_MAPPED_IO | EFI_MEMORY_MAPPED_IO_PORT_SPACE => {
                summary.mmio_bytes = summary.mmio_bytes.saturating_add(bytes);
            }
            _ => {}
        }
    }
    summary
}

/// Call `f(start, end)` for every conventional-memory range.
pub fn for_each_conventional(
    map: &[u8],
    descriptor_size: usize,
    mut f: impl FnMut(u64, u64),
) {
    for descriptor in Descriptors::new(map, descriptor_size) {
        if descriptor.type_ != EFI_CONVENTIONAL_MEMORY {
            continue;
        }
        let Some(bytes) = descriptor.number_of_pages.checked_mul(UEFI_PAGE_SIZE) else {
            continue;
        };
        let start = descriptor.physical_start;
        let end = start.saturating_add(bytes);
        if end > start {
            f(start, end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_descriptor(map: &mut [u8], index: usize, desc: MemoryDescriptor) {
        let offset = index * MIN_DESCRIPTOR_SIZE;
        let bytes = unsafe {
            core::slice::from_raw_parts(&desc as *const MemoryDescriptor as *const u8,
                                        MIN_DESCRIPTOR_SIZE)
        };
        map[offset..offset + MIN_DESCRIPTOR_SIZE].copy_from_slice(bytes);
    }

    #[test]
    fn reads_descriptors_at_stride() {
        let mut map = [0u8; 2 * MIN_DESCRIPTOR_SIZE];
        let first = MemoryDescriptor { type_: 7, physical_start: 0x1000, number_of_pages: 2, ..Default::default() };
        let second = MemoryDescriptor { type_: 11, physical_start: 0x8000_0000, number_of_pages: 4, ..Default::default() };
        push_descriptor(&mut map, 0, first);
        push_descriptor(&mut map, 1, second);

        assert_eq!(descriptor(&map, MIN_DESCRIPTOR_SIZE, 0), Some(first));
        assert_eq!(descriptor(&map, MIN_DESCRIPTOR_SIZE, 1), Some(second));
        assert_eq!(descriptor(&map, MIN_DESCRIPTOR_SIZE, 2), None);
        assert_eq!(entry_count(map.len(), MIN_DESCRIPTOR_SIZE), 2);
    }

    #[test]
    fn rejects_short_descriptor_size() {
        let map = [0u8; 128];
        assert_eq!(entry_count(map.len(), 8), 0);
        assert_eq!(descriptor(&map, 8, 0), None);
    }

    #[test]
    fn summarizes_conventional_and_mmio() {
        let mut map = [0u8; 3 * MIN_DESCRIPTOR_SIZE];
        push_descriptor(&mut map, 0, MemoryDescriptor {
            type_: 7, physical_start: 0x0010_0000, number_of_pages: 0x100, ..Default::default()
        });
        push_descriptor(&mut map, 1, MemoryDescriptor {
            type_: 7, physical_start: 0x0020_0000, number_of_pages: 0x100, ..Default::default()
        });
        push_descriptor(&mut map, 2, MemoryDescriptor {
            type_: 11, physical_start: 0x8000_0000, number_of_pages: 0x10, ..Default::default()
        });

        let summary = summarize(&map, MIN_DESCRIPTOR_SIZE);
        assert_eq!(summary.entries, 3);
        assert_eq!(summary.conventional_ranges, 2);
        assert_eq!(summary.conventional_bytes, 2 * 0x100 * 4096);
        assert_eq!(summary.highest_conventional_end, 0x0030_0000);
        assert_eq!(summary.mmio_bytes, 0x10 * 4096);
    }

    #[test]
    fn visits_only_conventional_ranges() {
        let mut map = [0u8; 3 * MIN_DESCRIPTOR_SIZE];
        push_descriptor(&mut map, 0, MemoryDescriptor {
            type_: 7, physical_start: 0x1000, number_of_pages: 1, ..Default::default()
        });
        push_descriptor(&mut map, 1, MemoryDescriptor {
            type_: 2, physical_start: 0x2000, number_of_pages: 1, ..Default::default()
        });
        push_descriptor(&mut map, 2, MemoryDescriptor {
            type_: 7, physical_start: 0x3000, number_of_pages: 2, ..Default::default()
        });

        let mut ranges = [(0u64, 0u64); 2];
        let mut count = 0;
        for_each_conventional(&map, MIN_DESCRIPTOR_SIZE, |start, end| {
            ranges[count] = (start, end);
            count += 1;
        });
        assert_eq!(count, 2);
        assert_eq!(ranges[0], (0x1000, 0x2000));
        assert_eq!(ranges[1], (0x3000, 0x5000));
    }
}
