//! UEFI selftest for `rustos-mm`.
//!
//! The application:
//!
//! 1. reads the firmware memory map,
//! 2. calls `ExitBootServices` (so no firmware code runs afterwards),
//! 3. builds a [`rustos_mm::FrameAllocator`] from the final memory map,
//! 4. builds a brand-new 4-level address space and identity maps every
//!    descriptor of the memory map (RAM, firmware data, MMIO) so the running
//!    code and stack survive a CR3 switch,
//! 5. maps a fresh virtual page to a freshly allocated physical frame,
//! 6. switches CR3 to the new address space, writes and reads a marker
//!    through the new virtual address,
//! 7. unmaps it, checks the translation is gone, restores CR3 and shuts the
//!    machine down through ACPI.

#![no_std]
#![no_main]

mod serial;
mod uefi;
mod fault;

use core::arch::asm;
use core::fmt::{self, Write as _};
use core::panic::PanicInfo;

use rustos_mm::frame::{
    storage_words_for_frames, FrameAllocator, MemoryRange, MemoryRegion, PAGE_SIZE,
};
use rustos_mm::paging::{AddressSpace, PageFlags};
use rustos_mm::MmError;

use serial::{outw, SerialWriter};
use uefi::{
    descriptor_at, is_error, Handle, MemoryDescriptor, PhysAddr, Status, SystemTable,
    EFI_CONVENTIONAL_MEMORY, EFI_LOADER_DATA, EFI_PAGE_SIZE,
};

macro_rules! fail {
    ($($arg:tt)*) => {
        fail_args(core::format_args!($($arg)*))
    };
}

/// Maximum number of firmware memory descriptors we accept.
const MAX_REGIONS: usize = 512;
/// Memory-map buffer size (firmware maps are a few KiB on OVMF).
const MAP_CAPACITY: usize = 64 * 1024;
/// A canonical higher-half address not used by the identity map.
const TEST_VIRT: u64 = 0xFFFF_8000_0000_1000;
/// Value written through the new mapping.
const MARKER: u64 = 0x4B32_4D4D_5F4F_4B21; // "K2MM_OK!"

#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    serial::init();
    println!("MM SELFTEST: start");

    // SAFETY: the firmware passes a valid system table to the entry point.
    let table = unsafe { &*system_table };
    // SAFETY: the system table always contains a valid boot services table.
    let boot = unsafe { &*table.boot_services };
    boot.disable_watchdog();

    // The map buffer and the bitmap must survive ExitBootServices, so they
    // are ordinary firmware allocations (`EfiLoaderData`).
    let map_ptr = boot
        .allocate_pool(EFI_LOADER_DATA, MAP_CAPACITY)
        .unwrap_or_else(|| fail!("AllocatePool for the memory map"));

    let mut map_size = MAP_CAPACITY;
    let mut map_key = 0;
    let mut desc_size = 0;
    let mut desc_version = 0;
    let status = boot.get_memory_map(
        &mut map_size,
        map_ptr as *mut MemoryDescriptor,
        &mut map_key,
        &mut desc_size,
        &mut desc_version,
    );
    if is_error(status) {
        fail!("GetMemoryMap (initial) -> {:#x}", status);
    }
    if desc_size < core::mem::size_of::<MemoryDescriptor>() {
        fail!("firmware descriptor size {} is too small", desc_size);
    }
    println!(
        "memory map: {} bytes, {} descriptors of {} bytes (version {})",
        map_size,
        map_size / desc_size,
        desc_size,
        desc_version
    );

    // Upper bound for the frame bitmap: the span of conventional memory.
    // Allocations can only turn conventional memory into loader data, so the
    // final map (taken right before ExitBootServices) never spans more.
    let mut lowest_usable = u64::MAX;
    let mut highest_usable = 0u64;
    for index in 0..map_size / desc_size {
        // SAFETY: the descriptor is inside the buffer we just filled.
        let desc = unsafe { descriptor_at(map_ptr as *const u8, desc_size, index) };
        if desc.memory_type != EFI_CONVENTIONAL_MEMORY {
            continue;
        }
        let end = desc
            .physical_start
            .saturating_add(desc.number_of_pages.saturating_mul(EFI_PAGE_SIZE));
        let start = desc.physical_start.div_ceil(PAGE_SIZE) * PAGE_SIZE;
        let end = end / PAGE_SIZE * PAGE_SIZE;
        if start < end {
            lowest_usable = lowest_usable.min(start);
            highest_usable = highest_usable.max(end);
        }
    }
    if highest_usable == 0 {
        fail!("no conventional memory in the firmware map");
    }
    let bitmap_words =
        storage_words_for_frames((highest_usable - lowest_usable) / PAGE_SIZE);
    let bitmap_bytes = bitmap_words * core::mem::size_of::<u64>();
    let bitmap_pages = bitmap_bytes.div_ceil(EFI_PAGE_SIZE as usize);
    let mut bitmap_addr: PhysAddr = 0;
    let status = boot.allocate_pages(EFI_LOADER_DATA, bitmap_pages, &mut bitmap_addr);
    if is_error(status) {
        fail!("AllocatePages for the bitmap -> {:#x}", status);
    }
    println!(
        "frame bitmap: {} words ({} KiB, {} pages) at {:#x}",
        bitmap_words,
        bitmap_bytes / 1024,
        bitmap_pages,
        bitmap_addr
    );

    // Leave boot services. The memory map key changes whenever anything is
    // allocated, so fetch the map and retry on failure.
    let mut attempts = 0;
    loop {
        map_size = MAP_CAPACITY;
        let status = boot.get_memory_map(
            &mut map_size,
            map_ptr as *mut MemoryDescriptor,
            &mut map_key,
            &mut desc_size,
            &mut desc_version,
        );
        if is_error(status) {
            fail!("GetMemoryMap (before exit) -> {:#x}", status);
        }
        let status = boot.exit_boot_services(image, map_key);
        if !is_error(status) {
            break;
        }
        attempts += 1;
        if attempts >= 8 {
            fail!("ExitBootServices -> {:#x}", status);
        }
    }
    // No firmware interrupt handlers are serviced any more.
    // SAFETY: `cli` is valid in ring 0 and needs no memory.
    unsafe { asm!("cli", options(nomem, nostack, preserves_flags)) };
    println!("ExitBootServices: ok");

    // --- memory map -> rustos-mm regions -------------------------------
    let descriptor_count = map_size / desc_size;
    if descriptor_count > MAX_REGIONS {
        fail!("{} memory descriptors exceed MAX_REGIONS", descriptor_count);
    }
    let mut regions = [MemoryRegion::EMPTY; MAX_REGIONS];
    for index in 0..descriptor_count {
        // SAFETY: the descriptor is inside the firmware-filled buffer.
        let desc = unsafe { descriptor_at(map_ptr as *const u8, desc_size, index) };
        let Some(len) = desc.number_of_pages.checked_mul(EFI_PAGE_SIZE) else {
            fail!("memory descriptor {} overflows", index);
        };
        regions[index] = MemoryRegion {
            base: desc.physical_start,
            len,
            usable: desc.memory_type == EFI_CONVENTIONAL_MEMORY,
        };
    }

    // The bitmap lives in `EfiLoaderData`, which is not conventional memory,
    // so the allocator can never hand it out. Reserve the null page anyway.
    let reserved = [MemoryRange::new(0, PAGE_SIZE)];
    // SAFETY: the bitmap allocation is `bitmap_pages` writable 4 KiB pages,
    // and it stays alive until the machine shuts down.
    let storage: &mut [u64] = unsafe {
        core::slice::from_raw_parts_mut(
            bitmap_addr as *mut u64,
            bitmap_pages * (EFI_PAGE_SIZE as usize / 8),
        )
    };
    let mut allocator =
        match FrameAllocator::new(&regions[..descriptor_count], &reserved, storage) {
            Ok(allocator) => allocator,
            Err(err) => fail!("FrameAllocator::new: {}", err),
        };
    let stats = allocator.stats();
    println!(
        "frames: base={:#x} total={} free={} reserved={} highest_usable={:#x}",
        stats.frame_base,
        stats.total_frames,
        stats.free_frames,
        stats.reserved_frames,
        stats.highest_usable_address
    );
    if stats.free_frames == 0 {
        fail!("frame allocator has no free frames");
    }

    // Exercise the corruption guards on real memory.
    let probe = allocator.alloc_frame().unwrap_or_else(|| fail!("probe alloc"));
    if let Err(err) = allocator.free_frame(probe) {
        fail!("probe free: {}", err);
    }
    match allocator.free_frame(probe) {
        Err(MmError::DoubleFree) => println!("double free of {:#x} rejected", probe),
        other => fail!("double free not rejected: {:?}", other),
    }

    enable_nxe();

    // --- build and identity-map a new address space --------------------
    let mut address_space = match AddressSpace::new(&mut allocator) {
        Ok(space) => space,
        Err(err) => fail!("AddressSpace::new: {}", err),
    };
    for region in &regions[..descriptor_count] {
        if region.len == 0 {
            continue;
        }
        if let Err(err) =
            address_space.identity_map_range(region.base, region.len, PageFlags::WRITABLE)
        {
            fail!(
                "identity map {:#x}+{:#x}: {}",
                region.base,
                region.len,
                err
            );
        }
    }
    println!(
        "identity mapped {} memory descriptors into PML4 {:#x}",
        descriptor_count,
        address_space.pml4_phys()
    );

    // A fresh physical frame mapped at a fresh virtual address.
    let data_frame = address_space
        .frames_mut()
        .alloc_frame()
        .unwrap_or_else(|| fail!("data frame alloc"));
    if let Err(err) = address_space.map_page(
        TEST_VIRT,
        data_frame,
        PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
    ) {
        fail!("map_page({:#x}): {}", TEST_VIRT, err);
    }
    match address_space.translate_full(TEST_VIRT) {
        Some(translation)
            if translation.phys == data_frame
                && translation.flags.contains(PageFlags::NO_EXECUTE) =>
        {
            println!(
                "mapped {:#x} -> {:#x} (writable, no-execute)",
                TEST_VIRT, data_frame
            );
        }
        other => fail!("unexpected translation: {:?}", other),
    }

    // --- switch CR3 and use the new mapping -----------------------------
    // SAFETY: the identity map covers every firmware descriptor, including
    // the code, stack and data currently in use.
    let old_cr3 = rustos_mm::current_cr3();
    println!("CR3: current {:#x} -> new {:#x}", old_cr3, address_space.pml4_phys());
    // SAFETY: as above; ring 0.
    unsafe { address_space.switch_to() };
    println!("CR3 switched, still executing");

    let cell = TEST_VIRT as *mut u64;
    // SAFETY: TEST_VIRT is mapped writable in the active address space.
    unsafe { cell.write_volatile(MARKER) };
    // SAFETY: as above.
    let read_back = unsafe { cell.read_volatile() };
    if read_back != MARKER {
        fail!("marker mismatch: wrote {:#x}, read {:#x}", MARKER, read_back);
    }
    // The same bytes must be visible at the physical frame address, which is
    // identity mapped.
    // SAFETY: `data_frame` is the allocated, mapped physical frame.
    let physical = unsafe { (data_frame as *const u64).read_volatile() };
    if physical != MARKER {
        fail!("physical view mismatch: {:#x}", physical);
    }
    println!("marker verified via new CR3: {:#x} (physical {:#x})", read_back, physical);

    // --- unmap and verify ----------------------------------------------
    let unmapped = match address_space.unmap_page(TEST_VIRT) {
        Ok(frame) => frame,
        Err(err) => fail!("unmap_page: {}", err),
    };
    if unmapped != data_frame {
        fail!("unmap returned {:#x}, expected {:#x}", unmapped, data_frame);
    }
    // SAFETY: ring 0; the page is no longer mapped.
    unsafe { address_space.flush_tlb_page(TEST_VIRT) };
    if address_space.translate(TEST_VIRT).is_some() {
        fail!("translation still present after unmap");
    }
    println!("{:#x} unmapped, translation reports unmapped", TEST_VIRT);

    // Stronger check: the CPU must actually raise #PF when the page is
    // touched. A one-shot handler skips the faulting instruction.
    if fault::verify_unmapped_access(TEST_VIRT) {
        println!("access to {:#x} raised #PF (handler caught it)", TEST_VIRT);
    } else {
        fail!("access to {:#x} did not fault", TEST_VIRT);
    }

    // --- back to firmware address space --------------------------------
    // SAFETY: the original CR3 was captured while it was active and its page
    // tables are untouched.
    unsafe { rustos_mm::x86_64::write_cr3(old_cr3) };
    println!("CR3 restored to {:#x}", old_cr3);

    println!("MM SELFTEST OK");
    shutdown()
}

/// Enable EFER.NXE so the NX page-table bit is legal.
fn enable_nxe() {
    const EFER: u32 = 0xC000_0080;
    const NXE: u64 = 1 << 11;
    let low: u32;
    let high: u32;
    // SAFETY: RDMSR/WRMSR are ring-0 instructions; EFER is a standard MSR.
    unsafe {
        asm!("rdmsr", in("ecx") EFER, out("eax") low, out("edx") high, options(nomem, nostack));
    }
    let efer = ((high as u64) << 32) | low as u64;
    if efer & NXE == 0 {
        let new = efer | NXE;
        // SAFETY: same as above; setting NXE is architecturally valid.
        unsafe {
            asm!(
                "wrmsr",
                in("ecx") EFER,
                in("eax") new as u32,
                in("edx") (new >> 32) as u32,
                options(nomem, nostack)
            );
        }
        println!("EFER.NXE enabled ({:#x} -> {:#x})", efer, new);
    } else {
        println!("EFER.NXE already enabled ({:#x})", efer);
    }
}

/// Shut the machine down, with a halt fallback.
fn shutdown() -> ! {
    println!("shutdown");
    // q35 ACPI PM1a control: SLP_TYP=2 (S5), SLP_EN.
    // SAFETY: ring 0 port I/O to the well-known ACPI PM register.
    unsafe { outw(0x604, 0x2000) };
    // Older chipsets use 0xB004; harmless if absent on q35.
    // SAFETY: as above.
    unsafe { outw(0xB004, 0x2000) };
    // Reset control register as a last resort; QEMU exits with -no-reboot.
    // SAFETY: as above.
    unsafe { outw(0xCF9, 0x06) };
    halt()
}

/// Halt the CPU forever.
fn halt() -> ! {
    loop {
        // SAFETY: HLT is a ring-0 instruction with no memory operands.
        unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
    }
}

/// Print a failure and shut down.
fn fail_args(args: fmt::Arguments<'_>) -> ! {
    serial::write_str("MM SELFTEST FAIL: ");
    let _ = SerialWriter.write_fmt(args);
    serial::write_str("\n");
    shutdown()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    fail_args(core::format_args!("panic: {}", info))
}
