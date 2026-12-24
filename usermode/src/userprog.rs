//! Embedded user-mode programs.
//!
//! The programs are written in x86-64 assembly with [`core::arch::global_asm`]
//! in a dedicated `.utext` section. At run time the kernel copies the bytes
//! between `rustos_user_program_start` and `rustos_user_program_end` into a
//! user-accessible code page and jumps there in ring 3.
//!
//! The code is position independent (it only uses RIP-relative addressing),
//! so copying it to another virtual address keeps it valid.

use core::slice;

// The user program uses the documented `int 0x80` ABI:
//   rax = syscall number, rdi/rsi/rdx = arguments, rax = return value.
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    r#"
    .section .utext, "ax"
    .global rustos_user_program_start
    .global rustos_user_program_end
    .code64
rustos_user_program_start:
    /* write(1, message, message_end - message) */
    mov eax, 1                          /* SYS_WRITE */
    mov edi, 1                          /* fd = 1 (stdout)      */
    lea rsi, [rip + message]             /* buf                  */
    lea rdx, [rip + message_end]         /* end of the message   */
    sub rdx, rsi                        /* len = end - buf      */
    int 0x80
    /* exit(0) */
    mov eax, 2                          /* SYS_EXIT */
    xor edi, edi                        /* code = 0 */
    int 0x80
1:  jmp 1b                              /* not reached */
message:
    .ascii "Hello from ring 3!\n"
message_end:
rustos_user_program_end:

    .global rustos_user_fault_program_start
    .global rustos_user_fault_program_end
rustos_user_fault_program_start:
    /* Write to a supervisor-only kernel address: must raise #PF in ring 3. */
    mov eax, 0x1000
    mov dword ptr [rax], 0xdead
1:  jmp 1b
rustos_user_fault_program_end:
    "#
);

#[cfg(target_arch = "x86_64")]
extern "C" {
    static rustos_user_program_start: u8;
    static rustos_user_program_end: u8;
    static rustos_user_fault_program_start: u8;
    static rustos_user_fault_program_end: u8;
}

/// Exit code reported when the fault program is terminated by its page fault
/// (`-14`, the `#PF` vector).
pub const FAULT_EXIT_CODE: i32 = -14;

fn embedded_slice(start: *const u8, end: *const u8) -> &'static [u8] {
    let len = end as usize - start as usize;
    // SAFETY: the linker places the symbols around static `.utext` bytes.
    unsafe { slice::from_raw_parts(start, len) }
}

/// The embedded "hello" user program: `write(1, "Hello from ring 3!\n", 19)`
/// followed by `exit(0)`.
///
/// Returns an empty slice on architectures where no program is embedded.
pub fn hello_program() -> &'static [u8] {
    #[cfg(target_arch = "x86_64")]
    {
        embedded_slice(
            core::ptr::addr_of!(rustos_user_program_start),
            core::ptr::addr_of!(rustos_user_program_end),
        )
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        &[]
    }
}

/// The embedded faulting user program: writes to the supervisor-only kernel
/// page at `0x1000`, which raises `#PF` in ring 3 (it never exits by itself).
pub fn fault_program() -> &'static [u8] {
    #[cfg(target_arch = "x86_64")]
    {
        embedded_slice(
            core::ptr::addr_of!(rustos_user_fault_program_start),
            core::ptr::addr_of!(rustos_user_fault_program_end),
        )
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_contains_message() {
        let program = hello_program();
        assert!(!program.is_empty());
        let needle = b"Hello from ring 3!\n";
        assert!(program.windows(needle.len()).any(|w| w == needle));
    }

    #[test]
    fn program_ends_with_exit_and_loop() {
        let program = hello_program();
        // exit(0): b8 02 00 00 00 / 31 ff / cd 80
        let exit = [0xb8u8, 2, 0, 0, 0, 0x31, 0xff, 0xcd, 0x80];
        assert!(program.windows(exit.len()).any(|w| w == exit));
    }

    #[test]
    fn program_starts_with_write_setup() {
        let program = hello_program();
        assert_eq!(&program[..5], &[0xb8, 1, 0, 0, 0]); // mov eax, 1
        assert_eq!(&program[5..10], &[0xbf, 1, 0, 0, 0]); // mov edi, 1
        assert_eq!(program[10], 0x48); // lea rsi, [rip + message] = 48 8d 35 ...
        assert_eq!(program[11], 0x8d);
        assert_eq!(program[12], 0x35);
        assert_eq!(program[17], 0x48); // lea rdx, [rip + message_end]
        assert_eq!(program[18], 0x8d);
        assert_eq!(program[19], 0x15);
        assert_eq!(&program[24..27], &[0x48, 0x29, 0xf2]); // sub rdx, rsi
        assert_eq!(&program[27..29], &[0xcd, 0x80]); // int 0x80
    }

    #[test]
    fn fault_program_writes_to_kernel_memory() {
        let program = fault_program();
        // mov eax, 0x1000 / mov dword ptr [rax], 0xdead
        assert_eq!(&program[..5], &[0xb8, 0x00, 0x10, 0x00, 0x00]);
        assert_eq!(&program[5..8], &[0xc7, 0x00, 0xad]);
        assert!(program.len() < hello_program().len());
    }
}
