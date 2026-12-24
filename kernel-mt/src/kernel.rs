//! The kernel proper, running after `ExitBootServices`.
//!
//! Boot order:
//! 1. `rustos-cpu` installs the authoritative GDT/TSS, IDT, PIC and 100 Hz PIT.
//! 2. The kernel's own frame allocator and heap are built from the saved UEFI
//!    memory map and exercised with the v0.1 tests.
//! 3. The `rustos-cpu` round-robin scheduler starts three busy worker threads
//!    on separate static stacks. They never yield: every switch is PIT IRQ0.
//! 4. This controller context (scheduler thread 0) waits for a bounded tick
//!    count, asks the workers to exit, checks progress/fairness and prints the
//!    final tick, switch and per-thread counters.
//! 5. ACPI S5 powers QEMU off (clean `cli; hlt` fallback).

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustos_cpu::asm::{self, InterruptGuard};
use rustos_cpu::sched::{self, ThreadId, ThreadState};
use rustos_cpu::stack::Stack;
use rustos_cpu::{gdt, interrupts, pic, pit};
use rustos_kernel_mt::mt;

use crate::{BootInfo, KERNEL_NAME, KERNEL_VERSION, kprintln, memory, serial};

/// How long the preemptive phase runs (100 Hz PIT: 3 seconds).
const TARGET_TICKS: u64 = 300;
/// Worker threads A, B and C.
const THREADS: usize = 3;
/// Spin iterations per counted work unit. Keeps counters proportional to CPU
/// time instead of raw loop speed.
const WORK_PER_ITERATION: u32 = 10_000;
/// Print one progress line per worker every this many work units.
const PRINT_EVERY: u64 = 100;
/// Bound on waiting for the workers to observe `STOP` and exit.
const EXIT_DEADLINE_TICKS: u64 = 100;

static COUNTERS: [AtomicU64; THREADS] =
    [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
static STOP: AtomicBool = AtomicBool::new(false);

static STACK_A: Stack<8192> = Stack::new();
static STACK_B: Stack<8192> = Stack::new();
static STACK_C: Stack<8192> = Stack::new();

/// Print one complete line with interrupts disabled, so preemption cannot
/// interleave two threads' output.
macro_rules! sync_println {
    ($($arg:tt)*) => {{
        let _guard = InterruptGuard::new();
        kprintln!($($arg)*);
    }};
}

/// Console bridge used by the `rustos-cpu` exception handlers. Their strings
/// already contain CRLF, so write them verbatim.
pub fn cpu_console_writer(text: &str) {
    serial::write_raw_str(text);
}

/// Worker body: fixed busy work, then increment and periodically print.
/// It never yields; the PIT preempts it. It exits only after the controller
/// sets `STOP`.
fn thread_body(index: usize, name: &'static str) -> ! {
    loop {
        if STOP.load(Ordering::Acquire) {
            let count = COUNTERS[index].load(Ordering::Relaxed);
            sync_println!("[thread {}] exiting after {} iterations", name, count);
            sched::exit();
        }
        for _ in 0..WORK_PER_ITERATION {
            core::hint::spin_loop();
        }
        let count = COUNTERS[index].fetch_add(1, Ordering::Relaxed) + 1;
        if count % PRINT_EVERY == 0 {
            sync_println!(
                "[thread {}] iteration {} at tick {}",
                name,
                count,
                pit::ticks()
            );
        }
    }
}

extern "C" fn thread_a() -> ! {
    thread_body(0, "A")
}

extern "C" fn thread_b() -> ! {
    thread_body(1, "B")
}

extern "C" fn thread_c() -> ! {
    thread_body(2, "C")
}

fn all_dead(ids: &[ThreadId; THREADS]) -> bool {
    ids.iter()
        .all(|id| sched::thread_state(*id) == Some(ThreadState::Dead))
}

/// Kernel main after the UEFI stub exited Boot Services.
#[cfg_attr(feature = "fault-demo", allow(unreachable_code))]
pub fn main(boot_info: &BootInfo) -> ! {
    kprintln!();
    kprintln!(
        "{} kernel v{}: taking over the machine",
        KERNEL_NAME,
        KERNEL_VERSION
    );

    // SAFETY: ring 0, interrupts disabled, firmware services no longer used.
    // rustos-cpu installs the GDT/TSS, IDT, remaps the PIC and programs the PIT.
    unsafe { rustos_cpu::init(100) };

    // SAFETY: gdt::init ran just above and no other context can use the TSS
    // while interrupts are disabled.
    let tss_rsp0 = unsafe { gdt::tss().rsp0 };
    kprintln!(
        "GDT: rustos-cpu loaded {} entries (kernel CS={:#06x}, SS={:#06x}, TSS={:#06x}, rsp0={:#x})",
        gdt::GDT_ENTRIES,
        gdt::KERNEL_CODE,
        gdt::KERNEL_DATA,
        gdt::TSS_SELECTOR,
        tss_rsp0
    );
    kprintln!(
        "IDT: {} gates from rustos-cpu (exceptions 0-31, PIC IRQs 32-47, yield vector {:#x})",
        interrupts::IDT_ENTRIES,
        interrupts::YIELD_VECTOR
    );
    kprintln!(
        "PIC: 8259 pair remapped to vectors 32..47; IRQ0 will be the only unmasked line"
    );
    kprintln!(
        "PIT: channel 0 mode 3 at {} Hz ({} ms/tick), scheduler quantum {} tick(s)",
        pit::frequency(),
        1000 / pit::frequency().max(1),
        sched::QUANTUM_TICKS
    );

    let Some(mut memory) = memory::init(boot_info) else {
        fail("memory initialization");
    };
    if !memory::selftest(&mut memory) {
        fail("memory self-test");
    }
    kprintln!("MEMORY TESTS: OK");

    #[cfg(feature = "fault-demo")]
    {
        kprintln!();
        kprintln!("fault-demo: triggering #UD through the integrated rustos-cpu IDT");
        interrupts::set_fatal_hook(Some(fault_shutdown));
        // SAFETY: deliberately invalid instruction; the IDT handler reports it.
        unsafe { core::arch::asm!("ud2") };
        fail("fault demo returned unexpectedly");
    }

    sched::init();
    // SAFETY: the static stacks are exclusively owned by their threads and
    // interrupts are disabled; spawn only writes their initial frames.
    let spawned = unsafe {
        (
            sched::spawn(thread_a, STACK_A.bytes()),
            sched::spawn(thread_b, STACK_B.bytes()),
            sched::spawn(thread_c, STACK_C.bytes()),
        )
    };
    let ids = match spawned {
        (Some(a), Some(b), Some(c)) => [a, b, c],
        _ => fail("could not spawn A/B/C on the rustos-cpu scheduler"),
    };
    kprintln!(
        "scheduler: thread 0 is this controller; spawned A={} B={} C={} on separate 8 KiB stacks",
        ids[0].index(),
        ids[1].index(),
        ids[2].index()
    );
    kprintln!(
        "scheduler: round-robin, quantum {} tick(s), {} thread slots; workers never call yield",
        sched::QUANTUM_TICKS,
        sched::MAX_THREADS
    );
    kprintln!(
        "interrupts: enabling; PIT IRQ0 will preempt the busy workers (target {} ticks)",
        TARGET_TICKS
    );

    // SAFETY: the IDT has an IRQ0 gate, the PIT is programmed and the
    // scheduler is initialized.
    unsafe {
        pic::unmask(0);
        asm::sti();
    }

    // Controller thread 0: the PIT preempts this loop too. `hlt` is an idle
    // wait, not a scheduler yield.
    while pit::ticks() < TARGET_TICKS {
        // SAFETY: interrupts are enabled; the next IRQ wakes the CPU.
        unsafe { asm::hlt() };
    }

    STOP.store(true, Ordering::Release);
    sync_println!(
        "controller: {} ticks reached at tick {}, requesting worker exit",
        TARGET_TICKS,
        pit::ticks()
    );

    let deadline = pit::ticks().saturating_add(EXIT_DEADLINE_TICKS);
    while !all_dead(&ids) && pit::ticks() < deadline {
        // SAFETY: interrupts are enabled; workers and the timer keep running.
        unsafe { asm::hlt() };
    }
    if !all_dead(&ids) {
        fail("worker threads did not exit before the deadline");
    }

    let ticks = pit::ticks();
    let stats = sched::stats();
    let counters = [
        COUNTERS[0].load(Ordering::Relaxed),
        COUNTERS[1].load(Ordering::Relaxed),
        COUNTERS[2].load(Ordering::Relaxed),
    ];
    let fairness = mt::check_fairness(&counters);

    sync_println!(
        "scheduler stats: ticks={} context_switches={} current_thread={}",
        ticks,
        stats.switches,
        stats.current
    );
    sync_println!(
        "thread counters: A={} B={} C={} (total {})",
        counters[0],
        counters[1],
        counters[2],
        fairness.total
    );
    sync_println!(
        "thread states: A={:?} B={:?} C={:?}",
        sched::thread_state(ids[0]),
        sched::thread_state(ids[1]),
        sched::thread_state(ids[2])
    );
    sync_println!(
        "fairness: min={}% max={}% starved={} monopolized={} -> {}",
        fairness.min_share_percent(),
        fairness.max_share_percent(),
        fairness.starved,
        fairness.monopolized,
        if fairness.is_ok() { "PASS" } else { "FAIL" }
    );

    if ticks < TARGET_TICKS {
        fail("PIT did not reach the target tick count");
    }
    if stats.switches < TARGET_TICKS / 2 {
        fail("too few PIT-driven context switches");
    }
    if !fairness.is_ok() {
        fail("worker progress was unfair");
    }

    sync_println!();
    sync_println!("KERNEL MT SELFTEST OK");
    shutdown();
}

/// Print a failure marker and halt. Halting (rather than powering off) makes
/// `run.sh` time out with a visible failure instead of a misleading success.
pub fn fail(what: &str) -> ! {
    // SAFETY: ring 0. Masking interrupts also stops the scheduler so a broken
    // test cannot keep running behind the failure message.
    unsafe { asm::cli() };
    kprintln!();
    kprintln!("KERNEL MT SELFTEST FAILED: {}", what);
    serial::flush();
    loop {
        // SAFETY: interrupts are disabled; this halts permanently.
        unsafe { asm::hlt() };
    }
}

/// ACPI S5 power-off on QEMU q35, with a clean halt if ACPI does not act.
pub fn shutdown() -> ! {
    // SAFETY: ring 0; stop the scheduler before touching the ACPI port.
    unsafe { asm::cli() };
    kprintln!("ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)");
    serial::flush();
    // SAFETY: 0x604 is q35's PM1a control port; SLP_TYP=S5 (2) << 10 | SLP_EN.
    unsafe { asm::outw(0x604, 0x2000) };
    loop {
        // SAFETY: fallback when ACPI is unavailable: halt with interrupts off.
        unsafe { asm::hlt() };
    }
}

#[cfg(feature = "fault-demo")]
fn fault_shutdown() -> ! {
    // SAFETY: the exception gate already cleared IF; be explicit.
    unsafe { asm::cli() };
    kprintln!();
    kprintln!("FAULT DEMO: exception reported through the integrated IDT");
    serial::flush();
    // SAFETY: q35 PM1a control port; powers QEMU off so the demo can assert
    // the output and a zero exit status.
    unsafe { asm::outw(0x604, 0x2000) };
    loop {
        // SAFETY: fallback if ACPI is unavailable.
        unsafe { asm::hlt() };
    }
}
