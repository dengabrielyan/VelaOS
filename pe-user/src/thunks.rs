//! User-mode thunk code that bridges the Win64 ABI to `int 0x80`.
//!
//! The PE calls its imports with the Microsoft x64 calling convention:
//!
//! * `rcx`, `rdx`, `r8`, `r9` hold the first four arguments,
//! * the caller reserved 32 bytes of shadow space,
//! * `rbx`, `rbp`, `rdi`, `rsi`, `r12`-`r15` are callee-saved.
//!
//! The RustOS syscall ABI is `rax = number`, `rdi`/`rsi`/`rdx`/`r10` =
//! arguments, `rax` = result. `rdi` and `rsi` are *not* callee-saved under
//! Win64, so every thunk pushes them and pops them before `ret`.

/// Size of one thunk slot. Slots are fixed so an IAT entry can be computed
/// without keeping a table around.
pub const THUNK_SLOT_SIZE: usize = 32;

/// The thunks this loader can provide, one per supported `kernel32` import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Thunk {
    /// `kernel32!GetStdHandle(DWORD nStdHandle) -> HANDLE`
    GetStdHandle = 0,
    /// `kernel32!WriteFile(HANDLE, LPCVOID, DWORD, LPDWORD, LPOVERLAPPED) -> BOOL`
    WriteFile = 1,
    /// `kernel32!ExitProcess(UINT) -> !`
    ExitProcess = 2,
}

/// Number of thunk slots in a thunk page.
pub const THUNK_COUNT: usize = 3;

impl Thunk {
    /// Slot index of this thunk.
    pub const fn slot(self) -> usize {
        self as usize
    }

    /// Syscall number the thunk raises.
    pub const fn syscall_nr(self) -> u64 {
        match self {
            Self::GetStdHandle => crate::syscall::SYS_GET_STD_HANDLE,
            Self::WriteFile => crate::syscall::SYS_WRITE_FILE,
            Self::ExitProcess => crate::syscall::SYS_EXIT_PROCESS,
        }
    }

    /// Virtual address of this thunk when the thunk page is mapped at
    /// `thunk_base`.
    pub const fn address(self, thunk_base: u64) -> u64 {
        thunk_base + (self as u64) * (THUNK_SLOT_SIZE as u64)
    }

    /// Machine code of the thunk.
    pub const fn code(self) -> &'static [u8] {
        match self {
            Self::GetStdHandle => &GET_STD_HANDLE_CODE,
            Self::WriteFile => &WRITE_FILE_CODE,
            Self::ExitProcess => &EXIT_PROCESS_CODE,
        }
    }
}

// push rdi; push rsi; mov edi, ecx; mov eax, SYS_GET_STD_HANDLE; int 0x80;
// pop rsi; pop rdi; ret
static GET_STD_HANDLE_CODE: [u8; 14] = [
    0x57, // push rdi
    0x56, // push rsi
    0x89, 0xCF, // mov edi, ecx
    0xB8, crate::syscall::SYS_GET_STD_HANDLE as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi;
// mov r10, r9; mov rdi, rcx; mov rsi, rdx; mov rdx, r8;
// mov eax, SYS_WRITE_FILE; int 0x80; pop rsi; pop rdi; ret
static WRITE_FILE_CODE: [u8; 24] = [
    0x57, // push rdi
    0x56, // push rsi
    0x4D, 0x89, 0xCA, // mov r10, r9   (out pointer)
    0x48, 0x89, 0xCF, // mov rdi, rcx  (handle)
    0x48, 0x89, 0xD6, // mov rsi, rdx  (buffer)
    0x4C, 0x89, 0xC2, // mov rdx, r8   (count)
    0xB8, crate::syscall::SYS_WRITE_FILE as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov edi, ecx; mov eax, SYS_EXIT_PROCESS; int 0x80;
// ud2; jmp $  (ExitProcess must never return to the PE)
static EXIT_PROCESS_CODE: [u8; 15] = [
    0x57, // push rdi
    0x56, // push rsi
    0x89, 0xCF, // mov edi, ecx
    0xB8, crate::syscall::SYS_EXIT_PROCESS as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x0F, 0x0B, // ud2
    0xEB, 0xFE, // jmp $
];

/// Write all three thunks into `page` (which must be at least
/// [`THUNK_COUNT`] * [`THUNK_SLOT_SIZE`] bytes) and fill the rest with `0xCC`
/// (`int3`) so an accidental jump into an unused slot faults under the
/// kernel's exception handler.
pub fn write_thunks(page: &mut [u8]) -> Result<(), ThunkError> {
    let needed = THUNK_COUNT * THUNK_SLOT_SIZE;
    if page.len() < needed {
        return Err(ThunkError::PageTooSmall {
            needed,
            available: page.len(),
        });
    }
    page.fill(0xCC);
    for thunk in [Thunk::GetStdHandle, Thunk::WriteFile, Thunk::ExitProcess] {
        let start = thunk.slot() * THUNK_SLOT_SIZE;
        let slot = &mut page[start..start + THUNK_SLOT_SIZE];
        let code = thunk.code();
        slot[..code.len()].copy_from_slice(code);
    }
    Ok(())
}

/// Errors from [`write_thunks`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThunkError {
    /// The destination page is smaller than one full thunk table.
    PageTooSmall {
        /// Bytes required.
        needed: usize,
        /// Bytes available.
        available: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thunk_addresses_are_one_slot_apart() {
        let base = 0x7FFF_0001_0000u64;
        assert_eq!(Thunk::GetStdHandle.address(base), base);
        assert_eq!(Thunk::WriteFile.address(base), base + 32);
        assert_eq!(Thunk::ExitProcess.address(base), base + 64);
    }

    #[test]
    fn thunks_raise_the_documented_syscall_numbers() {
        for thunk in [Thunk::GetStdHandle, Thunk::WriteFile, Thunk::ExitProcess] {
            let code = thunk.code();
            // mov eax, imm32 immediately precedes `int 0x80`.
            let int_at = code.windows(2).position(|w| w == [0xCD, 0x80]).unwrap();
            assert_eq!(code[int_at - 5], 0xB8);
            let nr = u32::from_le_bytes([
                code[int_at - 4],
                code[int_at - 3],
                code[int_at - 2],
                code[int_at - 1],
            ]);
            assert_eq!(nr as u64, thunk.syscall_nr());
        }
    }

    #[test]
    fn thunks_preserve_win64_nonvolatile_registers() {
        // Every thunk saves rdi/rsi around the syscall and returns (except
        // ExitProcess, which must never come back).
        for thunk in [Thunk::GetStdHandle, Thunk::WriteFile] {
            let code = thunk.code();
            assert_eq!(&code[..2], &[0x57, 0x56]); // push rdi; push rsi
            assert_eq!(&code[code.len() - 3..], &[0x5E, 0x5F, 0xC3]);
        }
        let code = Thunk::ExitProcess.code();
        assert_eq!(&code[..2], &[0x57, 0x56]);
        assert_eq!(&code[code.len() - 4..], &[0x0F, 0x0B, 0xEB, 0xFE]);
    }

    #[test]
    fn write_file_thunk_loads_all_four_arguments() {
        let code = Thunk::WriteFile.code();
        assert!(code.windows(3).any(|w| w == [0x4D, 0x89, 0xCA])); // mov r10, r9
        assert!(code.windows(3).any(|w| w == [0x48, 0x89, 0xCF])); // mov rdi, rcx
        assert!(code.windows(3).any(|w| w == [0x48, 0x89, 0xD6])); // mov rsi, rdx
        assert!(code.windows(3).any(|w| w == [0x4C, 0x89, 0xC2])); // mov rdx, r8
    }

    #[test]
    fn thunks_fit_in_their_slots() {
        for thunk in [Thunk::GetStdHandle, Thunk::WriteFile, Thunk::ExitProcess] {
            assert!(thunk.code().len() <= THUNK_SLOT_SIZE);
        }
    }

    #[test]
    fn thunk_bytes_match_the_verified_disassembly() {
        // Verified on the host with
        //   objdump -D -b binary -m i386:x86-64 -M intel thunk.bin
        // The WriteFile thunk must move r9 (4th Win64 argument) into r10:
        // a REX prefix without REX.R would assemble `mov r10, rcx` instead.
        let nr = |n: u64| (n as u32).to_le_bytes();
        let get = nr(crate::syscall::SYS_GET_STD_HANDLE);
        assert_eq!(
            Thunk::GetStdHandle.code(),
            &[
                0x57, 0x56, 0x89, 0xCF, 0xB8, get[0], get[1], get[2], get[3], 0xCD, 0x80, 0x5E,
                0x5F, 0xC3
            ][..]
        );
        let wf = nr(crate::syscall::SYS_WRITE_FILE);
        assert_eq!(
            Thunk::WriteFile.code(),
            &[
                0x57, 0x56, 0x4D, 0x89, 0xCA, 0x48, 0x89, 0xCF, 0x48, 0x89, 0xD6, 0x4C, 0x89,
                0xC2, 0xB8, wf[0], wf[1], wf[2], wf[3], 0xCD, 0x80, 0x5E, 0x5F, 0xC3
            ][..]
        );
        let ep = nr(crate::syscall::SYS_EXIT_PROCESS);
        assert_eq!(
            Thunk::ExitProcess.code(),
            &[
                0x57, 0x56, 0x89, 0xCF, 0xB8, ep[0], ep[1], ep[2], ep[3], 0xCD, 0x80, 0x0F, 0x0B,
                0xEB, 0xFE
            ][..]
        );
    }

    #[test]
    fn write_thunks_stages_code_and_poisons_unused_space() {
        let mut page = [0u8; 4096];
        write_thunks(&mut page).unwrap();
        assert_eq!(&page[..Thunk::GetStdHandle.code().len()], Thunk::GetStdHandle.code());
        let wf = Thunk::WriteFile.slot() * THUNK_SLOT_SIZE;
        assert_eq!(&page[wf..wf + Thunk::WriteFile.code().len()], Thunk::WriteFile.code());
        let ep = Thunk::ExitProcess.slot() * THUNK_SLOT_SIZE;
        assert_eq!(&page[ep..ep + Thunk::ExitProcess.code().len()], Thunk::ExitProcess.code());
        // The tail of a slot and the rest of the page are int3.
        assert_eq!(page[ep + Thunk::ExitProcess.code().len()], 0xCC);
        assert_eq!(page[4095], 0xCC);
    }

    #[test]
    fn write_thunks_rejects_a_short_page() {
        let mut page = [0u8; 16];
        assert_eq!(
            write_thunks(&mut page),
            Err(ThunkError::PageTooSmall {
                needed: THUNK_COUNT * THUNK_SLOT_SIZE,
                available: 16
            })
        );
    }
}
