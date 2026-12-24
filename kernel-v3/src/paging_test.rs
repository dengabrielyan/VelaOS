//! The paging proof under the kernel's own CR3.
//!
//! Map a fresh physical frame at a fresh high virtual address, write and read
//! a marker through it, verify the same bytes through the identity-mapped
//! physical address, unmap it, flush the TLB, and prove a real #PF by touching
//! it again. The expected-fault handler resumes the test instead of halting.

use core::sync::atomic::{AtomicU64, Ordering};

use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::paging::{AddressSpace, PAGE_SIZE, PageFlags};

use crate::arch;
use crate::pf_test;

/// First virtual address used by the tests (PML4 slot 256).
pub const TEST_BASE: u64 = 0xFFFF_8000_0000_1000;
/// Pattern written through the fresh mapping.
pub const MARKER: u64 = 0x5255_5354_4F53_0A33; // "RUSTOS\n3"

static NEXT_TEST_PAGE: AtomicU64 = AtomicU64::new(0);

fn next_test_address() -> u64 {
    TEST_BASE + NEXT_TEST_PAGE.fetch_add(1, Ordering::SeqCst) * PAGE_SIZE
}

/// Run the complete map/read/unmap/#PF proof. Prints one line per check and
/// returns whether every check passed.
pub fn run(space: &mut AddressSpace<&mut FrameAllocator<'static>>) -> bool {
    let virt = next_test_address();
    let Some(phys) = space.frames_mut().alloc() else {
        kprintln!("PAGING TEST: FAILED (frame allocator exhausted)");
        return false;
    };

    if let Err(error) = space.map_page(virt, phys, PageFlags::WRITABLE | PageFlags::NO_EXECUTE) {
        kprintln!("PAGING TEST: FAILED (map {:#x}: {})", virt, error);
        let _ = space.frames_mut().free(phys);
        return false;
    }
    match space.translate_full(virt) {
        Some(translation)
            if translation.phys == phys
                && translation.flags.contains(PageFlags::WRITABLE)
                && translation.flags.contains(PageFlags::NO_EXECUTE) => {}
        other => {
            kprintln!("PAGING TEST: FAILED (translation {:?})", other);
            let _ = space.frames_mut().free(phys);
            return false;
        }
    }
    kprintln!(
        "PAGING: mapped {:#x} -> {:#x} (writable, no-execute)",
        virt,
        phys
    );

    // SAFETY: `virt` is mapped writable in the active address space.
    let read_back = unsafe {
        (virt as *mut u64).write_volatile(MARKER);
        (virt as *const u64).read_volatile()
    };
    // SAFETY: `phys` is identity mapped and owned by this test.
    let physical = unsafe { (phys as *const u64).read_volatile() };
    if read_back != MARKER || physical != MARKER {
        kprintln!(
            "PAGING TEST: FAILED (marker {:#x}, read {:#x}, physical {:#x})",
            MARKER,
            read_back,
            physical
        );
        return false;
    }
    kprintln!(
        "PAGING: marker {:#x} verified through the mapping (physical view agrees)",
        read_back
    );

    let unmapped = match space.unmap_page(virt) {
        Ok(frame) => frame,
        Err(error) => {
            kprintln!("PAGING TEST: FAILED (unmap: {})", error);
            return false;
        }
    };
    // SAFETY: ring 0, canonical address; the mapping was just removed.
    unsafe { arch::invlpg(virt) };
    if unmapped != phys || space.translate(virt).is_some() {
        kprintln!(
            "PAGING TEST: FAILED (unmap returned {:#x}, expected {:#x})",
            unmapped,
            phys
        );
        return false;
    }
    kprintln!("PAGING: unmapped {:#x}, translation reports unmapped", virt);

    let fault = pf_test::expect_fault(virt);
    let _ = space.frames_mut().free(phys);
    match fault {
        Some(evidence)
            if evidence.cr2 == virt
                && evidence.error_code & 1 == 0
                && evidence.resume_rip != 0 =>
        {
            kprintln!(
                "PAGING: access to {:#x} raised #PF (error {:#x}, CR2 {:#x}), handler resumed at {:#x}",
                virt,
                evidence.error_code,
                evidence.cr2,
                evidence.resume_rip
            );
        }
        other => {
            kprintln!("PAGING TEST: FAILED (expected #PF, got {:?})", other);
            return false;
        }
    }

    kprintln!("PAGING TEST: OK");
    true
}
