//! RustOS VFS self-test.
//!
//! A UEFI application that hands control to the storage + VFS stack after
//! `ExitBootServices`:
//!
//! 1. scan PCI for the AHCI controller, enable memory decoding + bus mastering;
//! 2. open every implemented SATA port and mount FAT32 on it;
//! 3. pick the volume carrying `SENTINEL.TXT` (the QEMU `vvfat` ESP is FAT16
//!    and is rejected by the FAT32 driver);
//! 4. exercise the VFS: `dir /`, `cd EFI/RustOS`, `dir`, `type HELLO.TXT`,
//!    `cd ..`, a case-insensitive `stat`, and a bounded read of `kernel.efi`;
//! 5. print `VFS SELFTEST OK` and power off through ACPI S5 (q35
//!    `PM1a_CNT` at 0x604), with a `hlt` fallback.

#![no_std]
#![no_main]

mod serial;
mod uefi;

use core::panic::PanicInfo;

use rustos_storage::ahci::{Ahci, Dma};
use rustos_storage::pci::{enable_memory_and_bus_master, scan_ahci, AhciController, PciAddress};
use rustos_storage::port::{delay_cycles, outw};
use rustos_vfs::shell::{cmd_cd, cmd_dir, cmd_type};
use rustos_vfs::Vfs;

use uefi::{
    BootServices, EfiHandle, EfiStatus, MemoryDescriptor, SystemTable, EFI_BUFFER_TOO_SMALL,
    EFI_SUCCESS, SYSTEM_TABLE_SIGNATURE,
};

/// Space for the firmware memory map; OVMF needs a few KiB.
const MEMORY_MAP_CAPACITY: usize = 64 * 1024;
/// Buffer for reading `kernel.efi` through the VFS.
const FILE_BUFFER_CAPACITY: usize = 64 * 1024;

#[repr(C, align(8))]
struct MemoryMapBuffer([u8; MEMORY_MAP_CAPACITY]);

static mut MEMORY_MAP_BUFFER: MemoryMapBuffer = MemoryMapBuffer([0; MEMORY_MAP_CAPACITY]);
/// DMA areas for the AHCI controller. Static so they never move.
static mut DMA: Dma = Dma::new();
/// File contents read back through the VFS.
static mut FILE_BUFFER: [u8; FILE_BUFFER_CAPACITY] = [0; FILE_BUFFER_CAPACITY];

const TEST_VOLUME_SENTINEL: &str = "SENTINEL.TXT";

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("PANIC: {}", info);
    poweroff();
}

/// Leave boot services, refreshing the memory map when the firmware rejects
/// the map key (the map may change in between calls).
fn exit_boot_services(bs: &BootServices, image_handle: EfiHandle) -> bool {
    let map = core::ptr::addr_of_mut!(MEMORY_MAP_BUFFER) as *mut MemoryDescriptor;
    let mut map_key = 0usize;
    let mut descriptor_size = 0usize;
    let mut descriptor_version = 0u32;

    for attempt in 1..=8 {
        let mut size = MEMORY_MAP_CAPACITY;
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

/// Run the scripted VFS session on a mounted volume. Returns true if every
/// step succeeded.
fn run_script<D: rustos_storage::block::BlockDevice>(vfs: &mut Vfs<D>) -> bool {
    let mut ok = true;
    let mut out = serial::SerialWriter;

    kprintln!(
        "VFS: mounted \"{}\", {} clusters of {} bytes, cwd {}",
        vfs.volume_label(),
        vfs.cluster_count(),
        vfs.cluster_size(),
        vfs.cwd()
    );

    kprintln!("VFS: > dir /");
    if let Err(error) = cmd_dir(vfs, &["/"], &mut out) {
        kprintln!("VFS: dir / failed: {}", error);
        ok = false;
    }

    kprintln!("VFS: > cd EFI/RustOS");
    if let Err(error) = cmd_cd(vfs, &["EFI/RustOS"], &mut out) {
        kprintln!("VFS: cd EFI/RustOS failed: {}", error);
        return false;
    }
    kprintln!("VFS: cwd is now {}", vfs.cwd());

    kprintln!("VFS: > dir");
    if let Err(error) = cmd_dir(vfs, &[], &mut out) {
        kprintln!("VFS: dir failed: {}", error);
        ok = false;
    }

    kprintln!("VFS: > type HELLO.TXT");
    if let Err(error) = cmd_type(vfs, &["HELLO.TXT"], &mut out) {
        kprintln!("VFS: type HELLO.TXT failed: {}", error);
        ok = false;
    }

    kprintln!("VFS: > cd ..");
    if let Err(error) = cmd_cd(vfs, &[".."], &mut out) {
        kprintln!("VFS: cd .. failed: {}", error);
        ok = false;
    }
    kprintln!("VFS: cwd is now {}", vfs.cwd());

    // Case-insensitive lookup of the same file with different spelling.
    match vfs.stat("rustos/KERNEL.EFI") {
        Ok(stat) => kprintln!(
            "VFS: stat rustos/KERNEL.EFI -> {} bytes, cluster {}",
            stat.size,
            stat.first_cluster
        ),
        Err(error) => {
            kprintln!("VFS: case-insensitive stat failed: {}", error);
            ok = false;
        }
    }

    // Bounded read of a real file through the VFS.
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(FILE_BUFFER) };
    match vfs.read_file("RustOS/kernel.efi", buffer) {
        Ok(size) if size > 0 => kprintln!("VFS: kernel.efi read OK: {} bytes", size),
        Ok(size) => {
            kprintln!("VFS: kernel.efi is empty ({} bytes)", size);
            ok = false;
        }
        Err(error) => {
            kprintln!("VFS: kernel.efi read failed: {}", error);
            ok = false;
        }
    }

    ok
}

/// Mount FAT32 on the active port and, when it is the test volume, run the
/// VFS script.
///
/// `None` means "not the test volume" (wrong disk, or no FAT32);
/// `Some(ok)` means the sentinel was found and the script passed or failed.
fn check_disk(ahci: &mut Ahci<'_>) -> Option<bool> {
    let port = ahci.active_port().unwrap_or(0xFF);
    let mut vfs = match Vfs::mount(&mut *ahci) {
        Ok(vfs) => vfs,
        Err(error) => {
            kprintln!("VFS: port {}: mount failed: {}", port, error);
            return None;
        }
    };

    match vfs.stat(TEST_VOLUME_SENTINEL) {
        Ok(stat) => kprintln!(
            "VFS: port {}: found sentinel {} ({} bytes)",
            port,
            TEST_VOLUME_SENTINEL,
            stat.size
        ),
        Err(_) => {
            kprintln!(
                "VFS: port {}: no {} - not the test disk",
                port,
                TEST_VOLUME_SENTINEL
            );
            return None;
        }
    }

    Some(run_script(&mut vfs))
}

/// The part of the self-test that runs with no firmware services left.
fn vfs_test() -> bool {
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
            "AHCI: port {}: PxSSTS {:#010x} DET={}, SIG {:#010x}, PxCMD {:#010x}",
            port,
            status.ssts,
            status.det(),
            status.sig,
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
            "AHCI: port {}: IDENTIFY: model \"{}\", {} sectors x {} bytes",
            port,
            info.model(),
            info.capacity_sectors,
            info.sector_size
        );
        match check_disk(&mut ahci) {
            Some(ok) => return ok,
            None => continue,
        }
    }
    kprintln!(
        "VFS: no AHCI disk carried the test sentinel {}",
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
    kprintln!("  RustOS VFS self-test - FAT32 + paths + shell (read-only)");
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

    let ok = vfs_test();
    if ok {
        kprintln!();
        kprintln!("VFS SELFTEST OK");
    } else {
        kprintln!();
        kprintln!("VFS SELFTEST FAILED");
    }
    poweroff();
}
