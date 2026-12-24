//! Interrupt Descriptor Table: the DPL 3 `int 0x80` syscall gate plus
//! exception handlers.
//!
//! Handlers are entered through the TSS `rsp0` stack (or IST1 for `#DF` when
//! the selftest configured it). The syscall stub returns to ring 3 with
//! `iretq`; the exception stubs either terminate the user program (returning
//! to the kernel continuation) or halt on kernel faults.

use core::arch::asm;

use crate::gdt::{DescriptorTablePointer, KERNEL_CODE_SELECTOR};
use crate::serial_println;

/// Vector of the syscall gate.
pub const SYSCALL_VECTOR: u8 = 0x80;

// Assembly entry points. The syscall stub receives the RustOS register ABI:
//   rax = nr, rdi = a1, rsi = a2, rdx = a3, r10 = a4
// and passes (nr, a1, a2, a3, a4, saved_cs) to `rustos_syscall_dispatch`.
//
// The exception stubs normalize the CPU frame to
//   [vector, error, rip, cs, rflags, (rsp, ss)]
// and call `rustos_exception_dispatch(frame)`.
core::arch::global_asm!(
    r#"
    .section .text
    .global rustos_pe_isr_syscall
rustos_pe_isr_syscall:
    mov r9, [rsp + 8]            /* saved CS of the interrupted context */
    mov r8, r10                 /* a4                                   */
    mov rcx, rdx                /* a3                                   */
    mov rdx, rsi                /* a2                                   */
    mov rsi, rdi                /* a1                                   */
    mov rdi, rax                /* nr                                   */
    sub rsp, 8                  /* align the stack for the call         */
    call rustos_syscall_dispatch
    add rsp, 8
    iretq

    .global rustos_pe_isr_pf
rustos_pe_isr_pf:               /* #PF pushes an error code */
    push 14
    jmp rustos_pe_isr_common

    .global rustos_pe_isr_gp
rustos_pe_isr_gp:               /* #GP pushes an error code */
    push 13
    jmp rustos_pe_isr_common

    .global rustos_pe_isr_df
rustos_pe_isr_df:               /* #DF pushes an error code */
    push 8
    jmp rustos_pe_isr_common

    .global rustos_pe_isr_ud
rustos_pe_isr_ud:               /* #UD pushes no error code */
    push 0
    push 6
    jmp rustos_pe_isr_common

    .global rustos_pe_isr_generic
rustos_pe_isr_generic:          /* catch-all: no error code */
    push 0
    push 0xFFFF                 /* "unknown vector" marker */
    jmp rustos_pe_isr_common

rustos_pe_isr_common:
    mov rdi, rsp                /* rdi = &InterruptFrame */
    mov rbp, rsp
    and rsp, -16                /* realign; we never return through here */
    call rustos_exception_dispatch
3:  cli
    hlt
    jmp 3b
    "#
);

extern "C" {
    fn rustos_pe_isr_syscall();
    fn rustos_pe_isr_pf();
    fn rustos_pe_isr_gp();
    fn rustos_pe_isr_df();
    fn rustos_pe_isr_ud();
    fn rustos_pe_isr_generic();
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

const _: () = assert!(core::mem::size_of::<IdtEntry>() == 16);

/// Encode one interrupt gate.
///
/// `dpl` is the privilege level allowed to invoke the gate with `int n`
/// (3 for the syscall gate, 0 for everything else).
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

/// The CPU frame as normalized by the exception stubs.
///
/// For exceptions raised in ring 0 the frame ends after `rflags`; the
/// `rsp`/`ss` fields pushed on privilege transitions are not modelled here.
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

/// Build and load the IDT.
///
/// # Safety
///
/// Ring 0, called once, with the GDT already loaded (the gates reference the
/// kernel code selector). `TSS.IST1` should be configured first so `#DF` has
/// a known-good stack.
pub unsafe fn init() {
    let idt = &raw mut IDT;
    // A #DF gate can only use IST1 when the TSS actually has that stack.
    // SAFETY: the TSS was initialized by `gdt::init` before this call.
    let df_ist = if unsafe { crate::gdt::ist(0) } != 0 { 1 } else { 0 };
    // SAFETY: the IDT is static and exclusively owned here.
    unsafe {
        let entries = &mut (*idt).0;
        let generic = rustos_pe_isr_generic as *const () as u64;
        for entry in entries.iter_mut() {
            *entry = gate(generic, KERNEL_CODE_SELECTOR, 0, 0);
        }
        entries[6] = gate(rustos_pe_isr_ud as *const () as u64, KERNEL_CODE_SELECTOR, 0, 0);
        entries[8] = gate(
            rustos_pe_isr_df as *const () as u64,
            KERNEL_CODE_SELECTOR,
            0,
            df_ist,
        );
        entries[13] = gate(rustos_pe_isr_gp as *const () as u64, KERNEL_CODE_SELECTOR, 0, 0);
        entries[14] = gate(rustos_pe_isr_pf as *const () as u64, KERNEL_CODE_SELECTOR, 0, 0);
        // The only gate user mode may invoke.
        entries[SYSCALL_VECTOR as usize] = gate(
            rustos_pe_isr_syscall as *const () as u64,
            KERNEL_CODE_SELECTOR,
            3,
            0,
        );

        let idtr = DescriptorTablePointer {
            limit: (256 * 16) - 1,
            base: idt as u64,
        };
        asm!("lidt [{}]", in(reg) &idtr, options(readonly, nostack, preserves_flags));
    }
}

/// Read `cr2` (the faulting address of the last page fault).
pub fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading cr2 is allowed in ring 0 and has no side effects.
    unsafe {
        asm!("mov {}, cr2", out(reg) value, options(nostack, preserves_flags));
    }
    value
}

/// Stop the CPU forever.
pub fn halt() -> ! {
    loop {
        // SAFETY: privileged instructions executed in ring 0; `hlt` wakes on
        // interrupts, then we halt again.
        unsafe { asm!("cli", "hlt", options(nomem, nostack, preserves_flags)) };
    }
}

/// Common exception handler. Terminates the user program on ring 3 faults,
/// halts on ring 0 faults.
#[no_mangle]
pub extern "sysv64" fn rustos_exception_dispatch(frame: *const InterruptFrame) -> ! {
    // SAFETY: the assembly stub passes a pointer to its live interrupt frame.
    let frame = unsafe { core::ptr::read(frame) };
    let cpl = frame.cs & 3;
    serial_println!(
        "[kernel] exception vector={}{} error={:#x} rip={:#x} cs={:#x} rflags={:#x} cpl={}",
        frame.vector,
        if frame.vector == 0xFFFF { " (unknown)" } else { "" },
        frame.error,
        frame.rip,
        frame.cs,
        frame.rflags,
        cpl
    );
    if frame.vector == 14 {
        let cr2 = read_cr2();
        serial_println!(
            "[kernel] page fault at cr2={:#x} ({})",
            cr2,
            describe_page_fault(frame.error)
        );
    }
    if cpl == 3 {
        serial_println!("[kernel] fault in ring 3: terminating the user program");
        let code = if frame.vector == 0xFFFF {
            -1
        } else {
            -(frame.vector as i32)
        };
        // SAFETY: we are on the ring 0 syscall/TSS stack; the saved kernel
        // context was captured before entering ring 3.
        unsafe { crate::usermode::exit_to_kernel(code) }
    } else {
        serial_println!("[kernel] fault in ring 0: halting");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_encoding() {
        let handler = 0x1234_5678_9ABC_DEF0u64;
        let g = gate(handler, KERNEL_CODE_SELECTOR, 3, 0);
        // The fields are `packed`: copy them out before comparing.
        let (offset_low, offset_mid, offset_high, selector, type_attr) =
            (g.offset_low, g.offset_mid, g.offset_high, g.selector, g.type_attr);
        assert_eq!(offset_low, 0xDEF0);
        assert_eq!(offset_mid, 0x9ABC);
        assert_eq!(offset_high, 0x1234_5678);
        assert_eq!(selector, KERNEL_CODE_SELECTOR);
        assert_eq!(type_attr, 0xEE); // present, DPL 3, interrupt gate
        let g = gate(handler, KERNEL_CODE_SELECTOR, 0, 1);
        let (type_attr, ist) = (g.type_attr, g.ist);
        assert_eq!(type_attr, 0x8E);
        assert_eq!(ist, 1);
    }

    #[test]
    fn frame_layout() {
        assert_eq!(core::mem::size_of::<InterruptFrame>(), 40);
        assert_eq!(core::mem::size_of::<IdtEntry>(), 16);
    }

    #[test]
    fn page_fault_descriptions() {
        assert_eq!(describe_page_fault(0b011), "not-present write, user");
        assert_eq!(describe_page_fault(0b111), "protection write, user");
        assert_eq!(describe_page_fault(0b101), "protection read, user");
        assert_eq!(describe_page_fault(0b10001), "instruction fetch, user");
    }
}
