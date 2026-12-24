//! The host's single IDT for the selftest.
//!
//! Exception gates belong to the host; the `int 0x80` gate is installed by the
//! host with the entry stub `rustos-pe-kernel` hands it. CPL 3 faults call
//! `rustos_pe_kernel::terminate_user`, which abandons ring 3 and resumes the
//! host continuation inside `run_demo`.
//!
//! Adapted from the sibling `pe-user` selftest kernel.

use core::arch::asm;

use crate::gdt::{DescriptorTablePointer, KERNEL_CODE_SELECTOR};
use crate::serial_println;

/// Vector of the syscall gate.
pub const SYSCALL_VECTOR: u8 = 0x80;

// Exception stubs normalize the CPU frame to
//   [vector, error, rip, cs, rflags, (rsp, ss)]
// and call `rustos_host_exception_dispatch(frame)`.
core::arch::global_asm!(
    r#"
    .section .text
    .global rustos_host_isr_pf
rustos_host_isr_pf:             /* #PF pushes an error code */
    push 14
    jmp rustos_host_isr_common

    .global rustos_host_isr_gp
rustos_host_isr_gp:             /* #GP pushes an error code */
    push 13
    jmp rustos_host_isr_common

    .global rustos_host_isr_df
rustos_host_isr_df:             /* #DF pushes an error code */
    push 8
    jmp rustos_host_isr_common

    .global rustos_host_isr_ud
rustos_host_isr_ud:             /* #UD pushes no error code */
    push 0
    push 6
    jmp rustos_host_isr_common

    .global rustos_host_isr_generic
rustos_host_isr_generic:        /* catch-all: no error code */
    push 0
    push 0xFFFF
    jmp rustos_host_isr_common

rustos_host_isr_common:
    cld                         /* do not trust the faulting context's DF */
    mov rdi, rsp                /* rdi = &InterruptFrame */
    mov rbp, rsp
    and rsp, -16                /* realign; we never return through here */
    call rustos_host_exception_dispatch
3:  cli
    hlt
    jmp 3b
    "#
);

extern "C" {
    fn rustos_host_isr_pf();
    fn rustos_host_isr_gp();
    fn rustos_host_isr_df();
    fn rustos_host_isr_ud();
    fn rustos_host_isr_generic();
}

/// One 16-byte IDT gate descriptor.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    /// A not-present gate.
    pub const fn missing() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }
}

/// Encode one interrupt gate.
pub const fn gate(handler: u64, selector: u16, dpl: u8, ist: u8) -> IdtEntry {
    IdtEntry {
        offset_low: handler as u16,
        selector,
        ist: ist & 0x7,
        // P=1, DPL, 64-bit interrupt gate (type 0xE).
        type_attr: 0x8E | ((dpl & 0x3) << 5),
        offset_mid: (handler >> 16) as u16,
        offset_high: (handler >> 32) as u32,
        reserved: 0,
    }
}

/// The normalized CPU frame.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InterruptFrame {
    /// Vector number (`0xFFFF` when the catch-all stub was used).
    pub vector: u64,
    /// CPU error code (`0` for exceptions that do not push one).
    pub error: u64,
    /// Instruction pointer of the interrupted code.
    pub rip: u64,
    /// Code selector of the interrupted code (`& 3` is the CPL).
    pub cs: u64,
    /// Saved RFLAGS.
    pub rflags: u64,
}

#[repr(C, align(16))]
struct Idt([IdtEntry; 256]);

static mut IDT: Idt = Idt([IdtEntry::missing(); 256]);

/// Build and load the IDT with the host's exception gates.
///
/// # Safety
///
/// Ring 0, once, with the GDT loaded.
pub unsafe fn init() {
    let idt = &raw mut IDT;
    // SAFETY: the TSS was initialized by `gdt::init` before this call.
    let df_ist = if unsafe { crate::gdt::ist(0) } != 0 { 1 } else { 0 };
    // SAFETY: the IDT is static and exclusively owned here.
    unsafe {
        let entries = &mut (*idt).0;
        let generic = rustos_host_isr_generic as *const () as u64;
        for entry in entries.iter_mut() {
            *entry = gate(generic, KERNEL_CODE_SELECTOR, 0, 0);
        }
        entries[6] = gate(rustos_host_isr_ud as *const () as u64, KERNEL_CODE_SELECTOR, 0, 0);
        entries[8] = gate(
            rustos_host_isr_df as *const () as u64,
            KERNEL_CODE_SELECTOR,
            0,
            df_ist,
        );
        entries[13] = gate(rustos_host_isr_gp as *const () as u64, KERNEL_CODE_SELECTOR, 0, 0);
        entries[14] = gate(rustos_host_isr_pf as *const () as u64, KERNEL_CODE_SELECTOR, 0, 0);
        // The only gate user mode may invoke; installed later by the host
        // trait with the service's stub.
        entries[SYSCALL_VECTOR as usize] = IdtEntry::missing();
        let idtr = DescriptorTablePointer {
            limit: (256 * 16) - 1,
            base: idt as u64,
        };
        asm!("lidt [{}]", in(reg) &idtr, options(readonly, nostack, preserves_flags));
    }
}

/// Point the DPL 3 `int 0x80` gate at `handler`.
pub fn set_syscall_gate(handler: u64) {
    let idt = &raw mut IDT;
    // SAFETY: the IDT is static and loaded; overwriting one gate is fine on a
    // single CPU with interrupts disabled.
    unsafe {
        (*idt).0[SYSCALL_VECTOR as usize] = gate(handler, KERNEL_CODE_SELECTOR, 3, 0);
    }
}

/// Read `cr2`.
pub fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading cr2 is allowed in ring 0.
    unsafe { asm!("mov {}, cr2", out(reg) value, options(nostack, preserves_flags)) };
    value
}

/// Stop the CPU forever.
pub fn halt() -> ! {
    loop {
        // SAFETY: ring 0 privileged instructions.
        unsafe { asm!("cli", "hlt", options(nomem, nostack, preserves_flags)) };
    }
}

/// Common exception handler: terminate ring 3 code, halt on ring 0 faults.
#[no_mangle]
pub extern "sysv64" fn rustos_host_exception_dispatch(frame: *const InterruptFrame) -> ! {
    // SAFETY: the assembly stub passes a pointer to its live interrupt frame.
    let frame = unsafe { core::ptr::read(frame) };
    let cpl = frame.cs & 3;
    serial_println!(
        "[host] exception vector={}{} error={:#x} rip={:#x} cs={:#x} rflags={:#x} cpl={}",
        frame.vector,
        if frame.vector == 0xFFFF { " (unknown)" } else { "" },
        frame.error,
        frame.rip,
        frame.cs,
        frame.rflags,
        cpl
    );
    if frame.vector == 14 {
        serial_println!(
            "[host] page fault at cr2={:#x} ({})",
            read_cr2(),
            describe_page_fault(frame.error)
        );
    }
    if cpl == 3 {
        serial_println!("[host] fault in ring 3: terminating the PE");
        rustos_pe_kernel::terminate_user(frame.vector as u32)
    } else {
        serial_println!("[host] fault in ring 0: halting");
        halt()
    }
}

/// Human-readable decoding of a page-fault error code.
pub fn describe_page_fault(error: u64) -> &'static str {
    match error & 0x1F {
        0 => "not-present read, supervisor",
        1 => "not-present read, user",
        2 => "not-present write, supervisor",
        3 => "not-present write, user",
        4 => "protection read, supervisor",
        5 => "protection read, user",
        6 => "protection write, supervisor",
        7 => "protection write, user",
        8 => "reserved-bit, supervisor",
        9 => "reserved-bit, user",
        16 => "instruction fetch, supervisor",
        17 => "instruction fetch, user",
        _ => "other",
    }
}
