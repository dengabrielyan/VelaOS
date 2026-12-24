//! The kernel's own Interrupt Descriptor Table, exception/IRQ stubs and
//! dispatch.
//!
//! Assembly stubs normalize every interrupt into one stack frame, save the
//! general-purpose registers and call [`interrupt_dispatch`]. Exceptions print
//! their vector, name, error code, RIP, CS, RFLAGS and (for #PF) CR2 before
//! halting; IRQ0 increments the tick counter and acknowledges the PIC.
//!
//! #PF is special: the paging self-test arms a *one-shot* expected fault
//! (address + resume RIP). If CR2 matches, the handler records the evidence
//! and returns to the test continuation instead of halting. Any other #PF is
//! still fatal.

use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU64, Ordering};

use crate::gdt;
use crate::{pic, port, kprint, kprintln};

pub const IDT_ENTRIES: usize = 256;
pub const HANDLERS: usize = 48;

static TICKS: AtomicU64 = AtomicU64::new(0);

/// Address whose next #PF is expected (0 = none armed; the tests never use
/// virtual address 0).
static PF_EXPECTED: AtomicU64 = AtomicU64::new(0);
/// RIP to resume at after the expected #PF. Written by the test's inline asm
/// through [`resume_slot`] and read by the handler.
static mut PF_RESUME: u64 = 0;
/// Evidence recorded by the handler for the last expected #PF.
static PF_CAUGHT: AtomicU64 = AtomicU64::new(0);
static PF_ERROR_CODE: AtomicU64 = AtomicU64::new(0);
static PF_CR2: AtomicU64 = AtomicU64::new(0);

/// Hardware timer ticks since IRQ0 was unmasked.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::SeqCst)
}

/// Arm the one-shot #PF expectation for `addr`.
pub fn arm_expected_page_fault(addr: u64) {
    PF_CAUGHT.store(0, Ordering::SeqCst);
    PF_ERROR_CODE.store(0, Ordering::SeqCst);
    PF_CR2.store(0, Ordering::SeqCst);
    PF_EXPECTED.store(addr, Ordering::SeqCst);
}

/// Disarm the expectation (e.g. if the faulting access unexpectedly succeeded).
pub fn disarm_expected_page_fault() {
    PF_EXPECTED.store(0, Ordering::SeqCst);
}

/// Whether the armed #PF actually fired.
pub fn page_fault_caught() -> bool {
    PF_CAUGHT.load(Ordering::SeqCst) != 0
}

/// `(error code, CR2)` recorded by the handler, for evidence printing.
pub fn page_fault_evidence() -> (u64, u64) {
    (PF_ERROR_CODE.load(Ordering::SeqCst), PF_CR2.load(Ordering::SeqCst))
}

/// Raw pointer to the resume-RIP slot, for the test's inline assembly.
pub fn resume_slot() -> *mut u64 {
    core::ptr::addr_of_mut!(PF_RESUME)
}

/// One CPU interrupt frame, in memory order (low address first).
///
/// The stubs push a synthetic error code and the vector number, so every
/// vector has the same shape.
#[repr(C)]
pub struct InterruptFrame {
    // Pushed by `isr_common`, last pushed at the lowest address.
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    // Pushed by the stub.
    pub vector: u64,
    pub error_code: u64,
    // Pushed by the CPU.
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

const _: () = assert!(core::mem::size_of::<InterruptFrame>() == 22 * 8);
const _: () = assert!(core::mem::offset_of!(InterruptFrame, vector) == 15 * 8);
const _: () = assert!(core::mem::offset_of!(InterruptFrame, error_code) == 16 * 8);
const _: () = assert!(core::mem::offset_of!(InterruptFrame, rip) == 17 * 8);

#[repr(C)]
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
    const NULL: Self = Self {
        offset_low: 0,
        selector: 0,
        ist: 0,
        type_attr: 0,
        offset_mid: 0,
        offset_high: 0,
        reserved: 0,
    };

    fn new(handler: u64, selector: u16, ist: u8, type_attr: u8) -> Self {
        Self {
            offset_low: handler as u16,
            selector,
            ist: ist & 0x7,
            type_attr,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

#[repr(C, align(16))]
struct Idt {
    entries: [IdtEntry; IDT_ENTRIES],
}

static mut IDT: Idt = Idt { entries: [IdtEntry::NULL; IDT_ENTRIES] };

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

// Declare the assembly stubs and collect their addresses for the IDT.
macro_rules! isr_symbols {
    ($($name:ident),* $(,)?) => {
        unsafe extern "C" {
            $(fn $name();)*
        }
        static ISR_HANDLERS: [unsafe extern "C" fn(); HANDLERS] = [$($name),*];
    };
}

isr_symbols!(
    isr0, isr1, isr2, isr3, isr4, isr5, isr6, isr7,
    isr8, isr9, isr10, isr11, isr12, isr13, isr14, isr15,
    isr16, isr17, isr18, isr19, isr20, isr21, isr22, isr23,
    isr24, isr25, isr26, isr27, isr28, isr29, isr30, isr31,
    isr32, isr33, isr34, isr35, isr36, isr37, isr38, isr39,
    isr40, isr41, isr42, isr43, isr44, isr45, isr46, isr47,
);

global_asm!(
    r#"
.section .text

.macro isr_noerr num
.global isr\num
isr\num:
    push 0
    push \num
    jmp isr_common
.endm

.macro isr_err num
.global isr\num
isr\num:
    push \num
    jmp isr_common
.endm

.macro irq_stub num
.global isr\num
isr\num:
    push 0
    push \num
    jmp isr_common
.endm

isr_noerr 0
isr_noerr 1
isr_noerr 2
isr_noerr 3
isr_noerr 4
isr_noerr 5
isr_noerr 6
isr_noerr 7
isr_err 8
isr_noerr 9
isr_err 10
isr_err 11
isr_err 12
isr_err 13
isr_err 14
isr_noerr 15
isr_noerr 16
isr_err 17
isr_noerr 18
isr_noerr 19
isr_noerr 20
isr_err 21
isr_noerr 22
isr_noerr 23
isr_noerr 24
isr_noerr 25
isr_noerr 26
isr_noerr 27
isr_noerr 28
isr_err 29
isr_err 30
isr_noerr 31

irq_stub 32
irq_stub 33
irq_stub 34
irq_stub 35
irq_stub 36
irq_stub 37
irq_stub 38
irq_stub 39
irq_stub 40
irq_stub 41
irq_stub 42
irq_stub 43
irq_stub 44
irq_stub 45
irq_stub 46
irq_stub 47

isr_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    cld
    mov r15, rsp
    and rsp, -16
    mov rdi, r15
    call interrupt_dispatch
    mov rsp, r15
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq
"#
);

/// Install the IDT. Interrupts must still be disabled; call `sti` only after
/// the PIC and PIT are configured.
pub fn init() {
    let idt = unsafe { &mut *core::ptr::addr_of_mut!(IDT) };
    for (vector, handler) in ISR_HANDLERS.iter().enumerate() {
        // #DF runs on IST1 from the TSS: even a stack fault can be reported.
        let ist = if vector == 8 { 1 } else { 0 };
        // 0x8e: present, DPL0, 64-bit interrupt gate.
        idt.entries[vector] =
            IdtEntry::new(*handler as usize as u64, gdt::KERNEL_CODE_SELECTOR, ist, 0x8e);
    }

    let pointer = DescriptorTablePointer {
        limit: (core::mem::size_of::<Idt>() - 1) as u16,
        base: idt as *const Idt as u64,
    };
    // SAFETY: the IDT is fully initialized and lives for the kernel's lifetime.
    unsafe {
        asm!("lidt [{pointer}]", pointer = in(reg) &pointer, options(readonly, nostack));
    }
}

const EXCEPTION_NAMES: [&str; 32] = [
    "#DE divide error",
    "#DB debug",
    "NMI",
    "#BP breakpoint",
    "#OF overflow",
    "#BR bound range",
    "#UD invalid opcode",
    "#NM device not available",
    "#DF double fault",
    "coprocessor segment overrun",
    "#TS invalid TSS",
    "#NP segment not present",
    "#SS stack fault",
    "#GP general protection",
    "#PF page fault",
    "reserved (15)",
    "#MF x87 floating point",
    "#AC alignment check",
    "#MC machine check",
    "#XM SIMD floating point",
    "#VE virtualization",
    "#CP control protection",
    "reserved (22)",
    "reserved (23)",
    "reserved (24)",
    "reserved (25)",
    "reserved (26)",
    "reserved (27)",
    "#HV hypervisor injection",
    "#VC VMM communication",
    "#SX security",
    "reserved (31)",
];

/// Called from the assembly common stub with the SysV ABI (the stub passes the
/// frame in RDI, independent of the platform's default C ABI).
#[unsafe(no_mangle)]
pub extern "sysv64" fn interrupt_dispatch(frame: *mut InterruptFrame) {
    // SAFETY: the stub passed a pointer to a complete frame on the stack.
    let frame = unsafe { &mut *frame };
    match frame.vector {
        0..=31 => exception(frame),
        32..=47 => irq(frame),
        other => {
            kprintln!("INTERRUPT: unexpected vector {}", other);
            halt();
        }
    }
}

fn exception(frame: &mut InterruptFrame) {
    let vector = frame.vector as usize;
    // The one-shot expected page fault from the paging self-test: verify the
    // fault is the one we armed, then resume at the instruction after it.
    if vector == 14 {
        let expected = PF_EXPECTED.load(Ordering::SeqCst);
        let cr2 = port::read_cr2();
        if expected != 0 && cr2 == expected {
            PF_EXPECTED.store(0, Ordering::SeqCst);
            PF_ERROR_CODE.store(frame.error_code, Ordering::SeqCst);
            PF_CR2.store(cr2, Ordering::SeqCst);
            PF_CAUGHT.store(1, Ordering::SeqCst);
            // SAFETY: single core; the test wrote the slot before faulting
            // and the handler only reads it.
            frame.rip = unsafe { core::ptr::addr_of!(PF_RESUME).read_volatile() };
            return;
        }
    }
    let name = EXCEPTION_NAMES.get(vector).copied().unwrap_or("unknown");
    kprintln!();
    kprintln!("EXCEPTION {} ({})", vector, name);
    kprintln!("  error code: {:#018x}", frame.error_code);
    kprintln!("  rip: {:#018x}  cs: {:#06x}  rflags: {:#018x}", frame.rip, frame.cs, frame.rflags);
    kprintln!("  rsp: {:#018x}  ss: {:#06x}", frame.rsp, frame.ss);
    if vector == 14 {
        kprintln!("  CR2 (faulting address): {:#018x}", port::read_cr2());
        kprintln!("  CR3 (page table root):  {:#018x}", port::read_cr3());
    }
    if vector == 8 {
        kprintln!("  handler RSP (IST1):     {:#018x}", port::read_rsp());
    }
    kprintln!("KERNEL EXCEPTION: halting (no silent triple fault)");
    halt();
}

fn irq(frame: &InterruptFrame) {
    let irq = (frame.vector - 32) as u8;
    if irq == 0 {
        TICKS.fetch_add(1, Ordering::SeqCst);
    } else {
        kprintln!("IRQ: unexpected interrupt {} (vector {})", irq, frame.vector);
    }
    pic::eoi(irq);
}

fn halt() -> ! {
    port::cli();
    loop {
        port::hlt();
    }
}

/// Print the IDT status line.
pub fn status() {
    kprint!(
        "IDT: {} entries, {} handlers (vectors 0-47), loaded with lidt",
        IDT_ENTRIES,
        HANDLERS
    );
}

