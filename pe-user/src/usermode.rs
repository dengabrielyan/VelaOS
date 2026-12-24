//! Ring 3 entry and return to a ring 0 continuation.
//!
//! [`run_user`] saves the kernel context (callee-saved registers and the
//! kernel stack pointer), builds an `iretq` frame and drops to CPL 3. When the
//! user program exits - through the `ExitProcess` syscall or because it
//! faulted - [`exit_to_kernel`] restores that saved context and returns from
//! [`run_user`] with the exit code. The ring 3 stack and code are completely
//! abandoned; the kernel continues on its original stack.

use crate::gdt::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};

/// RFLAGS used for ring 3: reserved bit 1 set, interrupts enabled (0x202).
pub const USER_RFLAGS: u64 = 0x202;

/// User code selector with RPL 3.
pub const USER_CS: u16 = USER_CODE_SELECTOR | 3;
/// User data selector with RPL 3.
pub const USER_SS: u16 = USER_DATA_SELECTOR | 3;

// `rustos_pe_enter_user(entry, stack)` switches to ring 3. On the way out,
// `rustos_pe_exit_to_kernel(code)` restores the kernel stack/registers and
// returns from `rustos_pe_enter_user` with `code` in `eax`.
core::arch::global_asm!(
    r#"
    .section .text
    .global rustos_pe_enter_user
rustos_pe_enter_user:           /* rdi = entry, rsi = user stack top */
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    mov [rip + rustos_pe_saved_kernel_rsp], rsp
    push 0x1B                   /* SS  = user data | 3 */
    push rsi                    /* RSP = user stack    */
    push 0x202                  /* RFLAGS (IF=1)       */
    push 0x23                   /* CS  = user code | 3 */
    push rdi                    /* RIP = user entry    */
    iretq

    .global rustos_pe_exit_to_kernel
rustos_pe_exit_to_kernel:       /* edi = exit code */
    mov eax, edi
    mov rsp, [rip + rustos_pe_saved_kernel_rsp]
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
    "#
);

// The UEFI target uses the Windows x64 ABI for `extern "C"`, but the stubs
// below follow the System V AMD64 convention (arguments in rdi/rsi, return in
// rax), so they are declared explicitly as `sysv64`.
extern "sysv64" {
    fn rustos_pe_enter_user(entry: u64, stack_top: u64) -> i32;
    fn rustos_pe_exit_to_kernel(code: i32) -> !;
}

// Referenced by the assembly above. `#[no_mangle]` keeps the symbol name
// stable; the accessor below keeps the linker from garbage-collecting it.
#[no_mangle]
static mut rustos_pe_saved_kernel_rsp: u64 = 0;

/// Kernel stack pointer saved by the last [`run_user`] call.
///
/// Exposed for diagnostics: after `run_user` returns it is the stack the
/// kernel resumed on.
pub fn saved_kernel_rsp() -> u64 {
    // SAFETY: single-threaded kernel; the value is a plain u64 written by the
    // entry stub and read here after the ring 3 round trip.
    unsafe { core::ptr::read(core::ptr::addr_of!(rustos_pe_saved_kernel_rsp)) }
}

/// Enter ring 3 at `entry` with stack pointer `stack_top` and return when the
/// user program exits.
///
/// Returns the exit code passed to `ExitProcess`, or `-vector` when the
/// program was terminated by an exception (e.g. `-14` for a page fault).
///
/// # Safety
///
/// * `entry` and the stack must be mapped user-accessible in the current
///   address space.
/// * The GDT/TSS must be loaded and `TSS.rsp0` must point at a valid kernel
///   stack.
/// * The IDT must be installed.
/// * Must only be called from a context that can be safely abandoned and
///   resumed (single-threaded kernel, no locks held).
pub unsafe fn run_user(entry: u64, stack_top: u64) -> i32 {
    // SAFETY: forwarded to the caller; the stub returns only after the user
    // program terminated and the kernel context was restored.
    unsafe { rustos_pe_enter_user(entry, stack_top) }
}

/// Abandon the current (ring 0) context and resume the kernel continuation
/// saved by [`run_user`], returning `code` from it.
///
/// # Safety
///
/// Only valid from ring 0 code running on the TSS stack of a privileged
/// transition from a [`run_user`] call, with no live resources that need
/// unwinding.
pub unsafe fn exit_to_kernel(code: i32) -> ! {
    // SAFETY: forwarded to the caller.
    unsafe { rustos_pe_exit_to_kernel(code) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_rings() {
        assert_eq!(USER_CS & 3, 3);
        assert_eq!(USER_SS & 3, 3);
        assert_eq!(USER_CS, 0x23);
        assert_eq!(USER_SS, 0x1B);
        assert_eq!(USER_RFLAGS & 0x2, 0x2); // reserved bit 1
        assert_eq!(USER_RFLAGS & 0x200, 0x200); // IF
        assert_eq!(USER_RFLAGS & 0x3000, 0); // IOPL 0
    }
}
