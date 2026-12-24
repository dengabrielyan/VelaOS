//! The paging proof: under the kernel's **own** CR3, map a freshly allocated
//! physical frame at a fresh virtual address with chosen flags, write and read
//! a marker through it, unmap it, and verify that touching it again raises a
//! real `#PF` that the kernel's IDT handler catches and resumes from.
//!
//! The address is in PML4 slot 256 (`0xFFFF_8000_...`), which the identity map
//! never covers, and every run uses the next 4 KiB slot so no stale TLB entry
//! or leftover table can hide a bug.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::frame::FrameAllocator;
use crate::idt;
use crate::paging::{AddressSpace, PAGE_SIZE, PageFlags};
use crate::{kprintln, port};

/// First virtual address used by the tests (PML4 index 256).
pub const TEST_BASE: u64 = 0xFFFF_8000_0000_1000;

/// Marker written through the fresh mapping.
pub const MARKER: u64 = 0x5255_5354_4F53_0A32; // "RUSTOS\n2"

static NEXT_TEST_PAGE: AtomicU64 = AtomicU64::new(0);

/// The next unused test virtual address.
pub fn next_test_address() -> u64 {
    TEST_BASE + NEXT_TEST_PAGE.fetch_add(1, Ordering::SeqCst) * PAGE_SIZE
}

/// Run the full mapping test. Prints one line per check and returns whether
/// every check passed.
pub fn run(space: &mut AddressSpace<&mut FrameAllocator<'static>>) -> bool {
    let virt = next_test_address();
    let Some(phys) = space.frames_mut().alloc() else {
        kprintln!("PAGING TEST: FAILED (frame allocator exhausted)");
        return false;
    };

    if let Err(err) = space.map_page(virt, phys, PageFlags::WRITABLE | PageFlags::NO_EXECUTE) {
        kprintln!("PAGING TEST: FAILED (map {:#x}: {})", virt, err);
        let _ = space.frames_mut().free(phys);
        return false;
    }
    match space.translate_full(virt) {
        Some(translation)
            if translation.phys == phys
                && translation.flags.contains(PageFlags::WRITABLE)
                && translation.flags.contains(PageFlags::NO_EXECUTE) =>
        {
            kprintln!(
                "PAGING: mapped {:#x} -> {:#x} (writable, no-execute)",
                virt,
                phys
            );
        }
        other => {
            kprintln!("PAGING TEST: FAILED (translation {:?})", other);
            return false;
        }
    }

    // Write and read the marker through the new mapping.
    // SAFETY: `virt` is mapped writable in the active address space.
    let read_back = unsafe {
        (virt as *mut u64).write_volatile(MARKER);
        (virt as *const u64).read_volatile()
    };
    if read_back != MARKER {
        kprintln!(
            "PAGING TEST: FAILED (marker wrote {:#x}, read {:#x})",
            MARKER,
            read_back
        );
        return false;
    }
    // The same bytes must be visible through the identity-mapped physical
    // address, proving the leaf really points at `phys`.
    // SAFETY: `phys` is owned by the test and identity mapped.
    let physical = unsafe { (phys as *const u64).read_volatile() };
    if physical != MARKER {
        kprintln!("PAGING TEST: FAILED (physical view {:#x})", physical);
        return false;
    }
    kprintln!(
        "PAGING: marker {:#x} verified through the new mapping (physical view agrees)",
        read_back
    );

    // Unmap, flush the TLB and check that translation reports it gone.
    let unmapped = match space.unmap_page(virt) {
        Ok(frame) => frame,
        Err(err) => {
            kprintln!("PAGING TEST: FAILED (unmap: {})", err);
            return false;
        }
    };
    if unmapped != phys {
        kprintln!(
            "PAGING TEST: FAILED (unmap returned {:#x}, expected {:#x})",
            unmapped,
            phys
        );
        return false;
    }
    // SAFETY: ring 0; the page is no longer mapped.
    unsafe { port::invlpg(virt) };
    if space.translate(virt).is_some() {
        kprintln!("PAGING TEST: FAILED (translation still present after unmap)");
        return false;
    }
    kprintln!("PAGING: unmapped {:#x}, translation reports unmapped", virt);

    // Strongest check: the CPU must really raise #PF when the address is
    // touched, and the handler must return to the continuation.
    let caught = verify_unmapped_access(virt);
    let _ = space.frames_mut().free(phys);
    match caught {
        Some((error_code, cr2, resumed)) => {
            kprintln!(
                "PAGING: access to {:#x} raised #PF (error {:#x}, CR2 {:#x}), handler resumed at {:#x}",
                virt,
                error_code,
                cr2,
                resumed
            );
        }
        None => {
            kprintln!("PAGING TEST: FAILED (no #PF for {:#x})", virt);
            return false;
        }
    }

    kprintln!("PAGING TEST: OK");
    true
}

/// Touch `addr` once with interrupts disabled and report the caught #PF as
/// `(error code, CR2, resume RIP)`.
fn verify_unmapped_access(addr: u64) -> Option<(u64, u64, u64)> {
    let were_enabled = port::interrupts_enabled();
    port::cli();
    idt::arm_expected_page_fault(addr);
    let mut resume: u64 = 0;
    // SAFETY: if `addr` is unmapped the armed #PF handler skips the load by
    // returning to the `2:` label; if it is mapped the load is a plain read.
    unsafe {
        asm!(
            "lea {slot}, [rip + 2f]",
            "mov qword ptr [{resume_slot}], {slot}",
            "mov rax, qword ptr [{addr}]",
            "2:",
            addr = in(reg) addr,
            resume_slot = in(reg) idt::resume_slot(),
            slot = out(reg) resume,
            out("rax") _,
            options(nostack)
        );
    }
    idt::disarm_expected_page_fault();
    if were_enabled {
        port::sti();
    }
    if idt::page_fault_caught() {
        let (error_code, cr2) = idt::page_fault_evidence();
        Some((error_code, cr2, resume))
    } else {
        None
    }
}

