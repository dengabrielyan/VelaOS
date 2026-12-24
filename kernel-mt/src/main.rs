//! RustOS multithreaded kernel entry point.
//!
//! The binary is a UEFI application. `efi_main` is the UEFI stub: it brings up
//! COM1, grabs the firmware memory map into a static buffer, calls
//! `ExitBootServices` and hands control to the kernel proper, which never
//! touches UEFI Boot Services again.
//!
//! After firmware is gone the CPU layer comes from the local `rustos-cpu`
//! crate (GDT/TSS, IDT, PIC, PIT, preemptive scheduler); the kernel keeps its
//! own UEFI stub, memory-map parser, frame allocator, heap and console.

#![no_std]
#![no_main]

mod kernel;
mod memory;
mod serial;

use core::panic::PanicInfo;

use rustos_kernel_mt::uefi::{
    self, BootServices, EfiHandle, EfiStatus, MemoryDescriptor, SystemTable, EFI_BUFFER_TOO_SMALL,
    EFI_SUCCESS,
};

pub const KERNEL_NAME: &str = "RustOS-MT";
pub const KERNEL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Space for the firmware memory map. OVMF on a 512 MiB q35 machine needs a few
/// KiB; 64 KiB leaves a wide margin and lives in the kernel image's BSS, so it
/// stays valid after `ExitBootServices`.
const MEMORY_MAP_CAPACITY: usize = 64 * 1024;

#[repr(C, align(8))]
struct MemoryMapBuffer([u8; MEMORY_MAP_CAPACITY]);

static mut MEMORY_MAP_BUFFER: MemoryMapBuffer = MemoryMapBuffer([0; MEMORY_MAP_CAPACITY]);

/// Everything the kernel needs from the UEFI stub after boot services are gone.
pub struct BootInfo {
    pub memory_map: *const u8,
    pub memory_map_len: usize,
    pub descriptor_size: usize,
    pub descriptor_version: u32,
    pub stack_pointer: u64,
}

fn memory_map_ptr() -> *mut MemoryDescriptor {
    core::ptr::addr_of_mut!(MEMORY_MAP_BUFFER) as *mut MemoryDescriptor
}

/// Fill the static memory-map buffer. Returns `(size, descriptor_size,
/// map_key, descriptor_version)`.
fn get_memory_map(bs: &BootServices) -> Option<(usize, usize, usize, u32)> {
    let map = memory_map_ptr();
    let mut size = MEMORY_MAP_CAPACITY;
    let mut map_key = 0usize;
    let mut descriptor_size = 0usize;
    let mut descriptor_version = 0u32;

    for attempt in 0..8 {
        let status = (bs.get_memory_map)(
            &mut size,
            map,
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status == EFI_SUCCESS {
            kprintln!(
                "UEFI stub: memory map {} bytes, {} descriptor(s) of {} bytes, version {}",
                size,
                size / descriptor_size,
                descriptor_size,
                descriptor_version
            );
            return Some((size, descriptor_size, map_key, descriptor_version));
        }
        if status != EFI_BUFFER_TOO_SMALL {
            kprintln!("UEFI stub: GetMemoryMap failed: status {:#x}", status);
            return None;
        }
        if size > MEMORY_MAP_CAPACITY {
            kprintln!(
                "UEFI stub: memory map needs {} bytes, buffer is only {}",
                size,
                MEMORY_MAP_CAPACITY
            );
            return None;
        }
        kprintln!(
            "UEFI stub: GetMemoryMap buffer too small (need {} bytes), retry {}",
            size,
            attempt + 1
        );
    }
    kprintln!("UEFI stub: GetMemoryMap did not succeed after retries");
    None
}

/// The UEFI entry point. Never returns on the normal path: it exits boot
/// services and enters the kernel.
#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(image_handle: EfiHandle, system_table: *mut SystemTable) -> EfiStatus {
    serial::init();
    // rustos-cpu's exception console prints through kernel COM1 too, and its
    // strings already contain CRLF, so the bridge writes them verbatim.
    rustos_cpu::console::set_writer(Some(kernel::cpu_console_writer));

    kprintln!();
    kprintln!("============================================================");
    kprintln!(
        "  {} kernel v{} - UEFI stub, rustos-cpu scheduler",
        KERNEL_NAME,
        KERNEL_VERSION
    );
    kprintln!("============================================================");

    if system_table.is_null() {
        kprintln!("UEFI stub: null system table");
        return 1;
    }

    // SAFETY: firmware passed a valid EFI_SYSTEM_TABLE pointer, and we only
    // read it before ExitBootServices.
    let table = unsafe { &*system_table };
    if table.hdr.signature != uefi::SYSTEM_TABLE_SIGNATURE {
        kprintln!(
            "UEFI stub: bad system table signature {:#x}",
            table.hdr.signature
        );
        return 1;
    }
    if table.boot_services.is_null() {
        kprintln!("UEFI stub: no boot services");
        return 1;
    }
    // SAFETY: non-null, valid for the lifetime of the application.
    let bs = unsafe { &*table.boot_services };

    // The firmware watchdog would reset the machine while the kernel runs.
    let watchdog_status = (bs.set_watchdog_timer)(0, 0, 0, core::ptr::null());
    kprintln!(
        "UEFI stub: watchdog disabled (status {:#x})",
        watchdog_status
    );

    let Some((map_len, descriptor_size, mut map_key, descriptor_version)) = get_memory_map(bs)
    else {
        return 1;
    };

    let summary = rustos_kernel_mt::memmap::summarize(
        // SAFETY: the buffer was just filled with map_len valid bytes.
        unsafe { core::slice::from_raw_parts(memory_map_ptr() as *const u8, map_len) },
        descriptor_size,
    );
    kprintln!(
        "UEFI stub: conventional RAM {} MiB in {} range(s), highest end {:#x}, MMIO {} MiB",
        summary.conventional_bytes / (1024 * 1024),
        summary.conventional_ranges,
        summary.highest_conventional_end,
        summary.mmio_bytes / (1024 * 1024)
    );

    // ExitBootServices is the point of no return. If the map key is stale the
    // call fails with EFI_INVALID_PARAMETER and the map must be fetched again.
    let mut exited = false;
    for attempt in 0..8 {
        let status = (bs.exit_boot_services)(image_handle, map_key);
        if status == EFI_SUCCESS {
            exited = true;
            break;
        }
        kprintln!(
            "UEFI stub: ExitBootServices failed: status {:#x} (attempt {}), refreshing map",
            status,
            attempt + 1
        );
        let Some((len, desc, key, version)) = get_memory_map(bs) else {
            return 1;
        };
        map_key = key;
        let _ = (len, desc, version);
    }
    if !exited {
        kprintln!("UEFI stub: could not exit boot services");
        return 1;
    }

    // Interrupts may still be enabled with the firmware's IDT installed. Mask
    // them until the kernel owns the GDT/IDT/PIC.
    // SAFETY: ring 0, and no firmware interrupt handler will be used again.
    unsafe { rustos_cpu::asm::cli() };
    kprintln!("UEFI stub: ExitBootServices succeeded, firmware is gone");

    let stack_pointer: u64;
    // SAFETY: reading RSP is always valid.
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) stack_pointer, options(nomem, nostack)) };

    let boot_info = BootInfo {
        memory_map: memory_map_ptr() as *const u8,
        memory_map_len: map_len,
        descriptor_size,
        descriptor_version,
        stack_pointer,
    };

    kernel_entry(&boot_info);
}

/// The kernel proper: no UEFI Boot Services from here on.
fn kernel_entry(boot_info: &BootInfo) -> ! {
    kernel::main(boot_info)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!();
    kprintln!("RustOS KERNEL PANIC: {}", info);
    serial::flush();
    rustos_cpu::asm::halt_forever()
}
