//! UEFI selftest for `rustos-pe-kernel`.
//!
//! Boots under OVMF, allocates one private block, exits boot services, then
//! builds the *host* environment: one PML4 (identity map + user pages in slot
//! 255), one GDT/TSS and one IDT. It implements `PeKernelHost` on top of that
//! and calls `run_demo`, which maps the embedded real `demo.exe` into user
//! pages, patches its `kernel32.dll` imports to `int 0x80` thunks, enters
//! CPL3 and returns when the PE calls `ExitProcess(0)`.
//!
//! The log prints the CS the CPU pushed on every syscall (0x23 = CPL 3).

#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

mod gdt;
mod host;
mod idt;
mod paging;
mod serial;
mod uefi;

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};

use uefi::{efi_error, Boot, Handle, Status, SystemTable};

/// One UEFI allocation holds page tables, stacks and all user frames.
const ALLOCATION_PAGES: usize = 1024;
/// Everything the harness touches must be identity-mapped.
const IDENTITY_MAP_SIZE: u64 = 0x1_0000_0000; // 4 GiB

// Page indices inside the allocation above.
const PAGE_TABLES: usize = 0; // PML4, identity PDPT + 4 PDs, user PDPT/PD/PT
const PAGE_RSP0_STACK: usize = 16; // 8 pages
const RSP0_STACK_PAGES: usize = 8;
const PAGE_DF_STACK: usize = 24; // 4 pages, IST1 for #DF
const DF_STACK_PAGES: usize = 4;
const PAGE_USER_FRAMES: usize = 32; // bump allocator for user pages

const _: () = assert!(PAGE_USER_FRAMES < ALLOCATION_PAGES);

const MEMORY_MAP_SIZE: usize = 16 * 1024;
static mut MEMORY_MAP: [u8; MEMORY_MAP_SIZE] = [0; MEMORY_MAP_SIZE];

/// The real Windows PE32+ demo, embedded at build time.
const DEMO_EXE: &[u8] = include_bytes!("../../../fixtures/demo.exe");
const NATIVE_EXE: &[u8] = include_bytes!("../../../fixtures/win64/native.exe");
const HANDLES_EXE: &[u8] = include_bytes!("../../../fixtures/handles/handles.exe");
const WINAPI_SUITE_EXE: &[u8] =
    include_bytes!("../../../win-runtime/fixtures/winapi_suite.exe");
const MISSING_IMPORTS_EXE: &[u8] =
    include_bytes!("../../../win-runtime/fixtures/missing_imports.exe");
const ORDINAL_EXE: &[u8] = include_bytes!("../../../win-runtime/fixtures/ordinal.exe");
const GUI_PAINT_EXE: &[u8] = include_bytes!("../../../fixtures/compat/gui_paint.exe");
const GUI_EVENTS_EXE: &[u8] = include_bytes!("../../../fixtures/compat/gui_events.exe");
const GUI_TIMER_EXE: &[u8] = include_bytes!("../../../fixtures/compat/gui_timer.exe");

use rustos_pe_kernel::win32_runtime::{EnvironmentVar, LaunchParameters};

/// The private physical block allocated from UEFI.
#[derive(Clone, Copy)]
struct Memory {
    base: u64,
}

impl Memory {
    fn page(&self, index: usize) -> u64 {
        self.base + index as u64 * paging::PAGE_SIZE
    }
}

fn memory_map_buffer() -> &'static mut [u8] {
    // SAFETY: single-threaded firmware/boot code owns the static buffer.
    unsafe {
        core::slice::from_raw_parts_mut(ptr::addr_of_mut!(MEMORY_MAP) as *mut u8, MEMORY_MAP_SIZE)
    }
}

#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    serial::com1().init();
    serial_println!("[uefi] rustos-pe-kernel selftest: start (ring 3 PE via host trait)");

    // SAFETY: the firmware passes a valid system table and boot services are
    // active until ExitBootServices below.
    let boot = unsafe { Boot::new(system_table) };
    unsafe { boot.disable_watchdog() };

    let base = match unsafe { boot.allocate_pages(ALLOCATION_PAGES) } {
        Some(base) => base,
        None => {
            serial_println!("[uefi] AllocatePages failed");
            return 1;
        }
    };
    // SAFETY: we own ALLOCATION_PAGES pages starting at `base`.
    unsafe {
        ptr::write_bytes(
            base as *mut u8,
            0,
            ALLOCATION_PAGES * paging::PAGE_SIZE as usize,
        )
    };
    serial_println!(
        "[uefi] AllocatePages({}) -> {:#x} (zeroed)",
        ALLOCATION_PAGES,
        base
    );

    // GetMemoryMap must be followed immediately by ExitBootServices; retry
    // if the firmware says the map key is stale.
    let mut attempts = 0;
    loop {
        let map = memory_map_buffer();
        let (map_key, descriptor_size, map_size) = match unsafe { boot.memory_map(map) } {
            Some(values) => values,
            None => {
                serial_println!("[uefi] GetMemoryMap failed");
                return 1;
            }
        };
        if attempts == 0 {
            serial_println!(
                "[uefi] memory map: {} bytes, {} descriptors of {} bytes, key {:#x}",
                map_size,
                map_size / descriptor_size,
                descriptor_size,
                map_key
            );
        }
        let status = unsafe { boot.exit_boot_services(image, map_key) };
        if !efi_error(status) {
            break;
        }
        attempts += 1;
        if attempts >= 3 {
            serial_println!("[uefi] ExitBootServices failed: {:#x}", status);
            return 1;
        }
        serial_println!(
            "[uefi] ExitBootServices returned {:#x}, refreshing the memory map",
            status
        );
    }
    serial_println!("[uefi] ExitBootServices done: firmware is gone");

    // SAFETY: no boot services remain; we own the machine.
    unsafe { kernel_main(Memory { base }) }
}

/// Turn off features that would block the kernel from reading user pages or
/// from using its own page tables.
///
/// # Safety
///
/// Ring 0, after ExitBootServices.
unsafe fn prepare_cr4() {
    const SMEP: u64 = 1 << 20;
    const SMAP: u64 = 1 << 21;
    const PCIDE: u64 = 1 << 17;
    const PGE: u64 = 1 << 7;
    const LA57: u64 = 1 << 12;

    let mut cr4 = paging::read_cr4();
    if cr4 & LA57 != 0 {
        // The harness builds 4-level tables; disabling LA57 in place would
        // break the current page tables, so report it instead of guessing.
        serial_println!("[host] fatal: CR4.LA57 (5-level paging) is enabled");
        idt::halt();
    }
    if cr4 & PCIDE != 0 {
        // CR3 holds a PCID: clear it before disabling PCIDE.
        unsafe { paging::write_cr3(paging::read_cr3() & !0xFFF) };
        cr4 &= !PCIDE;
        unsafe { paging::write_cr4(cr4) };
    }
    let new = cr4 & !SMEP & !SMAP & !PGE;
    if new != cr4 {
        // SAFETY: only bits that are currently set are cleared.
        unsafe { paging::write_cr4(new) };
    }
}

/// ACPI power off (q35 PM1a control port), with halt fallback.
fn shutdown() -> ! {
    serial_println!("[host] shutting down");
    // SAFETY: port I/O in ring 0 on the q35 ACPI PM1a control port; writing
    // SLP_TYP=S5|SLP_EN asks QEMU to power off.
    unsafe {
        serial::outw(0x604, 0x2000); // q35
        serial::outw(0xB004, 0x2000); // older chipsets
    }
    idt::halt()
}

static SUITE_ENV: [EnvironmentVar<'static>; 1] = [EnvironmentVar {
    name: "RUSTOS_MODE",
    value: "test",
}];

static GUI_FAKE_MS: AtomicU64 = AtomicU64::new(0);
static GUI_WAIT_COUNT: AtomicU64 = AtomicU64::new(0);
static GUI_WAIT_LIMIT: AtomicU64 = AtomicU64::new(4);
static GUI_WAIT_HOOKS: AtomicU64 = AtomicU64::new(0);

fn gui_now_ms() -> u64 {
    GUI_FAKE_MS.fetch_add(1000, Ordering::Relaxed)
}

fn gui_wait_hook() -> bool {
    GUI_WAIT_HOOKS.fetch_add(1, Ordering::Relaxed);
    let count = GUI_WAIT_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if count >= GUI_WAIT_LIMIT.load(Ordering::Relaxed) {
        rustos_win_gui::server::with(|server| {
            if let Some(hwnd) = server.active_top_level() {
                server.post_message(hwnd, rustos_win_gui::abi::WM_CLOSE, 0, 0);
            } else {
                server.post_message(0, rustos_win_gui::abi::WM_QUIT, 0, 0);
            }
        });
        GUI_WAIT_COUNT.store(0, Ordering::Relaxed);
    }
    true
}

fn prepare_gui_bridge(wait_limit: u64) {
    rustos_win_gui::api::on_process_exit();
    rustos_win_gui::api::set_screen_size(640, 480);
    rustos_win_gui::api::set_wait_hook(Some(gui_wait_hook));
    rustos_pe_kernel::syscall::set_millisecond_clock(Some(gui_now_ms));
    GUI_FAKE_MS.store(0, Ordering::Relaxed);
    GUI_WAIT_COUNT.store(0, Ordering::Relaxed);
    GUI_WAIT_LIMIT.store(wait_limit, Ordering::Relaxed);
    GUI_WAIT_HOOKS.store(0, Ordering::Relaxed);
}

fn check_gui_wait(label: &str, min_wait: u64, max_wait: u64) {
    let wait = GUI_WAIT_HOOKS.load(Ordering::Relaxed);
    serial_println!(
        "[test] {} wait_hooks={}",
        label, wait
    );
    if wait < min_wait || wait > max_wait {
        serial_println!("[test] {} wait coverage FAILED", label);
        idt::halt();
    }
}

fn cleanup_gui_bridge() {
    rustos_win_gui::api::set_wait_hook(None);
    rustos_win_gui::api::set_now_ms_hook(None);
    rustos_win_gui::api::on_process_exit();
    rustos_win_gui::gateway::unregister_all();
    rustos_pe_kernel::syscall::set_millisecond_clock(None);
}

/// Build a fresh isolated address space and execute one program.
///
/// # Safety
///
/// Ring 0 with interrupts disabled; the allocator is exclusively owned.
unsafe fn run_program_once(
    mut allocator: paging::BumpAllocator,
    rsp0_top: u64,
    nx: bool,
    label: &str,
    image: &[u8],
    parameters: &LaunchParameters<'_>,
    expected_exit: u32,
) -> paging::BumpAllocator {
    let mut tables = paging::PageTables::new(&mut allocator).expect("fresh PML4");
    // SAFETY: exclusive frames, identity mapping remains supervisor-only.
    unsafe {
        tables
            .identity_map_2m(
                &mut allocator,
                0,
                IDENTITY_MAP_SIZE,
                paging::KERNEL_RW,
            )
            .expect("fresh identity map");
        paging::write_cr3(tables.root());
    }
    let mut host = host::Host::new(allocator, tables, rsp0_top, nx);
    serial_println!("[test] running {} ({} bytes)", label, image.len());
    let result =
        rustos_pe_kernel::run_program_with_parameters(&mut host, image, parameters);
    let allocator = host.into_allocator();
    match result {
        Ok(code) if code == expected_exit => {
            serial_println!("[test] {} PASS (exit {})", label, code);
        }
        Ok(code) => {
            serial_println!(
                "[test] {} FAIL: exit {} (expected {})",
                label,
                code,
                expected_exit
            );
            idt::halt()
        }
        Err(error) => {
            serial_println!("[test] {} FAIL: {:?}", label, error);
            idt::halt()
        }
    }
    allocator
}

/// Kernel proper: runs after ExitBootServices.
///
/// # Safety
///
/// Must be called exactly once, after `ExitBootServices`, with `memory` an
/// exclusively owned identity-mapped allocation.
unsafe fn kernel_main(memory: Memory) -> ! {
    // SAFETY: after ExitBootServices we own the machine.
    unsafe {
        asm!("cli", options(nomem, nostack, preserves_flags));
        // No firmware interrupt handlers survive ExitBootServices.
        serial::outb(0x21, 0xFF);
        serial::outb(0xA1, 0xFF);
    }
    serial_println!("[host] ring 0 setup: interrupts off, 8259 PIC masked");

    // SAFETY: the CR4 bits cleared are only those currently set.
    unsafe { prepare_cr4() };
    // SAFETY: ring 0; NX is only enabled when the CPU reports support.
    let nx = unsafe { paging::ensure_nxe() };
    serial_println!(
        "[host] NX (no-execute) {}",
        if nx { "enabled" } else { "unavailable" }
    );

    let mut table_allocator =
        paging::BumpAllocator::new(memory.page(PAGE_TABLES), memory.page(PAGE_RSP0_STACK));
    let mut tables = paging::PageTables::new(&mut table_allocator).expect("PML4 frame");
    // SAFETY: the frames come from our exclusive allocation; kernel and user
    // mappings use disjoint PML4 slots.
    unsafe {
        tables
            .identity_map_2m(
                &mut table_allocator,
                0,
                IDENTITY_MAP_SIZE,
                paging::KERNEL_RW,
            )
            .expect("identity map");
    }

    // Switch to our own page tables. PCIDE was cleared, so this also flushes
    // the TLB.
    // SAFETY: `tables` is a complete identity map of everything we touch.
    unsafe { paging::write_cr3(tables.root()) };
    serial_println!(
        "[host] one page-table root {:#x}: identity 0..{:#x} (supervisor 2M)",
        tables.root(),
        IDENTITY_MAP_SIZE
    );

    let rsp0_top = memory.page(PAGE_RSP0_STACK + RSP0_STACK_PAGES);
    let df_stack_top = memory.page(PAGE_DF_STACK + DF_STACK_PAGES);
    // SAFETY: ring 0, interrupts disabled, static GDT/TSS storage.
    unsafe { gdt::init(rsp0_top) };
    // SAFETY: ring 0; the TSS is loaded, so IST1 can be filled in.
    unsafe { gdt::set_ist(0, df_stack_top) };
    // SAFETY: ring 0 with the GDT already loaded.
    unsafe { idt::init() };
    serial_println!(
        "[host] one GDT/TSS (ltr {:#x}): kernel cs={:#x} ss={:#x}, user cs={:#x} ss={:#x}, rsp0={:#x}, IST1={:#x}",
        gdt::TSS_SELECTOR,
        gdt::KERNEL_CODE_SELECTOR,
        gdt::KERNEL_DATA_SELECTOR,
        gdt::USER_CODE_SELECTOR | 3,
        gdt::USER_DATA_SELECTOR | 3,
        rsp0_top,
        df_stack_top
    );
    serial_println!("[host] one IDT loaded: #PF/#GP/#DF/#UD handlers, int 0x80 reserved for the service");

    let mut allocator = paging::BumpAllocator::new(
        memory.page(PAGE_USER_FRAMES),
        memory.page(ALLOCATION_PAGES),
    );
    let defaults = rustos_pe_kernel::default_launch_parameters();
    // SAFETY: ring 0, exclusively owned frames, interrupts disabled.
    unsafe {
        allocator = run_program_once(
            allocator,
            rsp0_top,
            nx,
            "demo.exe",
            DEMO_EXE,
            &defaults,
            0,
        );
        allocator = run_program_once(
            allocator,
            rsp0_top,
            nx,
            "native.exe",
            NATIVE_EXE,
            &defaults,
            42,
        );
        allocator = run_program_once(
            allocator,
            rsp0_top,
            nx,
            "handles.exe",
            HANDLES_EXE,
            &defaults,
            0,
        );
    }

    let suite_parameters = LaunchParameters {
        executable_path: "winapi_suite.exe",
        command_line: "\"winapi_suite.exe\" \"alpha beta\" 42",
        environment: &SUITE_ENV,
    };
    // SAFETY: same host invariants as above.
    allocator = unsafe {
        run_program_once(
            allocator,
            rsp0_top,
            nx,
            "winapi_suite.exe",
            WINAPI_SUITE_EXE,
            &suite_parameters,
            0,
        )
    };

    prepare_gui_bridge(4);
    // SAFETY: same host invariants as above.
    allocator = unsafe {
        run_program_once(
            allocator,
            rsp0_top,
            nx,
            "gui_paint.exe",
            GUI_PAINT_EXE,
            &defaults,
            0,
        )
    };
    check_gui_wait("gui_paint.exe", 1, 64);
    cleanup_gui_bridge();

    prepare_gui_bridge(4);
    // SAFETY: same host invariants as above.
    allocator = unsafe {
        run_program_once(
            allocator,
            rsp0_top,
            nx,
            "gui_events.exe",
            GUI_EVENTS_EXE,
            &defaults,
            0,
        )
    };
    check_gui_wait("gui_events.exe", 1, 64);
    cleanup_gui_bridge();

    prepare_gui_bridge(64);
    // SAFETY: same host invariants as above.
    allocator = unsafe {
        run_program_once(
            allocator,
            rsp0_top,
            nx,
            "gui_timer.exe",
            GUI_TIMER_EXE,
            &defaults,
            0,
        )
    };
    check_gui_wait("gui_timer.exe", 0, 0);
    cleanup_gui_bridge();

    match rustos_pe_kernel::inspect_imports(MISSING_IMPORTS_EXE) {
        Ok(report) => {
            serial_println!("[imports] {}", report);
            if report.missing_imports != 3
                || report.legacy_imports != 1
                || report.extended_imports != 0
                || report.issues().len() != 3
            {
                serial_println!("[test] missing-import diagnostics FAILED");
                idt::halt()
            }
        }
        Err(error) => {
            serial_println!("[test] inspect_imports FAILED: {:?}", error);
            idt::halt()
        }
    }

    // Missing imports must be rejected before any ring-3 entry.
    let mut tables = paging::PageTables::new(&mut allocator).expect("reject PML4");
    // SAFETY: exclusive identity-mapped frames.
    unsafe {
        tables
            .identity_map_2m(
                &mut allocator,
                0,
                IDENTITY_MAP_SIZE,
                paging::KERNEL_RW,
            )
            .expect("reject identity map");
        paging::write_cr3(tables.root());
    }
    let mut host = host::Host::new(allocator, tables, rsp0_top, nx);
    match rustos_pe_kernel::run_program(&mut host, MISSING_IMPORTS_EXE) {
        Err(rustos_pe_kernel::PeKernelError::UnsupportedFunction) => {
            serial_println!("[test] missing_imports.exe rejected strictly (UnsupportedFunction)");
        }
        other => {
            serial_println!("[test] missing-import rejection FAILED: {:?}", other);
            idt::halt()
        }
    }
    let mut allocator = host.into_allocator();

    match rustos_pe_kernel::inspect_imports(ORDINAL_EXE) {
        Ok(report) => {
            serial_println!("[imports] {}", report);
            if report.total_imports != 1
                || report.missing_imports != 1
                || report.issues().len() != 1
                || report.issues()[0].kind != rustos_pe_kernel::ImportIssueKind::Ordinal
                || report.issues()[0].ordinal != 1
            {
                serial_println!("[test] ordinal-import diagnostics FAILED");
                idt::halt()
            }
        }
        Err(error) => {
            serial_println!("[test] inspect ordinal FAILED: {:?}", error);
            idt::halt()
        }
    }

    let mut tables = paging::PageTables::new(&mut allocator).expect("ordinal PML4");
    // SAFETY: exclusive identity-mapped frames.
    unsafe {
        tables
            .identity_map_2m(
                &mut allocator,
                0,
                IDENTITY_MAP_SIZE,
                paging::KERNEL_RW,
            )
            .expect("ordinal identity map");
        paging::write_cr3(tables.root());
    }
    let mut host = host::Host::new(allocator, tables, rsp0_top, nx);
    match rustos_pe_kernel::run_program(&mut host, ORDINAL_EXE) {
        Err(rustos_pe_kernel::PeKernelError::OrdinalImport) => {
            serial_println!("[test] ordinal.exe rejected strictly (OrdinalImport)");
        }
        other => {
            serial_println!("[test] ordinal rejection FAILED: {:?}", other);
            idt::halt()
        }
    }

    serial_println!("PE-KERNEL SELFTEST OK");
    shutdown()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[panic] {}", info);
    idt::halt()
}
