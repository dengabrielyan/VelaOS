//! Minimal #PF handler used to prove that an unmapped page really faults.
//!
//! The handler is installed for exactly one controlled memory access. It sets
//! a flag, skips the 3-byte faulting instruction (`mov rax, [rbx]`) and
//! returns with `iretq`. Interrupts are disabled at this point, so no other
//! vector can arrive while our one-entry IDT is active.

use core::arch::{asm, global_asm};

/// Set by the assembly handler when #PF fires.
#[no_mangle]
static mut MM_PF_FLAG: u64 = 0;

global_asm!(
    ".globl mm_pf_handler",
    "mm_pf_handler:",
    // Stack on entry (ring 0): [rsp] = error code, [rsp + 8] = RIP,
    // [rsp + 16] = CS, [rsp + 24] = RFLAGS.
    "mov qword ptr [rip + MM_PF_FLAG], 1",
    // Skip `mov rax, qword ptr [rsi]` (48 8B 06, three bytes).
    "add qword ptr [rsp + 8], 3",
    "add rsp, 8", // drop the error code
    "iretq",
);

extern "C" {
    fn mm_pf_handler();
}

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
    const EMPTY: Self = Self {
        offset_low: 0,
        selector: 0,
        ist: 0,
        type_attr: 0,
        offset_mid: 0,
        offset_high: 0,
        reserved: 0,
    };
}

#[repr(C, align(16))]
struct Idt {
    entries: [IdtEntry; 256],
}

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

static mut IDT: Idt = Idt {
    entries: [IdtEntry::EMPTY; 256],
};

fn read_cs() -> u16 {
    let cs: u16;
    // SAFETY: reading CS has no side effects.
    unsafe {
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
    }
    cs
}

/// Install a one-entry IDT and return the previous IDT pointer.
fn install() -> DescriptorTablePointer {
    let handler = mm_pf_handler as *const () as usize as u64;
    let entry = IdtEntry {
        offset_low: handler as u16,
        selector: read_cs(),
        ist: 0,
        // Present, DPL 0, 64-bit interrupt gate.
        type_attr: 0x8E,
        offset_mid: (handler >> 16) as u16,
        offset_high: (handler >> 32) as u32,
        reserved: 0,
    };
    // SAFETY: this is a single-threaded UEFI application; the IDT is a
    // static and the raw pointers avoid creating aliasing references.
    unsafe {
        let idt = &raw mut IDT;
        (*idt).entries[14] = entry;
        let new = DescriptorTablePointer {
            limit: (core::mem::size_of::<Idt>() - 1) as u16,
            base: idt as u64,
        };
        let mut old = DescriptorTablePointer { limit: 0, base: 0 };
        asm!("sidt [{}]", in(reg) &mut old, options(nostack));
        asm!("lidt [{}]", in(reg) &new, options(nostack));
        old
    }
}

/// Restore the IDT saved by [`install`].
fn restore(old: DescriptorTablePointer) {
    // SAFETY: `old` came from `sidt` moments ago and is still valid.
    unsafe { asm!("lidt [{}]", in(reg) &old, options(nostack)) };
}

/// Read `addr` once and report whether it raised a page fault.
///
/// `addr` must not be mapped; if it is, the read simply succeeds and `false`
/// is returned.
pub fn verify_unmapped_access(addr: u64) -> bool {
    // SAFETY: no other code touches this static.
    unsafe { (&raw mut MM_PF_FLAG).write(0) };
    let old = install();
    // SAFETY: the installed handler skips this exact 3-byte instruction if it
    // faults; `rsi` is forced so the encoding is 48 8B 06 (any base register
    // except rsp/rbp/r12/r13 encodes in three bytes).
    unsafe {
        asm!(
            "mov rax, qword ptr [rsi]",
            in("rsi") addr,
            out("rax") _,
            options(nostack)
        );
        restore(old);
        (&raw const MM_PF_FLAG).read() != 0
    }
}
