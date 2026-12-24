//! Ring 3 entry, return to the host continuation, and the `int 0x80` stub.
//!
//! The host owns the GDT, TSS, IDT and page tables. This module only:
//!
//! * builds the `iretq` frame from the host-provided selectors and stack,
//! * saves the ring 0 context so `ExitProcess` (or a user fault) can return
//!   to the caller of [`enter_user`],
//! * provides the `int 0x80` interrupt-gate target the host installs.

use crate::cell::SyncCell;
use crate::host::SyscallEntryFn;

/// Vector of the `int 0x80` syscall gate.
pub const SYSCALL_VECTOR: u8 = 0x80;

core::arch::global_asm!(
    r#"
    .section .text

    /* int 0x80 entry: rax = nr, rdi/rsi/rdx/r10 = args.
       Pass (nr, a1, a2, a3, a4, saved CS) to the dispatcher. */
    .global rustos_pe_kernel_isr_syscall
rustos_pe_kernel_isr_syscall:
    cld                          /* do not trust the user's direction flag */
    cmp rax, 0x4000              /* extended Win32 API thunk range?       */
    jae 2f
    mov r9, [rsp + 8]            /* saved CS of the interrupted context */
    mov r8, r10                 /* a4                                   */
    mov rcx, rdx                /* a3                                   */
    mov rdx, rsi                /* a2                                   */
    mov rsi, rdi                /* a1                                   */
    mov rdi, rax                /* nr                                   */
    sub rsp, 8                  /* align the stack for the call         */
    sub rsp, 512
    fxsave64 [rsp]              /* preserve Win64 nonvolatile XMM registers */
    call rustos_pe_kernel_syscall_dispatch
    fxrstor64 [rsp]
    add rsp, 512
    add rsp, 8
    iretq

2:
    /* Extended Win32 call: preserve all four Win64 argument registers and
       the user RSP for the runtime dispatcher. The generated thunk pushed
       rdi/rsi, so saved user RSP is 16 below the function-entry RSP. */
    sub rsp, 8                   /* align the stack for FXSAVE/call       */
    sub rsp, 512
    fxsave64 [rsp]
    sub rsp, 64                  /* [rcx,rdx,r8,r9,user_rsp,user_cs,...]  */
    mov [rsp + 0], rcx
    mov [rsp + 8], rdx
    mov [rsp + 16], r8
    mov [rsp + 24], r9
    mov r10, [rsp + 608]         /* original copied user RSP              */
    mov [rsp + 32], r10
    mov r10, [rsp + 592]         /* saved user CS                         */
    mov [rsp + 40], r10
    mov rsi, rsp                 /* RawWinContext pointer                 */
    mov rdi, rax                 /* full Win32 syscall number             */
    call rustos_pe_kernel_win32_dispatch
    add rsp, 64
    fxrstor64 [rsp]
    add rsp, 512
    add rsp, 8
    iretq

    /* enter_user(entry, stack_top, user_cs, user_ss, rflags) */
    .global rustos_pe_kernel_enter_user
rustos_pe_kernel_enter_user:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 520                /* 16-byte aligned host FP context */
    fxsave64 [rsp]
    mov [rip + rustos_pe_kernel_saved_rsp], rsp
    push rcx                    /* SS                                   */
    push rsi                    /* RSP                                  */
    push r8                     /* RFLAGS                               */
    push rdx                    /* CS                                   */
    push rdi                    /* RIP                                  */
    iretq

    /* exit_to_kernel(code): edi = code */
    .global rustos_pe_kernel_exit_to_kernel
rustos_pe_kernel_exit_to_kernel:
    mov eax, edi
    mov rsp, [rip + rustos_pe_kernel_saved_rsp]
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
    fn rustos_pe_kernel_isr_syscall();
    fn rustos_pe_kernel_enter_user(
        entry: u64,
        stack_top: u64,
        user_cs: u64,
        user_ss: u64,
        rflags: u64,
    ) -> i32;
    fn rustos_pe_kernel_exit_to_kernel(code: i32) -> !;
}

// Referenced by the assembly above.
#[no_mangle]
static mut rustos_pe_kernel_saved_rsp: u64 = 0;

/// Why ring 3 ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReason {
    /// No run has ended yet.
    None,
    /// The PE called `ExitProcess(code)`.
    Process(i32),
    /// The PE faulted with this CPU exception vector.
    Fault(u32),
}

static EXIT_REASON: SyncCell<ExitReason> = SyncCell::new(ExitReason::None);

/// Read and clear the reason recorded by the last ring 3 exit.
pub fn take_exit_reason() -> ExitReason {
    let reason = EXIT_REASON.get_copy();
    EXIT_REASON.set(ExitReason::None);
    reason
}

/// The `int 0x80` gate target the host installs.
pub fn syscall_entry() -> SyscallEntryFn {
    rustos_pe_kernel_isr_syscall
}

/// Kernel stack pointer saved by the last [`enter_user`] call.
pub fn saved_kernel_rsp() -> u64 {
    // SAFETY: single-threaded; the value is written by the entry stub and
    // read after the ring 3 round trip.
    unsafe { core::ptr::read(core::ptr::addr_of!(rustos_pe_kernel_saved_rsp)) }
}

/// Enter ring 3 at `entry` with stack pointer `stack_top`.
///
/// Returns when the PE exits or faults; the reason is available from
/// [`take_exit_reason`].
///
/// # Safety
///
/// * `entry` and the stack must be mapped user-accessible in the current
///   address space, with the host's ring 3 selectors.
/// * `TSS.rsp0` must point at a valid kernel stack (see
///   [`crate::host::PeKernelHost::prepare_ring3_entry`]).
/// * The host IDT must contain the service's `int 0x80` gate and handlers
///   for exceptions raised by the PE.
/// * Must be called from a context that can be abandoned and resumed
///   (single-threaded, no locks held).
pub unsafe fn enter_user(
    entry: u64,
    stack_top: u64,
    user_cs: u16,
    user_ss: u16,
    rflags: u64,
) -> i32 {
    // SAFETY: forwarded to the caller.
    unsafe { rustos_pe_kernel_enter_user(entry, stack_top, user_cs as u64, user_ss as u64, rflags) }
}

/// End the current PE because it called `ExitProcess(code)`.
///
/// Never returns to the caller (the `int 0x80` handler); control resumes
/// after [`enter_user`] with [`ExitReason::Process`].
pub fn exit_process(code: i32) -> ! {
    EXIT_REASON.set(ExitReason::Process(code));
    // SAFETY: called from the int 0x80 handler of an active enter_user
    // session, on the TSS stack.
    unsafe { rustos_pe_kernel_exit_to_kernel(code) }
}

/// End the current PE after a ring 3 fault with `vector`.
///
/// The host exception handler calls this for faults taken with `CS & 3 == 3`
/// while a [`enter_user`] session is active. Never returns.
pub fn terminate_user(vector: u32) -> ! {
    EXIT_REASON.set(ExitReason::Fault(vector));
    // SAFETY: same contract as `exit_process`.
    unsafe { rustos_pe_kernel_exit_to_kernel(-(vector as i32)) }
}
