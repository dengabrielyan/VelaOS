// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Kernel adapter for the polling e1000 Ethernet driver.
//!
//! `init` must run after the kernel CR3 switch and before the network stack
//! starts polling.  The BAR is identity mapped on demand in the kernel's own
//! page tables; the static DMA workspace and driver remain alive for the
//! lifetime of the kernel.  The exported `receive`/`transmit`/`link` calls are
//! the single-threaded seam consumed by the network stack.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};

use rustos_console::serial_println;
use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::paging::{AddressSpace, PAGE_SIZE, PageFlags};
use rustos_net_device::{
    BarMapper, Dma, DriverStats, Error, FrameDevice, LinkState, MAX_FRAME_LEN, NetDevice,
};

struct Bars<'a, 'b>(RefCell<&'a mut AddressSpace<&'b mut FrameAllocator<'static>>>);

impl BarMapper for Bars<'_, '_> {
    unsafe fn map_bar(&self, phys: u64, length: u32) -> Result<*mut u8, Error> {
        if phys == 0 || length == 0 || length > 1024 * 1024 {
            return Err(Error::MmioMapping);
        }
        let start = phys & !(PAGE_SIZE - 1);
        let end = phys
            .checked_add(u64::from(length) + PAGE_SIZE - 1)
            .ok_or(Error::MmioMapping)?
            & !(PAGE_SIZE - 1);
        if start < PAGE_SIZE || end <= start || end > usize::MAX as u64 {
            return Err(Error::MmioMapping);
        }
        let mut space = self.0.borrow_mut();
        let flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
        let changed = space
            .remap_identity_range(start, end - start, flags)
            .map_err(|_| Error::MmioMapping)?;
        if changed {
            // SAFETY: the boot identity map covers this code and stack; the
            // BAR is mapped before the NIC is exposed to AP workers, and a
            // CR3 reload invalidates any stale WB/huge translation here.
            unsafe { crate::arch::write_cr3(crate::arch::read_cr3()) };
        }
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            if space.translate(page) != Some(page) {
                return Err(Error::MmioMapping);
            }
        }
        Ok(phys as usize as *mut u8)
    }
}

static mut DEVICE: Option<NetDevice> = None;
static mut NET_DMA: Dma = Dma::new();
static PROBED: AtomicBool = AtomicBool::new(false);

fn with_device<R>(f: impl FnOnce(&mut NetDevice) -> R) -> Option<R> {
    // SAFETY: the kernel adapter is called only from the single GUI/service
    // thread; no reference escapes the closure.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(DEVICE);
        slot.as_mut().map(f)
    }
}

/// Probe the supported e1000 NIC once.  A missing or failed NIC never blocks
/// boot: it logs a diagnostic and returns `false`.
pub fn init(space: &mut AddressSpace<&mut FrameAllocator<'static>>) -> bool {
    if PROBED.swap(true, Ordering::AcqRel) {
        return is_available();
    }
    // SAFETY: init runs once on the main kernel thread after the CR3 switch;
    // the DMA workspace is static, identity mapped and never freed.
    let dma = unsafe { &mut *core::ptr::addr_of_mut!(NET_DMA) };
    let mapper = Bars(RefCell::new(space));
    match NetDevice::probe(&mapper, dma) {
        Ok(Some(device)) => {
            let mac = device.mac();
            let link = device.link();
            // SAFETY: single-threaded boot/init path; no device reference has
            // escaped yet.
            unsafe {
                core::ptr::write(core::ptr::addr_of_mut!(DEVICE), Some(device));
            }
            serial_println!(
                "[net] READY driver=e1000 mac={} link={} max_frame={}",
                mac,
                match link {
                    LinkState::Up => "up",
                    LinkState::Down => "down",
                },
                MAX_FRAME_LEN
            );
            true
        }
        Ok(None) => {
            serial_println!("[net] NIC none (supported e1000 not present)");
            false
        }
        Err(error) => {
            serial_println!(
                "[net] NIC probe failed: {} ({:?}); continuing without network",
                error,
                error
            );
            false
        }
    }
}

pub fn is_available() -> bool {
    with_device(|_| ()).is_some()
}

pub fn mac() -> Option<[u8; 6]> {
    with_device(|device| device.mac().octets())
}

pub fn link() -> LinkState {
    with_device(|device| device.link()).unwrap_or(LinkState::Down)
}

/// Non-blocking receive of one complete Ethernet II frame without FCS.
pub fn receive(frame: &mut [u8]) -> Result<Option<usize>, Error> {
    with_device(|device| device.receive(frame)).unwrap_or(Err(Error::NoDevice))
}

/// Send one complete Ethernet II frame without FCS.  Hardware completion is
/// bounded by the driver timeout; a down link is rejected immediately.
pub fn transmit(frame: &[u8]) -> Result<(), Error> {
    with_device(|device| device.transmit(frame)).unwrap_or(Err(Error::NoDevice))
}

#[allow(dead_code)]
pub fn stats() -> DriverStats {
    with_device(|device| device.stats()).unwrap_or_default()
}
