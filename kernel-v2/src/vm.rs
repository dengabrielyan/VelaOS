//! Kernel virtual memory: builds the kernel's **own** 4-level page tables
//! from the firmware memory map and switches CR3 to them.
//!
//! Paging itself is ported from `outputs/rustos/mm` (see `src/paging.rs`).
//! The strategy is the one `rustos-mm`'s UEFI selftest proved: identity map
//! *every* firmware descriptor (conventional RAM, loader code/data, the boot
//! stack, ACPI, runtime services, MMIO, ...) so that the code, stack, data,
//! page tables and heap stay reachable across the CR3 switch. Descriptors are
//! mapped with 2 MiB pages where possible, so the table cost stays small.
//!
//! The kernel only ever touches port-I/O devices after boot (COM1, PIC, PIT,
//! ACPI PM), so the identity map only has to preserve what runtime code and
//! data need, not drive any device through MMIO.

use crate::frame::FrameAllocator;
use crate::paging::{AddressSpace, PAGE_SIZE};
use crate::{BootInfo, kprintln, memmap, paging, port};

/// The kernel address space plus facts worth printing later.
pub struct KernelSpace<'a> {
    /// The active address space (owns its page tables).
    pub space: AddressSpace<&'a mut FrameAllocator<'static>>,
    /// Descriptors identity mapped.
    pub descriptors: usize,
    /// Sum of descriptor sizes (overlaps counted per descriptor).
    pub descriptor_bytes: u64,
    /// Descriptors skipped because they are not canonical for 4-level paging.
    pub skipped: usize,
    /// CR3 before the switch (the firmware's).
    pub old_cr3: u64,
    /// CR3 after the switch (our PML4).
    pub new_cr3: u64,
}

/// Build a fresh address space that identity maps the whole firmware memory
/// map, and switch CR3 to it.
///
/// Returns `None` (after printing the reason) if a table cannot be allocated
/// or the map cannot be mapped. On success the kernel is running on its own
/// page tables.
pub fn init<'a>(
    boot_info: &BootInfo,
    frames: &'a mut FrameAllocator<'static>,
) -> Option<KernelSpace<'a>> {
    let map = unsafe {
        core::slice::from_raw_parts(boot_info.memory_map, boot_info.memory_map_len)
    };

    let mut space = match AddressSpace::new(frames) {
        Ok(space) => space,
        Err(err) => {
            kprintln!("PAGING: cannot create address space: {}", err);
            return None;
        }
    };

    let mut descriptors = 0usize;
    let mut descriptor_bytes = 0u64;
    let mut skipped = 0usize;
    for descriptor in memmap::Descriptors::new(map, boot_info.descriptor_size) {
        let Some(len) = descriptor.number_of_pages.checked_mul(memmap::UEFI_PAGE_SIZE) else {
            continue;
        };
        if len == 0 {
            continue;
        }
        let Some(raw_end) = descriptor.physical_start.checked_add(len) else {
            continue;
        };
        // Round outwards: a descriptor that is not page aligned must not be
        // mapped partially.
        let start = descriptor.physical_start & !(PAGE_SIZE - 1);
        let end = raw_end.saturating_add(PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        if !paging::is_canonical(start) || !paging::is_canonical(end.saturating_sub(1)) {
            skipped += 1;
            continue;
        }
        if let Err(err) = space.identity_map_range(
            start,
            end - start,
            paging::PageFlags::WRITABLE,
        ) {
            kprintln!(
                "PAGING: identity map {:#x}..{:#x} failed: {}",
                start,
                end,
                err
            );
            return None;
        }
        // High descriptors are the 64-bit PCI MMIO windows; print them once
        // so the identity map's reach is visible in the serial log.
        if start >= 0x1_0000_0000 {
            kprintln!(
                "PAGING: high identity range {:#x}..{:#x} (UEFI type {})",
                start,
                end,
                descriptor.type_
            );
        }
        descriptors += 1;
        descriptor_bytes += len;
    }

    let old_cr3 = port::read_cr3();
    let new_cr3 = space.pml4_phys();
    // SAFETY: every firmware descriptor (code, stack, data, page tables,
    // heap) is identity mapped in `space`; ring 0.
    unsafe { port::write_cr3(new_cr3) };

    Some(KernelSpace { space, descriptors, descriptor_bytes, skipped, old_cr3, new_cr3 })
}
