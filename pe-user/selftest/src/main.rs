//! UEFI selftest for `rustos-pe-user`: run the real `demo.exe` at CPL3.
//!
//! Boots under OVMF, allocates a private memory block, exits boot services,
//! installs its own page tables (kernel identity-mapped as supervisor,
//! PE image + thunk page + user stack with `U/S=1`), GDT/TSS and IDT, maps the
//! embedded `demo.exe` at a user virtual address, patches its `kernel32.dll`
//! imports to user-mode `int 0x80` thunks and enters ring 3 at the PE entry
//! point. `ExitProcess(0)` returns to the kernel, which prints
//! `PE-USER SELFTEST OK` and powers the machine off through ACPI.

#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

mod uefi;

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr;

use rustos_pe_loader::PeFile;
use rustos_pe_user::{
    gdt, idt, paging, pe_image, serial, serial_println, syscall, usermode,
};
use uefi::{efi_error, Boot, Handle, Status, SystemTable};

/// One UEFI allocation holds page tables, kernel stacks and all user pages.
const ALLOCATION_PAGES: usize = 64;
/// Everything the kernel touches must be identity-mapped.
const IDENTITY_MAP_SIZE: u64 = 0x1_0000_0000; // 4 GiB

// Page indices inside the allocation above.
const PAGE_TABLES: usize = 0; // 9 pages: PML4, PDPT+4 PDs, user PDPT/PD/PT
const PAGE_TSS_STACK: usize = 9; // 8 pages
const TSS_STACK_PAGES: usize = 8;
const PAGE_DF_STACK: usize = 17; // 4 pages, IST1 for #DF
const DF_STACK_PAGES: usize = 4;
const PAGE_IMAGE: usize = 21; // reserved for the PE image
const IMAGE_MAX_PAGES: usize = 16;
const PAGE_THUNKS: usize = 37; // 1 page
const PAGE_USER_STACK: usize = 38; // 16 pages = 64 KiB
const USER_STACK_PAGES: usize = 16;

const _: () = assert!(PAGE_USER_STACK + USER_STACK_PAGES <= ALLOCATION_PAGES);

// User virtual address layout (PML4 slot 255).
const USER_IMAGE_BASE: u64 = 0x0000_7FFF_0000_0000;
const USER_THUNK_BASE: u64 = 0x0000_7FFF_0001_0000;
const USER_STACK_BOTTOM: u64 = 0x0000_7FFF_0010_0000;
const USER_STACK_TOP: u64 = USER_STACK_BOTTOM + (USER_STACK_PAGES as u64) * paging::PAGE_SIZE;

/// The real Windows PE32+ demo, embedded at build time.
const DEMO_EXE: &[u8] = include_bytes!("../../../fixtures/demo.exe");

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
    serial_println!("[uefi] rustos-pe-user selftest: start (PE32+ at CPL3)");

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
        ptr::write_bytes(base as *mut u8, 0, ALLOCATION_PAGES * paging::PAGE_SIZE as usize)
    };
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
    // SAFETY: ring 0; NX is only enabled when the CPU reports support.
    let nx = unsafe { paging::ensure_nxe() };
    serial_println!(
        "[kernel] NX (no-execute) {}",
        if nx { "enabled" } else { "unavailable" }
    );

    let mut allocator = BumpAllocator::new(memory.page(PAGE_TABLES), memory.page(PAGE_TSS_STACK));
    let mut tables = paging::PageTables::new(&mut allocator).expect("PML4 frame");
    // SAFETY: the frames come from our exclusive allocation; the kernel and
    // user mappings use disjoint PML4 slots.
    unsafe {
        tables
            .identity_map_2m(&mut allocator, 0, IDENTITY_MAP_SIZE, paging::KERNEL_RW)
            .expect("identity map");
    }

    let pe = match PeFile::parse(DEMO_EXE) {
        Ok(pe) => pe,
        Err(error) => {
            serial_println!("[kernel] demo.exe is not a valid PE: {:?}", error);
            shutdown();
        }
    };
    let image_pages = match pe_image::page_count(&pe) {
        Ok(pages) if pages as usize <= IMAGE_MAX_PAGES => pages,
        Ok(pages) => {
            serial_println!(
                "[kernel] image needs {} pages, only {} reserved",
                pages,
                IMAGE_MAX_PAGES
            );
            shutdown();
        }
        Err(error) => {
            serial_println!("[kernel] bad PE size: {:?}", error);
            shutdown();
        }
    };
    let image_len = image_pages * paging::PAGE_SIZE;

    // SAFETY: the frames come from our exclusive allocation; the user VA
    // range is free in PML4 slot 255 and all user mappings share one PT.
    unsafe {
        for i in 0..image_pages {
            tables
                .map_page(
                    &mut allocator,
                    USER_IMAGE_BASE + i * paging::PAGE_SIZE,
                    memory.page(PAGE_IMAGE + i as usize),
                    paging::USER_RW,
                )
                .expect("image page");
        }
        tables
            .map_page(
                &mut allocator,
                USER_THUNK_BASE,
                memory.page(PAGE_THUNKS),
                paging::USER_RW,
            )
            .expect("thunk page");
        for i in 0..USER_STACK_PAGES {
            let mut flags = paging::USER_RW;
            if nx {
                flags |= paging::NO_EXECUTE;
            }
            tables
                .map_page(
                    &mut allocator,
                    USER_STACK_BOTTOM + i as u64 * paging::PAGE_SIZE,
                    memory.page(PAGE_USER_STACK + i),
                    flags,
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
    let df_stack_top = memory.page(PAGE_DF_STACK + DF_STACK_PAGES);
    // SAFETY: ring 0, interrupts disabled, static GDT/TSS storage.
    let selectors = unsafe { gdt::init(tss_stack_top) };
    // SAFETY: ring 0; the TSS is loaded, so IST1 can be filled in.
    unsafe { gdt::set_ist(0, df_stack_top) };
    // SAFETY: ring 0 with the GDT already loaded.
    unsafe { idt::init() };
    // SAFETY: ring 0; the TSS was initialized above.
    let rsp0 = unsafe { gdt::rsp0() };
    serial_println!(
        "[kernel] GDT+TSS loaded (ltr {:#x}): kernel cs={:#x} ss={:#x}, user cs={:#x} ss={:#x}, rsp0={:#x}, IST1={:#x}",
        selectors.tss,
        selectors.kernel_code,
        selectors.kernel_data,
        selectors.user_code | 3,
        selectors.user_data | 3,
        rsp0,
        df_stack_top
    );
    serial_println!(
        "[kernel] IDT loaded: int 0x80 gate DPL=3, #PF/#GP/#DF handlers installed"
    );

    // The kernel's writable view of the user pages. Supervisor writes are
    // allowed (SMAP is off); ring 3 can reach the same memory.
    let image = unsafe {
        core::slice::from_raw_parts_mut(USER_IMAGE_BASE as *mut u8, image_len as usize)
    };
    let thunk_page = unsafe {
        core::slice::from_raw_parts_mut(USER_THUNK_BASE as *mut u8, paging::PAGE_SIZE as usize)
    };
    serial_println!(
        "[kernel] demo.exe: {} bytes, SizeOfImage={:#x}, preferred ImageBase={:#x}, relocations={}",
        DEMO_EXE.len(),
        pe.size_of_image(),
        pe.image_base(),
        if pe_image::has_base_relocations(&pe) { "yes" } else { "none" }
    );

    let info = match pe_image::load_image(&pe, image, USER_IMAGE_BASE, thunk_page, USER_THUNK_BASE) {
        Ok(info) => info,
        Err(error) => {
            serial_println!("[kernel] PE setup failed: {:?}", error);
            shutdown();
        }
    };
    serial_println!(
        "[kernel] PE mapped at {:#x} (entry {:#x}), IAT -> thunks at {:#x} {:?}",
        USER_IMAGE_BASE,
        USER_IMAGE_BASE + info.entry_rva as u64,
        USER_THUNK_BASE,
        info.thunks_used
    );

    // Enforce W^X on the image and thunk pages now that they are populated.
    // SAFETY: the mappings are live and owned by us; invalidate() flushes the
    // changed entries.
    unsafe {
        for i in 0..image_pages {
            let va = USER_IMAGE_BASE + i * paging::PAGE_SIZE;
            let executable = pe_image::image_page_is_executable(&pe, i);
            let set = if nx && !executable {
                paging::NO_EXECUTE
            } else {
                0
            };
            tables
                .set_flags(va, set, paging::WRITABLE)
                .expect("protect image page");
            paging::invalidate(va);
        }
        tables
            .set_flags(USER_THUNK_BASE, 0, paging::WRITABLE)
            .expect("protect thunk page");
        paging::invalidate(USER_THUNK_BASE);
    }
    serial_println!(
        "[kernel] W^X: image pages {}, thunk page RX, stack RW{}",
        if nx {
            "RX/NX per section"
        } else {
            "RX (NX unavailable)"
        },
        if nx { " + NX" } else { "" }
    );

    let regions = [
        syscall::UserRegion::read_only(
            paging::UserRange::new(USER_IMAGE_BASE, USER_IMAGE_BASE + image_len)
                .expect("image range"),
        ),
        syscall::UserRegion::read_only(
            paging::UserRange::new(USER_THUNK_BASE, USER_THUNK_BASE + paging::PAGE_SIZE)
                .expect("thunk range"),
        ),
        syscall::UserRegion::writable(
            paging::UserRange::new(USER_STACK_BOTTOM, USER_STACK_TOP).expect("stack range"),
        ),
    ];
    // SAFETY: single-threaded kernel, before entering ring 3.
    unsafe {
        syscall::set_writer(serial::write_serial);
        syscall::set_user_regions(&regions);
    }
    for region in regions {
        serial_println!(
            "[kernel] user range {:#x}..{:#x} ({} bytes, {})",
            region.range.start(),
            region.range.end(),
            region.range.len(),
            if region.writable { "writable" } else { "read-only" }
        );
    }

    let entry = USER_IMAGE_BASE + info.entry_rva as u64;
    serial_println!(
        "[kernel] entering ring 3: rip={:#x} cs={:#x} ss={:#x} rflags={:#x} rsp={:#x}",
        entry,
        usermode::USER_CS,
        usermode::USER_SS,
        usermode::USER_RFLAGS,
        USER_STACK_TOP
    );
    // SAFETY: user pages, GDT/TSS and IDT are installed; single-threaded.
    let exit_code = unsafe { usermode::run_user(entry, USER_STACK_TOP) };
    serial_println!(
        "[kernel] back in ring 0 (saved rsp {:#x}): PE exit code = {}",
        usermode::saved_kernel_rsp(),
        exit_code
    );

    if exit_code == 0 && syscall::exit_code() == 0 {
        serial_println!("PE-USER SELFTEST OK");
    } else {
        serial_println!(
            "PE-USER SELFTEST FAILED (run_user={}, ExitProcess={})",
            exit_code,
            syscall::exit_code()
        );
    }
    shutdown()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("[panic] {}", info);
    idt::halt()
}
