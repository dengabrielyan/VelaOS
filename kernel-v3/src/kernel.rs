// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! The kernel proper: one CPU layer, one address space, one console and the
//! preemptive shell.
//!
//! Sequence after `ExitBootServices`:
//! 1. build the framebuffer console over the Boot-Services RAM backbuffer;
//! 2. install `rustos-cpu`'s GDT/TSS, IDT, PIC and 100 Hz PIT (the only copy);
//! 3. build the frame allocator and heap from the saved memory map;
//! 4. build the kernel's own PML4, identity-map every firmware descriptor and
//!    load CR3;
//! 5. prove heap, map/read/unmap and a real expected #PF under the new CR3;
//! 6. start the round-robin scheduler, spawn a background kernel thread,
//!    unmask IRQ0 and prove PIT-driven preemption;
//! 7. run the shell in scheduler thread 0 (the controller thread).

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustos_console::keyboard::Keyboard;
use rustos_console::{FramebufferConsole, serial};
use rustos_cpu::asm::{self, InterruptGuard};
use rustos_cpu::stack::Stack;
use rustos_cpu::{gdt, interrupts, pic, pit, sched};
use rustos_kernel_v3::fs_shell::FsShell;
use rustos_kernel_v3::heap::Heap;
use rustos_kernel_v3::paging::{self, AddressSpace};
use rustos_kernel_v3::preemption::PreemptionEvidence;
use rustos_shell::{
    Command, CommandHandler, CommandResult, ConsoleSink, DefaultShell, SinkWriter, write_help,
};
use rustos_storage::ahci::Ahci;

use crate::memory;
use crate::{BootInfo, KERNEL_NAME, KERNEL_VERSION, arch, paging_test, sink, storage, vm};

/// PIT window used to prove preemption (100 Hz -> one second).
const PREEMPTION_WINDOW_TICKS: u64 = 100;
/// Spin iterations between background-thread counter increments.
const BACKGROUND_SPIN: u32 = 50_000;
/// Ticks allowed for the background thread to retire after the proof.
const BACKGROUND_STOP_TICKS: u64 = 50;
/// Background-thread stack.
static BACKGROUND_STACK: Stack<{ 16 * 1024 }> = Stack::new();
/// Work completed by the background thread.
static BACKGROUND_ITERATIONS: AtomicU64 = AtomicU64::new(0);
/// Stop background printing once the proof is over.
static BACKGROUND_QUIET: AtomicBool = AtomicBool::new(false);
/// Ask the background thread to exit after the preemption proof.
static BACKGROUND_STOP: AtomicBool = AtomicBool::new(false);

/// Console bridge for `rustos-cpu` exception reports. Their strings use CRLF;
/// the sink/console handles LF itself, so drop the CRs to avoid double CRs.
pub fn cpu_console_writer(text: &str) {
    for chunk in text.split('\r') {
        sink::write_str(chunk);
    }
}

/// Kernel entry after the UEFI stub called `ExitBootServices`.
pub fn main(boot_info: &BootInfo) -> ! {
    kprintln!();
    kprintln!(
        "{} v{}: taking over the machine",
        KERNEL_NAME,
        KERNEL_VERSION
    );

    init_console(boot_info);

    // SAFETY: ring 0, interrupts disabled, firmware gone. rustos-cpu is the
    // single authoritative CPU layer: one GDT/TSS, one IDT, one PIC/PIT.
    unsafe { rustos_cpu::init(100) };

    // SAFETY: gdt::init just ran; interrupts are still disabled.
    let tss_rsp0 = unsafe { gdt::tss().rsp0 };
    kprintln!(
        "GDT: rustos-cpu loaded {} entries (CS={:#06x} SS={:#06x} TSS={:#06x} rsp0={:#x})",
        gdt::GDT_ENTRIES,
        gdt::KERNEL_CODE,
        gdt::KERNEL_DATA,
        gdt::TSS_SELECTOR,
        tss_rsp0
    );
    kprintln!(
        "IDT: {} gates from rustos-cpu (exceptions 0-31, PIC 32-47, yield {:#x})",
        interrupts::IDT_ENTRIES,
        interrupts::YIELD_VECTOR
    );
    kprintln!("PIC: one 8259 pair remapped to vectors 32..47");
    kprintln!(
        "PIT: one 8254 channel 0 at {} Hz ({} ms/tick), scheduler quantum {} tick(s)",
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

    // ACPI tables must be scanned while the firmware identity map still
    // covers the low EBDA/BIOS window. The legacy scan is used when the
    // firmware supplied no RSDP configuration-table hint.
    crate::drivers::discover_acpi_early(boot_info.acpi_rsdp);

    // SMP discovery must also happen before the firmware identity map is
    // replaced: MADT may live in low/BIOS ACPI memory. Failure is non-fatal
    // and keeps the single-core boot path fully functional.
    let smp_madt = unsafe {
        rustos_kernel_v3::smp::discover_madt_identity(boot_info.acpi_rsdp)
    };
    let smp_bsp_apic_id = rustos_cpu::smp::apic::current_apic_id();

    let (nxe_before, nxe_after) = arch::enable_nxe();
    kprintln!("PAGING: EFER.NXE {:#x} -> {:#x}", nxe_before, nxe_after);

    // Build the kernel's own PML4 from the firmware map and switch CR3.
    let Some(mut ks) = vm::init(boot_info, &mut memory.allocator) else {
        fail("paging initialization");
    };
    kprintln!(
        "PAGING: identity mapped {} descriptor(s), {} MiB{}",
        ks.descriptors,
        ks.descriptor_bytes / (1024 * 1024),
        if ks.skipped > 0 {
            " (non-canonical descriptors skipped)"
        } else {
            ""
        }
    );
    kprintln!(
        "PAGING: CR3 {:#018x} (firmware) -> {:#018x} (kernel PML4)",
        ks.old_cr3,
        ks.new_cr3
    );
    if arch::read_cr3() != ks.new_cr3 {
        fail("CR3 switch did not take effect");
    }
    kprintln!("PAGING: CR3 confirmed active, code/stack/data reachable through our tables");

    heap_after_switch(&mut memory.heap);
    if !paging_test::run(&mut ks.space) {
        fail("paging mapping/#PF test");
    }

    // First multicore vertical slice. All IRQs are still disabled here; the
    // BSP keeps owning the legacy PIC/PIT/GUI, while each AP gets its own
    // GDT/TSS/IDT/stacks and enters the polling worker loop. Failure at any
    // step leaves the existing single-core kernel running unchanged.
    if boot_info.smp_trampoline != 0 {
        match smp_madt {
            Ok(madt) => {
                kprintln!(
                    "[smp] MADT ready, entering bring-up at trampoline {:#x}",
                    boot_info.smp_trampoline
                );
                // First slice uses xAPIC MMIO to keep the legacy PIC/PIT path
                // intact. Ensure its MMIO page is present and uncached in the
                // kernel CR3 even if firmware omitted it from the memory map.
                let (_x2, lapic_base) = unsafe { rustos_cpu::smp::apic::apic_base() };
                let lapic_flags = rustos_kernel_v3::paging::PageFlags::WRITABLE
                    .union(rustos_kernel_v3::paging::PageFlags::NO_EXECUTE)
                    .union(rustos_kernel_v3::paging::PageFlags::CACHE_DISABLE);
                match ks.space.remap_identity_range(
                    lapic_base,
                    rustos_kernel_v3::paging::PAGE_SIZE,
                    lapic_flags,
                ) {
                    Ok(true) => {
                        // SAFETY: the boot identity map covers this code and
                        // stack; APs are not started yet, and this reload
                        // removes any stale WB/huge translation for LAPIC.
                        unsafe { arch::write_cr3(arch::read_cr3()) };
                    }
                    Ok(false) => {}
                    Err(error) => {
                        kprintln!("[smp] LAPIC MMIO map failed: {}", error);
                    }
                }
                // Install IPI/timer/spurious gates into the live BSP IDT before
                // PerCpuTables::prepare captures copies for the APs.
                for (vector, handler) in rustos_kernel_v3::smp::gate_handlers() {
                    // SAFETY: reserved SMP vectors, naked stubs iretq correctly.
                    unsafe { crate::idt::install_gate(vector, handler, false); }
                }
                let smp_root = ks.space.pml4_phys();
                let smp_result = unsafe {
                    rustos_kernel_v3::smp::bring_up_aps(
                        madt,
                        smp_bsp_apic_id,
                        boot_info.smp_trampoline,
                        smp_root,
                        |count| {
                            let allocator = &mut **ks.space.frames_mut();
                            allocator.alloc_contiguous(count)
                        },
                    )
                };
                match smp_result {
                    Ok(manager) => {
                        let bsp_work = manager.work_done(0).unwrap_or(0);
                        let ap_work: u64 = (1..manager.cpu_count())
                            .filter_map(|cpu| manager.work_done(cpu))
                            .sum();
                        kprintln!(
                            "[smp] cpu={} ap={} online={} bsp_work={} ap_work={} probe={}",
                            manager.cpu_count(),
                            manager.ap_count(),
                            manager.online_count(),
                            bsp_work,
                            ap_work,
                            rustos_kernel_v3::smp::probe_jobs_done()
                        );
                    }
                    Err(error) => {
                        kprintln!("[smp] bring-up failed: {:?}; single-core fallback", error);
                    }
                }
            }
            Err(error) => {
                kprintln!("[smp] MADT unavailable: {:?}; single-core fallback", error);
            }
        }
    } else {
        kprintln!("[smp] trampoline page absent; single-core fallback");
    }

    // Mount the FAT32 volume while interrupts are still off: AHCI probing is
    // polled and must not be preempted halfway through a command.
    let fs = storage::mount(&mut ks.space);
    crate::drivers::init(fs.is_mounted());
    let _wifi_selftest = crate::wifi::init();
    kprintln!("{}", crate::wifi::summary_marker(_wifi_selftest.passed));
    {
        let mut wifi_writer = serial::Serial;
        let _ = crate::wifi::write_status(&mut wifi_writer);
    }
    let _ = crate::drivers::register_driver(rustos_wifi::driver_contract::driver());
    crate::drivers::set_owner_ready(
        crate::drivers::Owner::Wifi,
        rustos_wifi::driver_contract::native_brought_up(),
    );
    #[cfg(feature = "gui")]
    {
        let network_ready = crate::net_device::init(&mut ks.space);
        crate::drivers::set_owner_ready(crate::drivers::Owner::Network, network_ready);
        crate::net_stack::init();
        crate::web_client::init();
    }
    crate::audio::init(&mut ks.space);
    let _ = crate::audio::startup_notification();
    crate::capture::init();
    let capture_ready = {
        let availability = crate::capture::availability();
        availability.microphone_stream_available || availability.camera_stream_available
    };
    crate::drivers::set_owner_ready(crate::drivers::Owner::Capture, capture_ready);

    let background = start_scheduler();
    prove_preemption(background);

    kprintln!();
    let handler = KernelHandler::new(&mut ks.space, &mut memory.heap, fs);
    #[cfg(feature = "gui")]
    {
        crate::gui::run(handler, boot_info);
    }
    #[cfg(not(feature = "gui"))]
    {
        kprintln!(
            "{} v{} shell ready (type 'help')",
            KERNEL_NAME,
            KERNEL_VERSION
        );
        run_shell(handler)
    }
}

/// Bring up the framebuffer console over the RAM backbuffer allocated by the
/// UEFI stub, plus the polled PS/2 keyboard (COM1 remains the input fallback).
fn init_console(boot_info: &BootInfo) {
    let Some(gop) = boot_info.gop else {
        kprintln!("CONSOLE: GOP unavailable; continuing with COM1 only");
        return;
    };
    if boot_info.backbuffer.is_null() || boot_info.backbuffer_len == 0 {
        kprintln!("CONSOLE: no RAM backbuffer; continuing with COM1 only");
        return;
    }
    // SAFETY: the stub allocated this EfiLoaderData pool block through Boot
    // Services and never frees it; it lives for the rest of the machine.
    let backbuffer: &'static mut [u8] =
        unsafe { core::slice::from_raw_parts_mut(boot_info.backbuffer, boot_info.backbuffer_len) };
    let mut console = match FramebufferConsole::from_gop(gop, backbuffer) {
        Ok(console) => console,
        Err(error) => {
            kprintln!("CONSOLE: framebuffer init failed: {}; using COM1", error);
            return;
        }
    };
    console.set_mirror(Some(serial::console_mirror));
    let cols = console.cols();
    let rows = console.rows();

    let (keyboard, keyboard_error) = match Keyboard::init() {
        Ok(keyboard) => (Some(keyboard), None),
        Err(error) => (None, Some(error)),
    };
    sink::init(console, keyboard);
    kprintln!(
        "CONSOLE: framebuffer {}x{} ({}x{} cells), RAM backbuffer + dirty rects, COM1 mirror",
        gop.width,
        gop.height,
        cols,
        rows
    );
    match keyboard_error {
        None => kprintln!("CONSOLE: PS/2 keyboard ready (COM1 input fallback enabled)"),
        Some(error) => kprintln!(
            "CONSOLE: PS/2 keyboard unavailable ({}); COM1 input fallback enabled",
            error
        ),
    }
}

fn heap_after_switch(heap: &mut Heap<'static>) {
    let Some(pointer) = heap.alloc(64, 16) else {
        fail("heap after paging");
    };
    // SAFETY: 64 bytes were just allocated at `pointer`.
    let ok = unsafe {
        core::ptr::write_bytes(pointer, 0x5a, 64);
        core::slice::from_raw_parts(pointer, 64)
            .iter()
            .all(|byte| *byte == 0x5a)
    };
    if !ok || heap.free(pointer).is_err() {
        fail("heap after paging");
    }
    kprintln!(
        "PAGING: heap still works after CR3 switch (64-byte alloc/write/read/free at {:#x})",
        pointer as usize
    );
}

fn start_scheduler() -> sched::ThreadId {
    sched::init();
    // SAFETY: the static stack belongs only to this thread and interrupts are
    // disabled while spawning.
    let stack = unsafe { BACKGROUND_STACK.bytes() };
    let Some(thread) = sched::spawn(background_thread, stack) else {
        fail("could not spawn background kernel thread");
    };
    kprintln!(
        "SCHED: round-robin scheduler initialized; background thread {} on a 16 KiB stack",
        thread.index()
    );
    thread
}

fn prove_preemption(background_id: sched::ThreadId) {
    let start = pit::ticks();
    let target = start + PREEMPTION_WINDOW_TICKS;
    // SAFETY: the IDT has IRQ0, the PIT is programmed and the scheduler is
    // initialized. Unmask only IRQ0.
    unsafe {
        pic::unmask(0);
        asm::sti();
    }
    while pit::ticks() < target {
        arch::hlt();
    }
    let end = pit::ticks();
    let stats = sched::stats();
    let background = BACKGROUND_ITERATIONS.load(Ordering::Acquire);
    let evidence = PreemptionEvidence {
        ticks: end.saturating_sub(start),
        switches: stats.switches,
        background_iterations: background,
    };
    kprintln!(
        "SCHED: PIT preemption ticks={} switches={} current_thread={} background_iterations={}",
        evidence.ticks,
        evidence.switches,
        stats.current,
        evidence.background_iterations
    );
    kprintln!(
        "PAGING: timer still works after CR3 switch ({} -> {} ticks), interrupts enabled",
        start,
        end
    );
    if !evidence.proves_preemption() {
        fail("PIT-driven preemption was not proven");
    }
    kprintln!("SCHED: preemption OK (real IRQ0 context switches, background made progress)");
    BACKGROUND_QUIET.store(true, Ordering::Release);

    // The proof is over: retire the spinner so the desktop/shell thread owns
    // the CPU and mouse/keyboard input is not delayed by a competing ready
    // thread every other PIT quantum. Wait until the scheduler marks it Dead
    // (interrupts are enabled here, so PIT IRQ0 drives the switch).
    BACKGROUND_STOP.store(true, Ordering::Release);
    let deadline = pit::ticks() + BACKGROUND_STOP_TICKS;
    while sched::thread_state(background_id) != Some(sched::ThreadState::Dead) {
        if pit::ticks() >= deadline {
            fail("background kernel thread did not exit after preemption proof");
        }
        arch::hlt();
    }
    kprintln!(
        "SCHED: background thread {} exited; controller thread {} owns the CPU",
        background_id.index(),
        sched::stats().current
    );
}

extern "C" fn background_thread() -> ! {
    let mut spins = 0u32;
    loop {
        if BACKGROUND_STOP.load(Ordering::Acquire) {
            sched::exit();
        }
        let count = BACKGROUND_ITERATIONS.fetch_add(1, Ordering::AcqRel) + 1;
        if !BACKGROUND_QUIET.load(Ordering::Acquire) && (count == 5 || count % 50 == 0) {
            let _guard = InterruptGuard::new();
            kprintln!(
                "[bg] iteration {} at PIT tick {} (preempted by IRQ0)",
                count,
                pit::ticks()
            );
        }
        spins = spins.wrapping_add(1);
        for _ in 0..BACKGROUND_SPIN {
            core::hint::spin_loop();
        }
        let _ = spins;
        if BACKGROUND_STOP.load(Ordering::Acquire) {
            sched::exit();
        }
    }
}

/// The shell loop. It runs in scheduler thread 0; the PS/2 keyboard is polled
/// first and COM1 is the fallback, so delayed pipe input still drives it.
pub(crate) fn run_shell(handler: KernelHandler<'_, '_>) -> ! {
    let mut shell: DefaultShell<sink::KernelOut, sink::KernelKeys, KernelHandler<'_, '_>> =
        DefaultShell::new(sink::KernelOut, sink::KernelKeys, handler);
    shell.show_prompt();
    loop {
        crate::audio::poll();
        match shell.poll() {
            Some(CommandResult::Shutdown) => shutdown(),
            Some(CommandResult::Reboot) => reboot(),
            // Ctrl+D leaves the shell; nothing is above it, so power off.
            Some(CommandResult::Exit) => shutdown(),
            // The PIT wakes the CPU every tick so polled PS/2/COM1 input is
            // serviced while the shell waits.
            Some(CommandResult::Continue) | None => arch::hlt(),
        }
    }
}

/// The shell's command handler: kernel state plus the mounted filesystem.
///
/// The two lifetimes are the borrow of the handler itself and the borrow of
/// the frame allocator inside the address space.
pub(crate) struct KernelHandler<'a, 'b> {
    space: &'a mut AddressSpace<&'b mut rustos_kernel_v3::frame::FrameAllocator<'static>>,
    heap: &'a mut Heap<'static>,
    pub(crate) last_exit: Option<u32>,
    fs: FsShell<Ahci<'static>>,
}

impl<'a, 'b> KernelHandler<'a, 'b> {
    pub(crate) fn new(
        space: &'a mut AddressSpace<&'b mut rustos_kernel_v3::frame::FrameAllocator<'static>>,
        heap: &'a mut Heap<'static>,
        fs: FsShell<Ahci<'static>>,
    ) -> Self {
        Self {
            space,
            heap,
            fs,
            last_exit: None,
        }
    }

    /// The mounted filesystem (the GUI File Manager lists it).
    #[cfg(feature = "gui")]
    pub(crate) fn tablet(
        &mut self,
        width: u32,
        height: u32,
    ) -> Option<rustos_virtio_input::VirtioInput> {
        match crate::tablet::probe(self.space, width, height) {
            Ok(device) => device,
            Err(error) => {
                rustos_console::serial_println!("[input] tablet unavailable: {}", error);
                None
            }
        }
    }

    #[cfg(feature = "gui")]
    pub(crate) fn home_disk(&mut self) -> Option<rustos_data_disk::DataDisk> {
        match crate::tablet::disk(self.space) {
            Ok(d) => d,
            Err(e) => {
                rustos_console::serial_println!("[home] probe failed {:?}", e);
                None
            }
        }
    }
    #[cfg(feature = "gui")]
    pub(crate) fn usb_service(
        &mut self,
        width: u32,
        height: u32,
    ) -> crate::usb::UsbService {
        crate::usb::UsbService::probe(self.space, width, height)
    }
    #[cfg(feature = "gui")]
    pub(crate) fn exchange_mount(&mut self) -> crate::exchange::ExchangeService {
        crate::exchange::ExchangeService::mount(self.space)
    }
    #[cfg(feature = "gui")]
    pub(crate) fn system_memory(&self) -> rustos_gui::system::MemoryInfo {
        let frames = self.space.frames().stats();
        let heap = self.heap.stats();
        let mut info = rustos_gui::system::MemoryInfo::new();
        info.valid = true;
        info.total_bytes = frames.managed_frames as u64 * 4096;
        info.free_bytes = frames.free_frames as u64 * 4096;
        info.heap_used_bytes = heap.used_bytes as u64;
        info.heap_total_bytes = heap.total_bytes as u64;
        info
    }
    #[cfg(feature = "gui")]
    pub(crate) fn run_image(
        &mut self,
        name: &str,
        image: &[u8],
        out: &mut dyn ConsoleSink,
    ) -> Option<u32> {
        self.last_exit = None;
        self.last_exit = crate::pe_host::run_program(name, self.space, image, out);
        self.last_exit
    }
    #[cfg(feature = "gui")]
    pub(crate) fn sample(&self, m: &mut rustos_gui::workspace::Monitor, now: u64, idle: u64) {
        let f = self.space.frames().stats();
        let h = self.heap.stats();
        m.sample(
            now,
            idle,
            f.free_frames as usize,
            f.managed_frames as usize,
            h.used_bytes,
            h.total_bytes,
            sched::stats().switches as u64,
        );
    }
    pub(crate) fn fs_mut(&mut self) -> &mut FsShell<Ahci<'static>> {
        &mut self.fs
    }
}

impl CommandHandler for KernelHandler<'_, '_> {
    fn execute(&mut self, command: Command<'_>, out: &mut dyn ConsoleSink) -> CommandResult {
        match command {
            Command::Empty => {}
            Command::Help => write_help(out),
            Command::Dir { path } => {
                self.fs.dir(path, out);
            }
            Command::Cd { path } => {
                self.fs.cd(path, out);
            }
            Command::Type { path } => self.type_file(path, out),
            Command::Run { path } => self.run(path, out),
            Command::Mem => self.mem(out),
            Command::Ticks => self.ticks(out),
            Command::Paging => self.paging(out),
            Command::Clear => out.clear(),
            Command::Selftest => {
                if self.selftest() {
                    out.write_line("KERNEL SELFTEST OK");
                    return CommandResult::Shutdown;
                }
                out.write_line("KERNEL SELFTEST FAILED");
            }
            Command::Reboot => return CommandResult::Reboot,
            Command::Shutdown => return CommandResult::Shutdown,
        }
        CommandResult::Continue
    }
}

impl KernelHandler<'_, '_> {
    pub(crate) fn type_file(&mut self, path: &str, out: &mut dyn ConsoleSink) {
        const TYPE_BUFFER: usize = rustos_vfs::TYPE_BUFFER_SIZE;
        let Some(pointer) = self.heap.alloc(TYPE_BUFFER, 16) else {
            out.write_line("type: out of heap memory");
            return;
        };
        // SAFETY: the heap just returned this exclusive block of TYPE_BUFFER
        // bytes, and it is freed right after the command.
        let buffer = unsafe { core::slice::from_raw_parts_mut(pointer, TYPE_BUFFER) };
        self.fs.type_file(path, buffer, out);
        let _ = self.heap.free(pointer);
    }

    #[cfg(feature = "gui")]
    pub fn preview(
        &mut self,
        entry: &rustos_gui::apps::FileEntry,
        viewer: &mut rustos_gui::viewer::Viewer,
    ) -> Result<(), rustos_vfs::VfsError> {
        use rustos_gui::viewer::MAX_FILE_BYTES;
        if entry.size > MAX_FILE_BYTES as u64 {
            viewer.reset_limit(entry.size as usize);
            return Ok(());
        }
        let len = (entry.size as usize).max(1);
        let ptr = self
            .heap
            .alloc(len, 16)
            .ok_or(rustos_vfs::VfsError::Unsupported("out of memory"))?;
        // SAFETY: this temporary allocation is exclusively borrowed until reset copies it.
        let bytes = unsafe {
            ptr.write_bytes(0, len);
            core::slice::from_raw_parts_mut(ptr, len)
        };
        let result = self
            .fs
            .read_preview(entry.name(), bytes)
            .map(|size| viewer.reset(&bytes[..size]));
        self.heap.free(ptr).expect("viewer buffer");
        result
    }

    fn run(&mut self, path: &str, out: &mut dyn ConsoleSink) {
        self.last_exit = None;
        use crate::pe_host::{DEMO_EXE, run_program};
        use rustos_kernel_v3::pe_image::{checked_program_size, ImageError};
        use rustos_vfs::VfsError;
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let fallback_demo = path.eq_ignore_ascii_case("demo.exe");

        // Probe the exact size without allocating: FAT32 returns
        // BufferTooSmall{needed} before reading when the buffer is empty.
        let size = match self.fs.read_program(path, &mut []) {
            Ok(_) => {
                let _ = writeln!(
                    SinkWriter::new(out),
                    "run {}: {}",
                    path,
                    ImageError::EmptyImage
                );
                return;
            }
            Err(VfsError::BufferTooSmall { needed, .. }) => {
                match checked_program_size(needed as u64) {
                    Ok(size) => size,
                    Err(error) => {
                        let _ = writeln!(SinkWriter::new(out), "run {}: {}", path, error);
                        return;
                    }
                }
            }
            Err(error)
                if fallback_demo
                    && (!self.fs.is_mounted() || error == VfsError::NotFound) =>
            {
                serial::write_str("[pe] image source: embedded fallback\r\n");
                self.last_exit = run_program(name, self.space, DEMO_EXE, out);
                return;
            }
            Err(error) => {
                let _ = writeln!(SinkWriter::new(out), "run {}: {}", path, error);
                return;
            }
        };

        let Some(pointer) = self.heap.alloc(size, 16) else {
            let _ = writeln!(
                SinkWriter::new(out),
                "run: out of heap memory ({} bytes needed)",
                size
            );
            return;
        };
        // SAFETY: exclusive heap allocation, released on every command result.
        let image = unsafe {
            pointer.write_bytes(0, size);
            core::slice::from_raw_parts_mut(pointer, size)
        };
        let result = self.fs.read_program(path, image);
        match result {
            Ok(read) if read <= size => {
                serial::write_str("[pe] image source: FAT32\r\n");
                self.last_exit = run_program(name, self.space, &image[..read], out);
            }
            Ok(_) => {
                let _ = writeln!(SinkWriter::new(out), "run {}: file changed while loading", path);
            }
            Err(error)
                if fallback_demo
                    && (!self.fs.is_mounted() || error == VfsError::NotFound) =>
            {
                serial::write_str("[pe] image source: embedded fallback\r\n");
                self.last_exit = run_program(name, self.space, DEMO_EXE, out);
            }
            Err(error) => {
                let _ = writeln!(SinkWriter::new(out), "run {}: {}", path, error);
            }
        }
        self.heap.free(pointer).expect("PE input buffer");
    }

    fn ticks(&mut self, out: &mut dyn ConsoleSink) {
        let stats = sched::stats();
        let mut writer = SinkWriter::new(out);
        let _ = writeln!(
            writer,
            "TICKS: pit={} (~{} Hz) context_switches={} current_thread={} background_iterations={}",
            pit::ticks(),
            pit::frequency(),
            stats.switches,
            stats.current,
            BACKGROUND_ITERATIONS.load(Ordering::Acquire)
        );
    }

    fn mem(&mut self, out: &mut dyn ConsoleSink) {
        let frames = self.space.frames().stats();
        let heap = self.heap.stats();
        let mut writer = SinkWriter::new(out);
        let _ = writeln!(
            writer,
            "MEM: frames managed={} free={} allocated={} alloc_calls={} free_calls={}",
            frames.managed_frames,
            frames.free_frames,
            frames.allocated_frames,
            frames.alloc_calls,
            frames.free_calls
        );
        let _ = writeln!(
            writer,
            "MEM: heap total={} KiB free={} KiB used={} KiB allocs={} frees={}",
            heap.total_bytes / 1024,
            heap.free_bytes / 1024,
            heap.used_bytes / 1024,
            heap.allocations,
            heap.frees
        );
    }
}

impl KernelHandler<'_, '_> {
    fn paging(&mut self, out: &mut dyn ConsoleSink) {
        let mut present = 0usize;
        let mut indices = [0usize; 8];
        let mut listed = 0usize;
        for index in 0..paging::ENTRIES_PER_TABLE {
            if self
                .space
                .pml4_entry(index)
                .map(|entry| entry.is_present())
                .unwrap_or(false)
            {
                present += 1;
                if listed < indices.len() {
                    indices[listed] = index;
                    listed += 1;
                }
            }
        }
        let cr3 = arch::read_cr3();
        let pml4 = self.space.pml4_phys();
        {
            let mut writer = SinkWriter::new(out);
            let _ = write!(
                writer,
                "PAGING: CR3 {:#018x}, PML4 physical {:#x}, {} PML4 entry(s) present",
                cr3, pml4, present
            );
            if listed > 0 {
                let _ = write!(writer, " [");
                for (slot, index) in indices[..listed].iter().enumerate() {
                    if slot > 0 {
                        let _ = write!(writer, ", ");
                    }
                    let _ = write!(writer, "{}", index);
                }
                if present > listed {
                    let _ = write!(writer, ", ...");
                }
                let _ = write!(writer, "]");
            }
            let _ = writeln!(writer);
        }
        if !paging_test::run(self.space) {
            out.write_line("PAGING TEST: FAILED");
        }
    }
}

impl KernelHandler<'_, '_> {
    fn selftest(&mut self) -> bool {
        let space = &mut *self.space;
        let heap = &mut *self.heap;
        let Some(frame) = space.frames_mut().alloc() else {
            kprintln!("SELFTEST: FAILED (no frame)");
            return false;
        };
        // SAFETY: the frame is exclusively allocated and conventional RAM is
        // identity mapped by the kernel's page tables.
        let frame_ok = unsafe {
            (frame as *mut u64).write_volatile(0x5e1f_7e57_0000_0003);
            (frame as *const u64).read_volatile() == 0x5e1f_7e57_0000_0003
        };
        let _ = space.frames_mut().free(frame);
        if !frame_ok {
            kprintln!("SELFTEST: FAILED (frame write/read)");
            return false;
        }
        kprintln!("SELFTEST: frame alloc/write/read/free OK");

        let Some(pointer) = heap.alloc(128, 16) else {
            kprintln!("SELFTEST: FAILED (no heap block)");
            return false;
        };
        // SAFETY: 128 bytes were just allocated at `pointer`.
        let heap_ok = unsafe {
            core::ptr::write_bytes(pointer, 0x3c, 128);
            core::slice::from_raw_parts(pointer, 128)
                .iter()
                .all(|byte| *byte == 0x3c)
        };
        if !heap_ok || heap.free(pointer).is_err() {
            kprintln!("SELFTEST: FAILED (heap write/read/free)");
            return false;
        }
        kprintln!("SELFTEST: heap alloc/write/read/free OK");

        let before = pit::ticks();
        let mut spins = 0u64;
        while pit::ticks() < before + 2 && spins < 100_000_000 {
            arch::hlt();
            spins += 1;
        }
        if pit::ticks() < before + 2 {
            kprintln!("SELFTEST: FAILED (timer did not advance from {})", before);
            return false;
        }
        kprintln!(
            "SELFTEST: timer advanced {} -> {} ticks",
            before,
            pit::ticks()
        );
        paging_test::run(space)
    }
}

pub(crate) fn reboot() -> ! {
    // SAFETY: ring 0. 0xCF9 is the standard reset-control port; -no-reboot
    // makes QEMU exit instead of looping.
    unsafe {
        asm::cli();
        asm::outb(0xCF9, 0x02);
        asm::outb(0xCF9, 0x06);
    }
    loop {
        arch::hlt();
    }
}

/// ACPI S5 power-off on QEMU q35, then halt.
pub fn shutdown() -> ! {
    kprintln!("SHUTDOWN: ACPI S5 poweroff (q35 PM1a_CNT=0x604)");
    crate::drivers::shutdown();
    serial::flush();
    // SAFETY: ring 0; stop preemption and write the q35 PM1a control port.
    unsafe {
        asm::cli();
        asm::outw(0x604, 0x2000);
        asm::outw(0xb004, 0x2000);
    }
    loop {
        arch::hlt();
    }
}

/// Print a failure marker and halt. Halting (instead of powering off) makes
/// `run.sh` time out with a visible failure rather than a misleading success.
pub fn fail(what: &str) -> ! {
    // SAFETY: ring 0; masking interrupts also stops the scheduler.
    unsafe { asm::cli() };
    kprintln!();
    kprintln!("KERNEL SELFTEST FAILED: {}", what);
    serial::flush();
    loop {
        arch::hlt();
    }
}
