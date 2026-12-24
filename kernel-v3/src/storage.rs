// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! AHCI + FAT32 bring-up for the kernel shell.
//!
//! Runs after `ExitBootServices` and after the CR3 switch: the AHCI ABAR is
//! identity mapped in the kernel's own page tables and the driver's DMA
//! memory is a static, 4 KiB-aligned buffer in the kernel image (identity
//! mapped like the rest of the kernel).
//!
//! One volume is mounted for the kernel's lifetime; every implemented AHCI
//! port is probed in order and the first FAT32 volume wins (in the QEMU
//! verification image that is port 0, the boot ESP).

use core::ptr::addr_of_mut;

use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::fs_shell::FsShell;
use rustos_kernel_v3::paging::{AddressSpace, PageFlags};
use rustos_storage::ahci::{Ahci, Dma};
use rustos_storage::fat32::Fat32;
use rustos_storage::pci::{enable_memory_and_bus_master, find_ahci};
use rustos_vfs::Vfs;

/// HBA register window (AHCI ABAR is 8 KiB: 32 ports x 0x80 plus the global
/// registers).
const ABAR_WINDOW: u64 = 0x2000;

/// AHCI DMA memory: static so it never moves, 4 KiB aligned by `Dma`.
static mut DMA: Dma = Dma::new();

/// Probe the AHCI controller and mount the first FAT32 volume found.
///
/// Never panics: a machine without a disk (or without FAT32) gets a shell
/// whose `dir`/`cd`/`type` report that no volume is mounted.
pub fn mount(space: &mut AddressSpace<&mut FrameAllocator<'static>>) -> FsShell<Ahci<'static>> {
    let Some(controller) = find_ahci() else {
        kprintln!("VFS: no AHCI controller; dir/cd/type need a FAT32 disk");
        return FsShell::without_volume();
    };
    let command = enable_memory_and_bus_master(controller.address);
    kprintln!(
        "VFS: AHCI {:02x}:{:02x}.{} ABAR {:#x} (PCI command {:#06x}, memory + bus master)",
        controller.address.bus,
        controller.address.device,
        controller.address.function,
        controller.abar,
        command
    );

    // The ABAR is MMIO: identity map its 8 KiB window in our page tables
    // before the driver touches a single register.
    let abar_base = controller.abar & !(ABAR_WINDOW - 1);
    let abar_flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
    let abar_changed = match space.remap_identity_range(abar_base, ABAR_WINDOW, abar_flags) {
        Ok(changed) => changed,
        Err(error) => {
            kprintln!(
                "VFS: cannot identity map AHCI ABAR {:#x}: {}",
                abar_base,
                error
            );
            return FsShell::without_volume();
        }
    };
    if abar_changed {
        // SAFETY: this boot path runs after the CR3 switch with interrupts
        // disabled; reloading the current CR3 drops any stale WB/huge
        // translation before AHCI touches MMIO.
        unsafe { crate::arch::write_cr3(crate::arch::read_cr3()) };
    }

    // SAFETY: single-threaded boot; the static DMA area lives forever and
    // nothing else borrows it. It is identity mapped with the kernel image.
    let dma = unsafe { &mut *addr_of_mut!(DMA) };
    let mut ahci = match Ahci::new(controller.abar, dma) {
        Ok(ahci) => ahci,
        Err(error) => {
            kprintln!("VFS: AHCI init failed: {}", error);
            return FsShell::without_volume();
        }
    };
    kprintln!(
        "VFS: AHCI CAP {:#010x} VS {:#010x} ports implemented {:#010x}",
        ahci.cap(),
        ahci.version(),
        ahci.ports_implemented()
    );

    let implemented = ahci.ports_implemented();
    for port in 0..32u8 {
        if implemented & (1 << port) == 0 {
            continue;
        }
        match ahci.open_port(port) {
            Ok(info) => kprintln!(
                "VFS: port {}: \"{}\" {} sectors x {} bytes",
                port,
                info.model(),
                info.capacity_sectors,
                info.sector_size
            ),
            Err(error) => {
                kprintln!("VFS: port {}: {}", port, error);
                continue;
            }
        }
        // Probe without consuming the driver: the FAT32 parser borrows it.
        if Fat32::new(&mut ahci).is_err() {
            kprintln!("VFS: port {}: no FAT32 volume", port);
            continue;
        }
        match Vfs::mount(ahci) {
            Ok(vfs) => {
                kprintln!(
                    "VFS: mounted \"{}\" on port {} ({} clusters of {} bytes), cwd {}",
                    vfs.volume_label(),
                    port,
                    vfs.cluster_count(),
                    vfs.cluster_size(),
                    vfs.cwd()
                );
                return FsShell::new(vfs);
            }
            Err(error) => {
                kprintln!("VFS: port {}: mount failed: {}", port, error);
                return FsShell::without_volume();
            }
        }
    }
    kprintln!("VFS: no FAT32 volume on any AHCI port");
    FsShell::without_volume()
}
