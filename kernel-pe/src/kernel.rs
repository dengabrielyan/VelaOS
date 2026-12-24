//! The kernel proper, running after `ExitBootServices`.
//!
//! Sequence: own GDT -> own IDT -> PIC/PIT -> memory management -> self-tests
//! -> interrupts on -> observe real hardware timer ticks -> run the embedded
//! PE32+ `demo.exe` in kernel space -> observe more ticks -> power off.

use crate::{
    KERNEL_NAME, KERNEL_VERSION, BootInfo, gdt, idt, memory, pehost, peimage, pic, port, serial,
    kprintln,
};

/// Hardware timer ticks that must elapse before the PE runs (100 Hz PIT).
const TIMER_CHECK_TICKS: u64 = 20;
/// Hardware timer ticks that must elapse after the PE returns.
const POST_PE_TICKS: u64 = 5;
/// Safety bound for `hlt` wakeups while waiting for ticks: if something keeps
/// waking the CPU without IRQ0 advancing the counter, fail instead of looping
/// forever. (A completely dead timer leaves `hlt` asleep; the QEMU timeout in
/// `run.sh` is the backstop for that case.)
const MAX_HLT_WAKES: u32 = 3000;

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

    port::sti();
    kprintln!(
        "interrupts enabled (RFLAGS.IF={}), waiting for PIT IRQ0 with hlt",
        port::interrupts_enabled()
    );

    if !wait_ticks(TIMER_CHECK_TICKS) {
        fail("timer did not advance before the PE");
    }
    kprintln!(
        "[kernel-pe] timer: {} hardware ticks observed before the PE (PIT IRQ0 live)",
        TIMER_CHECK_TICKS
    );

    kprintln!(
        "[kernel-pe] running embedded demo.exe ({} bytes)",
        pehost::DEMO_EXE.len()
    );
    match pehost::run(&mut memory.allocator) {
        Ok(code) => {
            kprintln!("[kernel-pe] run_pe returned exit code {}", code);
            if !peimage::exit_ok(code) {
                fail("PE exit code is not 0");
            }
        }
        Err(error) => {
            kprintln!("[kernel-pe] run_pe failed: {}", error);
            fail("PE execution");
        }
    }

    let before = idt::ticks();
    if !wait_ticks(POST_PE_TICKS) {
        fail("timer did not advance after the PE");
    }
    let after = idt::ticks();
    kprintln!(
        "[kernel-pe] timer after the PE: {} -> {} (+{} ticks), interrupts still live",
        before,
        after,
        after - before
    );

    if !memory::kernel_action(&mut memory.heap) {
        fail("post-PE kernel action");
    }
    kprintln!("[kernel-pe] post-PE kernel action: heap alloc/write/read/free OK");

    kprintln!();
    kprintln!("KERNEL PE SELFTEST OK");
    serial::flush();
    shutdown();
}

/// Wait until the IRQ0 tick counter has advanced by `delta`, sleeping with
/// `hlt`. Returns false if the counter stops advancing.
fn wait_ticks(delta: u64) -> bool {
    let Some(target) = peimage::tick_deadline(idt::ticks(), delta) else {
        return false;
    };
    let mut wakes = 0u32;
    while idt::ticks() < target {
        port::hlt();
        wakes += 1;
        if wakes > MAX_HLT_WAKES {
            return false;
        }
    }
    true
}

/// Print a failure marker and halt. Halting (rather than powering off) makes
/// `run.sh` time out with a visible failure instead of a misleading success.
pub fn fail(what: &str) -> ! {
    kprintln!();
    kprintln!("KERNEL PE SELFTEST FAILED: {}", what);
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
