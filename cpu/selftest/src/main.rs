//! UEFI selftest for the `rustos-cpu` crate.
//!
//! What it does, in order:
//!
//! 1. Print a banner on COM1 and validate the UEFI system table.
//! 2. `ExitBootServices` before replacing the firmware descriptor tables.
//! 3. Install GDT/TSS/IDT, remap the PIC, program the PIT at 100 Hz.
//! 4. Spawn three kernel threads with distinct stacks; each counts work
//!    iterations and prints its name.
//! 5. Let the PIT preempt the threads for a few hundred ticks, then ask
//!    them to exit and verify that every thread ran and that no single
//!    thread monopolized the CPU.
//! 6. Print `CPU SELFTEST OK` and shut down through ACPI S5 (q35).
//!
//! Build/run: `./run.sh`.

#![no_std]
#![no_main]

mod uefi;

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustos_cpu::asm::{self, InterruptGuard};
use rustos_cpu::sched::{self, ThreadId, ThreadState};
use rustos_cpu::stack::Stack;
use rustos_cpu::{console, gdt, interrupts, pic, pit, serial};

use uefi::{
    BootServices, Handle, MemoryDescriptor, Status, SystemTable, EFI_ABORTED, EFI_BUFFER_TOO_SMALL,
    EFI_SUCCESS,
};

/// Print a line with interrupts disabled so threads never interleave.
macro_rules! sprintln {
    ($($arg:tt)*) => {{
        let _guard = InterruptGuard::new();
        console::print_fmt(format_args!($($arg)*));
        console::print("\r\n");
    }};
}

// --- UEFI plumbing ---------------------------------------------------------

const MMAP_BUFFER_SIZE: usize = 16 * 1024;

/// Buffer for `GetMemoryMap`; static because ExitBootServices must not
/// allocate. `u64` elements keep it 8-byte aligned like `EFI_MEMORY_DESCRIPTOR`.
static mut MMAP_BUFFER: [u64; MMAP_BUFFER_SIZE / 8] = [0; MMAP_BUFFER_SIZE / 8];

/// Leave Boot Services. On success no UEFI service may be called again
/// (except Runtime Services, which this selftest does not use).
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
            sprintln!(
                "[cpu-selftest] memory map: {} bytes, {} bytes/entry, version {}",
                size,
                descriptor_size,
                descriptor_version
            );
            return Ok(());
        }
        // The map changed between GetMemoryMap and ExitBootServices (an
        // event fired): get a fresh key and retry.
        size = MMAP_BUFFER_SIZE;
    }
    Err(EFI_ABORTED)
}

// --- Termination -----------------------------------------------------------

/// Shut the machine down: ACPI S5 on q35, then a clean halt.
fn shutdown() -> ! {
    console::print("\r\n[cpu-selftest] shutdown: ACPI S5 (port 0x604)\r\n");
    // SAFETY: PM1a control at 0x604 is the q35 ACPI sleep port; writing
    // SLP_TYP=5|SLP_EN powers the machine off. If ACPI is unavailable the
    // machine simply halts below.
    unsafe {
        asm::cli();
        asm::outw(0x604, 0x2000);
    }
    loop {
        // SAFETY: ring 0; nothing left to do.
        unsafe {
            asm::cli();
            asm::hlt();
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    console::print("\r\n[cpu-selftest] PANIC: ");
    console::print_fmt(format_args!("{}", info));
    console::print("\r\n");
    shutdown()
}

// --- Kernel threads --------------------------------------------------------

const THREADS: usize = 3;
/// Spin iterations per counted work unit (keeps counters proportional to
/// CPU time rather than to raw loop speed).
const WORK_PER_ITERATION: u32 = 20_000;
/// Print a line every this many iterations.
const PRINT_EVERY: u64 = 200;
/// How many PIT ticks the preemption phase runs.
const TARGET_TICKS: u64 = 300;

static COUNTERS: [AtomicU64; THREADS] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
static STOP: AtomicBool = AtomicBool::new(false);

static STACK_A: Stack<8192> = Stack::new();
static STACK_B: Stack<8192> = Stack::new();
static STACK_C: Stack<8192> = Stack::new();

/// Hold distinct per-thread values across PIT preemption. The other two
/// threads overwrite both the first and last XMM register and use different
/// MXCSR rounding modes. Also check that the interrupted DF survives iretq.
///
/// # Safety
/// Ring 0 with IRQ0 unmasked, interrupts enabled, and tag in 1..=3.
#[unsafe(naked)]
unsafe extern "sysv64" fn check_context(tag: u64) -> u64 {
    core::arch::naked_asm!(
        "sub rsp, 16",
        "stmxcsr [rsp]",
        "mov ecx, edi",
        "shl ecx, 13",
        "or ecx, 0x1f80",
        "mov [rsp + 4], ecx",
        "ldmxcsr [rsp + 4]",
        "movq xmm0, rdi",
        "mov rsi, rdi",
        "not rsi",
        "movq xmm15, rsi",
        "std",
        "hlt",
        "pushfq",
        "pop rdx",
        "cld",
        "stmxcsr [rsp + 4]",
        "ldmxcsr [rsp]",
        "cmp ecx, [rsp + 4]",
        "jne 2f",
        "test edx, 0x400",
        "jz 2f",
        "movq rax, xmm0",
        "cmp rax, rdi",
        "jne 2f",
        "movq rax, xmm15",
        "cmp rax, rsi",
        "jne 2f",
        "mov eax, 1",
        "jmp 3f",
        "2:",
        "xor eax, eax",
        "3:",
        "add rsp, 16",
        "ret",
    );
}

/// Body shared by the three threads: fixed work, then count and print.
fn thread_body(index: usize, name: &'static str) -> ! {
    // SAFETY: thread entries start with IF=1 on the initialized CPU.
    if unsafe { check_context(index as u64 + 1) } != 1 {
        sprintln!(
            "[cpu-selftest] FAIL: register corruption in thread {}",
            name
        );
        shutdown();
    }
    sprintln!(
        "[thread {}] XMM0/XMM15, MXCSR and DF preserved across IRQ0",
        name
    );
    loop {
        if STOP.load(Ordering::Relaxed) {
            sprintln!(
                "[thread {}] exiting after {} iterations",
                name,
                COUNTERS[index].load(Ordering::Relaxed)
            );
            sched::exit();
        }
        for _ in 0..WORK_PER_ITERATION {
            core::hint::spin_loop();
        }
        let count = COUNTERS[index].fetch_add(1, Ordering::Relaxed) + 1;
        if count % PRINT_EVERY == 0 {
            sprintln!(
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

// --- Entry point -----------------------------------------------------------

/// UEFI entry point (`efi_main`). UEFI passes a valid image handle and
/// system table.
#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    serial::init();
    sprintln!("[cpu-selftest] rustos-cpu selftest: GDT/TSS, IDT, PIC, PIT, preemptive threads");

    if system_table.is_null() {
        sprintln!("[cpu-selftest] FAIL: null SystemTable");
        shutdown();
    }
    // SAFETY: UEFI passes a valid SystemTable for the lifetime of the app.
    let table = unsafe { &*system_table };
    if table.boot_services.is_null() {
        sprintln!("[cpu-selftest] FAIL: null Boot Services");
        shutdown();
    }
    // SAFETY: checked non-null above; valid until ExitBootServices.
    let boot = unsafe { &*table.boot_services };

    // OVMF arms a watchdog; make sure it cannot reset us mid-test.
    let _ = (boot.set_watchdog_timer)(0, 0, 0, core::ptr::null_mut());

    // From here on the firmware's interrupt state is not trusted: the PIC,
    // IDT and GDT are about to be replaced.
    // SAFETY: ring 0; our own IDT is installed before interrupts are
    // enabled again.
    unsafe { asm::cli() };

    sprintln!("[cpu-selftest] exiting Boot Services");
    match exit_boot_services(boot, image) {
        Ok(()) => sprintln!("[cpu-selftest] ExitBootServices: done, running without firmware"),
        Err(status) => {
            sprintln!(
                "[cpu-selftest] FAIL: ExitBootServices failed (status 0x{:x})",
                status
            );
            shutdown();
        }
    }

    // No UEFI call happens after this point (shutdown uses ACPI directly).

    sprintln!("[cpu-selftest] installing GDT/TSS, IDT; remapping PIC; starting PIT at 100 Hz");
    // SAFETY: ring 0, interrupts disabled, firmware services no longer
    // needed.
    unsafe { rustos_cpu::init(100) };
    interrupts::set_fatal_hook(Some(shutdown));

    let tss_rsp0 = unsafe { gdt::tss().rsp0 };
    sprintln!(
        "[cpu-selftest] GDT loaded, TSS rsp0={:#x}, IDT loaded with {} gates",
        tss_rsp0,
        interrupts::IDT_ENTRIES
    );
    sprintln!(
        "[cpu-selftest] PIC remapped to vectors {}..{}, PIT running at {} Hz",
        pic::IRQ_BASE,
        pic::IRQ_BASE + pic::IRQ_COUNT - 1,
        pit::frequency()
    );
    sched::init();
    // SAFETY: the stacks belong to this single-threaded program and
    // interrupts are disabled.
    let ids: [ThreadId; THREADS] = unsafe {
        [
            sched::spawn(thread_a, STACK_A.bytes()).expect("spawn thread A"),
            sched::spawn(thread_b, STACK_B.bytes()).expect("spawn thread B"),
            sched::spawn(thread_c, STACK_C.bytes()).expect("spawn thread C"),
        ]
    };
    sprintln!(
        "[cpu-selftest] spawned threads A={} B={} C={} on separate 8 KiB stacks",
        ids[0].index(),
        ids[1].index(),
        ids[2].index()
    );

    // Unmask IRQ0 and let the PIT preempt.
    // SAFETY: the IDT has a gate for vector 32.
    unsafe {
        pic::unmask(0);
        asm::sti();
    }
    sprintln!(
        "[cpu-selftest] interrupts on, waiting for {} PIT ticks",
        TARGET_TICKS
    );

    while pit::ticks() < TARGET_TICKS {
        // SAFETY: interrupts are enabled; hlt wakes on the next IRQ.
        unsafe { asm::hlt() };
    }

    // Ask the threads to exit and wait (bounded) until they are dead.
    STOP.store(true, Ordering::Relaxed);
    let deadline = pit::ticks() + 100;
    while !ids
        .iter()
        .all(|id| sched::thread_state(*id) == Some(ThreadState::Dead))
        && pit::ticks() < deadline
    {
        // SAFETY: interrupts are enabled.
        unsafe { asm::hlt() };
    }

    let ticks = pit::ticks();
    let counters = [
        COUNTERS[0].load(Ordering::Relaxed),
        COUNTERS[1].load(Ordering::Relaxed),
        COUNTERS[2].load(Ordering::Relaxed),
    ];
    let total: u64 = counters.iter().sum();
    let stats = sched::stats();
    let dead = ids
        .iter()
        .filter(|id| sched::thread_state(**id) == Some(ThreadState::Dead))
        .count();

    sprintln!(
        "[cpu-selftest] ticks={} switches={} exited_threads={}",
        ticks,
        stats.switches,
        dead
    );
    sprintln!(
        "[cpu-selftest] counters: A={} B={} C={} (total {})",
        counters[0],
        counters[1],
        counters[2],
        total
    );

    let mut failures = 0u32;
    if ticks < TARGET_TICKS {
        sprintln!("[cpu-selftest] FAIL: timer did not advance");
        failures += 1;
    }
    if stats.switches < TARGET_TICKS {
        sprintln!("[cpu-selftest] FAIL: too few context switches");
        failures += 1;
    }
    if dead != THREADS {
        sprintln!("[cpu-selftest] FAIL: not every thread reached the dead state");
        failures += 1;
    }
    for (index, count) in counters.iter().enumerate() {
        let name = ["A", "B", "C"][index];
        if *count == 0 {
            sprintln!("[cpu-selftest] FAIL: thread {} never ran", name);
            failures += 1;
        } else if *count * 10 < total {
            sprintln!("[cpu-selftest] FAIL: thread {} was starved", name);
            failures += 1;
        } else if *count * 2 > total {
            sprintln!("[cpu-selftest] FAIL: thread {} monopolized the CPU", name);
            failures += 1;
        }
    }

    if failures == 0 {
        sprintln!("CPU SELFTEST OK");
        sprintln!(
            "[cpu-selftest] A={} B={} C={} ticks={} switches={}",
            counters[0],
            counters[1],
            counters[2],
            ticks,
            stats.switches
        );
    } else {
        sprintln!("CPU SELFTEST FAILED ({} checks)", failures);
    }
    shutdown()
}
