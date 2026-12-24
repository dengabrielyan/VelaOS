//! UEFI selftest for `rustos-usermode`.
//!
//! Boots under OVMF, allocates a private memory block, exits boot services,
//! installs its own page tables (kernel identity-mapped as supervisor, user
//! pages with U/S=1), GDT/TSS and IDT, then runs two embedded ring 3 programs:
//!
//! 1. `write(1, "Hello from ring 3!\n", 19)` + `exit(0)`,
//! 2. a program that writes to supervisor-only kernel memory and is
//!    terminated by the `#PF` handler (`exit code -14`).
//!
//! Finally it prints `USERMODE SELFTEST OK` and powers the machine off
//! through the q35 ACPI PM1a control port.

#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

mod uefi;

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr;

use rustos_usermode::{
    gdt, idt, paging, serial, serial_println, syscall, usermode, userprog,
};
use uefi::{efi_error, Boot, Handle, Status, SystemTable};

/// One allocation holds page tables, the TSS stack, and the user pages.
const ALLOCATION_PAGES: usize = 32;
/// Everything the kernel touches must be identity-mapped.
const IDENTITY_MAP_SIZE: u64 = 0x1_0000_0000; // 4 GiB

// Page indices inside the allocation above.
const PAGE_TABLES: usize = 0; // 9 pages: PML4, PDPT, 4x PD, user PDPT, user PD, user PT
const PAGE_TSS_STACK: usize = 9; // 8 pages
const TSS_STACK_PAGES: usize = 8;
const PAGE_USER_CODE: usize = 18; // 1 page
const PAGE_USER_STACK: usize = 19; // 8 pages

const MEMORY_MAP_SIZE: usize = 16 * 1024;
static mut MEMORY_MAP: [u8; MEMORY_MAP_SIZE] = [0; MEMORY_MAP_SIZE];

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

/// Bump allocator over the page-table part of [`Memory`].
struct BumpAllocator {
    next: u64,
    end: u64,
}

impl BumpAllocator {
    fn new(start: u64, end: u64) -> Self {
        Self { next: start, end }
    }
}

impl paging::FrameAllocator for BumpAllocator {
    fn alloc_frame(&mut self) -> Option<u64> {
        if self.next + paging::PAGE_SIZE > self.end {
            return None;
        }
        let frame = self.next;
        self.next += paging::PAGE_SIZE;
        Some(frame)
    }
}

fn memory_map_buffer() -> &'static mut [u8] {
    // SAFETY: single-threaded firmware/boot code owns the static buffer.
    unsafe {
        core::slice::from_raw_parts_mut(
            ptr::addr_of_mut!(MEMORY_MAP) as *mut u8,
            MEMORY_MAP_SIZE,
        )
    }
}

#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    serial::com1().init();
    serial_println!("[uefi] rustos-usermode selftest: start (ring 3 + int 0x80)");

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
    unsafe { ptr::write_bytes(base as *mut u8, 0, ALLOCATION_PAGES * paging::PAGE_SIZE as usize) };
    serial_println!(
        "[uefi] AllocatePages({}) -> {:#x} (zeroed)",
        ALLOCATION_PAGES,
        base
    );

    // GetMemoryMap must be followed immediately by ExitBootServices; retry if
    // the firmware says the map key is stale.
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

fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: reading cr4 is allowed in ring 0.
    unsafe { asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

fn write_cr4(value: u64) {
    // SAFETY: ring 0; the caller only clears bits that are currently set
    // (so the CPU supports them).
    unsafe { asm!("mov cr4, {}", in(reg) value, options(nomem, nostack, preserves_flags)) };
}

fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading cr3 is allowed in ring 0.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

fn write_cr3(value: u64) {
    // SAFETY: ring 0; `value` must be a valid page-table root when the caller
    // uses it.
    unsafe { asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags)) };
}

/// Turn off features that would block the kernel from reading user pages or
/// from using its own page tables.
unsafe fn prepare_cr4() {
    const SMEP: u64 = 1 << 20;
    const SMAP: u64 = 1 << 21;
    const PCIDE: u64 = 1 << 17;
    const PGE: u64 = 1 << 7;
    const LA57: u64 = 1 << 12;

    let mut cr4 = read_cr4();
    if cr4 & LA57 != 0 {
        // 5-level paging was enabled by the firmware; this kernel builds
        // 4-level tables. Disabling LA57 in place would break the current
        // page tables, so report it instead of guessing.
        serial_println!("[kernel] fatal: CR4.LA57 (5-level paging) is enabled");
        idt::halt();
    }
    if cr4 & PCIDE != 0 {
        // CR3 holds a PCID: clear it before disabling PCIDE.
        write_cr3(read_cr3() & !0xFFF);
        cr4 &= !PCIDE;
        write_cr4(cr4);
    }
    let new = cr4 & !SMEP & !SMAP & !PGE;
    if new != cr4 {
        write_cr4(new);
    }
}

unsafe fn copy_program(program: &[u8], destination: u64) {
    // SAFETY: the destination page is mapped and owned by the kernel.
    unsafe { ptr::copy_nonoverlapping(program.as_ptr(), destination as *mut u8, program.len()) };
}

/// ACPI power off (q35 PM1a control port), with halt fallback.
fn shutdown() -> ! {
    serial_println!("[kernel] shutting down");
    // SAFETY: port I/O in ring 0 on the q35 ACPI PM1a control port; writing
    // SLP_TYP=S5|SLP_EN asks QEMU to power off.
    unsafe {
        serial::outw(0x604, 0x2000); // q35
        serial::outw(0xB004, 0x2000); // older chipsets
    }
    idt::halt()
}

/// Kernel proper: runs after ExitBootServices.
///
/// # Safety
///
/// Must be called exactly once, after `ExitBootServices`, with `memory` an
/// exclusively owned identity-mapped allocation of at least
/// `ALLOCATION_PAGES` pages.
unsafe fn kernel_main(memory: Memory) -> ! {
    // SAFETY: after ExitBootServices we own the machine.
    unsafe {
        asm!("cli", options(nomem, nostack, preserves_flags));
        // No firmware interrupt handlers survive ExitBootServices.
        serial::outb(0x21, 0xFF);
        serial::outb(0xA1, 0xFF);
    }
    serial_println!("[kernel] ring 0 setup: interrupts off, 8259 PIC masked");

    // SAFETY: the CR4 bits cleared are only those currently set.
    unsafe { prepare_cr4() };

    let mut allocator = BumpAllocator::new(memory.page(PAGE_TABLES), memory.page(PAGE_TSS_STACK));
    let mut tables = paging::PageTables::new(&mut allocator).expect("PML4 frame");
    // SAFETY: the frames come from our exclusive allocation; the kernel and
    // user mappings use disjoint PML4 slots.
    unsafe {
        tables
            .identity_map_2m(&mut allocator, 0, IDENTITY_MAP_SIZE, paging::KERNEL_RW)
            .expect("identity map");
        tables
            .map_page(
                &mut allocator,
                paging::USER_CODE_ADDR,
                memory.page(PAGE_USER_CODE),
                paging::USER_RW,
            )
            .expect("user code page");
        for i in 0..paging::USER_STACK_PAGES {
            tables
                .map_page(
                    &mut allocator,
                    paging::USER_STACK_BOTTOM + i * paging::PAGE_SIZE,
                    memory.page(PAGE_USER_STACK + i as usize),
                    paging::USER_RW,
                )
                .expect("user stack page");
        }
    }
    serial_println!(
        "[kernel] page tables: root={:#x}, identity 0..{:#x} (supervisor 2M pages)",
        tables.root(),
        IDENTITY_MAP_SIZE
    );

    // Switch to our own page tables. PCIDE was cleared, so this also flushes
    // the TLB.
    write_cr3(tables.root());
    serial_println!("[kernel] CR3 loaded; running on the kernel page tables");

    let tss_stack_top = memory.page(PAGE_TSS_STACK + TSS_STACK_PAGES);
    // SAFETY: ring 0, interrupts disabled, static GDT/TSS storage.
    let selectors = unsafe { gdt::init(tss_stack_top) };
    // SAFETY: ring 0 with the GDT already loaded.
    unsafe { idt::init() };
    // SAFETY: ring 0; the TSS was initialized above.
    let rsp0 = unsafe { gdt::rsp0() };
    serial_println!(
        "[kernel] GDT+TSS loaded (ltr {:#x}): kernel cs={:#x} ss={:#x}, user cs={:#x} ss={:#x}, rsp0={:#x}",
        selectors.tss,
        selectors.kernel_code,
        selectors.kernel_data,
        selectors.user_code | 3,
        selectors.user_data | 3,
        rsp0
    );
    serial_println!("[kernel] IDT loaded: int 0x80 gate DPL=3, exception handlers installed");

    let code_range = paging::UserRange::new(
        paging::USER_CODE_ADDR,
        paging::USER_CODE_ADDR + paging::USER_CODE_SIZE,
    )
    .expect("user code range");
    let stack_range =
        paging::UserRange::new(paging::USER_STACK_BOTTOM, paging::USER_STACK_TOP)
            .expect("user stack range");
    // SAFETY: single-threaded kernel, before entering ring 3.
    unsafe {
        syscall::set_writer(serial::write_serial);
        syscall::set_user_memory(code_range, stack_range);
    }

    // Kernel-side view of the mappings we built.
    // SAFETY: the tables are live and identity-mapped.
    unsafe {
        serial_println!(
            "[kernel] user code  {:#x} -> pa {:#x} (U/S=1)",
            paging::USER_CODE_ADDR,
            tables.translate(paging::USER_CODE_ADDR).expect("code mapped")
        );
        serial_println!(
            "[kernel] user stack {:#x} -> pa {:#x} (U/S=1, top {:#x})",
            paging::USER_STACK_BOTTOM,
            tables.translate(paging::USER_STACK_BOTTOM).expect("stack mapped"),
            paging::USER_STACK_TOP
        );
        serial_println!(
            "[kernel] kernel page {:#x} -> pa {:#x} (U/S=0)",
            0x1000u64,
            tables.translate(0x1000).expect("kernel mapped")
        );
    }

    // --- phase 1: hello + exit(0) -----------------------------------------
    let hello = userprog::hello_program();
    // SAFETY: the code page is mapped and owned by the kernel.
    unsafe { copy_program(hello, memory.page(PAGE_USER_CODE)) };
    serial_println!(
        "[kernel] phase 1: {} byte user program at {:#x}, entering ring 3",
        hello.len(),
        paging::USER_CODE_ADDR
    );
    // SAFETY: user pages, GDT/TSS and IDT are installed; single-threaded.
    let hello_code =
        unsafe { usermode::run_user(paging::USER_CODE_ADDR, paging::USER_STACK_TOP) };
    serial_println!(
        "[kernel] back in ring 0 (saved rsp {:#x}): user exit code = {}",
        usermode::saved_kernel_rsp(),
        hello_code
    );
    let hello_ok = hello_code == 0;

    // --- phase 2: faulting program -> #PF handler --------------------------
    let fault = userprog::fault_program();
    // SAFETY: same code page, kernel-owned.
    unsafe { copy_program(fault, memory.page(PAGE_USER_CODE)) };
    serial_println!("[kernel] phase 2: faulting user program (writes kernel memory)");
    // SAFETY: as above; the #PF handler terminates the program.
    let fault_code =
        unsafe { usermode::run_user(paging::USER_CODE_ADDR, paging::USER_STACK_TOP) };
    serial_println!(
        "[kernel] faulting program exit code = {} (expected {})",
        fault_code,
        userprog::FAULT_EXIT_CODE
    );
    let fault_ok = fault_code == userprog::FAULT_EXIT_CODE;

    if hello_ok && fault_ok {
        serial_println!("USERMODE SELFTEST OK");
    } else {
        serial_println!("USERMODE SELFTEST FAILED");
    }
    shutdown()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[panic] {}", info);
    idt::halt()
}
