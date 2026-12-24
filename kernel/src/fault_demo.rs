//! Deliberate-fault demo (`--features fault-demo`).
//!
//! Exercises the real exception path for the five required vectors in one
//! boot: #UD, #DE and #GP are resumed by rewriting the saved RIP; #PF prints
//! CR2 and then faults again inside the handler to escalate to #DF, which
//! halts. This is a separate build so the normal boot self-test stays clean.

use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::idt::InterruptFrame;
use crate::{kprintln, port};

/// Resume RIP for the faulting instruction, written by the assembly triggers
/// before the fault and read by the handler. `static mut` because assembly
/// writes it; Rust only reads it with `read_volatile`.
#[unsafe(no_mangle)]
pub static mut FAULT_RESUME: u64 = 0;

/// First #PF is resumed; after the gate is corrupted the second one cannot be
/// delivered and must escalate to #DF.
static PF_RESUMED: AtomicBool = AtomicBool::new(false);

global_asm!(
    r#"
.section .text

.global fault_trigger_ud
fault_trigger_ud:
    lea rax, [rip + 1f]
    mov [rip + FAULT_RESUME], rax
    ud2
1:  ret

.global fault_trigger_de
fault_trigger_de:
    lea rax, [rip + 1f]
    mov [rip + FAULT_RESUME], rax
    xor ecx, ecx
    xor edx, edx
    mov eax, 1
    div ecx
1:  ret

.global fault_trigger_gp
fault_trigger_gp:
    lea rax, [rip + 1f]
    mov [rip + FAULT_RESUME], rax
    mov ax, 0x28
    mov ds, ax
1:  ret

.global fault_trigger_pf
fault_trigger_pf:
    lea rax, [rip + 1f]
    mov [rip + FAULT_RESUME], rax
    mov rax, 0x00007000dead0000
    mov rax, [rax]
1:  ret
"#
);

unsafe extern "C" {
    fn fault_trigger_ud();
    fn fault_trigger_de();
    fn fault_trigger_gp();
    fn fault_trigger_pf();
}

/// Run the demo. Only returns if the #DF path fails to halt.
pub fn run() -> ! {
    kprintln!();
    kprintln!("FAULT DEMO: triggering #UD");
    // SAFETY: the triggers are self-contained assembly stubs that return
    // after the handler rewrites RIP.
    unsafe { fault_trigger_ud() };
    kprintln!("FAULT DEMO: resumed after #UD");

    kprintln!("FAULT DEMO: triggering #DE");
    unsafe { fault_trigger_de() };
    kprintln!("FAULT DEMO: resumed after #DE");

    kprintln!("FAULT DEMO: triggering #GP");
    unsafe { fault_trigger_gp() };
    kprintln!("FAULT DEMO: resumed after #GP");

    kprintln!("FAULT DEMO: triggering #PF (handler prints CR2 and resumes)");
    unsafe { fault_trigger_pf() };
    kprintln!("FAULT DEMO: resumed after #PF; corrupting the #PF IDT gate");
    crate::idt::corrupt_page_fault_gate();
    kprintln!("FAULT DEMO: triggering #PF again (delivery must escalate to #DF)");
    unsafe { fault_trigger_pf() };
    kprintln!("FAULT DEMO: ERROR: second #PF did not escalate");
    loop {
        port::hlt();
    }
}

/// Exception-handler hook. Returns `true` when the saved RIP was rewritten and
/// execution should resume; `false` means the normal halt path runs.
pub fn handle(frame: &mut InterruptFrame) -> bool {
    match frame.vector {
        0 | 6 | 13 => {
            // SAFETY: the assembly trigger stored a valid resume label before
            // faulting; volatile read because assembly mutates the static.
            let resume = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(FAULT_RESUME)) };
            kprintln!("FAULT DEMO: vector {} handled, resuming at {:#x}", frame.vector, resume);
            frame.rip = resume;
            true
        }
        14 if !PF_RESUMED.swap(true, Ordering::SeqCst) => {
            // SAFETY: the assembly trigger stored a valid resume label.
            let resume = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(FAULT_RESUME)) };
            kprintln!("FAULT DEMO: #PF handled (CR2 above), resuming at {:#x}", resume);
            frame.rip = resume;
            true
        }
        8 => {
            kprintln!("FAULT DEMO: #DF received: all five required exception handlers ran");
            kprintln!("FAULT DEMO COMPLETE");
            // The demo build powers off so the test script gets a clean exit;
            // the normal kernel's #DF handler halts instead.
            crate::kernel::shutdown()
        }
        _ => false,
    }
}
