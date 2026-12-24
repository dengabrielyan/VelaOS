// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Optional absolute pointer. The active kernel CR3 may omit PCI BARs.
//! Map each capability before access. The DMA ring stays in kernel memory.
use core::cell::RefCell;
use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::paging::{AddressSpace, PAGE_SIZE, PageFlags};
use rustos_virtio_input::{DMA_REGION_SIZE, DmaRegion, Error, MmioMapper, VirtioInput};

#[repr(align(4096))]
struct Dma([u8; DMA_REGION_SIZE]);
static mut DMA: Dma = Dma([0; DMA_REGION_SIZE]);

struct Bars<'a, 'b>(RefCell<&'a mut AddressSpace<&'b mut FrameAllocator<'static>>>);

impl MmioMapper for Bars<'_, '_> {
    unsafe fn map_mmio(&self, phys: u64, length: u32) -> Result<*mut u8, Error> {
        if phys == 0 || length == 0 || length > 1024 * 1024 {
            return Err(Error::MmioMapping);
        }
        let start = phys & !(PAGE_SIZE - 1);
        let end = phys
            .checked_add(u64::from(length) + PAGE_SIZE - 1)
            .ok_or(Error::MmioMapping)?
            & !(PAGE_SIZE - 1);
        let mut space = self.0.borrow_mut();
        let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
        let changed = space
            .remap_identity_range(start, end - start, flags)
            .map_err(|_| Error::MmioMapping)?;
        if changed {
            // SAFETY: the boot identity map covers this code and stack; the
            // virtio BAR is mapped during device probe before AP poll jobs
            // run, and a CR3 reload drops any stale WB/huge translation.
            unsafe { crate::arch::write_cr3(crate::arch::read_cr3()) };
        }
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            if space.translate(page) != Some(page) {
                return Err(Error::MmioMapping);
            }
        }
        Ok(phys as *mut u8)
    }
}

/// Called once at desktop startup, before the foreground input loop.
pub fn probe(
    space: &mut AddressSpace<&mut FrameAllocator<'static>>,
    width: u32,
    height: u32,
) -> Result<Option<VirtioInput>, Error> {
    // SAFETY: the static image has a permanent identity mapping. This ring is
    // used by exactly one device and never borrowed by the rest of the OS.
    let region = unsafe {
        let base = core::ptr::addr_of_mut!(DMA.0).cast::<u8>();
        DmaRegion::new(base, base as u64, DMA_REGION_SIZE)
    };
    VirtioInput::probe(&Bars(RefCell::new(space)), width, height, 128, region)
}

/// Called once, before the GUI event loop starts.
pub fn disk(
    space: &mut AddressSpace<&mut FrameAllocator<'static>>,
) -> Result<Option<rustos_data_disk::DataDisk>, rustos_data_disk::Error> {
    static mut RING: rustos_data_disk::Dma = rustos_data_disk::Dma::new();
    // SAFETY: unique ring, kept alive and identity mapped until shutdown.
    rustos_data_disk::probe(&Bars(RefCell::new(space)), unsafe {
        &mut *core::ptr::addr_of_mut!(RING)
    })
}
