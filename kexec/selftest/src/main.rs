//! Post-`ExitBootServices` selftest for `rustos-kexec`.
//!
//! The app leaves UEFI boot services, then loads and runs the embedded
//! `fixtures/demo.exe` from a static bump-allocated image region. COM1 is the
//! only output channel before and after the transition.

#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::c_void;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::ptr;

use rustos_kexec::{exit_current_image, kernel32_stub, run_pe, ImportSymbol, KexecApi, KexecError};

const DEMO_EXE: &[u8] = include_bytes!("../../../fixtures/demo.exe");

macro_rules! sprintln {
    () => {
        $crate::print(core::format_args!("\r\n"))
    };
    ($($arg:tt)*) => {{
        $crate::print(core::format_args!($($arg)*));
        $crate::print(core::format_args!("\r\n"));
    }};
}

// --- COM1 -----------------------------------------------------------------

const COM1: u16 = 0x3f8;

fn outb(port: u16, value: u8) {
    // SAFETY: privileged port I/O in ring 0; COM1 is the standard UART.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
             options(nomem, nostack, preserves_flags));
    }
}

fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: as above; reading a legacy I/O port in ring 0.
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn outw(port: u16, value: u16) {
    // SAFETY: privileged port I/O in ring 0; used for ACPI PM1a control.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value,
             options(nomem, nostack, preserves_flags));
    }
}

fn serial_init() {
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x80);
    outb(COM1, 0x01);
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x03);
    outb(COM1 + 2, 0xc7);
    outb(COM1 + 4, 0x0b);
}

fn serial_write_byte(byte: u8) {
    for _ in 0..1_000_000 {
        if inb(COM1 + 5) & 0x20 != 0 {
            outb(COM1, byte);
            return;
        }
    }
}

fn serial_write(bytes: &[u8]) {
    for &byte in bytes {
        serial_write_byte(byte);
    }
}

fn serial_flush() {
    for _ in 0..1_000_000 {
        if inb(COM1 + 5) & 0x40 != 0 {
            return;
        }
    }
}

struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        serial_write(text.as_bytes());
        Ok(())
    }
}

fn print(args: fmt::Arguments<'_>) {
    let _ = Serial.write_fmt(args);
}

// --- Minimal UEFI tables ---------------------------------------------------

type EfiHandle = *mut c_void;
type EfiStatus = usize;

const EFI_SUCCESS: EfiStatus = 0;
const EFI_ERROR_BIT: EfiStatus = 1 << 63;
const EFI_BUFFER_TOO_SMALL: EfiStatus = EFI_ERROR_BIT | 5;

#[repr(C)]
struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MemoryDescriptor {
    memory_type: u32,
    pad: u32,
    physical_start: u64,
    virtual_start: u64,
    number_of_pages: u64,
    attribute: u64,
}

type GetMemoryMapFn = extern "efiapi" fn(
    *mut usize,
    *mut MemoryDescriptor,
    *mut usize,
    *mut usize,
    *mut u32,
) -> EfiStatus;
type ExitBootServicesFn = extern "efiapi" fn(EfiHandle, usize) -> EfiStatus;
type SetWatchdogTimerFn = extern "efiapi" fn(usize, u64, usize, *mut u16) -> EfiStatus;

#[repr(C)]
struct BootServices {
    hdr: TableHeader,
    raise_tpl: usize,
    restore_tpl: usize,
    allocate_pages: usize,
    free_pages: usize,
    get_memory_map: GetMemoryMapFn,
    allocate_pool: usize,
    free_pool: usize,
    create_event: usize,
    set_timer: usize,
    wait_for_event: usize,
    signal_event: usize,
    close_event: usize,
    check_event: usize,
    install_protocol_interface: usize,
    reinstall_protocol_interface: usize,
    uninstall_protocol_interface: usize,
    handle_protocol: usize,
    reserved: usize,
    register_protocol_notify: usize,
    locate_handle: usize,
    locate_device_path: usize,
    install_configuration_table: usize,
    load_image: usize,
    start_image: usize,
    exit: usize,
    unload_image: usize,
    exit_boot_services: ExitBootServicesFn,
    get_next_monotonic_count: usize,
    stall: usize,
    set_watchdog_timer: SetWatchdogTimerFn,
}

#[repr(C)]
struct SystemTable {
    hdr: TableHeader,
    firmware_vendor: *mut u16,
    firmware_revision: u32,
    console_in_handle: EfiHandle,
    con_in: *mut c_void,
    console_out_handle: EfiHandle,
    con_out: *mut c_void,
    std_error_handle: EfiHandle,
    std_err: *mut c_void,
    runtime_services: *mut c_void,
    boot_services: *mut BootServices,
}

const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);
const _: () = assert!(core::mem::size_of::<MemoryDescriptor>() == 40);

// --- Static memory ---------------------------------------------------------

const MMAP_CAPACITY: usize = 128 * 1024;

#[repr(C, align(8))]
struct MmapBuffer([u8; MMAP_CAPACITY]);

static mut MMAP_BUFFER: MmapBuffer = MmapBuffer([0; MMAP_CAPACITY]);

const IMAGE_REGION_SIZE: usize = 64 * 1024;

#[repr(C, align(4096))]
struct ImageRegion([u8; IMAGE_REGION_SIZE]);

static mut IMAGE_REGION: ImageRegion = ImageRegion([0; IMAGE_REGION_SIZE]);

// --- KexecApi implementation ----------------------------------------------

struct SelfTestApi {
    bump: usize,
}

impl SelfTestApi {
    fn new() -> Self {
        Self { bump: 0 }
    }
}

impl KexecApi for SelfTestApi {
    fn allocate_image(
        &mut self,
        size: usize,
        alignment: usize,
    ) -> Result<&'static mut [u8], KexecError> {
        if alignment == 0 || !alignment.is_power_of_two() || alignment > 4096 {
            return Err(KexecError::AllocationFailed);
        }
        let base = unsafe { core::ptr::addr_of_mut!(IMAGE_REGION.0) as *mut u8 } as usize;
        let unaligned = base
            .checked_add(self.bump)
            .ok_or(KexecError::AllocationFailed)?;
        let start = unaligned
            .checked_add(alignment - 1)
            .ok_or(KexecError::AllocationFailed)?
            & !(alignment - 1);
        let offset = start - base;
        let end = offset
            .checked_add(size)
            .ok_or(KexecError::AllocationFailed)?;
        if end > IMAGE_REGION_SIZE {
            return Err(KexecError::AllocationFailed);
        }
        self.bump = end;
        // SAFETY: the static region is permanent, this is single-threaded, and
        // the bump allocator hands out non-overlapping ranges.
        Ok(unsafe { core::slice::from_raw_parts_mut(start as *mut u8, size) })
    }

    fn write_output(&mut self, bytes: &[u8]) {
        serial_write(bytes);
    }

    fn resolve_import(
        &mut self,
        dll: &[u8],
        symbol: ImportSymbol<'_>,
    ) -> Result<usize, KexecError> {
        if !dll.eq_ignore_ascii_case(b"kernel32.dll") {
            return Err(KexecError::UnsupportedImportDll);
        }
        match symbol {
            ImportSymbol::Name(name) => kernel32_stub(name).ok_or(KexecError::UnresolvedImport),
            ImportSymbol::Ordinal(_) => Err(KexecError::OrdinalImportUnsupported),
        }
    }

    fn exit_process(&mut self, exit_code: u32) -> ! {
        sprintln!(
            "[kexec-selftest] ExitProcess({}) -> restoring kernel context",
            exit_code
        );
        exit_current_image(exit_code)
    }
}

// --- Boot / shutdown -------------------------------------------------------

#[export_name = "efi_main"]
extern "efiapi" fn efi_main(image_handle: EfiHandle, system_table: *mut SystemTable) -> usize {
    serial_init();
    sprintln!("[kexec-selftest] rustos-kexec post-UEFI PE32+ selftest");

    if system_table.is_null() {
        fail("null UEFI SystemTable");
    }
    // SAFETY: the firmware passes a valid SystemTable for the image lifetime.
    let system_table = unsafe { &*system_table };
    if system_table.boot_services.is_null() {
        fail("null UEFI Boot Services");
    }
    // SAFETY: checked non-null; valid before ExitBootServices.
    let boot = unsafe { &*system_table.boot_services };

    let _ = (boot.set_watchdog_timer)(0, 0, 0, ptr::null_mut());
    sprintln!("[kexec-selftest] leaving UEFI Boot Services");
    if let Err(reason) = exit_boot_services(image_handle, boot) {
        sprintln!("KEXEC SELFTEST FAILED: {}", reason);
        shutdown();
    }

    // Boot Services are gone. From here on only COM1, our own code/data and
    // the ACPI PM port are touched.
    sprintln!("[kexec-selftest] now running with no UEFI Boot Services");
    sprintln!("[kexec-selftest] demo.exe: {} bytes", DEMO_EXE.len());

    let mut api = SelfTestApi::new();
    match run_pe(DEMO_EXE, &mut api) {
        Ok(code) => {
            sprintln!("[kexec-selftest] run_pe returned exit code {}", code);
            if code == 0 {
                sprintln!("KEXEC SELFTEST OK");
            } else {
                sprintln!("KEXEC SELFTEST FAILED: exit code {}", code);
            }
        }
        Err(error) => {
            sprintln!("KEXEC SELFTEST FAILED: {}", error);
        }
    }

    shutdown()
}

fn exit_boot_services(image_handle: EfiHandle, boot: &BootServices) -> Result<(), &'static str> {
    let mmap = unsafe { core::ptr::addr_of_mut!(MMAP_BUFFER.0).cast::<MemoryDescriptor>() };
    for attempt in 0..16 {
        let mut map_size = MMAP_CAPACITY;
        let mut map_key = 0usize;
        let mut descriptor_size = 0usize;
        let mut descriptor_version = 0u32;
        let status = (boot.get_memory_map)(
            &mut map_size,
            mmap,
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status == EFI_BUFFER_TOO_SMALL {
            return Err("memory map is larger than the static buffer");
        }
        if status != EFI_SUCCESS {
            return Err("GetMemoryMap failed");
        }
        if attempt == 0 {
            sprintln!(
                "[kexec-selftest] memory map: {} bytes, {} byte descriptors, version {}, key 0x{:x}",
                map_size,
                descriptor_size,
                descriptor_version,
                map_key
            );
        }

        let status = (boot.exit_boot_services)(image_handle, map_key);
        if status == EFI_SUCCESS {
            sprintln!("[kexec-selftest] ExitBootServices succeeded");
            return Ok(());
        }
        sprintln!(
            "[kexec-selftest] ExitBootServices map-key retry {} (status 0x{:x})",
            attempt + 1,
            status
        );
    }
    Err("ExitBootServices failed after 16 attempts")
}

fn shutdown() -> ! {
    sprintln!("[kexec-selftest] ACPI shutdown via port 0x604");
    serial_flush();
    // q35's ACPI PM1a control port. Writing SLP_EN with the S5 sleep type
    // powers QEMU off.
    outw(0x604, 0x2000);
    halt()
}

fn halt() -> ! {
    loop {
        // SAFETY: ring-0 privileged instructions; halt until the next
        // interrupt, then halt again.
        unsafe { asm!("cli", "hlt", options(nomem, nostack, preserves_flags)) };
    }
}

fn fail(message: &str) -> ! {
    sprintln!("KEXEC SELFTEST FAILED: {}", message);
    shutdown()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    match info.location() {
        Some(location) => sprintln!(
            "KEXEC PANIC at {}:{}: {}",
            location.file(),
            location.line(),
            info.message()
        ),
        None => sprintln!("KEXEC PANIC: {}", info.message()),
    }
    shutdown()
}
