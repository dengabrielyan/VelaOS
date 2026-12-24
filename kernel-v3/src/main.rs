// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS kernel v3 UEFI entry point.
//!
//! This stub is the only code that uses UEFI Boot Services. It captures the
//! GOP mode, allocates the console's RAM backbuffer, saves the firmware memory
//! map and calls `ExitBootServices`. Everything after that is the kernel:
//! one `rustos-cpu` GDT/TSS/IDT/PIC/PIT, the preemptive scheduler, the kernel's
//! own page tables, the framebuffer console and the shell.

#![no_std]
#![no_main]

#[cfg(feature = "gui")]
extern crate alloc;

#[macro_use]
mod macros;

mod arch;
mod audio;
mod capture;
mod drivers;
mod wifi;
#[cfg(feature = "gui")]
mod exchange;
#[cfg(feature = "gui")]
mod gop_mode;
#[cfg(feature = "gui")]
mod gui;
#[cfg(feature = "gui")]
mod home;
#[cfg(feature = "gui")]
mod net_device;
#[cfg(feature = "gui")]
mod net_stack;
mod idt;
mod kernel;
mod memory;
mod paging_test;
mod pe_host;
mod pf_test;
#[cfg(feature = "gui")]
mod ps2;
#[cfg(feature = "gui")]
mod ps2_worker;
#[cfg(feature = "gui")]
mod ps2_irq;
#[cfg(feature = "gui")]
mod rtc;
mod sink;
mod storage;
#[cfg(feature = "gui")]
mod tablet;
#[cfg(feature = "gui")]
mod tablet_worker;
#[cfg(feature = "gui")]
mod usb;
#[cfg(feature = "gui")]
mod usb_worker;
#[cfg(feature = "gui")]
mod web_client;
mod vm;

use core::panic::PanicInfo;

use rustos_console::gop::GopInfo;
use rustos_console::uefi::{
    BootServices, EFI_BUFFER_TOO_SMALL, EFI_LOADER_DATA, EFI_SUCCESS, Handle, MemoryDescriptor,
    MemoryType, Guid, SYSTEM_TABLE_SIGNATURE, Status, SystemTable,
};
use rustos_console::{boot, serial, serial_println};

pub const KERNEL_NAME: &str = "RustOS kernel-v3";
pub const KERNEL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Space for the firmware memory map. OVMF on a 512 MiB q35 machine uses a
/// few KiB; 64 KiB lives in the kernel image's BSS and stays valid after
/// `ExitBootServices`.
const MEMORY_MAP_CAPACITY: usize = 64 * 1024;

#[repr(C, align(8))]
struct MemoryMapBuffer([u8; MEMORY_MAP_CAPACITY]);

static mut MEMORY_MAP_BUFFER: MemoryMapBuffer = MemoryMapBuffer([0; MEMORY_MAP_CAPACITY]);

/// Everything the kernel proper needs from the UEFI stub.
pub struct BootInfo {
    pub memory_map: *const u8,
    pub memory_map_len: usize,
    pub descriptor_size: usize,
    pub descriptor_version: u32,
    pub stack_pointer: u64,
    pub gop: Option<GopInfo>,
    pub backbuffer: *mut u8,
    pub backbuffer_len: usize,
    /// Second RAM buffer for the GUI compositor (never shared with the text
    /// console's backbuffer).
    pub gui_backbuffer: *mut u8,
    pub gui_backbuffer_len: usize,
    /// Physical address of the ACPI RSDP from the UEFI configuration table.
    pub acpi_rsdp: u64,
    /// Reserved identity-mapped page below 1 MiB for the AP SIPI trampoline
    /// (0 = multicore bring-up disabled).
    pub smp_trampoline: u64,
}

type AllocatePagesFn =
    extern "efiapi" fn(u32, MemoryType, usize, *mut u64) -> Status;
const EFI_ALLOCATE_ADDRESS: u32 = 2;

/// Reserve one page below 1 MiB before ExitBootServices. Firmware allocation
/// keeps the page out of the conventional-memory allocator and identity maps
/// it through its EfiLoaderData descriptor after the kernel CR3 switch.
unsafe fn reserve_smp_trampoline(boot_services: &BootServices) -> u64 {
    // SAFETY: field is a valid Boot Services AllocatePages callback.
    let allocate = unsafe {
        core::mem::transmute::<usize, AllocatePagesFn>(boot_services.allocate_pages)
    };
    let mut page = 0x8_0000u64;
    while page >= 0x1_0000 {
        let mut address = page;
        // SAFETY: valid Boot Services call before ExitBootServices.
        let status = unsafe {
            allocate(EFI_ALLOCATE_ADDRESS, EFI_LOADER_DATA, 1, &mut address)
        };
        if status == EFI_SUCCESS
            && address >= 0x1000
            && address < 0x10_0000
            && address % 4096 == 0
        {
            // SAFETY: freshly allocated exclusive loader page.
            unsafe { core::ptr::write_bytes(address as *mut u8, 0, 4096) };
            return address;
        }
        page -= 0x1000;
    }
    0
}

#[repr(C)]
struct ConfigurationTable {
    vendor_guid: Guid,
    vendor_table: *mut core::ffi::c_void,
}

const ACPI_20_GUID: Guid = Guid::new(
    0x8868_e871,
    0xe4f1,
    0x11d3,
    [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81],
);
const ACPI_10_GUID: Guid = Guid::new(
    0xeb9d_2d30,
    0x2d88,
    0x11d3,
    [0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
);
const ACPI_TABLE_GUID: Guid = Guid::new(
    0xebd0_a0a2,
    0xb9e5,
    0x4433,
    [0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7],
);

/// Locate the ACPI RSDP through the UEFI configuration table before the
/// firmware tables disappear behind our own page tables.
fn acpi_rsdp_hint(table: &SystemTable) -> u64 {
    if table.configuration_table.is_null() || table.number_of_table_entries == 0 {
        return 0;
    }
    let count = table.number_of_table_entries.min(64);
    let entries = table.configuration_table as *const ConfigurationTable;
    let mut hint = 0u64;
    for index in 0..count {
        // SAFETY: firmware supplies a valid configuration-table array of
        // `number_of_table_entries` entries for the lifetime of the app.
        let entry = unsafe { &*entries.add(index) };
        if entry.vendor_guid == ACPI_20_GUID
            || entry.vendor_guid == ACPI_10_GUID
            || entry.vendor_guid == ACPI_TABLE_GUID
        {
            hint = entry.vendor_table as usize as u64;
            if entry.vendor_guid == ACPI_20_GUID {
                break;
            }
        }
    }
    hint
}

fn memory_map_ptr() -> *mut MemoryDescriptor {
    // SAFETY: the UEFI stub is single-threaded and this buffer is used only
    // by the boot path.
    unsafe { core::ptr::addr_of_mut!(MEMORY_MAP_BUFFER.0) as *mut MemoryDescriptor }
}

/// Fill the static memory-map buffer. Returns
/// `(size, descriptor_size, map_key, descriptor_version)`.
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
            serial_println!(
                "[stub] memory map: {} bytes, {} descriptors of {} bytes, version {}",
                size,
                size / descriptor_size.max(1),
                descriptor_size,
                descriptor_version
            );
            return Some((size, descriptor_size, map_key, descriptor_version));
        }
        if status != EFI_BUFFER_TOO_SMALL {
            serial_println!("[stub] GetMemoryMap failed: {:#x}", status);
            return None;
        }
        if size > MEMORY_MAP_CAPACITY {
            serial_println!(
                "[stub] memory map needs {} bytes, buffer is {}",
                size,
                MEMORY_MAP_CAPACITY
            );
            return None;
        }
        serial_println!(
            "[stub] GetMemoryMap buffer too small (need {}), retry {}",
            size,
            attempt + 1
        );
    }
    None
}

#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(image_handle: Handle, system_table: *mut SystemTable) -> Status {
    serial::init();
    rustos_cpu::console::set_writer(Some(kernel::cpu_console_writer));

    serial_println!();
    serial_println!("============================================================");
    serial_println!(
        "  {} v{} - UEFI stub + rustos-cpu + rustos-console",
        KERNEL_NAME,
        KERNEL_VERSION
    );
    serial_println!("============================================================");

    if system_table.is_null() {
        serial_println!("[stub] null system table");
        return 1;
    }
    // SAFETY: firmware passed the system table to the UEFI entry point.
    let table = unsafe { &*system_table };
    if table.hdr.signature != SYSTEM_TABLE_SIGNATURE || table.boot_services.is_null() {
        serial_println!("[stub] invalid system table / boot services");
        return 1;
    }
    let boot_services = table.boot_services;
    let acpi_rsdp = acpi_rsdp_hint(table);
    if acpi_rsdp != 0 {
        serial_println!("[acpi] RSDP hint at {:#x}", acpi_rsdp);
    } else {
        serial_println!("[acpi] no UEFI configuration-table RSDP hint; will scan EBDA/BIOS");
    }
    // SAFETY: validated non-null above; firmware owns the table for the whole
    // application lifetime.
    let bs = unsafe { &*boot_services };

    // SAFETY: valid Boot Services table, still before ExitBootServices.
    let watchdog = unsafe { boot::disable_watchdog(boot_services) };
    serial_println!("[stub] watchdog disabled (status {:#x})", watchdog);

    // The GUI prefers a 4:3 desktop; the text mode keeps the firmware mode.
    #[cfg(feature = "gui")]
    {
        // SAFETY: valid Boot Services table, called before ExitBootServices.
        match unsafe {
            gop_mode::prefer(
                boot_services,
                &[
                    (1920, 1080),
                    (1600, 900),
                    (1366, 768),
                    (1280, 800),
                    (1280, 720),
                    (1024, 768),
                    (800, 600),
                ],
            )
        } {
            Some((width, height)) => {
                serial_println!("[gop] selected {}x{} mode for the GUI", width, height)
            }
            None => serial_println!(
                "[gop] no preferred widescreen/4:3 mode offered; keeping the firmware mode"
            ),
        }
    }

    // SAFETY: valid Boot Services table, called before ExitBootServices.
    let gop = match unsafe { GopInfo::capture(boot_services) } {
        Ok(gop) => {
            serial_println!(
                "[gop] {}x{} pitch={} layout={:?} base={:#x} size={}",
                gop.width,
                gop.height,
                gop.pitch,
                gop.layout,
                gop.base as usize,
                gop.size
            );
            Some(gop)
        }
        Err(error) => {
            serial_println!("[gop] capture FAILED: {}", error);
            None
        }
    };

    // The backbuffer must come from Boot Services before we leave firmware.
    // It is EfiLoaderData, so the frame allocator will never hand it out and
    // the kernel identity map will keep it reachable after the CR3 switch.
    let (backbuffer, backbuffer_len) = match gop {
        Some(gop) => {
            let len = gop.stride_bytes() * gop.height as usize;
            // SAFETY: valid Boot Services table, called before the exit.
            match unsafe { boot::allocate_pool(boot_services, len) } {
                Ok(pointer) => {
                    serial_println!(
                        "[con] RAM backbuffer: {} bytes at {:#x}",
                        len,
                        pointer as usize
                    );
                    (pointer, len)
                }
                Err(status) => {
                    serial_println!("[con] AllocatePool({}) failed: {:#x}", len, status);
                    return 1;
                }
            }
        }
        None => (core::ptr::null_mut(), 0),
    };

    // The GUI gets its own backbuffer: the text console keeps ownership of
    // the first one, so both are plain slices with no aliasing.
    #[cfg(feature = "gui")]
    let (gui_backbuffer, gui_backbuffer_len) = match gop {
        Some(gop) => {
            let needed = gop.stride_bytes() * gop.height as usize;
            // Keep enough cached RAM for every runtime mode the VBE adapter
            // may accept; the stub owns the only pool allocation after exit.
            let len = rustos_kernel_v3::vbe::recommended_backbuffer_bytes(needed, gop.size);
            // SAFETY: valid Boot Services table, called before the exit.
            match unsafe { boot::allocate_pool(boot_services, len) } {
                Ok(pointer) => {
                    serial_println!(
                        "[gui] compositor backbuffer: {} bytes at {:#x}",
                        len,
                        pointer as usize
                    );
                    (pointer, len)
                }
                Err(status) => {
                    serial_println!("[gui] AllocatePool({}) failed: {:#x}", len, status);
                    (core::ptr::null_mut(), 0)
                }
            }
        }
        None => (core::ptr::null_mut(), 0),
    };
    #[cfg(not(feature = "gui"))]
    let (gui_backbuffer, gui_backbuffer_len) = (core::ptr::null_mut(), 0);

    // Reserve a fixed low page for the AP INIT/SIPI trampoline before the
    // firmware memory map is finalized and Boot Services disappear.
    // SAFETY: valid Boot Services table, still before ExitBootServices.
    let smp_trampoline = unsafe { reserve_smp_trampoline(bs) };
    if smp_trampoline != 0 {
        serial_println!("[smp] reserved trampoline page at {:#x}", smp_trampoline);
    } else {
        serial_println!("[smp] no low trampoline page; multicore disabled");
    }

    // Fetch the map *after* pool/page allocations so the map key is current.
    let Some((map_len, descriptor_size, mut map_key, descriptor_version)) = get_memory_map(bs)
    else {
        return 1;
    };

    let summary = rustos_kernel_v3::memmap::summarize(
        // SAFETY: get_memory_map just filled `map_len` valid bytes.
        unsafe { core::slice::from_raw_parts(memory_map_ptr() as *const u8, map_len) },
        descriptor_size,
    );
    serial_println!(
        "[stub] conventional RAM {} MiB in {} range(s), highest end {:#x}, MMIO {} MiB",
        summary.conventional_bytes / (1024 * 1024),
        summary.conventional_ranges,
        summary.highest_conventional_end,
        summary.mmio_bytes / (1024 * 1024)
    );

    // Point of no return. A stale map key is retried with a fresh map.
    let mut exited = false;
    for attempt in 0..8 {
        let status = (bs.exit_boot_services)(image_handle, map_key);
        if status == EFI_SUCCESS {
            exited = true;
            break;
        }
        serial_println!(
            "[stub] ExitBootServices failed: {:#x} (attempt {}), refreshing map",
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
        serial_println!("[stub] could not exit boot services");
        return 1;
    }

    // Firmware's IDT may still be live with interrupts enabled. The kernel
    // installs its own GDT/IDT before unmasking anything.
    // SAFETY: ring 0; firmware is gone and the kernel will install its own IDT.
    unsafe { rustos_cpu::asm::cli() };
    serial_println!("[stub] ExitBootServices OK, firmware is gone");

    let stack_pointer: u64;
    // SAFETY: reading RSP is always valid.
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) stack_pointer, options(nomem, nostack)) };

    let boot_info = BootInfo {
        memory_map: memory_map_ptr() as *const u8,
        memory_map_len: map_len,
        descriptor_size,
        descriptor_version,
        stack_pointer,
        gop,
        backbuffer,
        backbuffer_len,
        gui_backbuffer,
        gui_backbuffer_len,
        acpi_rsdp,
        smp_trampoline,
    };
    #[cfg(not(feature = "gui"))]
    kernel::main(&boot_info);
    // Keep the firmware stack and BootInfo reserved. GUI state, including the
    // mounted home tree, lives on a dedicated stack inside the kernel image.
    #[cfg(feature = "gui")]
    unsafe {
        static STACK: rustos_cpu::stack::Stack<{ 1024 * 1024 }> = rustos_cpu::stack::Stack::new();
        extern "win64" fn start(info: &BootInfo) -> ! {
            kernel::main(info)
        }
        core::arch::asm!("mov rsp, {top}", "sub rsp, 32","call {entry}","ud2",
         top=in(reg) STACK.top(),entry=sym start,in("rcx") &boot_info, options(noreturn));
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    sink::write_str("\nRustOS KERNEL PANIC: ");
    sink::write_fmt(core::format_args!("{}", info));
    sink::write_str("\n");
    rustos_cpu::asm::halt_forever()
}
