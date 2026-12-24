//! UEFI selftest for `rustos-mouse`.
//!
//! After `ExitBootServices` the app installs the RustOS CPU layer
//! (GDT/TSS/IDT/PIC/PIT), patches IDT vector 44 with the mouse crate's IRQ12
//! stub, brings up the i8042 auxiliary port, unmasks IRQ12 and enables
//! interrupts. The QEMU driver then injects relative movement and a button
//! through the monitor; every decoded event must arrive through IRQ12 (the
//! handler's IRQ counter is printed), and the app finishes with
//! `MOUSE IRQ12 SELFTEST OK` followed by ACPI S5 shutdown.

#![no_std]
#![no_main]

mod uefi;

use core::arch::asm;
use core::panic::PanicInfo;

use rustos_cpu::asm::{self as cpu_asm, InterruptGuard};
use rustos_cpu::{console, interrupts, pic, pit};
use rustos_mouse::{
    self, install_irq12_handler, pop_event, set_packet_mode, unmask_irq12, IdtEntry, MouseEvent,
    MouseMode,
};

use uefi::{
    BootServices, Handle, MemoryDescriptor, Status, SystemTable, EFI_ABORTED, EFI_BUFFER_TOO_SMALL,
    EFI_SUCCESS,
};

/// Print a line with interrupts disabled so IRQ output never interleaves.
macro_rules! sprintln {
    ($($arg:tt)*) => {{
        let _guard = InterruptGuard::new();
        console::print_fmt(format_args!($($arg)*));
        console::print("\r\n");
    }};
}

const MMAP_BUFFER_SIZE: usize = 16 * 1024;

/// Buffer for `GetMemoryMap`; static because ExitBootServices must not
/// allocate. `u64` elements keep it 8-byte aligned like the UEFI descriptor.
static mut MMAP_BUFFER: [u64; MMAP_BUFFER_SIZE / 8] = [0; MMAP_BUFFER_SIZE / 8];

/// How long to wait for monitor-injected mouse events (100 Hz PIT ticks).
const EVENT_TIMEOUT_TICKS: u64 = 3_000;
/// Minimum decoded packets before the selftest may pass.
const REQUIRED_EVENTS: u64 = 4;

fn exit_boot_services(boot: &BootServices, image: Handle) -> Result<(), Status> {
    let mut size: usize = MMAP_BUFFER_SIZE;
    let mut key: usize = 0;
    let mut descriptor_size: usize = 0;
    let mut descriptor_version: u32 = 0;
    // SAFETY: taking the address of a static mut does not create a reference.
    let buffer = core::ptr::addr_of_mut!(MMAP_BUFFER) as *mut MemoryDescriptor;
    for _ in 0..8 {
        let status = (boot.get_memory_map)(
            &mut size,
            buffer,
            &mut key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status == EFI_BUFFER_TOO_SMALL {
            return Err(status);
        }
        if status != EFI_SUCCESS {
            return Err(status);
        }
        let status = (boot.exit_boot_services)(image, key);
        if status == EFI_SUCCESS {
            return Ok(());
        }
        // An event changed the map between the two calls: retry with a fresh
        // key.
        size = MMAP_BUFFER_SIZE;
    }
    Err(EFI_ABORTED)
}

/// Shut down via ACPI S5 (q35 PM1a control at 0x604), then halt cleanly.
fn shutdown() -> ! {
    sprintln!("[mouse-selftest] shutdown: ACPI S5 (port 0x604)");
    // SAFETY: q35's PM1a control port; SLP_TYP=5 | SLP_EN powers off. If ACPI
    // is unavailable the machine simply halts below.
    unsafe {
        cpu_asm::cli();
        cpu_asm::outw(0x604, 0x2000);
    }
    loop {
        // SAFETY: ring 0; nothing left to do.
        unsafe {
            cpu_asm::cli();
            cpu_asm::hlt();
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    console::print("\r\n[mouse-selftest] PANIC: ");
    console::print_fmt(format_args!("{}", info));
    console::print("\r\n");
    shutdown()
}

/// Read the current IDT base with `SIDT`.
fn idt_base() -> *mut IdtEntry {
    let mut descriptor = [0u8; 10];
    // SAFETY: the 10-byte buffer matches the IDTR operand size; SIDT writes
    // exactly that and has no other side effects.
    unsafe {
        asm!(
            "sidt [{0}]",
            in(reg) descriptor.as_mut_ptr(),
            options(nostack, preserves_flags)
        );
    }
    let base = u64::from_le_bytes([
        descriptor[2],
        descriptor[3],
        descriptor[4],
        descriptor[5],
        descriptor[6],
        descriptor[7],
        descriptor[8],
        descriptor[9],
    ]);
    base as *mut IdtEntry
}

fn mode_name(mode: MouseMode) -> &'static str {
    match mode {
        MouseMode::ThreeByte => "3-byte",
        MouseMode::FourByte => "4-byte (wheel)",
    }
}

fn log_event(index: u64, event: MouseEvent) {
    sprintln!(
        "[mouse] event #{} dx={} dy={} wheel={} left={} right={} middle={} irqs={}",
        index,
        event.dx,
        event.dy,
        event.wheel,
        event.buttons.left,
        event.buttons.right,
        event.buttons.middle,
        rustos_mouse::irq_count()
    );
}

#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    rustos_cpu::serial::init();
    sprintln!("[mouse-selftest] rustos-mouse IRQ12 selftest");

    if system_table.is_null() {
        sprintln!("[mouse-selftest] FAIL: null SystemTable");
        shutdown();
    }
    // SAFETY: UEFI passes a valid SystemTable for the lifetime of the app.
    let table = unsafe { &*system_table };
    if table.boot_services.is_null() {
        sprintln!("[mouse-selftest] FAIL: null Boot Services");
        shutdown();
    }
    // SAFETY: checked non-null above; valid until ExitBootServices.
    let boot = unsafe { &*table.boot_services };

    // OVMF arms a watchdog; make sure it cannot reset us mid-test.
    let _ = (boot.set_watchdog_timer)(0, 0, 0, core::ptr::null_mut());
    // SAFETY: ring 0; our own IDT is installed before interrupts are enabled.
    unsafe { cpu_asm::cli() };

    sprintln!("[mouse-selftest] exiting Boot Services");
    match exit_boot_services(boot, image) {
        Ok(()) => sprintln!("[mouse-selftest] ExitBootServices: done"),
        Err(status) => {
            sprintln!(
                "[mouse-selftest] FAIL: ExitBootServices status {:#x}",
                status
            );
            shutdown();
        }
    }

    sprintln!("[mouse-selftest] installing GDT/TSS/IDT/PIC/PIT");
    // SAFETY: ring 0, interrupts disabled, firmware services no longer
    // needed.
    unsafe { rustos_cpu::init(100) };
    interrupts::set_fatal_hook(Some(shutdown));

    let idt = idt_base();
    // SAFETY: rustos-cpu installed a 256-entry IDT; vector 44 belongs to
    // IRQ12. The legacy PIC is static and interrupts are disabled.
    if let Err(error) = unsafe { install_irq12_handler(idt, &rustos_mouse::LEGACY_PIC) } {
        sprintln!("[mouse] install FAILED: {}", error);
        shutdown();
    }
    sprintln!(
        "[mouse] patched IDT vector {} at {:#x}",
        rustos_mouse::IRQ12_VECTOR,
        idt as usize
    );

    // SAFETY: ring 0, interrupts disabled, i8042 present in QEMU q35.
    let mode = match unsafe { rustos_mouse::init() } {
        Ok(mode) => mode,
        Err(error) => {
            sprintln!("[mouse] init FAILED: {}", error);
            shutdown();
        }
    };
    sprintln!("[mouse] i8042 aux ready, packets: {}", mode_name(mode));

    // SAFETY: IRQ12 is still masked; the gate is installed.
    unsafe {
        set_packet_mode(mode);
        unmask_irq12();
        // IRQ0 drives the bounded timeout only; the CPU layer's vector 32
        // handler is already installed.
        pic::unmask(0);
        cpu_asm::sti();
    }

    sprintln!("[mouse] IRQ12 ready");

    let deadline = pit::ticks() + EVENT_TIMEOUT_TICKS;
    let mut events = 0u64;
    let mut saw_movement = false;
    let mut saw_left_button = false;

    loop {
        while let Some(event) = pop_event() {
            events += 1;
            saw_movement |= event.dx != 0 || event.dy != 0;
            saw_left_button |= event.buttons.left;
            log_event(events, event);
        }
        if events >= REQUIRED_EVENTS && saw_movement && saw_left_button {
            break;
        }
        if pit::ticks() >= deadline {
            sprintln!(
                "[mouse] timeout: events={} movement={} left_button={}",
                events,
                saw_movement,
                saw_left_button
            );
            break;
        }
        // SAFETY: interrupts are enabled; IRQ0/IRQ12 wake the CPU.
        unsafe { cpu_asm::hlt() };
    }

    let stats = rustos_mouse::stats();
    sprintln!(
        "[mouse] irqs={} bytes={} events={} dropped={} unexpected={} spurious={}",
        stats.irqs,
        stats.bytes,
        stats.events,
        stats.dropped_events,
        stats.unexpected_bytes,
        stats.spurious_irqs
    );
    if stats.irqs > 0 && events >= REQUIRED_EVENTS && saw_movement && saw_left_button {
        sprintln!("MOUSE IRQ12 SELFTEST OK");
    } else {
        sprintln!(
            "MOUSE IRQ12 SELFTEST FAILED (irqs={} events={} movement={} left_button={})",
            stats.irqs,
            events,
            saw_movement,
            saw_left_button
        );
    }
    shutdown()
}
