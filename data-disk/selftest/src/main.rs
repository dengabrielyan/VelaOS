//! Standalone UEFI smoke test for `rustos-data-disk`.
//!
//! QEMU supplies one wrong-size modern virtio-blk disk, one 8 MiB disk with a
//! wrong magic, and the dedicated 8 MiB `RUSTHOME` image (snapshot=on).  The
//! app proves discovery selects only the validated disk, protects LBA 0,
//! handles invalid arguments, transfers the first/last sectors through queue
//! wrap, flushes, and exits via ACPI poweroff.

#![no_std]
#![no_main]

mod io;
mod uefi;

use core::panic::PanicInfo;
use core::ptr::addr_of_mut;

use rustos_data_disk::{probe, DataDisk, Dma, Error};
use rustos_virtio_input::IdentityMmio;
use uefi::{
    BootServices, Handle, MemoryDescriptor, Status, SystemTable, EFI_ABORTED,
    EFI_BUFFER_TOO_SMALL, EFI_SUCCESS,
};

macro_rules! logln {
    () => {
        io::write_str("\n")
    };
    ($($arg:tt)*) => {{
        io::write_fmt(format_args!($($arg)*));
        io::write_str("\n");
    }};
}

const SECTOR_SIZE: usize = 512;
const EXPECTED_CAPACITY: u64 = 16_384;
const MMAP_BUFFER_SIZE: usize = 64 * 1024;

static mut DMA: Dma = Dma::new();

#[repr(C, align(8))]
struct MmapBuffer([u8; MMAP_BUFFER_SIZE]);

static mut MMAP_BUFFER: MmapBuffer = MmapBuffer([0; MMAP_BUFFER_SIZE]);

fn exit_boot_services(boot: &BootServices, image: Handle) -> Result<(), Status> {
    let mut size: usize = MMAP_BUFFER_SIZE;
    let mut key: usize = 0;
    let mut descriptor_size: usize = 0;
    let mut descriptor_version: u32 = 0;
    let buffer = unsafe { addr_of_mut!(MMAP_BUFFER.0) as *mut MemoryDescriptor };
    for _ in 0..8 {
        let status = (boot.get_memory_map)(
            &mut size,
            buffer,
            &mut key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status == EFI_BUFFER_TOO_SMALL {
            return Err(status);
        }
        if status != EFI_SUCCESS {
            return Err(status);
        }
        let status = (boot.exit_boot_services)(image, key);
        if status == EFI_SUCCESS {
            return Ok(());
        }
        size = MMAP_BUFFER_SIZE;
    }
    Err(EFI_ABORTED)
}

fn shutdown() -> ! {
    io::cli();
    // q35 ACPI PM1a_CNT: SLP_TYP=5, SLP_EN=1.
    unsafe { io::outw(0x604, 0x2000) };
    loop {
        // SAFETY: ring-0 halt loop if ACPI poweroff is unavailable.
        unsafe {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    logln!("[data-disk-selftest] PANIC: {}", info);
    logln!("DATA DISK SELFTEST FAILED (panic)");
    shutdown()
}

fn initialized_byte(index: usize) -> u8 {
    ((index.wrapping_mul(13).wrapping_add(7)) & 0xFF) as u8
}

fn check_initial_lba(lba: u64, sector: &[u8; SECTOR_SIZE]) -> bool {
    let base = (lba as usize) * SECTOR_SIZE;
    for (offset, byte) in sector.iter().enumerate() {
        let index = base + offset;
        let expected = if index < 8 {
            *b"RUSTHOME".get(index).unwrap()
        } else {
            initialized_byte(index)
        };
        if *byte != expected {
            return false;
        }
    }
    true
}

fn fill_pattern(sector: &mut [u8; SECTOR_SIZE], seed: u8) {
    for (index, byte) in sector.iter_mut().enumerate() {
        *byte = seed
            .wrapping_add((index as u8).wrapping_mul(29))
            .wrapping_add((index >> 8) as u8);
    }
}

fn bytes_equal(a: &[u8; SECTOR_SIZE], b: &[u8; SECTOR_SIZE]) -> bool {
    let mut i = 0usize;
    while i < SECTOR_SIZE {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn run_checks(disk: &mut DataDisk) -> bool {
    let mut all_ok = true;

    let capacity_ok = disk.capacity() == EXPECTED_CAPACITY;
    all_ok &= capacity_ok;

    let mut lba0 = [0u8; SECTOR_SIZE];
    let lba0_read = disk.read(0, &mut lba0).is_ok();
    let lba0_valid = lba0_read && check_initial_lba(0, &lba0);
    all_ok &= lba0_valid;

    let mut initial_lba2 = [0u8; SECTOR_SIZE];
    let initial_read_ok = disk.read(2, &mut initial_lba2).is_ok();
    let initial_pattern_ok = initial_read_ok && check_initial_lba(2, &initial_lba2);
    all_ok &= initial_pattern_ok;

    let empty: [u8; 0] = [];
    let short = [0u8; SECTOR_SIZE - 1];
    let mut long = [0u8; SECTOR_SIZE + 1];
    let mut scratch = [0u8; SECTOR_SIZE];
    let invalid_sizes_ok = matches!(
        disk.read(1, &mut scratch[..0]),
        Err(Error::InvalidBufferSize)
    ) && matches!(
        disk.read(1, &mut scratch[..SECTOR_SIZE - 1]),
        Err(Error::InvalidBufferSize)
    ) && matches!(
        disk.read(1, &mut long),
        Err(Error::InvalidBufferSize)
    ) && matches!(
        disk.write(1, &empty),
        Err(Error::InvalidBufferSize)
    ) && matches!(
        disk.write(1, &short),
        Err(Error::InvalidBufferSize)
    ) && matches!(
        disk.write(1, &long),
        Err(Error::InvalidBufferSize)
    );
    all_ok &= invalid_sizes_ok;

    let mut forbidden_pattern = [0xA5u8; SECTOR_SIZE];
    fill_pattern(&mut forbidden_pattern, 0x33);
    let lba0_rejected = matches!(
        disk.write(0, &forbidden_pattern),
        Err(Error::WriteToReservedSector)
    );
    let mut lba0_after = [0u8; SECTOR_SIZE];
    let lba0_unchanged = lba0_rejected
        && disk.read(0, &mut lba0_after).is_ok()
        && bytes_equal(&lba0, &lba0_after);
    all_ok &= lba0_unchanged;

    let out_of_range_ok = matches!(
        disk.read(EXPECTED_CAPACITY, &mut scratch),
        Err(Error::OutOfRange)
    ) && matches!(
        disk.write(EXPECTED_CAPACITY, &forbidden_pattern),
        Err(Error::OutOfRange)
    ) && matches!(
        disk.write(u64::MAX, &forbidden_pattern),
        Err(Error::OutOfRange)
    );
    all_ok &= out_of_range_ok;

    let mut pattern_a = [0u8; SECTOR_SIZE];
    let mut pattern_b = [0u8; SECTOR_SIZE];
    let mut readback = [0u8; SECTOR_SIZE];
    fill_pattern(&mut pattern_a, 0x19);
    fill_pattern(&mut pattern_b, 0xE3);
    let overwrite_ok = disk.write(1, &pattern_a).is_ok()
        && disk.read(1, &mut readback).is_ok()
        && bytes_equal(&pattern_a, &readback)
        && disk.write(1, &pattern_b).is_ok()
        && disk.read(1, &mut readback).is_ok()
        && bytes_equal(&pattern_b, &readback);
    all_ok &= overwrite_ok;

    let last_lba = EXPECTED_CAPACITY - 1;
    let last_sector_ok = disk.write(last_lba, &pattern_a).is_ok()
        && disk.read(last_lba, &mut readback).is_ok()
        && bytes_equal(&pattern_a, &readback);
    all_ok &= last_sector_ok;

    let mut queue_wrap_ok = true;
    let mut round = 0u16;
    // 160 write+read rounds = 320 requests: several ring wraps and rotation
    // through every complete descriptor chain, including the former failure
    // at device request 130.
    while round < 160 {
        let mut seed_sector = [0u8; SECTOR_SIZE];
        fill_pattern(&mut seed_sector, round as u8);
        if disk.write(3, &seed_sector).is_err()
            || disk.read(3, &mut readback).is_err()
            || !bytes_equal(&seed_sector, &readback)
        {
            queue_wrap_ok = false;
            break;
        }
        round += 1;
    }
    all_ok &= queue_wrap_ok;

    let flush_ok = disk.flush().is_ok();
    all_ok &= flush_ok;

    let post_flush_ok = disk.read(1, &mut readback).is_ok()
        && bytes_equal(&pattern_b, &readback)
        && disk.read(last_lba, &mut readback).is_ok()
        && bytes_equal(&pattern_a, &readback)
        && disk.read(0, &mut lba0_after).is_ok()
        && bytes_equal(&lba0, &lba0_after);
    all_ok &= post_flush_ok;

    logln!(
        "[data-disk] checks capacity={} magic={} initial_read={} invalid_sizes={} lba0_ro={} range={} overwrite={} last={} wrap320={} flush={} post_flush={}",
        capacity_ok,
        lba0_valid,
        initial_pattern_ok,
        invalid_sizes_ok,
        lba0_unchanged,
        out_of_range_ok,
        overwrite_ok,
        last_sector_ok,
        queue_wrap_ok,
        flush_ok,
        post_flush_ok
    );
    all_ok
}

#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    io::serial_init();
    logln!("[data-disk-selftest] begin");

    if system_table.is_null() {
        logln!("DATA DISK SELFTEST FAILED (null system table)");
        shutdown();
    }
    let table = unsafe { &*system_table };
    if table.boot_services.is_null() {
        logln!("DATA DISK SELFTEST FAILED (null boot services)");
        shutdown();
    }
    let boot = unsafe { &*table.boot_services };
    let _ = (boot.set_watchdog_timer)(0, 0, 0, core::ptr::null_mut());

    if let Err(status) = exit_boot_services(boot, image) {
        logln!(
            "DATA DISK SELFTEST FAILED (ExitBootServices {:#x})",
            status
        );
        shutdown();
    }
    io::cli();
    logln!("[data-disk-selftest] ExitBootServices ok");

    let dma_ptr = addr_of_mut!(DMA);
    let dma: &'static mut Dma = unsafe { &mut *dma_ptr };
    logln!(
        "[data-disk-selftest] dma virt={:#x} phys={:#x} size={} align={}",
        dma as *mut Dma as usize,
        dma as *mut Dma as usize as u64,
        core::mem::size_of::<Dma>(),
        core::mem::align_of::<Dma>()
    );

    let mapper = IdentityMmio;
    let mut disk = match probe(&mapper, dma) {
        Ok(Some(disk)) => disk,
        Ok(None) => {
            logln!("[data-disk] PROBE: no validated RUSTHOME disk");
            logln!("DATA DISK SELFTEST FAILED (no disk)");
            shutdown();
        }
        Err(error) => {
            logln!("[data-disk] PROBE ERROR: {} ({:?})", error, error);
            logln!("DATA DISK SELFTEST FAILED (probe)");
            shutdown();
        }
    };
    logln!(
        "[data-disk] READY capacity={} sector_size={}",
        disk.capacity(),
        SECTOR_SIZE
    );

    let ok = run_checks(&mut disk);
    drop(disk);
    logln!("[data-disk] dropped (device reset, PCI command restored)");

    if ok {
        logln!("DATA DISK SELFTEST OK");
    } else {
        logln!("DATA DISK SELFTEST FAILED (checks)");
    }
    shutdown()
}
