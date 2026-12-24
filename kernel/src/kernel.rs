//! The kernel proper, running after `ExitBootServices`.
//!
//! Sequence: own GDT -> own IDT -> PIC/PIT -> memory management -> self-tests
//! -> interrupts on -> observe real hardware timer ticks -> power off.

use crate::{KERNEL_NAME, KERNEL_VERSION, BootInfo, gdt, idt, memory, pic, port, serial, kprintln};

/// Ticks at which the boot self-test prints a heartbeat (100 Hz PIT).
const HEARTBEAT_INTERVAL: u64 = 100;
const HEARTBEATS: u64 = 3;

#[cfg_attr(feature = "fault-demo", allow(unreachable_code))]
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

    #[cfg(feature = "fault-demo")]
    crate::fault_demo::run();

    port::sti();
    kprintln!(
        "interrupts enabled (RFLAGS.IF={}), waiting for PIT IRQ0 with hlt",
        port::interrupts_enabled()
    );

    let mut target = HEARTBEAT_INTERVAL;
    for _ in 0..HEARTBEATS {
        while idt::ticks() < target {
            port::hlt();
        }
        kprintln!(
            "heartbeat: {} hardware timer ticks (~{} s at 100 Hz)",
            target,
            target / 100
        );
        target += HEARTBEAT_INTERVAL;
    }

    kprintln!();
    kprintln!("KERNEL SELFTEST OK");
    serial::flush();
    shutdown();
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
    kprintln!("ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)");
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
