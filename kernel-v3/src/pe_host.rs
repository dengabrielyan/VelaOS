// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Ring-3 PE execution on top of `rustos-pe-kernel`.
//!
//! kernel-v3 provides everything the service asks for through
//! [`PeKernelHost`]: user frames from its own frame allocator, user mappings
//! in a private process root, the console writer, a registered user-range table,
//! the `int 0x80` gate in its single `rustos-cpu` IDT and a dedicated
//! `TSS.rsp0` stack. The GDT/TSS/IDT/PML4 stay owned by kernel-v3.
//!
//! Each synchronous invocation owns its mappings until the host is dropped.
//! A subsequent run starts with fresh pages and a clean syscall table.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicU64, Ordering};
use rustos_cpu::{interrupts, pit};
use rustos_pe_kernel::PeRunConfig;
use rustos_process_vm::{NoTlbFlush, ProcessVm, Prot, VmConfig, VmError, VmKind};
use rustos_kernel_v3::pe_image::{layout_for_image, ImageLayout};

use rustos_cpu::asm::InterruptGuard;
use rustos_cpu::gdt;
use rustos_cpu::stack::Stack;
use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::paging::{AddressSpace, ENTRIES_PER_TABLE, PAGE_SIZE, PageTableEntry};
use rustos_pe_kernel::{
    PeKernelError, PeKernelHost, Ring3Setup, SyscallEntry, UserAccess, UserPageFlags, UserRange,
};
use rustos_shell::{ConsoleSink, SinkWriter};

/// The real Windows PE demo shipped with RustOS.
pub const DEMO_EXE: &[u8] = include_bytes!("../../fixtures/demo.exe");

/// Ring-0 stack the CPU uses for `int 0x80` and exceptions from CPL 3.
static RSP0_STACK: Stack<{ 16 * 1024 }> = Stack::new();

/// Synchronous launch blocks the caller. Stop a stuck program after 3 s
/// at 100 Hz while keeping the system timer and input interrupts live.
const BUDGET_TICKS: u64 = 300;
static START: AtomicU64 = AtomicU64::new(0);

fn on_user_interrupt(vector: u8) {
    if vector == interrupts::TIMER_VECTOR
        && pit::ticks().wrapping_sub(START.load(Ordering::Relaxed)) < BUDGET_TICKS
    {
        return;
    }
    rustos_pe_kernel::terminate_user(u32::from(vector));
}

/// Maximum number of disjoint access regions for a process.
const MAX_REGIONS: usize = 32;

/// Enough inline VMA slots for the maximum validated PE section count plus
/// thunk/stack segments; the default 64 is too close to the 96-section PE
/// limit when protections alternate.
type UserVm<'a> = ProcessVm<&'a mut FrameAllocator<'static>, 128>;

/// All user VMAs live in one otherwise empty PML4 slot. Share only
/// supervisor branches, so teardown never descends into a shared tree.
/// The parent stays alive and exclusively borrowed for the whole run.
fn create_vm<'a>(
    space: &'a mut AddressSpace<&mut FrameAllocator<'static>>,
    layout: &ImageLayout,
) -> Result<UserVm<'a>, PeKernelError> {
    let parent = space.pml4_phys();
    let process_slot = layout.process_slot();
    if space
        .pml4_entry(process_slot)
        .is_none_or(|e| e.is_present())
    {
        return Err(PeKernelError::OverlappingLayout);
    }
    if ((layout.stack_top - 1) >> 39) as usize != process_slot {
        return Err(PeKernelError::OverlappingLayout);
    }
    let config = VmConfig::new(layout.image_base, layout.stack_top);
    let mut vm = UserVm::with_config(&mut **space.frames_mut(), config)
        .map_err(|_| PeKernelError::OutOfMemory)?;
    let child = vm.pml4_phys();
    // SAFETY: both frames are identity mapped and aligned. The child is
    // inactive, newly allocated, and can only map inside PROCESS_SLOT.
    for index in 0..ENTRIES_PER_TABLE {
        let entry = unsafe { (parent as *const PageTableEntry).add(index).read_volatile() };
        if !entry.is_present() {
            continue;
        }
        if entry.is_user() {
            return Err(PeKernelError::InvalidRing3Setup);
        }
        unsafe {
            (child as *mut PageTableEntry).add(index).write(entry);
        }
    }
    vm.reserve_stack(layout.stack_guard, layout.stack_pages)
        .map_err(|err| match err {
            VmError::OutOfFrames => PeKernelError::OutOfMemory,
            _ => PeKernelError::InvalidImageSize,
        })?;
    Ok(vm)
}

struct PeHost<'a, 'b> {
    vm: &'a mut UserVm<'b>,
    layout: ImageLayout,
    parent: u64,
    rsp0_top: u64,
    saved_rsp0: Option<u64>,
    previous_hook: Option<interrupts::UserInterrupt>,
    hook_installed: bool,
    saved_gate: Option<(u8, crate::idt::IdtGate)>,
    regions: [(u64, u64, UserAccess); MAX_REGIONS],
    region_count: usize,
    exit_code: Option<u32>,
}

impl Drop for PeHost<'_, '_> {
    fn drop(&mut self) {
        if let Some((vector, gate)) = self.saved_gate.take() {
            // SAFETY: original descriptor, same IDT, interrupts still disabled.
            unsafe { crate::idt::replace_gate(vector, gate) };
        }
        if let Some(saved) = self.saved_rsp0 {
            // Switch off the child root before ProcessVm frees even one page.
            // SAFETY: the kernel root and the shared supervisor tables are live.
            unsafe { crate::arch::write_cr3(self.parent) };
            if self.hook_installed {
                interrupts::replace_user_interrupt(self.previous_hook);
                self.hook_installed = false;
            }
            // SAFETY: ring 0; restoring the value we replaced for the run.
            unsafe { gdt::tss().set_rsp0(saved) };
        }
    }
}

impl PeKernelHost for PeHost<'_, '_> {
    fn commit_user_page(&mut self, va: u64, flags: UserPageFlags) -> Result<u64, PeKernelError> {
        let prot = match (flags.writable, flags.executable) {
            (true, true) => return Err(PeKernelError::WritableCode),
            (true, false) => Prot::READ_WRITE,
            (false, true) => Prot::READ_EXECUTE,
            (false, false) => Prot::READ,
        };
        if va < self.layout.stack_bottom {
            self.vm
                .reserve(va, PAGE_SIZE, VmKind::Image)
                .map_err(|_| PeKernelError::MapFailed(va))?;
        }
        // CR3 is not switched until all mappings and imports are ready.
        self.vm
            .commit(va, PAGE_SIZE, prot, &mut NoTlbFlush)
            .map_err(|e| match e {
                rustos_process_vm::VmError::OutOfFrames => PeKernelError::OutOfMemory,
                _ => PeKernelError::MapFailed(va),
            })?;
        self.vm
            .translate(va)
            .ok_or(PeKernelError::TranslateFailed(va))
    }

    fn translate_user(&self, va: u64) -> Option<u64> {
        self.vm.translate(va)
    }

    fn register_user_range(
        &mut self,
        range: UserRange,
        access: UserAccess,
    ) -> Result<(), PeKernelError> {
        if self.region_count == self.regions.len() {
            return Err(PeKernelError::TooManyRegions);
        }
        self.regions[self.region_count] = (range.start(), range.end(), access);
        self.region_count += 1;
        Ok(())
    }

    fn console_sink(&self) -> rustos_pe_kernel::ConsoleSink {
        crate::sink::write_bytes
    }

    fn install_syscall_gate(&mut self, entry: SyscallEntry) -> Result<(), PeKernelError> {
        // SAFETY: the vector is 0x80, unused by rustos-cpu, and the handler
        // is the service's own int 0x80 stub.
        unsafe {
            let original =
                crate::idt::install_gate(entry.vector, entry.handler as usize as u64, true);
            self.saved_gate = Some((entry.vector, original));
        }
        Ok(())
    }

    fn prepare_ring3_entry(&mut self) -> Result<Ring3Setup, PeKernelError> {
        if self.vm.is_mapped(self.layout.stack_guard)
            || self.parent != crate::arch::read_cr3()
        {
            return Err(PeKernelError::InvalidRing3Setup);
        }
        // SAFETY: ring 0; the TSS is loaded and we are single-threaded.
        let tss = unsafe { gdt::tss() };
        self.saved_rsp0 = Some(tss.rsp0);
        tss.set_rsp0(self.rsp0_top);
        // SAFETY: create_vm copied all supervisor mappings including both
        // kernel stacks, interrupt descriptors and the framebuffer.
        unsafe { crate::arch::write_cr3(self.vm.pml4_phys()) };
        if crate::arch::read_cr3() != self.vm.pml4_phys() {
            return Err(PeKernelError::InvalidRing3Setup);
        }
        rustos_console::serial_println!(
            "[pe] private CR3={:#x} kernel={:#x} guard=unmapped",
            self.vm.pml4_phys(),
            self.parent
        );
        rustos_console::serial_println!(
            "[pe] layout: image_pages={} stack_pages={} thunk={:#x} stack={:#x}..{:#x}",
            self.layout.image_pages,
            self.layout.stack_pages,
            self.layout.thunk_base,
            self.layout.stack_bottom,
            self.layout.stack_top
        );
        START.store(pit::ticks(), Ordering::Relaxed);
        self.previous_hook = interrupts::replace_user_interrupt(Some(on_user_interrupt));
        self.hook_installed = true;
        Ok(Ring3Setup {
            user_code_selector: gdt::USER_CODE | 3,
            user_data_selector: gdt::USER_DATA | 3,
            // IRQ0 enforces the time budget. Only this foreground thread
            // owns the loader, the background thread never runs a PE.
            user_rflags: 0x202,
            kernel_stack_top: self.rsp0_top,
        })
    }

    fn process_exited(&mut self, code: u32) {
        self.exit_code = Some(code);
    }
}

/// Load and run one compatible PE32+ application in user mode.
pub fn run_program(
    name: &str,
    space: &mut AddressSpace<&mut FrameAllocator<'static>>,
    image: &[u8],
    out: &mut dyn ConsoleSink,
) -> Option<u32> {
    // Setup and cleanup are atomic. IRET enables IRQs only in user mode.
    let _irq = InterruptGuard::new();
    let before = space.frames().stats().free_frames;
    let parent = space.pml4_phys();
    let layout = match layout_for_image(image) {
        Ok(layout) => layout,
        Err(err) => {
            let _ = writeln!(SinkWriter::new(out), "PE-KERNEL: {name} failed: {}", err);
            return None;
        }
    };
    let mut vm = match create_vm(space, &layout) {
        Ok(vm) => vm,
        Err(err) => {
            let _ = writeln!(SinkWriter::new(out), "PE-KERNEL: {name} failed: {}", err);
            return None;
        }
    };
    let mut host = PeHost {
        vm: &mut vm,
        layout,
        parent,
        rsp0_top: RSP0_STACK.top(),
        saved_rsp0: None,
        previous_hook: None,
        hook_installed: false,
        saved_gate: None,
        regions: [(0, 0, UserAccess::ReadOnly); MAX_REGIONS],
        region_count: 0,
        exit_code: None,
    };
    rustos_pe_kernel::syscall::set_millisecond_clock(Some(|| pit::ticks().saturating_mul(10)));
    let config: PeRunConfig = layout.config();
    let result = rustos_pe_kernel::run_demo_with_config(&mut host, image, &config);
    rustos_pe_kernel::syscall::set_millisecond_clock(None);
    let exit = host.exit_code;
    debug_assert_eq!(host.exit_code, result.as_ref().ok().copied());
    drop(host);
    assert_eq!(crate::arch::read_cr3(), parent);
    vm.destroy(&mut NoTlbFlush)
        .expect("free inactive PE address space");
    assert!(!space.is_mapped(layout.image_base));
    assert!(!space.is_mapped(layout.thunk_base));
    assert!(!space.is_mapped(layout.stack_guard));
    assert!(!space.is_mapped(layout.stack_bottom));
    let after = space.frames().stats().free_frames;
    drop(_irq);
    let mut writer = SinkWriter::new(out);
    if before != after {
        let _ = writeln!(writer, "PE-KERNEL: frame imbalance {} -> {}", before, after);
    }
    match result {
        Ok(code) => {
            let _ = writeln!(writer, "PE-KERNEL: {name} exited with code {code} (CPL3)");
        }
        Err(PeKernelError::UserFault { vector })
            if vector == u32::from(interrupts::TIMER_VECTOR) =>
        {
            let _ = writeln!(writer, "PE-KERNEL: {name} stopped: time limit (3 s)");
        }
        Err(error) => {
            let _ = writeln!(writer, "PE-KERNEL: {name} failed: {}", error);
        }
    }
    exit
}
