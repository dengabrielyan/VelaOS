//! The kernel proper, running after `ExitBootServices`.
//!
//! Sequence: own GDT -> own IDT -> PIC/PIT -> memory management -> build and
//! load **our own** 4-level page tables -> mapping proof under the new CR3 ->
//! interrupts on -> persistent serial shell.

use crate::frame::FrameAllocator;
use crate::heap::Heap;
use crate::paging::AddressSpace;
use crate::shell::{self, Command, Edit, LineEditor};
use crate::{
    KERNEL_NAME, KERNEL_VERSION, BootInfo, gdt, idt, mapping_test, memory, pic, port, serial, vm,
    kprint, kprintln,
};

/// Ticks to wait for after the CR3 switch to prove the timer still fires.
const TICKS_AFTER_SWITCH: u64 = 2;

pub fn main(boot_info: &BootInfo) -> ! {
    kprintln!();
    kprintln!("{} kernel v{}: taking over the machine", KERNEL_NAME, KERNEL_VERSION);

    gdt::init();
    kprintln!(
        "GDT: loaded ({} entries), CS={:#06x} SS={:#06x} TR={:#06x}",
        gdt::GDT_ENTRIES,
        gdt::current_cs(),
        gdt::current_ss(),
        gdt::current_tr()
    );

    idt::init();
    idt::status();
    kprintln!();

    pic::init();
    let (master_mask, slave_mask) = pic::masks();
    kprintln!(
        "PIC: remapped to vectors 32..47, IRQ0 unmasked (masks master={:#04x} slave={:#04x})",
        master_mask,
        slave_mask
    );
    let hz = pic::pit_init(100);
    kprintln!("PIT: channel 0 mode 3 programmed, ~{} Hz", hz);

    let Some(mut memory) = memory::init(boot_info) else {
        fail("memory initialization");
    };
    if !memory::selftest(&mut memory) {
        fail("memory self-test");
    }
    kprintln!("MEMORY TESTS: OK");

    // EFER.NXE must be set before an NX leaf can be installed.
    let (nxe_before, nxe_after) = port::enable_nxe();
    if nxe_before == nxe_after {
        kprintln!("PAGING: EFER.NXE already enabled ({:#x})", nxe_after);
    } else {
        kprintln!("PAGING: EFER.NXE enabled ({:#x} -> {:#x})", nxe_before, nxe_after);
    }

    // --- build and load the kernel's own page tables ---------------------
    let Some(mut ks) = vm::init(boot_info, &mut memory.allocator) else {
        fail("paging initialization");
    };
    kprintln!(
        "PAGING: identity mapped {} descriptor(s), {} MiB of descriptor bytes{}",
        ks.descriptors,
        ks.descriptor_bytes / (1024 * 1024),
        if ks.skipped > 0 { " (some non-canonical descriptors skipped)" } else { "" }
    );
    kprintln!(
        "PAGING: CR3 {:#018x} (firmware) -> {:#018x} (kernel PML4), still executing",
        ks.old_cr3,
        ks.new_cr3
    );
    if port::read_cr3() != ks.new_cr3 {
        fail("CR3 switch did not take effect");
    }
    kprintln!("PAGING: CR3 confirmed active, code/stack/data reachable through our tables");

    // The heap lives in frames that are only identity mapped by our own
    // tables now; using it proves the mapping is complete.
    let Some(ptr) = memory.heap.alloc(64, 16) else {
        fail("heap after paging");
    };
    // SAFETY: 64 bytes were just allocated at `ptr`.
    let heap_ok = unsafe {
        core::ptr::write_bytes(ptr, 0xa5, 64);
        core::slice::from_raw_parts(ptr, 64).iter().all(|byte| *byte == 0xa5)
    };
    if !heap_ok || memory.heap.free(ptr).is_err() {
        fail("heap after paging");
    }
    kprintln!(
        "PAGING: heap still works after CR3 switch (64-byte alloc/write/read/free at {:#x})",
        ptr as usize
    );

    if !mapping_test::run(&mut ks.space) {
        fail("mapping test");
    }

    // --- interrupts must still arrive on the new page tables -------------
    port::sti();
    let before = idt::ticks();
    while idt::ticks() < before + TICKS_AFTER_SWITCH {
        port::hlt();
    }
    kprintln!(
        "PAGING: timer still works after CR3 switch ({} -> {} ticks), interrupts enabled",
        before,
        idt::ticks()
    );

    kprintln!();
    kprintln!("{} v{} shell ready (type 'help')", KERNEL_NAME, KERNEL_VERSION);
    run_shell(&mut ks.space, &mut memory.heap)
}

/// Print a failure marker and halt. Halting (rather than powering off) makes
/// `run.sh` time out with a visible failure instead of a misleading success.
pub fn fail(what: &str) -> ! {
    kprintln!();
    kprintln!("KERNEL SELFTEST FAILED: {}", what);
    serial::flush();
    port::cli();
    loop {
        port::hlt();
    }
}

/// ACPI S5 power-off on QEMU q35, with an older-chipset fallback.
pub fn shutdown() -> ! {
    port::cli();
    kprintln!("SHUTDOWN: ACPI S5 poweroff (q35 PM1a_CNT=0x604)");
    serial::flush();
    // SAFETY: these are the ACPI PM1a control ports of q35 / older PC chipsets.
    unsafe {
        port::outw(0x604, 0x2000); // SLP_TYP=S5 (2) << 10 | SLP_EN
        port::outw(0xb004, 0x2000); // fallback: PIIX4-style PM1a_CNT
    }
    loop {
        port::hlt();
    }
}

/// Reset the machine through the ACPI reset register; QEMU runs with
/// `-no-reboot`, so the host sees QEMU exit instead of a reboot loop.
fn reboot() -> ! {
    port::cli();
    kprintln!("REBOOT: resetting via the ACPI reset register (0xCF9)");
    serial::flush();
    // SAFETY: 0xCF9 is the standard reset control register; 0x02 = warm reset
    // request, then 0x06 = system reset.
    unsafe {
        port::outb(0xCF9, 0x02);
        port::outb(0xCF9, 0x06);
    }
    loop {
        port::hlt();
    }
}

/// The hardware-facing shell loop: COM1 input, line editing, command
/// dispatch. Blocks forever (the only exits are `reboot`/`shutdown`).
fn run_shell(
    space: &mut AddressSpace<&mut FrameAllocator<'static>>,
    heap: &mut Heap<'static>,
) -> ! {
    let mut editor = LineEditor::new();
    kprint!("{}", shell::PROMPT);
    loop {
        // Wake at least every PIT tick; the UART has no interrupt enabled.
        let Some(byte) = serial::try_read() else {
            port::hlt();
            continue;
        };
        match editor.feed(byte) {
            Edit::Echo(byte) => serial::write_byte(byte),
            Edit::Backspace => serial::write_str("\x08 \x08"),
            Edit::Full => {}
            Edit::Ignored => {}
            Edit::Line => {
                serial::write_str("\n");
                let command = shell::parse(editor.line());
                match command {
                    Command::Empty => {}
                    Command::Help => kprintln!("{}", shell::HELP_TEXT),
                    Command::Ticks => {
                        kprintln!("TICKS: {} (PIT ~100 Hz)", idt::ticks());
                    }
                    Command::Mem => command_mem(space, heap),
                    Command::Paging => command_paging(space),
                    Command::Clear => {
                        for _ in 0..40 {
                            kprintln!();
                        }
                    }
                    Command::Reboot => reboot(),
                    Command::Shutdown => shutdown(),
                    Command::Selftest => {
                        if command_selftest(space, heap) {
                            kprintln!("KERNEL SELFTEST OK");
                        } else {
                            kprintln!("KERNEL SELFTEST FAILED");
                        }
                        shutdown();
                    }
                    Command::Unknown => {
                        kprintln!("unknown command: {}", editor.line());
                        kprintln!("{}", shell::HELP_TEXT);
                    }
                }
                editor.clear();
                kprint!("{}", shell::PROMPT);
            }
        }
    }
}

fn command_mem(
    space: &mut AddressSpace<&mut FrameAllocator<'static>>,
    heap: &mut Heap<'static>,
) {
    let frames = space.frames().stats();
    kprintln!(
        "MEM: frames managed={} free={} allocated={} alloc_calls={} free_calls={}",
        frames.managed_frames,
        frames.free_frames,
        frames.allocated_frames,
        frames.alloc_calls,
        frames.free_calls
    );
    let heap = heap.stats();
    kprintln!(
        "MEM: heap total={} KiB free={} KiB used={} KiB allocs={} frees={}",
        heap.total_bytes / 1024,
        heap.free_bytes / 1024,
        heap.used_bytes / 1024,
        heap.allocations,
        heap.frees
    );
}

fn command_paging(space: &mut AddressSpace<&mut FrameAllocator<'static>>) {
    let mut present = 0;
    let mut indices = [0usize; 8];
    let mut listed = 0;
    for index in 0..crate::paging::ENTRIES_PER_TABLE {
        if space.pml4_entry(index).map(|entry| entry.is_present()).unwrap_or(false) {
            present += 1;
            if listed < indices.len() {
                indices[listed] = index;
                listed += 1;
            }
        }
    }
    kprint!(
        "PAGING: CR3 {:#018x}, PML4 physical {:#x}, {} PML4 entry(s) present",
        port::read_cr3(),
        space.pml4_phys(),
        present
    );
    if listed > 0 {
        kprint!(" [");
        for (slot, index) in indices[..listed].iter().enumerate() {
            if slot > 0 {
                kprint!(", ");
            }
            kprint!("{}", index);
        }
        if present > listed {
            kprint!(", ...");
        }
        kprint!("]");
    }
    kprintln!();
    if !mapping_test::run(space) {
        kprintln!("PAGING TEST: FAILED (see above)");
    }
}

/// `selftest`: deterministic checks, then the caller powers off.
fn command_selftest(
    space: &mut AddressSpace<&mut FrameAllocator<'static>>,
    heap: &mut Heap<'static>,
) -> bool {
    // Frame allocator: allocate, use through the identity map, free.
    let Some(frame) = space.frames_mut().alloc() else {
        kprintln!("SELFTEST: FAILED (no frame)");
        return false;
    };
    // SAFETY: the frame was just allocated and conventional RAM is identity
    // mapped by the kernel's page tables.
    let frame_ok = unsafe {
        (frame as *mut u64).write_volatile(0x5e1f_7e57_0000_0001);
        (frame as *const u64).read_volatile() == 0x5e1f_7e57_0000_0001
    };
    let _ = space.frames_mut().free(frame);
    if !frame_ok {
        kprintln!("SELFTEST: FAILED (frame write/read)");
        return false;
    }
    kprintln!("SELFTEST: frame alloc/write/read/free OK");

    // Heap: allocate, fill, verify, free.
    let Some(ptr) = heap.alloc(128, 16) else {
        kprintln!("SELFTEST: FAILED (no heap block)");
        return false;
    };
    // SAFETY: 128 bytes were just allocated at `ptr`.
    let heap_ok = unsafe {
        core::ptr::write_bytes(ptr, 0x3c, 128);
        core::slice::from_raw_parts(ptr, 128).iter().all(|byte| *byte == 0x3c)
    };
    if !heap_ok || heap.free(ptr).is_err() {
        kprintln!("SELFTEST: FAILED (heap write/read/free)");
        return false;
    }
    kprintln!("SELFTEST: heap alloc/write/read/free OK");

    // Interrupts: ticks advance.
    let before = idt::ticks();
    let mut spins = 0u64;
    while idt::ticks() < before + TICKS_AFTER_SWITCH && spins < 100_000_000 {
        port::hlt();
        spins += 1;
    }
    if idt::ticks() < before + TICKS_AFTER_SWITCH {
        kprintln!("SELFTEST: FAILED (timer did not advance from {})", before);
        return false;
    }
    kprintln!("SELFTEST: timer advanced {} -> {} ticks", before, idt::ticks());

    // Paging: fresh mapping under the active CR3.
    mapping_test::run(space)
}
