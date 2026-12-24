//! First-fit free-list kernel heap.
//!
//! The heap is a linked list of blocks inside a caller-provided region. Blocks
//! are kept sorted by address and adjacent free blocks are coalesced on free.
//! Requests are rounded up to a 16-byte multiple so every payload is 16-byte
//! aligned and block boundaries never drift off alignment.
//!
//! Like the frame allocator this is a data structure over borrowed memory, so
//! the host tests run the exact code the kernel runs.

const HEADER_SIZE: usize = 16;
const MIN_BLOCK: usize = 16;
const NIL: usize = usize::MAX;
const ALLOC_MAGIC: usize = 0xA110_C8ED_5EED_1234;
/// Largest supported alignment; payloads are always 16-byte aligned.
pub const MAX_ALIGN: usize = 16;

#[derive(Clone, Copy)]
#[repr(C)]
struct BlockHeader {
    /// Payload bytes in this block (free) or the rounded request (allocated).
    size: usize,
    /// Next free block offset, or `ALLOC_MAGIC` for an allocated block.
    next: usize,
}

fn read_header(base: *mut u8, offset: usize) -> BlockHeader {
    // SAFETY: `offset` is validated by the caller to be inside the region and
    // leave room for a header; `read_unaligned` tolerates any alignment.
    unsafe { core::ptr::read_unaligned(base.add(offset) as *const BlockHeader) }
}

fn write_header(base: *mut u8, offset: usize, header: BlockHeader) {
    // SAFETY: as `read_header`.
    unsafe { core::ptr::write_unaligned(base.add(offset) as *mut BlockHeader, header) }
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    value.checked_add(align - 1).map(|v| v & !(align - 1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapError {
    NullPointer,
    NotInHeap,
    NotAllocated,
    DoubleFree,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapStats {
    pub total_bytes: usize,
    /// Bytes in free blocks, headers included.
    pub free_bytes: usize,
    pub used_bytes: usize,
    pub allocations: u64,
    pub frees: u64,
}

pub struct Heap<'a> {
    region: &'a mut [u8],
    free_head: usize,
    free_bytes: usize,
    allocations: u64,
    frees: u64,
}

impl<'a> Heap<'a> {
    /// Turn a 16-byte-aligned region into a heap. Returns `None` if the region
    /// is too small or misaligned.
    pub fn new(region: &'a mut [u8]) -> Option<Self> {
        if region.len() < HEADER_SIZE + MIN_BLOCK
            || (region.as_ptr() as usize) % MAX_ALIGN != 0
        {
            return None;
        }
        let total = region.len();
        let base = region.as_mut_ptr();
        write_header(base, 0, BlockHeader { size: total - HEADER_SIZE, next: NIL });
        Some(Self { region, free_head: 0, free_bytes: total, allocations: 0, frees: 0 })
    }

    /// Allocate `size` bytes with at least `align` alignment
    /// (`align` must be a power of two <= 16). The returned pointer is valid
    /// until it is freed.
    pub fn alloc(&mut self, size: usize, align: usize) -> Option<*mut u8> {
        if size == 0 || align == 0 || align > MAX_ALIGN || !align.is_power_of_two() {
            return None;
        }
        let need = align_up(size, MAX_ALIGN)?;
        let base = self.region.as_mut_ptr();
        let region_len = self.region.len();

        let mut prev = NIL;
        let mut cur = self.free_head;
        while cur != NIL {
            let header = read_header(base, cur);
            let block_end = cur.checked_add(HEADER_SIZE)?.checked_add(header.size)?;
            if block_end > region_len {
                // Corrupted list; stop rather than walk off the region.
                return None;
            }
            let payload = cur + HEADER_SIZE;
            if payload.checked_add(need)? <= block_end {
                let leftover = block_end - (payload + need);
                if leftover >= HEADER_SIZE + MIN_BLOCK {
                    let new_off = payload + need;
                    write_header(base, new_off, BlockHeader {
                        size: leftover - HEADER_SIZE,
                        next: header.next,
                    });
                    write_header(base, cur, BlockHeader { size: need, next: ALLOC_MAGIC });
                    if prev == NIL {
                        self.free_head = new_off;
                    } else {
                        let mut p = read_header(base, prev);
                        p.next = new_off;
                        write_header(base, prev, p);
                    }
                    self.free_bytes -= HEADER_SIZE + header.size;
                    self.free_bytes += leftover;
                } else {
                    if prev == NIL {
                        self.free_head = header.next;
                    } else {
                        let mut p = read_header(base, prev);
                        p.next = header.next;
                        write_header(base, prev, p);
                    }
                    write_header(base, cur, BlockHeader { size: header.size, next: ALLOC_MAGIC });
                    self.free_bytes -= HEADER_SIZE + header.size;
                }
                self.allocations += 1;
                // SAFETY: `payload` is inside the region and the block was
                // just marked allocated.
                return Some(unsafe { base.add(payload) });
            }
            prev = cur;
            cur = header.next;
        }
        None
    }

    /// Free a pointer returned by [`Self::alloc`].
    pub fn free(&mut self, ptr: *mut u8) -> Result<(), HeapError> {
        if ptr.is_null() {
            return Err(HeapError::NullPointer);
        }
        let base = self.region.as_mut_ptr();
        let base_addr = base as usize;
        let addr = ptr as usize;
        let region_len = self.region.len();
        if addr < base_addr + HEADER_SIZE || addr >= base_addr + region_len {
            return Err(HeapError::NotInHeap);
        }
        let offset = addr - base_addr;
        if offset % MAX_ALIGN != 0 {
            return Err(HeapError::NotInHeap);
        }
        let header_offset = offset - HEADER_SIZE;
        let mut block = 0;
        while block < header_offset {
            let current = read_header(base, block);
            let Some(end) = block.checked_add(HEADER_SIZE).and_then(|n| n.checked_add(current.size)) else {
                return Err(HeapError::NotAllocated);
            };
            if end > region_len || end <= block || end > header_offset {
                return Err(HeapError::NotAllocated);
            }
            block = end;
        }
        if block != header_offset {
            return Err(HeapError::NotAllocated);
        }
        let header = read_header(base, header_offset);
        if header.size > region_len - offset {
            return Err(HeapError::NotAllocated);
        }
        if header.next != ALLOC_MAGIC {
            // Either never allocated or already free.
            let mut cur = self.free_head;
            while cur != NIL {
                if cur == header_offset {
                    return Err(HeapError::DoubleFree);
                }
                cur = read_header(base, cur).next;
            }
            return Err(HeapError::NotAllocated);
        }

        // Find the insertion point (the free list is sorted by address).
        let mut prev = NIL;
        let mut cur = self.free_head;
        while cur != NIL && cur < header_offset {
            prev = cur;
            cur = read_header(base, cur).next;
        }

        // Coalesce with the following block.
        let mut merged_size = header.size;
        let mut next = cur;
        if cur != NIL && header_offset + HEADER_SIZE + merged_size == cur {
            let following = read_header(base, cur);
            merged_size += HEADER_SIZE + following.size;
            next = following.next;
        }
        write_header(base, header_offset, BlockHeader { size: merged_size, next });

        // Coalesce with the preceding block.
        if prev != NIL {
            let preceding = read_header(base, prev);
            if prev + HEADER_SIZE + preceding.size == header_offset {
                write_header(base, prev, BlockHeader {
                    size: preceding.size + HEADER_SIZE + merged_size,
                    next,
                });
            } else {
                write_header(base, prev, BlockHeader { size: preceding.size, next: header_offset });
            }
        } else {
            self.free_head = header_offset;
        }

        self.free_bytes += HEADER_SIZE + header.size;
        self.frees += 1;
        Ok(())
    }

    pub fn stats(&self) -> HeapStats {
        HeapStats {
            total_bytes: self.region.len(),
            free_bytes: self.free_bytes,
            used_bytes: self.region.len() - self.free_bytes,
            allocations: self.allocations,
            frees: self.frees,
        }
    }

    /// Walk the free list and return (blocks, payload bytes).
    pub fn free_list_summary(&self) -> (usize, usize) {
        let base = self.region.as_ptr() as *mut u8;
        let mut blocks = 0;
        let mut payload = 0;
        let mut cur = self.free_head;
        while cur != NIL && blocks < 1_000_000 {
            let header = read_header(base, cur);
            blocks += 1;
            payload += header.size;
            cur = header.next;
        }
        (blocks, payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(16))]
    struct Arena([u8; 64 * 1024]);

    fn heap(arena: &mut Arena) -> Heap<'_> {
        Heap::new(&mut arena.0).unwrap()
    }

    #[test]
    fn allocates_distinct_aligned_blocks() {
        let mut arena = Arena([0; 64 * 1024]);
        let mut heap = heap(&mut arena);
        let a = heap.alloc(16, 8).unwrap();
        let b = heap.alloc(64, 16).unwrap();
        let c = heap.alloc(100, 16).unwrap();
        assert_ne!(a, b);
        assert_ne!(b, c);
        for ptr in [a, b, c] {
            assert_eq!(ptr as usize % 16, 0);
        }
        // Blocks do not overlap: a+16 <= b and b+64 <= c (with headers between).
        assert!((a as usize) + 16 <= b as usize);
        assert!((b as usize) + 64 <= c as usize);
        assert_eq!(heap.stats().allocations, 3);
    }

    #[test]
    fn memory_is_writable_and_preserved() {
        let mut arena = Arena([0; 64 * 1024]);
        let mut heap = heap(&mut arena);
        let ptr = heap.alloc(256, 16).unwrap();
        // SAFETY: 256 bytes were just allocated at this pointer.
        let slice = unsafe { core::slice::from_raw_parts_mut(ptr, 256) };
        for (i, byte) in slice.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(7).wrapping_add(3);
        }
        for (i, byte) in slice.iter().enumerate() {
            assert_eq!(*byte, (i as u8).wrapping_mul(7).wrapping_add(3));
        }
    }

    #[test]
    fn free_and_reuse() {
        let mut arena = Arena([0; 64 * 1024]);
        let mut heap = heap(&mut arena);
        let a = heap.alloc(128, 16).unwrap();
        let b = heap.alloc(128, 16).unwrap();
        heap.free(a).unwrap();
        assert_eq!(heap.free(a), Err(HeapError::DoubleFree));
        // A smaller request fits in the freed hole.
        let c = heap.alloc(64, 16).unwrap();
        assert_eq!(c, a);
        heap.free(b).unwrap();
        heap.free(c).unwrap();
        assert_eq!(heap.stats().free_bytes, 64 * 1024);
    }

    #[test]
    fn coalesces_neighbours() {
        let mut arena = Arena([0; 64 * 1024]);
        let mut heap = heap(&mut arena);
        let a = heap.alloc(64, 16).unwrap();
        let b = heap.alloc(64, 16).unwrap();
        let c = heap.alloc(64, 16).unwrap();
        heap.free(b).unwrap();
        heap.free(a).unwrap();
        heap.free(c).unwrap();
        let (blocks, _payload) = heap.free_list_summary();
        assert_eq!(blocks, 1, "everything should coalesce back into one block");
        assert_eq!(heap.stats().free_bytes, 64 * 1024);
    }

    #[test]
    fn rejects_forged_header_inside_allocated_payload() {
        let mut arena = Arena([0; 64 * 1024]);
        let mut heap = heap(&mut arena);
        let payload = heap.alloc(128, 16).unwrap();
        write_header(payload, 0, BlockHeader { size: 16, next: ALLOC_MAGIC });
        let before = heap.stats();
        let forged = unsafe { payload.add(HEADER_SIZE) };
        assert_eq!(heap.free(forged), Err(HeapError::NotAllocated));
        assert_eq!(heap.stats(), before);
        heap.free(payload).unwrap();
        assert_eq!(heap.stats().free_bytes, 64 * 1024);
    }

    #[test]
    fn rejects_bad_requests_and_pointers() {
        let mut arena = Arena([0; 64 * 1024]);
        let mut heap = heap(&mut arena);
        assert!(heap.alloc(0, 16).is_none());
        assert!(heap.alloc(16, 0).is_none());
        assert!(heap.alloc(16, 3).is_none());
        assert!(heap.alloc(16, 32).is_none());
        assert!(heap.alloc(1024 * 1024, 16).is_none());
        assert_eq!(heap.free(core::ptr::null_mut()), Err(HeapError::NullPointer));
        let outside = 0x1234usize as *mut u8;
        assert_eq!(heap.free(outside), Err(HeapError::NotInHeap));
    }
}
