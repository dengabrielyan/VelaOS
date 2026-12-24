//! RustOS storage self-test.
//!
//! A UEFI application that hands control to the storage stack after
//! `ExitBootServices`:
//!
//! 1. scan PCI for the AHCI controller, enable memory decoding + bus mastering;
//! 2. bring up the HBA, walk every implemented port, IDENTIFY each SATA drive;
//! 3. mount FAT32 on each disk and pick the one carrying `SENTINEL.TXT`;
//! 4. list its root and `EFI/RustOS`, read `EFI/RustOS/kernel.efi`, print its
//!    size and FNV-1a 64 checksum and compare with the value passed at build
//!    time through `RUSTOS_STORAGE_EXPECTED_FNV`;
//! 5. print `STORAGE SELFTEST OK` and power off through ACPI S5 (q35
//!    `PM1a_CNT` at 0x604), with a `hlt` fallback.

#![no_std]
#![no_main]

mod serial;
mod uefi;

use core::panic::PanicInfo;

use rustos_storage::ahci::{det_name, signature_name, Ahci, Dma};
use rustos_storage::fat32::{DirEntry, Fat32};
use rustos_storage::fnv::fnv1a64;
use rustos_storage::pci::{enable_memory_and_bus_master, scan_ahci, AhciController, PciAddress};
use rustos_storage::port::{delay_cycles, outw};

use uefi::{
    BootServices, EfiHandle, EfiStatus, MemoryDescriptor, SystemTable, EFI_BUFFER_TOO_SMALL,
    EFI_SUCCESS, SYSTEM_TABLE_SIGNATURE,
};

/// Space for the firmware memory map; OVMF needs a few KiB.
const MEMORY_MAP_CAPACITY: usize = 64 * 1024;

#[repr(C, align(8))]
struct MemoryMapBuffer([u8; MEMORY_MAP_CAPACITY]);

static mut MEMORY_MAP_BUFFER: MemoryMapBuffer = MemoryMapBuffer([0; MEMORY_MAP_CAPACITY]);
/// DMA areas for the AHCI controller. Static so they never move.
static mut DMA: Dma = Dma::new();
/// Buffer for the file read back through FAT32 (the marker is small).
static mut FILE_BUFFER: [u8; 64 * 1024] = [0; 64 * 1024];

const TEST_VOLUME_SENTINEL: &str = "SENTINEL.TXT";
const TEST_MARKER: &str = "EFI/RustOS/kernel.efi";
/// FNV-1a 64 of the marker file, injected by run.sh at build time.
const EXPECTED_FNV: Option<&str> = option_env!("RUSTOS_STORAGE_EXPECTED_FNV");

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("PANIC: {}", info);
    poweroff();
}

/// Parse the expected checksum: decimal, or hexadecimal with a 0x prefix.
fn parse_checksum(text: &str) -> Option<u64> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse::<u64>().ok(),
    }
}

/// Leave boot services, refreshing the memory map when the firmware rejects
/// the map key (firmware may have changed the map in between).
fn exit_boot_services(bs: &BootServices, image_handle: EfiHandle) -> bool {
    let map = core::ptr::addr_of_mut!(MEMORY_MAP_BUFFER) as *mut MemoryDescriptor;
    let mut size;
    let mut map_key = 0usize;
    let mut descriptor_size = 0usize;
    let mut descriptor_version = 0u32;

    for attempt in 1..=8 {
        size = MEMORY_MAP_CAPACITY;
        let status = (bs.get_memory_map)(
            &mut size,
            map,
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status == EFI_BUFFER_TOO_SMALL {
            kprintln!(
                "UEFI: memory map needs {} bytes, buffer is {}",
                size,
                MEMORY_MAP_CAPACITY
            );
            return false;
        }
        if status != EFI_SUCCESS {
            kprintln!("UEFI: GetMemoryMap failed: {:#x}", status);
            return false;
        }
        kprintln!(
            "UEFI: memory map {} bytes, {} descriptor(s) of {} bytes, version {}",
            size,
            size / descriptor_size.max(1),
            descriptor_size,
            descriptor_version
        );
        let status = (bs.exit_boot_services)(image_handle, map_key);
        if status == EFI_SUCCESS {
            kprintln!("UEFI: ExitBootServices succeeded (attempt {})", attempt);
            return true;
        }
        kprintln!(
            "UEFI: ExitBootServices failed: {:#x} (attempt {}), refreshing the map",
            status,
            attempt
        );
    }
    kprintln!("UEFI: could not exit boot services");
    false
}

/// Print one directory entry.
fn print_entry(prefix: &str, entry: &DirEntry) {
    if entry.is_dir() {
        kprintln!(
            "{}<DIR>  {:<24} cluster {}",
            prefix,
            entry.name(),
            entry.first_cluster
        );
    } else {
        kprintln!(
            "{}FILE   {:<24} {:>8} bytes  cluster {}",
            prefix,
            entry.name(),
            entry.size,
            entry.first_cluster
        );
    }
}

/// Mount FAT32 on the active port and, if it is the test volume, verify it.
///
/// `None` means "not the test volume" (wrong disk, or no FAT32); `Some(ok)`
/// means the sentinel was found and the checks passed or failed.
fn check_disk(ahci: &mut Ahci<'_>) -> Option<bool> {
    let port = ahci.active_port().unwrap_or(0xFF);

    // Say what the boot sector claims before trying to mount: QEMU's small
    // vvfat ESP is FAT16, and that is worth showing instead of a bare error.
    let sector_size = ahci.sector_size() as usize;
    let mut boot = [0u8; 4096];
    if ahci.read_sectors(0, 1, &mut boot[..sector_size]).is_ok()
        && boot[510] == 0x55
        && boot[511] == 0xAA
    {
        let fs_type = core::str::from_utf8(&boot[82..90]).unwrap_or("?");
        kprintln!("FAT32: port {}: boot sector type \"{}\"", port, fs_type);
    }

    let mut fat = match Fat32::new(&mut *ahci) {
        Ok(fat) => fat,
        Err(error) => {
            kprintln!("FAT32: port {}: mount failed: {}", port, error);
            if let Some(ahci_error) = ahci.last_error() {
                kprintln!("AHCI: last error: {}", ahci_error);
            }
            return None;
        }
    };

    kprintln!(
        "FAT32: port {}: label \"{}\", partition LBA {}, {} clusters of {} bytes, {} FATs",
        port,
        core::str::from_utf8(fat.volume_label()).unwrap_or("?"),
        fat.partition_lba(),
        fat.cluster_count(),
        fat.bpb().cluster_size(),
        fat.bpb().num_fats
    );

    let sentinel = match fat.lookup(TEST_VOLUME_SENTINEL) {
        Ok(entry) => entry,
        Err(_) => {
            kprintln!(
                "FAT32: no {} on this volume - not the test disk",
                TEST_VOLUME_SENTINEL
            );
            return None;
        }
    };
    kprintln!(
        "FAT32: found sentinel {} ({} bytes, first cluster {})",
        sentinel.name(),
        sentinel.size,
        sentinel.first_cluster
    );

    let mut ok = true;

    // The sentinel content identifies the disk; verify it exactly.
    let mut sentinel_data = [0u8; 64];
    match fat.read_entry(&sentinel, &mut sentinel_data) {
        Ok(size) if &sentinel_data[..size] == b"RUSTOS-STORAGE-TEST-DISK v1\n" => {
            kprintln!("FAT32: sentinel content verified ({} bytes)", size)
        }
        Ok(size) => {
            kprintln!("FAT32: sentinel content MISMATCH ({} bytes)", size);
            ok = false;
        }
        Err(error) => {
            kprintln!("FAT32: sentinel read failed: {}", error);
            ok = false;
        }
    }

    // A small empty file and a multi-cluster file read through AHCI.
    match fat.read_file("EMPTY.BIN", &mut []) {
        Ok(0) => kprintln!("FAT32: EMPTY.BIN: 0 bytes"),
        other => {
            kprintln!("FAT32: EMPTY.BIN: unexpected {:?}", other);
            ok = false;
        }
    }
    let mut nested = [0u8; 5000];
    match fat.read_file("DATA/SUB/NESTED.BIN", &mut nested) {
        Ok(size) if size == 5000 => {
            let valid = nested
                .iter()
                .enumerate()
                .all(|(i, &byte)| byte == ((i * 13 + 5) & 0xFF) as u8);
            kprintln!(
                "FAT32: DATA/SUB/NESTED.BIN: {} bytes, content {}",
                size,
                if valid { "verified" } else { "MISMATCH" }
            );
            ok &= valid;
        }
        Ok(size) => {
            kprintln!("FAT32: DATA/SUB/NESTED.BIN: unexpected size {}", size);
            ok = false;
        }
        Err(error) => {
            kprintln!("FAT32: DATA/SUB/NESTED.BIN read failed: {}", error);
            ok = false;
        }
    }

    kprintln!("FAT32: root directory:");
    match fat.list_dir("/", |entry| print_entry("  ", entry)) {
        Ok(count) => kprintln!("FAT32: {} root entries", count),
        Err(error) => {
            kprintln!("FAT32: root listing failed: {}", error);
            ok = false;
        }
    }

    kprintln!("FAT32: EFI/RustOS directory:");
    match fat.list_dir("EFI/RustOS", |entry| print_entry("  ", entry)) {
        Ok(count) => kprintln!("FAT32: {} entries in EFI/RustOS", count),
        Err(error) => {
            kprintln!("FAT32: EFI/RustOS listing failed: {}", error);
            ok = false;
        }
    }

    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(FILE_BUFFER) };
    match fat.read_file(TEST_MARKER, buffer) {
        Ok(size) => {
            let actual = fnv1a64(&buffer[..size]);
            kprintln!(
                "FAT32: {}: {} bytes, FNV1a64 {:#018x}",
                TEST_MARKER,
                size,
                actual
            );
            match EXPECTED_FNV {
                Some(text) => match parse_checksum(text) {
                    Some(expected) if expected == actual => {
                        kprintln!("FAT32: checksum matches the expected {:#018x}", expected)
                    }
                    Some(expected) => {
                        kprintln!("FAT32: CHECKSUM MISMATCH: expected {:#018x}", expected);
                        ok = false;
                    }
                    None => {
                        kprintln!("FAT32: cannot parse expected checksum {:?}", text);
                        ok = false;
                    }
                },
                None => {
                    kprintln!(
                        "FAT32: no expected checksum at build time \
                         (RUSTOS_STORAGE_EXPECTED_FNV was not set)"
                    );
                    ok = false;
                }
            }
        }
        Err(error) => {
            kprintln!("FAT32: reading {} failed: {}", TEST_MARKER, error);
            ok = false;
        }
    }

    Some(ok)
}

/// The part of the self-test that runs with no firmware services left.
fn storage_test() -> bool {
    let placeholder = AhciController {
        address: PciAddress::new(0, 0, 0),
        vendor_id: 0,
        device_id: 0,
        abar: 0,
    };
    let mut controllers = [placeholder; 4];
    let (found, stored) = scan_ahci(&mut controllers);
    kprintln!(
        "PCI: {} AHCI controller(s) found, {} with a memory BAR",
        found,
        stored
    );
    if stored == 0 {
        kprintln!("PCI: no AHCI controller (class 0x01, subclass 0x06, prog-if 0x01)");
        return false;
    }
    let controller = controllers[0];
    kprintln!(
        "PCI: {:02x}:{:02x}.{} vendor {:04x} device {:04x} ABAR {:#010x}",
        controller.address.bus,
        controller.address.device,
        controller.address.function,
        controller.vendor_id,
        controller.device_id,
        controller.abar
    );
    let command = enable_memory_and_bus_master(controller.address);
    kprintln!(
        "PCI: command register {:#06x} (memory space + bus master)",
        command
    );

    let dma = unsafe { &mut *core::ptr::addr_of_mut!(DMA) };
    let mut ahci = match Ahci::new(controller.abar, dma) {
        Ok(ahci) => ahci,
        Err(error) => {
            kprintln!("AHCI: init failed: {}", error);
            return false;
        }
    };
    kprintln!(
        "AHCI: ABAR {:#x}, CAP {:#010x}, VS {:#010x}, PI {:#010x}",
        ahci.abar(),
        ahci.cap(),
        ahci.version(),
        ahci.ports_implemented()
    );

    for port in 0..32u8 {
        if ahci.ports_implemented() & (1 << port) == 0 {
            continue;
        }
        let status = ahci.port_status(port);
        kprintln!(
            "AHCI: port {}: PxSSTS {:#010x} DET={} ({}), SIG {:#010x} ({}), PxCMD {:#010x}",
            port,
            status.ssts,
            status.det(),
            det_name(status.det()),
            status.sig,
            signature_name(status.sig),
            status.cmd
        );
        if !status.device_present() || !status.is_sata() {
            continue;
        }
        let info = match ahci.open_port(port) {
            Ok(info) => info,
            Err(error) => {
                kprintln!("AHCI: port {}: open failed: {}", port, error);
                continue;
            }
        };
        kprintln!(
            "AHCI: port {}: IDENTIFY: model \"{}\", {} sectors x {} bytes ({} MiB), \
             LBA48={}, NCQ={}",
            port,
            info.model(),
            info.capacity_sectors,
            info.sector_size,
            info.capacity_sectors * info.sector_size as u64 / (1024 * 1024),
            info.lba48,
            info.ncq
        );
        match check_disk(&mut ahci) {
            Some(ok) => return ok,
            None => continue,
        }
    }
    kprintln!(
        "STORAGE: no AHCI disk carried the test sentinel {}",
        TEST_VOLUME_SENTINEL
    );
    false
}

/// ACPI S5 poweroff on q35 (PM1a control at 0x604), with fallbacks and a
/// final `hlt` loop.
fn poweroff() -> ! {
    kprintln!("ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)");
    outw(0x604, 0x2000);
    delay_cycles(100_000_000);
    // Other common locations: older chipsets and QEMU's virt machine.
    outw(0xB004, 0x2000);
    outw(0x4004, 0x2000);
    kprintln!("ACPI: poweroff did not take effect, halting");
    loop {
        // SAFETY: `hlt` with interrupts disabled parks the CPU; any pending
        // wakeup just resumes the loop.
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) }
    }
}

#[no_mangle]
pub extern "efiapi" fn efi_main(
    image_handle: EfiHandle,
    system_table: *mut SystemTable,
) -> EfiStatus {
    serial::init();
    kprintln!();
    kprintln!("============================================================");
    kprintln!("  RustOS storage self-test - PCI + AHCI + FAT32 (read-only)");
    kprintln!("============================================================");

    if system_table.is_null() {
        kprintln!("UEFI: null system table");
        return 1;
    }
    // SAFETY: the firmware passes a valid EFI_SYSTEM_TABLE pointer.
    let table = unsafe { &*system_table };
    if table.hdr.signature != SYSTEM_TABLE_SIGNATURE {
        kprintln!(
            "UEFI: bad system table signature {:#x}",
            table.hdr.signature
        );
        return 1;
    }
    if table.boot_services.is_null() {
        kprintln!("UEFI: no boot services");
        return 1;
    }
    // SAFETY: non-null and valid until ExitBootServices.
    let bs = unsafe { &*table.boot_services };
    let watchdog = (bs.set_watchdog_timer)(0, 0, 0, core::ptr::null());
    kprintln!("UEFI: watchdog disabled ({:#x})", watchdog);

    if !exit_boot_services(bs, image_handle) {
        return 1;
    }
    // Firmware interrupts may still be enabled with the firmware IDT: mask
    // them so nothing calls back into code that no longer exists.
    // SAFETY: `cli` is always valid in ring 0.
    unsafe { core::arch::asm!("cli", options(nomem, nostack)) };

    let ok = storage_test();
    if ok {
        kprintln!();
        kprintln!("STORAGE SELFTEST OK");
    } else {
        kprintln!();
        kprintln!("STORAGE SELFTEST FAILED");
    }
    poweroff();
}
