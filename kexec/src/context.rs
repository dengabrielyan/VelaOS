//! Win64 entry/exit context trampoline.
//!
//! `rustos_kexec_enter` saves the nonvolatile Win64 register set and the
//! caller's `RSP`, then calls the PE entry point. `rustos_kexec_exit` (reached
//! from the `ExitProcess` stub) discards the PE's stack frames, restores that
//! register set and returns to the Rust caller of `rustos_kexec_enter` with the
//! requested exit code in `EAX`.
//!
//! Saved/restored: `RSP`, `RBX`, `RBP`, `RSI`, `RDI`, `R12`-`R15` and
//! `XMM6`-`XMM15` (the Win64 nonvolatile set). Volatile registers are not
//! preserved, as the ABI allows. The PE's own stack frames are abandoned, which
//! is exactly what `ExitProcess` means.

use core::arch::global_asm;

global_asm!(
    r#"
    .section .bss
    .p2align 4
rustos_kexec_saved_rsp:
    .quad 0
rustos_kexec_saved_rbx:
    .quad 0
rustos_kexec_saved_rbp:
    .quad 0
rustos_kexec_saved_rsi:
    .quad 0
rustos_kexec_saved_rdi:
    .quad 0
rustos_kexec_saved_r12:
    .quad 0
rustos_kexec_saved_r13:
    .quad 0
rustos_kexec_saved_r14:
    .quad 0
rustos_kexec_saved_r15:
    .quad 0
rustos_kexec_saved_xmm6:
    .zero 16
rustos_kexec_saved_xmm7:
    .zero 16
rustos_kexec_saved_xmm8:
    .zero 16
rustos_kexec_saved_xmm9:
    .zero 16
rustos_kexec_saved_xmm10:
    .zero 16
rustos_kexec_saved_xmm11:
    .zero 16
rustos_kexec_saved_xmm12:
    .zero 16
rustos_kexec_saved_xmm13:
    .zero 16
rustos_kexec_saved_xmm14:
    .zero 16
rustos_kexec_saved_xmm15:
    .zero 16

    .section .text
    .globl rustos_kexec_enter
rustos_kexec_enter:
    /* Win64 arguments: RCX=entry, RDX=image base, R8=reason, R9=reserved. */
    mov qword ptr [rip + rustos_kexec_saved_rsp], rsp
    mov qword ptr [rip + rustos_kexec_saved_rbx], rbx
    mov qword ptr [rip + rustos_kexec_saved_rbp], rbp
    mov qword ptr [rip + rustos_kexec_saved_rsi], rsi
    mov qword ptr [rip + rustos_kexec_saved_rdi], rdi
    mov qword ptr [rip + rustos_kexec_saved_r12], r12
    mov qword ptr [rip + rustos_kexec_saved_r13], r13
    mov qword ptr [rip + rustos_kexec_saved_r14], r14
    mov qword ptr [rip + rustos_kexec_saved_r15], r15
    movdqu [rip + rustos_kexec_saved_xmm6], xmm6
    movdqu [rip + rustos_kexec_saved_xmm7], xmm7
    movdqu [rip + rustos_kexec_saved_xmm8], xmm8
    movdqu [rip + rustos_kexec_saved_xmm9], xmm9
    movdqu [rip + rustos_kexec_saved_xmm10], xmm10
    movdqu [rip + rustos_kexec_saved_xmm11], xmm11
    movdqu [rip + rustos_kexec_saved_xmm12], xmm12
    movdqu [rip + rustos_kexec_saved_xmm13], xmm13
    movdqu [rip + rustos_kexec_saved_xmm14], xmm14
    movdqu [rip + rustos_kexec_saved_xmm15], xmm15

    /* Rearrange the four incoming arguments into the PE entry signature:
       RCX=HINSTANCE, RDX=reason, R8=reserved; R10 holds the entry address. */
    mov r10, rcx
    mov rcx, rdx
    mov rdx, r8
    mov r8, r9

    /* 32 bytes of shadow space + 8 bytes to make RSP 16-byte aligned before
       the call (at function entry RSP is 8 mod 16). */
    sub rsp, 0x28
    call r10

    /* The entry point returned normally; its EAX is the result. */
    mov r10d, eax
    jmp rustos_kexec_restore

    .globl rustos_kexec_exit
rustos_kexec_exit:
    /* Win64: the exit code is in ECX. */
    cmp qword ptr [rip + rustos_kexec_saved_rsp], 0
    je rustos_kexec_no_context
    mov r10d, ecx
    jmp rustos_kexec_restore

rustos_kexec_no_context:
    /* ExitProcess outside a kexec-managed image: there is nowhere to return.
       Halt rather than jumping through a stale stack pointer. */
    cli
1:
    hlt
    jmp 1b

rustos_kexec_restore:
    mov rsp, qword ptr [rip + rustos_kexec_saved_rsp]
    mov qword ptr [rip + rustos_kexec_saved_rsp], 0
    movdqu xmm6, [rip + rustos_kexec_saved_xmm6]
    movdqu xmm7, [rip + rustos_kexec_saved_xmm7]
    movdqu xmm8, [rip + rustos_kexec_saved_xmm8]
    movdqu xmm9, [rip + rustos_kexec_saved_xmm9]
    movdqu xmm10, [rip + rustos_kexec_saved_xmm10]
    movdqu xmm11, [rip + rustos_kexec_saved_xmm11]
    movdqu xmm12, [rip + rustos_kexec_saved_xmm12]
    movdqu xmm13, [rip + rustos_kexec_saved_xmm13]
    movdqu xmm14, [rip + rustos_kexec_saved_xmm14]
    movdqu xmm15, [rip + rustos_kexec_saved_xmm15]
    mov rbx, qword ptr [rip + rustos_kexec_saved_rbx]
    mov rbp, qword ptr [rip + rustos_kexec_saved_rbp]
    mov rsi, qword ptr [rip + rustos_kexec_saved_rsi]
    mov rdi, qword ptr [rip + rustos_kexec_saved_rdi]
    mov r12, qword ptr [rip + rustos_kexec_saved_r12]
    mov r13, qword ptr [rip + rustos_kexec_saved_r13]
    mov r14, qword ptr [rip + rustos_kexec_saved_r14]
    mov r15, qword ptr [rip + rustos_kexec_saved_r15]
    mov eax, r10d
    ret
"#
);

extern "win64" {
    fn rustos_kexec_enter(entry: usize, image_base: usize, reason: u32, reserved: usize) -> u32;
    fn rustos_kexec_exit(code: u32) -> !;
}

pub(crate) fn enter_image(entry: usize, image_base: usize, reason: u32, reserved: usize) -> u32 {
    // SAFETY: `entry` is inside the mapped PE image and the trampoline has
    // established the Win64 stack/register context documented above.
    unsafe { rustos_kexec_enter(entry, image_base, reason, reserved) }
}

/// Return from the running PE image to [`crate::run_pe`] with `exit_code`.
///
/// This is meant to be called by an [`crate::KexecApi::exit_process`]
/// implementation (or directly by an import stub). It restores the context
/// saved when the PE entry point was called and never returns to its caller.
///
/// # Context
///
/// This returns to `run_pe` only when called from inside a PE image started by
/// [`crate::run_pe`] on the same thread. With no saved context it halts instead
/// of jumping through a stale stack pointer.
pub fn exit_current_image(exit_code: u32) -> ! {
    // SAFETY: this is only valid from inside a PE started by `run_pe`; the
    // trampoline restores the saved Win64 context.
    unsafe { rustos_kexec_exit(exit_code) }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "win64" fn entry_returns(_image_base: usize, _reason: u32, _reserved: usize) -> u32 {
        7
    }

    extern "win64" fn entry_exits(_image_base: usize, _reason: u32, _reserved: usize) -> u32 {
        exit_current_image(0x1234_5678)
    }

    #[test]
    fn win64_context_returns_from_entry_and_exit_process() {
        assert_eq!(
            enter_image(entry_returns as *const () as usize, 0x1000, 0, 0),
            7
        );
        assert_eq!(
            enter_image(entry_exits as *const () as usize, 0x1000, 0, 0),
            0x1234_5678
        );
    }
}
