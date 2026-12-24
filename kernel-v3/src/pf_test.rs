//! One-shot expected page fault.
//!
//! The paging proof unmaps a page and then touches it. To observe a real #PF
//! without giving up the single authoritative `rustos-cpu` IDT, this module
//! temporarily replaces *only* gate 14 in that same IDT with a tiny naked
//! handler. The handler checks CR2 against the armed address, records the
//! error code, rewrites the saved RIP to the continuation, and restores the
//! original gate before returning. Any other #PF is fatal and printed.

use core::arch::{asm, naked_asm};

use rustos_cpu::asm::{cli, interrupts_enabled, sti};

use crate::sink;

static mut PF_EXPECTED: u64 = 0;
static mut PF_RESUME: u64 = 0;
static mut PF_CAUGHT: u64 = 0;
static mut PF_ERROR_CODE: u64 = 0;
static mut PF_CR2: u64 = 0;

/// Evidence recorded by the expected-fault handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub error_code: u64,
    pub cr2: u64,
    pub resume_rip: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IdtGate {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

const _: () = assert!(core::mem::size_of::<IdtGate>() == 16);

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

/// Restores IDT gate 14 on drop.
struct GateGuard {
    gate: *mut IdtGate,
    original: IdtGate,
}

impl GateGuard {
    unsafe fn install() -> Self {
        let mut pointer = DescriptorTablePointer { limit: 0, base: 0 };
        // SAFETY: SIDT writes exactly the 10-byte descriptor-table pointer.
        unsafe { asm!("sidt [{}]", in(reg) &mut pointer, options(nostack)) };
        // SAFETY: the IDT base comes from SIDT and has at least 256 entries.
        let gate = unsafe { (pointer.base as *mut IdtGate).add(14) };
        // SAFETY: the live IDT has 256 16-byte gates.
        let original = unsafe { core::ptr::read_volatile(gate) };
        let handler = expected_pf as *const () as usize as u64;
        let replacement = IdtGate {
            offset_low: handler as u16,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            ..original
        };
        // SAFETY: same live gate; the original is restored on drop.
        unsafe { core::ptr::write_volatile(gate, replacement) };
        Self { gate, original }
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        // SAFETY: `self.gate` is the live IDT entry saved in `install`.
        unsafe { core::ptr::write_volatile(self.gate, self.original) };
    }
}

/// Arm the address whose next #PF is expected.
fn arm(address: u64) {
    // SAFETY: single core, interrupts disabled by `expect_fault`.
    unsafe {
        PF_EXPECTED = address;
        PF_RESUME = 0;
        PF_CAUGHT = 0;
        PF_ERROR_CODE = 0;
        PF_CR2 = 0;
    }
}

fn disarm() {
    // SAFETY: single core, interrupts disabled.
    unsafe { PF_EXPECTED = 0 };
}

/// Read `address` once with an armed expected fault.
///
/// Returns the caught fault's evidence, or `None` if the read succeeded (the
/// page was still mapped).
pub fn expect_fault(address: u64) -> Option<Evidence> {
    let were_enabled = interrupts_enabled();
    // SAFETY: ring 0; the gate and the armed state are restored below.
    unsafe { cli() };
    // SAFETY: the IDT is installed and interrupts are off.
    let gate = unsafe { GateGuard::install() };
    arm(address);

    let resume_slot = core::ptr::addr_of_mut!(PF_RESUME);
    let mut resume_rip = 0u64;
    // SAFETY: the load is deliberately performed against `address`; if it
    // faults, the armed handler resumes at label 2. No stack is used.
    unsafe {
        asm!(
            "lea {slot}, [rip + 2f]",
            "mov qword ptr [{slot_ptr}], {slot}",
            "mov rax, qword ptr [{addr}]",
            "2:",
            addr = in(reg) address,
            slot_ptr = in(reg) resume_slot,
            slot = out(reg) resume_rip,
            out("rax") _,
            options(nostack)
        );
    }

    // SAFETY: single core, interrupts still disabled.
    let (caught, error_code, cr2) = unsafe { (PF_CAUGHT, PF_ERROR_CODE, PF_CR2) };
    disarm();
    drop(gate);
    if were_enabled {
        // SAFETY: restoring the interrupt state observed on entry.
        unsafe { sti() };
    }

    if caught != 0 {
        Some(Evidence { error_code, cr2, resume_rip })
    } else {
        None
    }
}

/// Minimal #PF frame at the point the naked stub runs (low address first).
#[repr(C)]
struct FaultFrame {
    error_code: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

extern "sysv64" fn unexpected_pf(frame: *const FaultFrame) -> ! {
    // SAFETY: the naked stub passes its live stack frame.
    let frame = unsafe { &*frame };
    sink::write_fmt(core::format_args!(
        "\nUNEXPECTED #PF: error={:#x} RIP={:#x} CS={:#x} RSP={:#x}\n",
        frame.error_code,
        frame.rip,
        frame.cs,
        frame.rsp
    ));
    rustos_cpu::asm::halt_forever()
}

/// Naked one-shot #PF handler installed only for the duration of the test.
#[unsafe(naked)]
unsafe extern "C" fn expected_pf() {
    naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "mov rax, cr2",
        "lea rcx, [rip + {expected}]",
        "mov rcx, qword ptr [rcx]",
        "cmp rax, rcx",
        "jne 9f",
        "lea rcx, [rip + {caught}]",
        "mov qword ptr [rcx], 1",
        "lea rcx, [rip + {cr2_slot}]",
        "mov qword ptr [rcx], rax",
        "mov rdx, qword ptr [rsp + 24]",
        "lea rcx, [rip + {error_slot}]",
        "mov qword ptr [rcx], rdx",
        "lea rcx, [rip + {resume}]",
        "mov rdx, qword ptr [rcx]",
        "mov qword ptr [rsp + 32], rdx",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "add rsp, 8",
        "iretq",
        "9:",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "mov rdi, rsp",
        "and rsp, -16",
        "call {unexpected}",
        expected = sym PF_EXPECTED,
        resume = sym PF_RESUME,
        caught = sym PF_CAUGHT,
        error_slot = sym PF_ERROR_CODE,
        cr2_slot = sym PF_CR2,
        unexpected = sym unexpected_pf,
    );
}
