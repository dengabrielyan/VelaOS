//! Standalone UEFI/QEMU proof of CPL3 memory protection for
//! `rustos-process-vm`.
//!
//! The application exits UEFI boot services, builds its own identity page
//! tables (inside a frame pool owned by `AddressSpace`) and a fresh
//! `ProcessVm` for each probe.  The child root borrows the parent's
//! supervisor PML4 entry and the VM maps user pages only in slot 255.  The
//! probes execute real ring-3 instructions and must take hardware page faults:
//!
//! * guard page: write to the unmapped stack guard   -> #PF error 0x6;
//! * read-only:  write to a present RO+NX page        -> #PF error 0x7;
//! * NX:         instruction fetch from RW+NX page    -> #PF error 0x15;
//! * success:    write a data page and execute `int 0x80` -> exit 0.
//!
//! Each fault is reported with CR2/RIP/error-code/CPL and is recovered to
//! ring 0 before destroying that VM.  Every case must return exactly its
//! child frames while preserving the shared parent tables.  Only serial
//! output and QEMU ACPI S5 shutdown are used; no disk, network or host files
//! are touched.

#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::fmt;
use core::panic::PanicInfo;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};

use rustos_memory_core::paging::{
    AddressSpace, FrameProvider, PageFlags, PageTableEntry, PagingError, PAGE_SIZE,
};
use rustos_process_vm::{
    ProcessVm, Prot, StackRegion, TlbFlush, VmConfig, VmKind, VmState,
};
use rustos_uefi_hal::types::{EFI_ALLOCATE_MAX_ADDRESS, EFI_LOADER_DATA};
use rustos_uefi_hal::{efi_error, Handle, PhysAddr, Status, SystemTable, Uefi};

const PAGE_BYTES: usize = PAGE_SIZE as usize;
const POOL_FRAMES: usize = 512;
const IDENTITY_LIMIT: u64 = 4u64 * 1024 * 1024 * 1024;
const KERNEL_STACK_BYTES: usize = 32 * 1024;
const DF_STACK_BYTES: usize = 8 * 1024;
const POISON: u8 = 0xA5;

const CODE_VA: u64 = 0x0000_7FFF_0000_0000;
const RO_VA: u64 = CODE_VA + PAGE_SIZE;
const NX_VA: u64 = CODE_VA + 2 * PAGE_SIZE;
const DATA_VA: u64 = CODE_VA + 3 * PAGE_SIZE;
const STACK_GUARD_VA: u64 = 0x0000_7FFF_0010_0000;
const STACK_PAGES: u64 = 2;
const USER_ARENA_END: u64 = 0x0000_7FFF_0020_0000;

const KERNEL_CODE: u16 = 0x08;
const KERNEL_DATA: u16 = 0x10;
const USER_CODE: u16 = 0x18;
const USER_DATA: u16 = 0x20;
const TSS_SELECTOR: u16 = 0x28;
const USER_CS: u64 = (USER_CODE | 3) as u64;
const USER_SS: u64 = (USER_DATA | 3) as u64;

macro_rules! fail {
    ($($arg:tt)*) => {
        fail_args(core::format_args!($($arg)*))
    };
}

// Separate concrete stack types avoid zero-sized array layout surprises.
#[repr(align(16))]
struct StackStorage<const N: usize>([u8; N]);

static mut KSTACK: StackStorage<KERNEL_STACK_BYTES> = StackStorage([0; KERNEL_STACK_BYTES]);
static mut DSTACK: StackStorage<DF_STACK_BYTES> = StackStorage([0; DF_STACK_BYTES]);

fn kernel_stack_top() -> u64 {
    let base = ptr::addr_of_mut!(KSTACK) as u64;
    (base + KERNEL_STACK_BYTES as u64) & !0xF
}

fn df_stack_top() -> u64 {
    let base = ptr::addr_of_mut!(DSTACK) as u64;
    (base + DF_STACK_BYTES as u64) & !0xF
}

#[derive(Clone, Copy, Debug)]
enum Case {
    Guard,
    ReadOnly,
    Nx,
    Success,
}

impl Case {
    const fn name(self) -> &'static str {
        match self {
            Self::Guard => "guard",
            Self::ReadOnly => "read-only",
            Self::Nx => "nx",
            Self::Success => "success",
        }
    }
}

// --- Frame pool shared by the parent root and every child ProcessVm --------

struct PoolProvider {
    base: u64,
    frames: usize,
    used: [u8; POOL_FRAMES / 8],
    allocs: usize,
    frees: usize,
    invalid_frees: usize,
    double_frees: usize,
}

impl PoolProvider {
    const fn new(base: u64, frames: usize) -> Self {
        Self {
            base,
            frames,
            used: [0; POOL_FRAMES / 8],
            allocs: 0,
            frees: 0,
            invalid_frees: 0,
            double_frees: 0,
        }
    }

    fn test(&self, index: usize) -> bool {
        self.used[index / 8] & (1 << (index % 8)) != 0
    }

    fn set(&mut self, index: usize) {
        self.used[index / 8] |= 1 << (index % 8);
    }

    fn clear(&mut self, index: usize) {
        self.used[index / 8] &= !(1 << (index % 8));
    }

    fn frame(&self, index: usize) -> u64 {
        self.base + index as u64 * PAGE_SIZE
    }

    fn live(&self) -> usize {
        (0..self.frames).filter(|index| self.test(*index)).count()
    }
}

impl FrameProvider for PoolProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let index = (0..self.frames).find(|index| !self.test(*index))?;
        self.set(index);
        self.allocs += 1;
        let frame = self.frame(index);
        // SAFETY: the frame is exclusively allocated from our pool and is
        // identity mapped under the current parent/firmware tables.
        unsafe {
            ptr::write_bytes(frame as usize as *mut u8, POISON, PAGE_BYTES);
        }
        Some(frame)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            self.invalid_frees += 1;
            return Err(PagingError::NotAligned);
        }
        if frame < self.base {
            self.invalid_frees += 1;
            return Err(PagingError::OutOfRange);
        }
        let offset = frame - self.base;
        if offset % PAGE_SIZE != 0 {
            self.invalid_frees += 1;
            return Err(PagingError::NotAligned);
        }
        let index = (offset / PAGE_SIZE) as usize;
        if index >= self.frames {
            self.invalid_frees += 1;
            return Err(PagingError::OutOfRange);
        }
        if !self.test(index) {
            self.double_frees += 1;
            return Err(PagingError::DoubleFree);
        }
        self.clear(index);
        self.frees += 1;
        Ok(())
    }
}

// --- CPU instructions and TLB hook -----------------------------------------

fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: ring 0.
    unsafe {
        asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

unsafe fn write_cr3(value: u64) {
    // SAFETY: caller guarantees `value` is a complete PML4 and ring 0.
    unsafe {
        asm!("mov cr3, {}", in(reg) value, options(nostack));
    }
}

fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading CR2 is allowed in ring 0.
    unsafe {
        asm!("mov {}, cr2", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: ring 0.
    unsafe {
        asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

unsafe fn write_cr4(value: u64) {
    // SAFETY: caller is ring 0 and preserves required control-register bits.
    unsafe {
        asm!("mov cr4, {}", in(reg) value, options(nostack));
    }
}

struct X86Tlb;

impl TlbFlush for X86Tlb {
    fn flush_page(&mut self, virt: u64) {
        // SAFETY: ring 0, canonical address; invalidate one translation.
        unsafe {
            asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
        }
    }

    fn flush_all(&mut self) {
        let cr3 = read_cr3();
        // SAFETY: reloading the current root in ring 0.
        unsafe { write_cr3(cr3) };
    }
}

fn prepare_cr4() -> bool {
    let mut cr4 = read_cr4();
    // 5-level paging needs a different table walker; refuse it rather than
    // silently produce wrong translations.
    if cr4 & (1 << 12) != 0 {
        return false;
    }
    if cr4 & (1 << 17) != 0 {
        // Change PCID before clearing PCIDE so the TLB is coherent.
        let cr3 = read_cr3() & !0xFFF;
        unsafe { write_cr3(cr3) };
        cr4 &= !(1 << 17);
        unsafe { write_cr4(cr4) };
    }
    let new = cr4 & !((1 << 7) | (1 << 20) | (1 << 21)); // PGE, SMEP, SMAP
    if new != cr4 {
        unsafe { write_cr4(new) };
    }
    true
}

fn ensure_nxe() -> bool {
    let leaf = core::arch::x86_64::__cpuid(0x8000_0001);
    if leaf.edx & (1 << 20) == 0 {
        return false;
    }
    const EFER: u32 = 0xC000_0080;
    const NXE: u64 = 1 << 11;
    let low: u32;
    let high: u32;
    // SAFETY: ring 0 and EFER is an architectural MSR.
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") EFER,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    let before = ((high as u64) << 32) | low as u64;
    let after = before | NXE;
    if after != before {
        // SAFETY: NX is supported by CPUID, so setting EFER.NXE is legal.
        unsafe {
            asm!(
                "wrmsr",
                in("ecx") EFER,
                in("eax") after as u32,
                in("edx") (after >> 32) as u32,
                options(nomem, nostack, preserves_flags)
            );
        }
    }
    true
}

// --- GDT/TSS and IDT --------------------------------------------------------

#[repr(C, packed)]
struct Tss {
    reserved0: u32,
    rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

impl Tss {
    const fn new() -> Self {
        Self {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            iomap_base: core::mem::size_of::<Self>() as u16,
        }
    }
}

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

const fn make_descriptor(base: u32, limit: u32, access: u8, flags: u8) -> u64 {
    let mut d = 0u64;
    d |= (limit & 0xFFFF) as u64;
    d |= ((base & 0xFFFF) as u64) << 16;
    d |= (((base >> 16) & 0xFF) as u64) << 32;
    d |= (access as u64) << 40;
    d |= (((limit >> 16) & 0xF) as u64) << 48;
    d |= ((flags as u64) & 0xF) << 52;
    d |= (((base >> 24) & 0xFF) as u64) << 56;
    d
}

static mut GDT: [u64; 7] = [0; 7];
static mut TSS: Tss = Tss::new();

unsafe fn gdt_init(kernel_stack_top: u64, df_stack_top: u64) {
    let tss_ptr = ptr::addr_of_mut!(TSS) as *mut u8;
    let tss_addr = tss_ptr as u64;
    // SAFETY: unique single-CPU initialisation before ring 3.
    unsafe {
        tss_ptr
            .add(core::mem::offset_of!(Tss, rsp0))
            .cast::<u64>()
            .write_unaligned(kernel_stack_top);
        tss_ptr
            .add(core::mem::offset_of!(Tss, ist))
            .cast::<u64>()
            .write_unaligned(df_stack_top);
        tss_ptr
            .add(core::mem::offset_of!(Tss, iomap_base))
            .cast::<u16>()
            .write_unaligned(core::mem::size_of::<Tss>() as u16);
    }
    let tss_limit = (core::mem::size_of::<Tss>() - 1) as u32;
    let entries = [
        0u64,
        make_descriptor(0, 0xF_FFFF, 0x9A, 0xA),                 // kernel code
        make_descriptor(0, 0xF_FFFF, 0x92, 0xC),                 // kernel data
        make_descriptor(0, 0xF_FFFF, 0xFA, 0xA),                 // user code, DPL3
        make_descriptor(0, 0xF_FFFF, 0xF2, 0xC),                 // user data, DPL3
        make_descriptor(tss_addr as u32, tss_limit, 0x89, 0x0),  // TSS low
        tss_addr >> 32,                                          // TSS high
    ];
    // SAFETY: static GDT storage is exclusively owned here.
    unsafe {
        let gdt = ptr::addr_of_mut!(GDT) as *mut u64;
        for (index, value) in entries.iter().enumerate() {
            *gdt.add(index) = *value;
        }
    }
    let gdtr = DescriptorTablePointer {
        limit: (7 * 8 - 1) as u16,
        base: ptr::addr_of_mut!(GDT) as u64,
    };
    // SAFETY: ring 0, interrupts disabled, valid flat descriptors.
    unsafe {
        asm!("lgdt [{}]", in(reg) &gdtr, options(readonly, nostack, preserves_flags));
        asm!(
            "mov ax, {data:x}",
            "mov ds, ax",
            "mov es, ax",
            "mov ss, ax",
            "mov fs, ax",
            "mov gs, ax",
            "push {code}",
            "lea rax, [rip + 2f]",
            "push rax",
            "retfq",
            "2:",
            data = in(reg) KERNEL_DATA,
            code = in(reg) KERNEL_CODE as u64,
            out("rax") _,
            options(preserves_flags),
        );
        asm!("ltr ax", in("ax") TSS_SELECTOR, options(nomem, nostack, preserves_flags));
    }
}

fn set_rsp0(top: u64) {
    // SAFETY: single-CPU ring-0 update of our static TSS.
    unsafe {
        (ptr::addr_of_mut!(TSS) as *mut u8)
            .add(core::mem::offset_of!(Tss, rsp0))
            .cast::<u64>()
            .write_unaligned(top);
    }
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const MISSING: Self = Self {
        offset_low: 0,
        selector: 0,
        ist: 0,
        type_attr: 0,
        offset_mid: 0,
        offset_high: 0,
        reserved: 0,
    };
}

const fn make_gate(handler: u64, selector: u16, ist: u8, dpl: u8) -> IdtEntry {
    IdtEntry {
        offset_low: handler as u16,
        selector,
        ist: ist & 7,
        type_attr: 0x8E | ((dpl & 3) << 5),
        offset_mid: (handler >> 16) as u16,
        offset_high: (handler >> 32) as u32,
        reserved: 0,
    }
}

static mut IDT: [IdtEntry; 256] = [IdtEntry::MISSING; 256];

unsafe fn idt_init() {
    let generic = pvm_isr_generic as usize as u64;
    let idt = ptr::addr_of_mut!(IDT) as *mut IdtEntry;
    // SAFETY: static IDT is exclusively written during boot.
    unsafe {
        for index in 0..256 {
            ptr::write(idt.add(index), make_gate(generic, KERNEL_CODE, 0, 0));
        }
        ptr::write(idt.add(6), make_gate(pvm_isr_ud as usize as u64, KERNEL_CODE, 0, 0));
        ptr::write(idt.add(8), make_gate(pvm_isr_df as usize as u64, KERNEL_CODE, 1, 0));
        ptr::write(idt.add(13), make_gate(pvm_isr_gp as usize as u64, KERNEL_CODE, 0, 0));
        ptr::write(idt.add(14), make_gate(pvm_isr_pf as usize as u64, KERNEL_CODE, 0, 0));
        ptr::write(idt.add(0x80), make_gate(pvm_isr_syscall as usize as u64, KERNEL_CODE, 0, 3));
    }
    let idtr = DescriptorTablePointer {
        limit: (256 * 16 - 1) as u16,
        base: ptr::addr_of_mut!(IDT) as u64,
    };
    // SAFETY: ring 0, interrupts disabled, IDT is fully populated.
    unsafe {
        asm!("lidt [{}]", in(reg) &idtr, options(readonly, nostack, preserves_flags));
    }
}

// --- Ring-3 entry/exit and interrupt dispatch ------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct FaultFrame {
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

static LAST_VECTOR: AtomicU64 = AtomicU64::new(0);
static LAST_ERROR: AtomicU64 = AtomicU64::new(0);
static LAST_CR2: AtomicU64 = AtomicU64::new(0);
static LAST_RIP: AtomicU64 = AtomicU64::new(0);
static LAST_CS: AtomicU64 = AtomicU64::new(0);

fn reset_evidence() {
    LAST_VECTOR.store(0, Ordering::SeqCst);
    LAST_ERROR.store(0, Ordering::SeqCst);
    LAST_CR2.store(0, Ordering::SeqCst);
    LAST_RIP.store(0, Ordering::SeqCst);
    LAST_CS.store(0, Ordering::SeqCst);
}

#[no_mangle]
static mut pvm_saved_rsp: u64 = 0;

global_asm!(
    r#"
    .section .text

    .globl pvm_isr_pf
pvm_isr_pf:
    push 14
    jmp pvm_isr_common

    .globl pvm_isr_gp
pvm_isr_gp:
    push 13
    jmp pvm_isr_common

    .globl pvm_isr_df
pvm_isr_df:
    push 8
    jmp pvm_isr_common

    .globl pvm_isr_ud
pvm_isr_ud:
    push 0
    push 6
    jmp pvm_isr_common

    .globl pvm_isr_syscall
pvm_isr_syscall:
    push 0
    push 0x80
    jmp pvm_isr_common

    .globl pvm_isr_generic
pvm_isr_generic:
    push 0
    push 0xFFFF
    jmp pvm_isr_common

pvm_isr_common:
    cld
    mov rdi, rsp
    mov rbp, rsp
    and rsp, -16
    call pvm_cpl3_dispatch
pvm_isr_halt:
    cli
    hlt
    jmp pvm_isr_halt

    .globl pvm_enter_user
pvm_enter_user:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 520
    fxsave64 [rsp]
    mov [rip + pvm_saved_rsp], rsp
    push rcx
    push rsi
    push r8
    push rdx
    push rdi
    iretq

    .globl pvm_exit_to_kernel
pvm_exit_to_kernel:
    mov eax, edi
    mov rsp, [rip + pvm_saved_rsp]
    fxrstor64 [rsp]
    add rsp, 520
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
"#
);

extern "sysv64" {
    fn pvm_enter_user(entry: u64, stack_top: u64, cs: u64, ss: u64, rflags: u64) -> i32;
    fn pvm_exit_to_kernel(code: i32) -> !;
}

extern "C" {
    fn pvm_isr_generic();
    fn pvm_isr_ud();
    fn pvm_isr_df();
    fn pvm_isr_gp();
    fn pvm_isr_pf();
    fn pvm_isr_syscall();
}

#[no_mangle]
pub extern "sysv64" fn pvm_cpl3_dispatch(frame: *const FaultFrame) -> ! {
    if frame.is_null() {
        fail!("null interrupt frame");
    }
    // SAFETY: the assembly stub passes a pointer to its live kernel stack.
    let frame = unsafe { ptr::read_volatile(frame) };
    LAST_VECTOR.store(frame.vector, Ordering::SeqCst);
    LAST_ERROR.store(frame.error, Ordering::SeqCst);
    LAST_RIP.store(frame.rip, Ordering::SeqCst);
    LAST_CS.store(frame.cs, Ordering::SeqCst);
    if frame.vector == 14 {
        LAST_CR2.store(read_cr2(), Ordering::SeqCst);
    }
    let cpl = frame.cs & 3;
    if cpl != 3 {
        rustos_uefi_hal::serial_println!(
            "[cpl3] ring-0 fault vector={} error={:#x} rip={:#x} cs={:#x}",
            frame.vector,
            frame.error,
            frame.rip,
            frame.cs
        );
        fail!(
            "ring-0 fault vector={} error={:#x} rip={:#x} cs={:#x}",
            frame.vector,
            frame.error,
            frame.rip,
            frame.cs
        );
    }
    let code = if frame.vector == 0x80 { 0u32 } else { frame.vector as u32 };
    // SAFETY: the active entry saved a kernel continuation and this path
    // never returns to the faulting/invoked ring-3 context.
    unsafe { pvm_exit_to_kernel(code as i32) }
}

// --- Small ring-3 machine-code builder -------------------------------------

struct CodeBuf {
    bytes: [u8; 64],
    len: usize,
}

impl CodeBuf {
    const fn new() -> Self {
        Self {
            bytes: [0; 64],
            len: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.len + bytes.len() > self.bytes.len() {
            fail!("ring-3 code buffer overflow");
        }
        let mut index = 0;
        while index < bytes.len() {
            self.bytes[self.len + index] = bytes[index];
            index += 1;
        }
        self.len += bytes.len();
    }

    fn mov_rax(&mut self, value: u64) {
        self.push(&[0x48, 0xB8]);
        self.push(&value.to_le_bytes());
    }

    fn mov_qword_rax_imm32(&mut self, value: u32) {
        self.push(&[0x48, 0xC7, 0x00]);
        self.push(&value.to_le_bytes());
    }

    fn call_rax(&mut self) {
        self.push(&[0xFF, 0xD0]);
    }

    fn mov_eax(&mut self, value: u32) {
        self.push(&[0xB8]);
        self.push(&value.to_le_bytes());
    }

    fn int80(&mut self) {
        self.push(&[0xCD, 0x80]);
    }

    fn ud2(&mut self) {
        self.push(&[0x0F, 0x0B]);
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

fn write_phys(phys: u64, bytes: &[u8]) {
    // SAFETY: `phys` is a fresh frame owned by the current VM and identity
    // mapped by the active parent/firmware page tables.
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), phys as usize as *mut u8, bytes.len());
    }
}

type SmokeVm<'a> = ProcessVm<&'a mut PoolProvider, 64>;

fn check_pte_flags<'a>(vm: &SmokeVm<'a>, va: u64, prot: Prot) {
    let Some(tr) = vm.translate_full(va) else {
        fail!("{va:#x}: missing translation");
    };
    if !tr.flags.contains(PageFlags::PRESENT) || !tr.flags.contains(PageFlags::USER) {
        fail!("{va:#x}: not present user: {:?}", tr.flags);
    }
    if tr.flags.contains(PageFlags::WRITABLE) != prot.is_writable()
        || tr.flags.contains(PageFlags::NO_EXECUTE) != !prot.is_executable()
    {
        fail!("{va:#x}: protection mismatch for {prot:?}: {:?}", tr.flags);
    }
    if tr.flags.contains(PageFlags::WRITABLE) && !tr.flags.contains(PageFlags::NO_EXECUTE) {
        fail!("{va:#x}: W^X violation: {:?}", tr.flags);
    }
}

// --- One isolated ProcessVm/CPL3 probe -------------------------------------

fn run_case(parent: &mut AddressSpace<PoolProvider>, case: Case) {
    let baseline = parent.frames().live();
    let parent_pml4 = parent.pml4_phys();
    let mut shared_entries = [PageTableEntry::empty(); 512];
    for (index, slot) in shared_entries.iter_mut().enumerate() {
        if let Some(entry) = parent.pml4_entry(index) {
            *slot = entry;
        }
    }

    let config = VmConfig::new(CODE_VA, USER_ARENA_END);
    let mut vm = match ProcessVm::<_, 64>::with_config(
        &mut *parent.frames_mut(),
        config,
    ) {
        Ok(vm) => vm,
        Err(err) => fail!("{}: ProcessVm create: {}", case.name(), err),
    };
    let child_pml4 = vm.pml4_phys();
    for (index, entry) in shared_entries.iter().enumerate() {
        if !entry.is_present() {
            continue;
        }
        if entry.is_user() {
            fail!("parent PML4 entry {index} unexpectedly user");
        }
        // SAFETY: the inactive child PML4 is a live, identity-mapped frame.
        unsafe {
            (child_pml4 as usize as *mut PageTableEntry).add(index).write(*entry);
        }
    }

    let stack: StackRegion = match vm.reserve_stack(STACK_GUARD_VA, STACK_PAGES) {
        Ok(stack) => stack,
        Err(err) => fail!("{}: reserve_stack: {}", case.name(), err),
    };
    if stack.guard.start != STACK_GUARD_VA
        || !matches!(vm.find_vma(STACK_GUARD_VA), Some(vma) if vma.state == VmState::Guard)
        || vm.translate(STACK_GUARD_VA).is_some()
    {
        fail!("{}: bad stack guard layout", case.name());
    }
    if let Err(err) = vm.commit_stack(&stack, &mut X86Tlb) {
        fail!("{}: commit_stack: {}", case.name(), err);
    }
    for page in 0..STACK_PAGES {
        check_pte_flags(
            &vm,
            stack.usable.start + page * PAGE_SIZE,
            Prot::READ_WRITE,
        );
    }
    if vm.translate(STACK_GUARD_VA).is_some() {
        fail!("{}: guard page mapped after commit_stack", case.name());
    }

    if let Err(err) = vm.reserve(CODE_VA, PAGE_SIZE, VmKind::Image) {
        fail!("{}: reserve code: {}", case.name(), err);
    }
    if let Err(err) = vm.commit(CODE_VA, PAGE_SIZE, Prot::READ_EXECUTE, &mut X86Tlb) {
        fail!("{}: commit code: {}", case.name(), err);
    }
    check_pte_flags(&vm, CODE_VA, Prot::READ_EXECUTE);

    let mut code = CodeBuf::new();
    let mut data_phys: Option<u64> = None;
    match case {
        Case::Guard => {
            code.mov_rax(STACK_GUARD_VA);
            code.mov_qword_rax_imm32(0x1234_5678);
            code.int80();
            code.ud2();
        }
        Case::ReadOnly => {
            if let Err(err) = vm.reserve(RO_VA, PAGE_SIZE, VmKind::Image) {
                fail!("read-only: reserve: {}", err);
            }
            if let Err(err) = vm.commit(RO_VA, PAGE_SIZE, Prot::READ, &mut X86Tlb) {
                fail!("read-only: commit: {}", err);
            }
            check_pte_flags(&vm, RO_VA, Prot::READ);
            code.mov_rax(RO_VA);
            code.mov_qword_rax_imm32(0x1234_5678);
            code.int80();
            code.ud2();
        }
        Case::Nx => {
            if let Err(err) = vm.reserve(NX_VA, PAGE_SIZE, VmKind::Image) {
                fail!("nx: reserve: {}", err);
            }
            if let Err(err) = vm.commit(NX_VA, PAGE_SIZE, Prot::READ_WRITE, &mut X86Tlb) {
                fail!("nx: commit: {}", err);
            }
            check_pte_flags(&vm, NX_VA, Prot::READ_WRITE);
            let Some(nx_phys) = vm.translate(NX_VA) else {
                fail!("nx: missing translation");
            };
            // xor eax,eax; ret -- valid code if NX were not enforced.
            write_phys(nx_phys, &[0x31, 0xC0, 0xC3]);
            code.mov_rax(NX_VA);
            code.call_rax();
            code.mov_eax(0);
            code.int80();
            code.ud2();
        }
        Case::Success => {
            if let Err(err) = vm.reserve(DATA_VA, PAGE_SIZE, VmKind::Image) {
                fail!("success: reserve data: {}", err);
            }
            if let Err(err) = vm.commit(DATA_VA, PAGE_SIZE, Prot::READ_WRITE, &mut X86Tlb) {
                fail!("success: commit data: {}", err);
            }
            check_pte_flags(&vm, DATA_VA, Prot::READ_WRITE);
            let Some(phys) = vm.translate(DATA_VA) else {
                fail!("success: missing data translation");
            };
            if unsafe { ptr::read_volatile(phys as usize as *const u64) } != 0 {
                fail!("success: data frame not zero-initialised");
            }
            data_phys = Some(phys);
            code.mov_rax(DATA_VA);
            code.mov_qword_rax_imm32(42);
            code.mov_eax(0);
            code.int80();
            code.ud2();
        }
    }

    let Some(code_phys) = vm.translate(CODE_VA) else {
        fail!("{}: missing code translation", case.name());
    };
    write_phys(code_phys, code.as_slice());
    reset_evidence();

    let user_stack = stack.usable.end();
    if user_stack % 16 != 0 || user_stack <= stack.usable.start {
        fail!("{}: bad user stack top {:#x}", case.name(), user_stack);
    }
    let kernel_top = kernel_stack_top();
    unsafe {
        write_cr3(child_pml4);
    }
    if read_cr3() != child_pml4 {
        fail!("{}: private CR3 did not load", case.name());
    }
    set_rsp0(kernel_top);
    let reason = unsafe { pvm_enter_user(CODE_VA, user_stack, USER_CS, USER_SS, 0x2) };
    // The fault/syscall handler returned to ring 0 on the saved stack while
    // the child CR3 was still active; restore the complete parent root first.
    unsafe {
        write_cr3(parent_pml4);
    }
    set_rsp0(kernel_top);

    let vector = LAST_VECTOR.load(Ordering::SeqCst);
    let error = LAST_ERROR.load(Ordering::SeqCst);
    let cr2 = LAST_CR2.load(Ordering::SeqCst);
    let rip = LAST_RIP.load(Ordering::SeqCst);
    let cs = LAST_CS.load(Ordering::SeqCst);
    let expected = match case {
        Case::Guard => Some((0x6u64, STACK_GUARD_VA)),
        Case::ReadOnly => Some((0x7u64, RO_VA)),
        Case::Nx => Some((0x15u64, NX_VA)),
        Case::Success => None,
    };
    if let Some((want_error, want_cr2)) = expected {
        let rip_ok = match case {
            Case::Guard | Case::ReadOnly => rip >= CODE_VA && rip < CODE_VA + PAGE_SIZE,
            Case::Nx => rip == NX_VA,
            Case::Success => true,
        };
        if reason != 14
            || vector != 14
            || error != want_error
            || cr2 != want_cr2
            || cs != USER_CS
            || !rip_ok
        {
            fail!(
                "{}: unexpected fault reason={} vector={} error={:#x} (want {:#x}) cr2={:#x} (want {:#x}) rip={:#x} cs={:#x}",
                case.name(),
                reason,
                vector,
                error,
                want_error,
                cr2,
                want_cr2,
                rip,
                cs
            );
        }
    } else if reason != 0 || vector != 0x80 || cs != USER_CS {
        fail!(
            "success: unexpected reason={} vector={:#x} error={:#x} cs={:#x}",
            reason,
            vector,
            error,
            cs
        );
    }
    if let Some(phys) = data_phys {
        let marker = unsafe { ptr::read_volatile(phys as usize as *const u64) };
        if marker != 42 {
            fail!("success: data marker is {:#x}, want 42", marker);
        }
    }

    rustos_uefi_hal::serial_println!(
        "[cpl3] {}: vector={} error={:#x} cr2={:#x} rip={:#x} cs={:#x} cpl={} reason={} PASS",
        case.name(),
        vector,
        error,
        cr2,
        rip,
        cs,
        cs & 3,
        reason
    );

    if let Err(err) = vm.destroy(&mut X86Tlb) {
        fail!("{}: destroy: {}", case.name(), err);
    }
    let after = parent.frames().live();
    if after != baseline {
        fail!(
            "{}: child frame imbalance baseline={} after={}",
            case.name(),
            baseline,
            after
        );
    }
    if parent.translate(0x1000) != Some(0x1000) {
        fail!("{}: shared parent mapping lost", case.name());
    }
    let stats = parent.frames();
    if stats.invalid_frees != 0 || stats.double_frees != 0 {
        fail!(
            "{}: provider invalid_frees={} double_frees={}",
            case.name(),
            stats.invalid_frees,
            stats.double_frees
        );
    }
    rustos_uefi_hal::serial_println!(
        "[cpl3] {}: recovered to ring0, child frames returned, shared parent frames={}",
        case.name(),
        after
    );
}

// --- UEFI boot, page-table root and test entry -----------------------------

#[repr(align(16))]
struct MemMapBuffer([u8; 32 * 1024]);

static mut MEM_MAP: MemMapBuffer = MemMapBuffer([0; 32 * 1024]);

unsafe fn leave_boot_services(uefi: &Uefi, image: Handle) -> Result<(), Status> {
    let bs = uefi.boot_services();
    let map_ptr = ptr::addr_of_mut!(MEM_MAP) as *mut u8;
    let mut attempts = 0;
    loop {
        let mut size = 32 * 1024usize;
        let mut map_key = 0usize;
        let mut descriptor_size = 0usize;
        let mut descriptor_version = 0u32;
        let status = (bs.get_memory_map)(
            &mut size,
            map_ptr as *mut rustos_uefi_hal::MemoryDescriptor,
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if efi_error(status) {
            attempts += 1;
            if attempts >= 4 {
                return Err(status);
            }
            continue;
        }
        let status = (bs.exit_boot_services)(image, map_key);
        if !efi_error(status) {
            return Ok(());
        }
        attempts += 1;
        if attempts >= 4 {
            return Err(status);
        }
    }
}

unsafe fn outb(port: u16, value: u8) {
    // SAFETY: caller uses known legacy PIC/ACPI ports in ring 0.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

unsafe fn outw(port: u16, value: u16) {
    // SAFETY: caller uses known QEMU q35 ACPI S5 shutdown ports.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
    }
}

fn shutdown() -> ! {
    // SAFETY: standard q35 ACPI S5 port with fallbacks; never returns.
    unsafe {
        outw(0x604, 0x2000);
        outw(0xB004, 0x2000);
        outw(0xCF9, 0x06);
    }
    loop {
        // SAFETY: ring 0 HLT loop.
        unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
    }
}

fn fail_args(args: fmt::Arguments<'_>) -> ! {
    rustos_uefi_hal::serial::_print(core::format_args!("PROCESS-VM CPL3 SMOKE FAIL: "));
    rustos_uefi_hal::serial::_print(args);
    rustos_uefi_hal::serial::_print(core::format_args!("\r\n"));
    shutdown()
}

fn run_cases(parent: &mut AddressSpace<PoolProvider>) {
    let baseline = parent.frames().live();
    let parent_pml4 = parent.pml4_phys();
    rustos_uefi_hal::serial_println!(
        "[cpl3] parent root {:#x}: {} table frames (identity 0..{:#x}), child user slot 255",
        parent_pml4,
        baseline,
        IDENTITY_LIMIT
    );
    for case in [Case::Guard, Case::ReadOnly, Case::Nx, Case::Success] {
        run_case(parent, case);
    }
    let stats = parent.frames();
    if stats.live() != baseline || stats.invalid_frees != 0 || stats.double_frees != 0 {
        fail!("final parent pool mismatch: live={} baseline={}", stats.live(), baseline);
    }
    if stats.allocs != stats.frees + baseline {
        fail!(
            "final provider accounting mismatch: allocs={} frees={} baseline={}",
            stats.allocs,
            stats.frees,
            baseline
        );
    }
    if parent.translate(0x0) != Some(0x0)
        || parent.translate(0x1000) != Some(0x1000)
        || parent.translate(IDENTITY_LIMIT - PAGE_SIZE) != Some(IDENTITY_LIMIT - PAGE_SIZE)
    {
        fail!("parent identity mappings changed after child teardown");
    }
    rustos_uefi_hal::serial_println!(
        "[cpl3] summary: 4 isolated processes, 3 hardware #PF (guard/RO/NX), 1 normal CPL3 exit, parent frames={}, allocs={}, frees={}, invalid_frees=0, double_frees=0, shared root intact",
        baseline,
        stats.allocs,
        stats.frees
    );
}

fn run_after_boot(pool_phys: u64) -> ! {
    unsafe {
        outb(0x21, 0xFF);
        outb(0xA1, 0xFF);
    }
    if !prepare_cr4() {
        fail!("CR4.LA57 is set; this 4-level test cannot switch page tables");
    }
    if !ensure_nxe() {
        fail!("NX (EFER.NXE) is not supported by CPU");
    }
    let ktop = kernel_stack_top();
    let dtop = df_stack_top();
    let probe_code = pvm_cpl3_dispatch as usize as u64;
    if ktop >= IDENTITY_LIMIT || dtop >= IDENTITY_LIMIT || probe_code >= IDENTITY_LIMIT {
        fail!(
            "kernel addresses are above identity map: stack={:#x} df={:#x} code={:#x}",
            ktop,
            dtop,
            probe_code
        );
    }

    let mut parent = match AddressSpace::new(PoolProvider::new(pool_phys, POOL_FRAMES)) {
        Ok(parent) => parent,
        Err(err) => fail!("parent AddressSpace::new: {}", err),
    };
    if let Err(err) = parent.identity_map_range(0, IDENTITY_LIMIT, PageFlags::WRITABLE) {
        fail!("identity map 0..{:#x}: {}", IDENTITY_LIMIT, err);
    }
    let parent_pml4 = parent.pml4_phys();
    if parent_pml4 % PAGE_SIZE != 0 || parent.frames().live() == 0 {
        fail!("invalid parent root {:#x} live={}", parent_pml4, parent.frames().live());
    }
    // SAFETY: the parent identity map covers our code, stacks, IDT/GDT and
    // the entire UEFI pool below 4 GiB.
    unsafe {
        write_cr3(parent_pml4);
    }
    if read_cr3() != parent_pml4 {
        fail!("parent CR3 did not load");
    }
    // SAFETY: ring 0, interrupts disabled, statics are exclusively owned.
    unsafe {
        gdt_init(ktop, dtop);
        idt_init();
    }
    set_rsp0(ktop);
    rustos_uefi_hal::serial_println!(
        "[cpl3] ring0 ready: CR3={:#x}, kernel stack={:#x}, IDT #PF/#GP/#UD/#DF and DPL3 int 0x80 installed",
        parent_pml4,
        ktop
    );
    run_cases(&mut parent);
    rustos_uefi_hal::serial_println!("PROCESS-VM CPL3 SMOKE OK");
    shutdown()
}

unsafe fn leave_boot_and_run(image: Handle, system_table: *mut SystemTable) -> ! {
    // SAFETY: firmware supplies the valid system table to efi_main.
    let uefi = unsafe { Uefi::from_system_table(system_table) };
    let _ = uefi.disable_watchdog();
    let bs = uefi.boot_services();
    let mut pool_phys: PhysAddr = 0xFFFF_FFFF;
    let status = (bs.allocate_pages)(
        EFI_ALLOCATE_MAX_ADDRESS,
        EFI_LOADER_DATA,
        POOL_FRAMES,
        &mut pool_phys,
    );
    let pool_end = pool_phys.saturating_add((POOL_FRAMES as u64) * PAGE_SIZE);
    if efi_error(status)
        || pool_phys == 0
        || pool_phys % PAGE_SIZE != 0
        || pool_phys >= IDENTITY_LIMIT
        || pool_end > IDENTITY_LIMIT
    {
        fail!(
            "AllocatePages({} frames) -> status {:#x}, base {:#x}, end {:#x}",
            POOL_FRAMES,
            status,
            pool_phys,
            pool_end
        );
    }
    rustos_uefi_hal::serial_println!(
        "[cpl3] pool: base {:#x}, {} frames, {} KiB",
        pool_phys,
        POOL_FRAMES,
        POOL_FRAMES * PAGE_BYTES / 1024
    );
    match unsafe { leave_boot_services(&uefi, image) } {
        Ok(()) => {}
        Err(status) => fail!("ExitBootServices failed: {:#x}", status),
    }
    // SAFETY: firmware is gone; disable interrupts and legacy IRQs before
    // installing our own GDT/TSS/IDT.
    unsafe {
        asm!("cli", options(nomem, nostack, preserves_flags));
    }
    run_after_boot(pool_phys)
}

#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    rustos_uefi_hal::com1().init();
    rustos_uefi_hal::serial_println!("PROCESS-VM CPL3 SMOKE: start");
    // SAFETY: firmware calls the entry point with a valid system table.
    unsafe { leave_boot_and_run(image, system_table) }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    fail!("panic: {}", info)
}
