//! Kernel memory management: physical frame allocator built from the saved
//! UEFI memory map, plus a heap carved out of it.

use crate::frame::{FRAME_SIZE, FrameAllocator};
use crate::heap::Heap;
use crate::memmap;
use crate::{BootInfo, kprintln};

/// Highest physical address the bitmap can describe. QEMU is configured with
/// 512 MiB; the cap keeps the static bitmap bounded on bigger machines.
const MAX_MANAGED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_FRAMES: usize = (MAX_MANAGED_BYTES / FRAME_SIZE as u64) as usize;

/// The first MiB holds the real-mode IVT/BDA/EBDA and firmware data.
const LOW_MEMORY_RESERVED: u64 = 0x10_0000;

/// The boot stack belongs to firmware Boot Services Data, but reserve a
/// generous window around the current RSP anyway: the allocator must never
/// hand out the stack we are standing on.
const STACK_RESERVE_BELOW: u64 = 2 * 1024 * 1024;
const STACK_RESERVE_ABOVE: u64 = 64 * 1024;

/// 256 KiB kernel heap.
const HEAP_FRAMES: usize = 64;

static mut FRAME_BITMAP: [u8; MAX_FRAMES / 8] = [0; MAX_FRAMES / 8];

/// Live memory state for the kernel's lifetime.
pub struct Memory {
    pub allocator: FrameAllocator<'static>,
    pub heap: Heap<'static>,
}

/// Build the frame allocator from the saved memory map and carve out the heap.
///
/// Called exactly once, after `ExitBootServices`. Returns `None` if the map has
/// no usable RAM or the heap cannot be created.
pub fn init(boot_info: &BootInfo) -> Option<Memory> {
    // SAFETY: the stub keeps the static memory-map buffer valid forever.
    let map = unsafe {
        core::slice::from_raw_parts(boot_info.memory_map, boot_info.memory_map_len)
    };
    let map_summary = memmap::summarize(map, boot_info.descriptor_size);

    let managed_end = map_summary.highest_conventional_end.min(MAX_MANAGED_BYTES);
    let frames = (managed_end / FRAME_SIZE as u64) as usize;
    if frames == 0 {
        kprintln!("memory: no conventional RAM in the memory map");
        return None;
    }

    // SAFETY: single-threaded boot code; the bitmap is a static outliving the
    // allocator and is only borrowed here once.
    let bitmap = unsafe { &mut *core::ptr::addr_of_mut!(FRAME_BITMAP) };
    let mut allocator = FrameAllocator::new(&mut bitmap[..frames.div_ceil(8)], frames);

    memmap::for_each_conventional(map, boot_info.descriptor_size, |start, end| {
        allocator.mark_free(start, end.saturating_sub(start));
    });
    allocator.mark_used(0, LOW_MEMORY_RESERVED);

    let rsp = boot_info.stack_pointer;
    let stack_low = rsp.saturating_sub(STACK_RESERVE_BELOW) & !(FRAME_SIZE as u64 - 1);
    let stack_high = (rsp
        .saturating_add(STACK_RESERVE_ABOVE)
        .saturating_add(FRAME_SIZE as u64 - 1))
        & !(FRAME_SIZE as u64 - 1);
    allocator.mark_used(stack_low, stack_high.saturating_sub(stack_low));

    let stats = allocator.stats();
    kprintln!(
        "memory map: {} descriptor(s), {} MiB conventional in {} range(s), highest end {:#x}",
        map_summary.entries,
        map_summary.conventional_bytes / (1024 * 1024),
        map_summary.conventional_ranges,
        map_summary.highest_conventional_end
    );
    kprintln!(
        "frames: {} managed ({} MiB), {} free ({} MiB), {} in use",
        stats.managed_frames,
        stats.managed_frames as u64 * FRAME_SIZE as u64 / (1024 * 1024),
        stats.free_frames,
        stats.free_frames as u64 * FRAME_SIZE as u64 / (1024 * 1024),
        stats.allocated_frames
    );
    kprintln!(
        "reserved: low 1 MiB, boot stack {:#x}..{:#x}; kernel image, firmware page tables",
        stack_low,
        stack_high
    );
    kprintln!("          and MMIO are not conventional memory, so never allocated");

    let heap_base = allocator.alloc_contiguous(HEAP_FRAMES)?;
    // SAFETY: the frame allocator just handed out these frames exclusively;
    // physical RAM is identity-mapped by the firmware page tables, and the
    // region lives for the rest of the kernel.
    let heap_region = unsafe {
        core::slice::from_raw_parts_mut(heap_base as *mut u8, HEAP_FRAMES * FRAME_SIZE)
    };
    let heap = Heap::new(heap_region)?;
    let heap_stats = heap.stats();
    kprintln!(
        "heap: {:#x}..{:#x} ({} KiB) from {} contiguous frames, {} KiB free",
        heap_base,
        heap_base + HEAP_FRAMES as u64 * FRAME_SIZE as u64,
        HEAP_FRAMES * FRAME_SIZE / 1024,
        HEAP_FRAMES,
        heap_stats.free_bytes / 1024
    );

    Some(Memory { allocator, heap })
}

/// Exercise the frame allocator and the heap for real (no print-only stubs).
pub fn selftest(memory: &mut Memory) -> bool {
    let frames_ok = frame_test(&mut memory.allocator);
    let heap_ok = heap_test(&mut memory.heap);
    frames_ok && heap_ok
}

fn frame_test(allocator: &mut FrameAllocator<'_>) -> bool {
    let before = allocator.stats();
    let mut frames = [0u64; 4];
    for slot in &mut frames {
        let Some(frame) = allocator.alloc() else {
            kprintln!("FRAME TEST: FAILED (allocator exhausted)");
            return false;
        };
        *slot = frame;
    }

    for i in 0..frames.len() {
        for j in i + 1..frames.len() {
            if frames[i] == frames[j] {
                kprintln!("FRAME TEST: FAILED (duplicate frame {:#x})", frames[i]);
                return false;
            }
        }
        let pattern = 0xdead_beef_0000_0000 | i as u64;
        // SAFETY: the frames were just allocated exclusively and all RAM is
        // identity-mapped by the firmware page tables in this environment.
        unsafe {
            core::ptr::write_volatile(frames[i] as *mut u64, pattern);
            if core::ptr::read_volatile(frames[i] as *const u64) != pattern {
                kprintln!("FRAME TEST: FAILED (pattern mismatch at {:#x})", frames[i]);
                return false;
            }
        }
    }

    if allocator.free(frames[1]).is_err() {
        kprintln!("FRAME TEST: FAILED (free rejected)");
        return false;
    }
    let Some(reused) = allocator.alloc() else {
        kprintln!("FRAME TEST: FAILED (reallocation failed)");
        return false;
    };
    if allocator.is_allocated(reused) != Some(true) {
        kprintln!("FRAME TEST: FAILED (reallocated frame not marked used)");
        return false;
    }
    for frame in [frames[0], frames[2], frames[3], reused] {
        if allocator.free(frame).is_err() {
            kprintln!("FRAME TEST: FAILED (free {:#x} rejected)", frame);
            return false;
        }
    }
    let after = allocator.stats();
    if after.free_frames != before.free_frames {
        kprintln!(
            "FRAME TEST: FAILED (free count {} -> {})",
            before.free_frames,
            after.free_frames
        );
        return false;
    }
    kprintln!(
        "FRAME TEST: OK (alloc 5, free 5, {} free frames restored, {:#x} reusable)",
        after.free_frames,
        reused
    );
    true
}

fn heap_test(heap: &mut Heap<'_>) -> bool {
    let before = heap.stats();
    let Some(first) = heap.alloc(64, 16) else {
        kprintln!("HEAP TEST: FAILED (alloc 64)");
        return false;
    };
    let Some(second) = heap.alloc(128, 16) else {
        kprintln!("HEAP TEST: FAILED (alloc 128)");
        return false;
    };
    let Some(third) = heap.alloc(256, 16) else {
        kprintln!("HEAP TEST: FAILED (alloc 256)");
        return false;
    };

    for (ptr, len) in [(first, 64usize), (second, 128), (third, 256)] {
        // SAFETY: each range was just allocated with at least `len` bytes.
        let slice = unsafe { core::slice::from_raw_parts_mut(ptr, len) };
        for (i, byte) in slice.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(31).wrapping_add(len as u8);
        }
        for (i, byte) in slice.iter().enumerate() {
            if *byte != (i as u8).wrapping_mul(31).wrapping_add(len as u8) {
                kprintln!("HEAP TEST: FAILED (pattern mismatch at {})", i);
                return false;
            }
        }
    }

    if heap.free(second).is_err() {
        kprintln!("HEAP TEST: FAILED (free)");
        return false;
    }
    let Some(reused) = heap.alloc(64, 16) else {
        kprintln!("HEAP TEST: FAILED (realloc after free)");
        return false;
    };
    if reused != second {
        kprintln!("HEAP TEST: FAILED (first-fit did not reuse the freed block)");
        return false;
    }
    for ptr in [first, third, reused] {
        if heap.free(ptr).is_err() {
            kprintln!("HEAP TEST: FAILED (free)");
            return false;
        }
    }
    let after = heap.stats();
    let (free_blocks, _) = heap.free_list_summary();
    if after.free_bytes != before.free_bytes || free_blocks != 1 {
        kprintln!(
            "HEAP TEST: FAILED (free {} -> {}, {} block(s))",
            before.free_bytes,
            after.free_bytes,
            free_blocks
        );
        return false;
    }
    kprintln!(
        "HEAP TEST: OK (3 allocs, 4 frees, {} KiB free in {} coalesced block)",
        after.free_bytes / 1024,
        free_blocks
    );
    true
}

/// One small kernel action after the PE has returned: allocate from the
/// kernel heap, write a pattern, verify it and free the block. Proves the
/// kernel's own memory management still works after running foreign code.
pub fn kernel_action(heap: &mut Heap<'_>) -> bool {
    const LEN: usize = 96;
    let Some(ptr) = heap.alloc(LEN, 16) else {
        return false;
    };
    // SAFETY: the heap just returned LEN writable bytes with 16-byte alignment.
    let slice = unsafe { core::slice::from_raw_parts_mut(ptr, LEN) };
    for (i, byte) in slice.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(7).wrapping_add(0x5a);
    }
    for (i, byte) in slice.iter().enumerate() {
        if *byte != (i as u8).wrapping_mul(7).wrapping_add(0x5a) {
            return false;
        }
    }
    heap.free(ptr).is_ok()
}
