//! User-mode thunk code that bridges the Win64 ABI to `int 0x80`.
//!
//! The PE calls its imports with the Microsoft x64 convention:
//!
//! * `rcx`, `rdx`, `r8`, `r9` hold the first four arguments,
//! * the caller reserved 32 bytes of shadow space,
//! * `rbx`, `rbp`, `rdi`, `rsi`, `r12`-`r15` are callee-saved.
//!
//! The RustOS syscall ABI is `rax = number`, `rdi`/`rsi`/`rdx`/`r10` =
//! arguments, `rax` = result. `rdi` and `rsi` are *not* callee-saved under
//! Win64, so every thunk pushes them and pops them before `ret`.

use crate::syscall::{
    SYS_EXIT_PROCESS, SYS_GET_CONSOLE_MODE, SYS_GET_FILE_TYPE, SYS_GET_LAST_ERROR,
    SYS_GET_STD_HANDLE, SYS_GET_TICK_COUNT, SYS_GET_TICK_COUNT_64,
    SYS_QUERY_PERFORMANCE_COUNTER, SYS_QUERY_PERFORMANCE_FREQUENCY, SYS_SET_LAST_ERROR,
    SYS_WRITE_CONSOLE_A, SYS_WRITE_CONSOLE_INVALID_RESERVED, SYS_WRITE_CONSOLE_W,
    SYS_WRITE_FILE,
};

/// Size of one thunk slot. Slots are fixed so an IAT entry can be computed
/// without keeping a table around.
pub const THUNK_SLOT_SIZE: usize = 32;

/// Number of thunk slots in the thunk page.
pub const THUNK_COUNT: usize = 13;

/// The thunks this service provides, one per supported `kernel32` import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Thunk {
    /// `kernel32!GetStdHandle(DWORD nStdHandle) -> HANDLE`
    GetStdHandle = 0,
    /// `kernel32!WriteFile(HANDLE, LPCVOID, DWORD, LPDWORD, LPOVERLAPPED) -> BOOL`
    WriteFile = 1,
    /// `kernel32!ExitProcess(UINT) -> !`
    ExitProcess = 2,
    /// `kernel32!WriteConsoleA(HANDLE, LPCVOID, DWORD, LPDWORD, LPVOID) -> BOOL`
    WriteConsoleA = 3,
    /// `kernel32!WriteConsoleW(HANDLE, LPCWSTR, DWORD, LPDWORD, LPVOID) -> BOOL`
    WriteConsoleW = 4,
    /// `kernel32!GetLastError() -> DWORD`
    GetLastError = 5,
    /// `kernel32!SetLastError(DWORD)`
    SetLastError = 6,
    /// `kernel32!GetTickCount() -> DWORD`
    GetTickCount = 7,
    /// `kernel32!GetTickCount64() -> ULONGLONG`
    GetTickCount64 = 8,
    /// `kernel32!QueryPerformanceCounter(LARGE_INTEGER*) -> BOOL`
    QueryPerformanceCounter = 9,
    /// `kernel32!QueryPerformanceFrequency(LARGE_INTEGER*) -> BOOL`
    QueryPerformanceFrequency = 10,
    /// `kernel32!GetConsoleMode(HANDLE, LPDWORD) -> BOOL`
    GetConsoleMode = 11,
    /// `kernel32!GetFileType(HANDLE) -> DWORD`
    GetFileType = 12,
}

impl Thunk {
    /// Slot index of this thunk.
    pub const fn slot(self) -> usize {
        self as usize
    }

    /// Syscall number the thunk raises.
    pub const fn syscall_nr(self) -> u64 {
        match self {
            Self::GetStdHandle => SYS_GET_STD_HANDLE,
            Self::WriteFile => SYS_WRITE_FILE,
            Self::ExitProcess => SYS_EXIT_PROCESS,
            Self::WriteConsoleA => SYS_WRITE_CONSOLE_A,
            Self::WriteConsoleW => SYS_WRITE_CONSOLE_W,
            Self::GetLastError => SYS_GET_LAST_ERROR,
            Self::SetLastError => SYS_SET_LAST_ERROR,
            Self::GetTickCount => SYS_GET_TICK_COUNT,
            Self::GetTickCount64 => SYS_GET_TICK_COUNT_64,
            Self::QueryPerformanceCounter => SYS_QUERY_PERFORMANCE_COUNTER,
            Self::QueryPerformanceFrequency => SYS_QUERY_PERFORMANCE_FREQUENCY,
            Self::GetConsoleMode => SYS_GET_CONSOLE_MODE,
            Self::GetFileType => SYS_GET_FILE_TYPE,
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
            Self::WriteConsoleA => &WRITE_CONSOLE_A_CODE,
            Self::WriteConsoleW => &WRITE_CONSOLE_W_CODE,
            Self::GetLastError => &GET_LAST_ERROR_CODE,
            Self::SetLastError => &SET_LAST_ERROR_CODE,
            Self::GetTickCount => &GET_TICK_COUNT_CODE,
            Self::GetTickCount64 => &GET_TICK_COUNT_64_CODE,
            Self::QueryPerformanceCounter => &QUERY_PERFORMANCE_COUNTER_CODE,
            Self::QueryPerformanceFrequency => &QUERY_PERFORMANCE_FREQUENCY_CODE,
            Self::GetConsoleMode => &GET_CONSOLE_MODE_CODE,
            Self::GetFileType => &GET_FILE_TYPE_CODE,
        }
    }
}

// push rdi; push rsi; mov edi, ecx; mov eax, SYS_GET_STD_HANDLE; int 0x80;
// pop rsi; pop rdi; ret
static GET_STD_HANDLE_CODE: [u8; 14] = [
    0x57, // push rdi
    0x56, // push rsi
    0x89, 0xCF, // mov edi, ecx
    0xB8, SYS_GET_STD_HANDLE as u8, 0x00, 0x00, 0x00, // mov eax, nr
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
    0x44, 0x89, 0xC2, // mov edx, r8d  (DWORD count, zero-extended)
    0xB8, SYS_WRITE_FILE as u8, 0x00, 0x00, 0x00, // mov eax, nr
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
    0xB8, SYS_EXIT_PROCESS as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x0F, 0x0B, // ud2
    0xEB, 0xFE, // jmp $
];

// `WriteConsoleA` / `WriteConsoleW` need a fifth Win64 argument check
// (`lpReserved == NULL`) without changing the four-argument syscall ABI.
// The check branches into a tiny shared helper in the padding after
// `GetLastError`; the helper raises the private invalid-reserved syscall so
// the kernel can validate and zero `lpNumberOfCharsWritten` before failing
// with ERROR_INVALID_PARAMETER.
const WRITE_CONSOLE_BRANCH_AFTER: usize = 22;

// push rdi; push rsi;
// mov rdi, rcx; mov rsi, rdx; mov r10, r9; mov edx, r8d;
// cmp qword [rsp + 0x38], 0; jne helper;
// mov eax, SYS_WRITE_CONSOLE_A; int 0x80; pop rsi; pop rdi; ret
static WRITE_CONSOLE_A_CODE: [u8; 32] = [
    0x57, // push rdi
    0x56, // push rsi
    0x48, 0x89, 0xCF, // mov rdi, rcx  (handle)
    0x48, 0x89, 0xD6, // mov rsi, rdx  (ANSI buffer)
    0x4D, 0x89, 0xCA, // mov r10, r9   (out pointer)
    0x44, 0x89, 0xC2, // mov edx, r8d  (DWORD count, zero-extended)
    0x48, 0x83, 0x7C, 0x24, 0x38, 0x00, // cmp qword [rsp + 0x38], 0
    0x75, WRITE_CONSOLE_A_RESERVED_DISP as u8, // jne shared helper
    0xB8, SYS_WRITE_CONSOLE_A as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// Same as `WriteConsoleA`, with `lpBuffer` pointing at UTF-16 code units.
static WRITE_CONSOLE_W_CODE: [u8; 32] = [
    0x57, // push rdi
    0x56, // push rsi
    0x48, 0x89, 0xCF, // mov rdi, rcx  (handle)
    0x48, 0x89, 0xD6, // mov rsi, rdx  (UTF-16 buffer)
    0x4D, 0x89, 0xCA, // mov r10, r9   (out pointer)
    0x44, 0x89, 0xC2, // mov edx, r8d  (DWORD code-unit count)
    0x48, 0x83, 0x7C, 0x24, 0x38, 0x00, // cmp qword [rsp + 0x38], 0
    0x75, WRITE_CONSOLE_W_RESERVED_DISP as u8, // jne shared helper
    0xB8, SYS_WRITE_CONSOLE_W as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov eax, SYS_GET_LAST_ERROR; int 0x80;
// pop rsi; pop rdi; ret
static GET_LAST_ERROR_CODE: [u8; 12] = [
    0x57, // push rdi
    0x56, // push rsi
    0xB8, SYS_GET_LAST_ERROR as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov edi, ecx; mov eax, SYS_SET_LAST_ERROR;
// int 0x80; pop rsi; pop rdi; ret
static SET_LAST_ERROR_CODE: [u8; 14] = [
    0x57, // push rdi
    0x56, // push rsi
    0x89, 0xCF, // mov edi, ecx (DWORD error code, zero-extended)
    0xB8, SYS_SET_LAST_ERROR as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov eax, SYS_GET_TICK_COUNT; int 0x80;
// pop rsi; pop rdi; ret
static GET_TICK_COUNT_CODE: [u8; 12] = [
    0x57, // push rdi
    0x56, // push rsi
    0xB8, SYS_GET_TICK_COUNT as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov eax, SYS_GET_TICK_COUNT_64; int 0x80;
// pop rsi; pop rdi; ret
static GET_TICK_COUNT_64_CODE: [u8; 12] = [
    0x57, // push rdi
    0x56, // push rsi
    0xB8, SYS_GET_TICK_COUNT_64 as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov rdi, rcx; mov eax, SYS_QUERY_PERFORMANCE_COUNTER;
// int 0x80; pop rsi; pop rdi; ret
static QUERY_PERFORMANCE_COUNTER_CODE: [u8; 15] = [
    0x57, // push rdi
    0x56, // push rsi
    0x48, 0x89, 0xCF, // mov rdi, rcx (full 64-bit LARGE_INTEGER pointer)
    0xB8, SYS_QUERY_PERFORMANCE_COUNTER as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov rdi, rcx; mov eax, SYS_QUERY_PERFORMANCE_FREQUENCY;
// int 0x80; pop rsi; pop rdi; ret
static QUERY_PERFORMANCE_FREQUENCY_CODE: [u8; 15] = [
    0x57, // push rdi
    0x56, // push rsi
    0x48, 0x89, 0xCF, // mov rdi, rcx (full 64-bit LARGE_INTEGER pointer)
    0xB8, SYS_QUERY_PERFORMANCE_FREQUENCY as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov rdi, rcx; mov rsi, rdx;
// mov eax, SYS_GET_CONSOLE_MODE; int 0x80; pop rsi; pop rdi; ret
static GET_CONSOLE_MODE_CODE: [u8; 18] = [
    0x57, // push rdi
    0x56, // push rsi
    0x48, 0x89, 0xCF, // mov rdi, rcx (full 64-bit console handle)
    0x48, 0x89, 0xD6, // mov rsi, rdx (full 64-bit mode pointer)
    0xB8, SYS_GET_CONSOLE_MODE as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// push rdi; push rsi; mov rdi, rcx; mov eax, SYS_GET_FILE_TYPE;
// int 0x80; pop rsi; pop rdi; ret
static GET_FILE_TYPE_CODE: [u8; 15] = [
    0x57, // push rdi
    0x56, // push rsi
    0x48, 0x89, 0xCF, // mov rdi, rcx (full 64-bit file handle)
    0xB8, SYS_GET_FILE_TYPE as u8, 0x00, 0x00, 0x00, // mov eax, nr
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

// Leave one 0xCC byte directly after `GetLastError` (so the slot still
// poisons accidental fall-through), then place the shared lpReserved helper.
const CONSOLE_RESERVED_HELPER_OFFSET: usize = Thunk::GetLastError.slot() * THUNK_SLOT_SIZE
    + GET_LAST_ERROR_CODE.len()
    + 1;

const fn branch_disp8(from_after: usize, to: usize) -> i8 {
    let delta = to as isize - from_after as isize;
    if delta < i8::MIN as isize || delta > i8::MAX as isize {
        panic!("relative branch does not fit in disp8");
    }
    delta as i8
}

const WRITE_CONSOLE_A_RESERVED_DISP: i8 = branch_disp8(
    Thunk::WriteConsoleA.slot() * THUNK_SLOT_SIZE + WRITE_CONSOLE_BRANCH_AFTER,
    CONSOLE_RESERVED_HELPER_OFFSET,
);
const WRITE_CONSOLE_W_RESERVED_DISP: i8 = branch_disp8(
    Thunk::WriteConsoleW.slot() * THUNK_SLOT_SIZE + WRITE_CONSOLE_BRANCH_AFTER,
    CONSOLE_RESERVED_HELPER_OFFSET,
);

// push 8; pop rax; int 0x80; pop rsi; pop rdi; ret
static CONSOLE_RESERVED_HELPER_CODE: [u8; 8] = [
    0x6A, SYS_WRITE_CONSOLE_INVALID_RESERVED as u8, // push 8
    0x58, // pop rax
    0xCD, 0x80, // int 0x80
    0x5E, // pop rsi
    0x5F, // pop rdi
    0xC3, // ret
];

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

const ALL_THUNKS: [Thunk; THUNK_COUNT] = [
    Thunk::GetStdHandle,
    Thunk::WriteFile,
    Thunk::ExitProcess,
    Thunk::WriteConsoleA,
    Thunk::WriteConsoleW,
    Thunk::GetLastError,
    Thunk::SetLastError,
    Thunk::GetTickCount,
    Thunk::GetTickCount64,
    Thunk::QueryPerformanceCounter,
    Thunk::QueryPerformanceFrequency,
    Thunk::GetConsoleMode,
    Thunk::GetFileType,
];

/// Write all thunks into `page` (which must be at least
/// [`THUNK_COUNT`] * [`THUNK_SLOT_SIZE`] bytes) and fill the rest with `0xCC`
/// (`int3`) so an accidental jump into an unused slot faults. One private
/// helper for the `WriteConsole*` reserved-argument check lives between the
/// `GetLastError` thunk and the end of its slot.
pub fn write_thunks(page: &mut [u8]) -> Result<(), ThunkError> {
    let needed = THUNK_COUNT * THUNK_SLOT_SIZE;
    if page.len() < needed {
        return Err(ThunkError::PageTooSmall {
            needed,
            available: page.len(),
        });
    }
    page.fill(0xCC);
    for thunk in ALL_THUNKS {
        let start = thunk.slot() * THUNK_SLOT_SIZE;
        let slot = &mut page[start..start + THUNK_SLOT_SIZE];
        let code = thunk.code();
        slot[..code.len()].copy_from_slice(code);
    }
    let helper_end = CONSOLE_RESERVED_HELPER_OFFSET + CONSOLE_RESERVED_HELPER_CODE.len();
    page[CONSOLE_RESERVED_HELPER_OFFSET..helper_end]
        .copy_from_slice(&CONSOLE_RESERVED_HELPER_CODE);
    Ok(())
}

/// Byte offset of the generated extended-API thunk table inside the thunk
/// page. The legacy slots and the return trampoline at `THUNK_COUNT *
/// THUNK_SLOT_SIZE` remain untouched below this offset.
pub const API_THUNK_OFFSET: usize = 512;
/// Spacing of generated extended-API thunks. Their code is 12 bytes, so a
/// 16-byte stride keeps 16-byte alignment while fitting the complete catalog
/// into one 4 KiB thunk page.
pub const API_THUNK_STRIDE: usize = 16;
/// Dedicated guest thunk for `user32!DispatchMessageW`, placed after the
/// generic catalog area so it can invoke the guest `WNDPROC` on return.
pub const DISPATCH_MESSAGE_W_OFFSET: usize = 3072;
/// Maximum generic API thunks that fit between `API_THUNK_OFFSET` and the
/// dedicated `DispatchMessageW` thunk.
pub const MAX_API_THUNKS: usize =
    (DISPATCH_MESSAGE_W_OFFSET - API_THUNK_OFFSET) / API_THUNK_STRIDE;
/// Length of one generated Win32 API thunk.
pub const API_THUNK_CODE_LEN: usize = 12;

/// Machine code for the special `DispatchMessageW` guest thunk.
///
/// It calls `int 0x80` with `rax = 0x41`, `rdi = MSG.hwnd` to query the
/// guest `WNDPROC`, then calls `WNDPROC(hwnd, message, wParam, lParam)` with
/// a Win64 shadow space. It preserves `rbx`, `rdi` and `rsi`.
static DISPATCH_MESSAGE_W_CODE: [u8; 67] = [
    0x53, // push rbx
    0x57, // push rdi
    0x56, // push rsi
    0x48, 0x83, 0xEC, 0x20, // sub rsp, 32 (Win64 shadow space)
    0x48, 0x89, 0xCB, // mov rbx, rcx (MSG*)
    0x48, 0x85, 0xDB, // test rbx, rbx
    0x74, 0x2A, // jz zero
    0x48, 0x8B, 0x3B, // mov rdi, [rbx] (hwnd)
    0x48, 0x85, 0xFF, // test rdi, rdi
    0x74, 0x22, // jz zero
    0xB8, 0x41, 0x00, 0x00, 0x00, // mov eax, SYS_WIN_GET_WNDPROC (0x41)
    0xCD, 0x80, // int 0x80 -> rax = WNDPROC
    0x48, 0x85, 0xC0, // test rax, rax
    0x74, 0x16, // jz zero
    0x49, 0x89, 0xC2, // mov r10, rax (WNDPROC)
    0x48, 0x8B, 0x0B, // mov rcx, [rbx] (hwnd; rdi was clobbered by int 0x80)
    0x8B, 0x53, 0x08, // mov edx, [rbx+8] (message)
    0x4C, 0x8B, 0x43, 0x10, // mov r8, [rbx+16] (wParam)
    0x4C, 0x8B, 0x4B, 0x18, // mov r9, [rbx+24] (lParam)
    0x41, 0xFF, 0xD2, // call r10
    0xEB, 0x02, // jmp done
    0x31, 0xC0, // xor eax, eax (zero)
    0x48, 0x83, 0xC4, 0x20, // add rsp, 32
    0x5E, // pop rsi
    0x5F, // pop rdi
    0x5B, // pop rbx
    0xC3, // ret
];

/// Resolve one legacy hand-written import by DLL and symbol name.
pub fn legacy_thunk_for_export(dll: &[u8], name: &[u8]) -> Option<Thunk> {
    let dll = trim_nuls(dll);
    let kernel = dll.eq_ignore_ascii_case(b"kernel32.dll")
        || dll.eq_ignore_ascii_case(b"kernelbase.dll")
        || dll.eq_ignore_ascii_case(b"kernel32")
        || dll.eq_ignore_ascii_case(b"kernelbase");
    if !kernel {
        return None;
    }
    match trim_nuls(name) {
        b"GetStdHandle" => Some(Thunk::GetStdHandle),
        b"WriteFile" => Some(Thunk::WriteFile),
        b"ExitProcess" => Some(Thunk::ExitProcess),
        b"WriteConsoleA" => Some(Thunk::WriteConsoleA),
        b"WriteConsoleW" => Some(Thunk::WriteConsoleW),
        b"GetLastError" => Some(Thunk::GetLastError),
        b"SetLastError" => Some(Thunk::SetLastError),
        b"GetTickCount" => Some(Thunk::GetTickCount),
        b"GetTickCount64" => Some(Thunk::GetTickCount64),
        b"QueryPerformanceCounter" => Some(Thunk::QueryPerformanceCounter),
        b"QueryPerformanceFrequency" => Some(Thunk::QueryPerformanceFrequency),
        b"GetConsoleMode" => Some(Thunk::GetConsoleMode),
        b"GetFileType" => Some(Thunk::GetFileType),
        _ => None,
    }
}

/// Resolve a legacy export to its executable address for `GetProcAddress`.
pub fn legacy_export_address(dll: &[u8], name: &[u8], thunk_base: u64) -> Option<u64> {
    legacy_thunk_for_export(dll, name).map(|thunk| thunk.address(thunk_base))
}

fn trim_nuls(mut bytes: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = bytes {
        bytes = rest;
    }
    bytes
}

/// Address of the generated generic thunk for catalog id `id`.
pub const fn api_thunk_address(thunk_base: u64, id: u16) -> u64 {
    thunk_base + (API_THUNK_OFFSET + id as usize * API_THUNK_STRIDE) as u64
}

/// Address of the dedicated `DispatchMessageW` guest thunk.
pub const fn dispatch_message_w_address(thunk_base: u64) -> u64 {
    thunk_base + DISPATCH_MESSAGE_W_OFFSET as u64
}

/// Machine code of the dedicated `DispatchMessageW` guest thunk.
pub fn dispatch_message_w_code() -> &'static [u8] {
    &DISPATCH_MESSAGE_W_CODE
}

/// Machine code for one generated Win32 API thunk.
///
/// The stub preserves Win64 `rdi`/`rsi`, leaves `rcx/rdx/r8/r9` and the
/// caller's stack arguments intact, loads `rax = WIN32_SYSCALL_BASE + id` and
/// enters the `int 0x80` gate.
pub const fn api_thunk_code(id: u16) -> [u8; API_THUNK_CODE_LEN] {
    let nr = rustos_win_runtime::WIN32_SYSCALL_BASE as u32 + id as u32;
    [
        0x57, // push rdi
        0x56, // push rsi
        0xB8, // mov eax, imm32
        (nr & 0xFF) as u8,
        ((nr >> 8) & 0xFF) as u8,
        ((nr >> 16) & 0xFF) as u8,
        ((nr >> 24) & 0xFF) as u8,
        0xCD, 0x80, // int 0x80
        0x5E, // pop rsi
        0x5F, // pop rdi
        0xC3, // ret
    ]
}

/// Write every catalogued extended Win32 API thunk into `page`.
///
/// The page must contain the legacy table and return-trampoline area as well
/// as all generic slots (`4 KiB` in `prepare_image`).
pub fn write_api_thunks(page: &mut [u8]) -> Result<(), ThunkError> {
    let count = rustos_win_runtime::API_SPECS.len();
    let needed = core::cmp::max(
        API_THUNK_OFFSET + count * API_THUNK_STRIDE,
        DISPATCH_MESSAGE_W_OFFSET + DISPATCH_MESSAGE_W_CODE.len(),
    );
    if page.len() < needed {
        return Err(ThunkError::PageTooSmall {
            needed,
            available: page.len(),
        });
    }
    if count > MAX_API_THUNKS {
        return Err(ThunkError::PageTooSmall {
            needed: API_THUNK_OFFSET + count * API_THUNK_STRIDE,
            available: DISPATCH_MESSAGE_W_OFFSET,
        });
    }
    page[API_THUNK_OFFSET..DISPATCH_MESSAGE_W_OFFSET].fill(0xCC);
    for (id, _) in rustos_win_runtime::API_SPECS.iter().enumerate() {
        let start = API_THUNK_OFFSET + id * API_THUNK_STRIDE;
        let slot = &mut page[start..start + API_THUNK_STRIDE];
        slot.fill(0xCC);
        slot[..API_THUNK_CODE_LEN].copy_from_slice(&api_thunk_code(id as u16));
    }
    let special_end = DISPATCH_MESSAGE_W_OFFSET + DISPATCH_MESSAGE_W_CODE.len();
    page[DISPATCH_MESSAGE_W_OFFSET..special_end].copy_from_slice(&DISPATCH_MESSAGE_W_CODE);
    if special_end < page.len() {
        page[special_end..].fill(0xCC);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thunk_addresses_are_one_slot_apart() {
        let base = 0x7FFF_0001_0000u64;
        assert_eq!(THUNK_COUNT, 13);
        assert_eq!(Thunk::GetStdHandle.address(base), base);
        assert_eq!(Thunk::WriteFile.address(base), base + 32);
        assert_eq!(Thunk::ExitProcess.address(base), base + 64);
        assert_eq!(Thunk::WriteConsoleA.address(base), base + 96);
        assert_eq!(Thunk::WriteConsoleW.address(base), base + 128);
        assert_eq!(Thunk::GetLastError.address(base), base + 160);
        assert_eq!(Thunk::SetLastError.address(base), base + 192);
        assert_eq!(Thunk::GetTickCount.address(base), base + 224);
        assert_eq!(Thunk::GetTickCount64.address(base), base + 256);
        assert_eq!(Thunk::QueryPerformanceCounter.address(base), base + 288);
        assert_eq!(Thunk::QueryPerformanceFrequency.address(base), base + 320);
        assert_eq!(Thunk::GetConsoleMode.address(base), base + 352);
        assert_eq!(Thunk::GetFileType.address(base), base + 384);
    }

    #[test]
    fn thunks_raise_the_documented_syscall_numbers() {
        assert_eq!(Thunk::GetStdHandle.syscall_nr(), 3);
        assert_eq!(Thunk::WriteFile.syscall_nr(), 1);
        assert_eq!(Thunk::ExitProcess.syscall_nr(), 2);
        assert_eq!(Thunk::WriteConsoleA.syscall_nr(), 4);
        assert_eq!(Thunk::WriteConsoleW.syscall_nr(), 5);
        assert_eq!(Thunk::GetLastError.syscall_nr(), 6);
        assert_eq!(Thunk::SetLastError.syscall_nr(), 7);
        assert_eq!(Thunk::GetTickCount.syscall_nr(), 9);
        assert_eq!(Thunk::GetTickCount64.syscall_nr(), 10);
        assert_eq!(Thunk::QueryPerformanceCounter.syscall_nr(), 11);
        assert_eq!(Thunk::QueryPerformanceFrequency.syscall_nr(), 12);
        assert_eq!(Thunk::GetConsoleMode.syscall_nr(), 13);
        assert_eq!(Thunk::GetFileType.syscall_nr(), 14);
        for thunk in ALL_THUNKS {
            let code = thunk.code();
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
        for thunk in ALL_THUNKS {
            if thunk == Thunk::ExitProcess {
                continue;
            }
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
        assert!(code.windows(3).any(|w| w == [0x44, 0x89, 0xC2])); // mov edx, r8d
        assert!(!code.windows(3).any(|w| w == [0x4C, 0x89, 0xC2]));
    }

    #[test]
    fn tick_thunks_take_no_arguments_and_query_thunks_keep_pointer_width() {
        for thunk in [Thunk::GetTickCount, Thunk::GetTickCount64] {
            let code = thunk.code();
            assert_eq!(code.len(), 12);
            assert_eq!(&code[..2], &[0x57, 0x56]);
            assert_eq!(code[2], 0xB8);
        }
        for thunk in [
            Thunk::QueryPerformanceCounter,
            Thunk::QueryPerformanceFrequency,
        ] {
            let code = thunk.code();
            assert_eq!(code.len(), 15);
            assert_eq!(&code[..5], &[0x57, 0x56, 0x48, 0x89, 0xCF]);
        }
    }

    #[test]
    fn console_query_thunks_keep_full_handle_and_pointer_width() {
        let code = Thunk::GetConsoleMode.code();
        assert_eq!(code.len(), 18);
        assert_eq!(&code[..10], &[0x57, 0x56, 0x48, 0x89, 0xCF, 0x48, 0x89, 0xD6, 0xB8, 13]);

        let code = Thunk::GetFileType.code();
        assert_eq!(code.len(), 15);
        assert_eq!(&code[..8], &[0x57, 0x56, 0x48, 0x89, 0xCF, 0xB8, 14, 0x00]);
    }

    #[test]
    fn write_console_thunks_truncate_count_and_check_reserved() {
        for thunk in [Thunk::WriteConsoleA, Thunk::WriteConsoleW] {
            let code = thunk.code();
            assert_eq!(code.len(), THUNK_SLOT_SIZE);
            assert!(code.windows(3).any(|w| w == [0x4D, 0x89, 0xCA])); // mov r10, r9
            assert!(code.windows(3).any(|w| w == [0x48, 0x89, 0xCF])); // mov rdi, rcx
            assert!(code.windows(3).any(|w| w == [0x48, 0x89, 0xD6])); // mov rsi, rdx
            assert!(code.windows(3).any(|w| w == [0x44, 0x89, 0xC2])); // mov edx, r8d
            assert!(code
                .windows(6)
                .any(|w| w == [0x48, 0x83, 0x7C, 0x24, 0x38, 0x00]));

            let branch = code
                .windows(2)
                .position(|w| {
                    w[0] == 0x75
                        && (w[1] == WRITE_CONSOLE_A_RESERVED_DISP as u8
                            || w[1] == WRITE_CONSOLE_W_RESERVED_DISP as u8)
                })
                .unwrap();
            let next = thunk.slot() * THUNK_SLOT_SIZE + branch + 2;
            let target = next + (code[branch + 1] as i8 as isize) as usize;
            assert_eq!(target, CONSOLE_RESERVED_HELPER_OFFSET);
        }
    }

    #[test]
    fn dword_arguments_are_loaded_with_32_bit_moves() {
        for thunk in [
            Thunk::GetStdHandle,
            Thunk::WriteFile,
            Thunk::ExitProcess,
            Thunk::WriteConsoleA,
            Thunk::WriteConsoleW,
            Thunk::SetLastError,
        ] {
            let code = thunk.code();
            assert!(
                code.windows(2).any(|w| w == [0x89, 0xCF])
                    || code.windows(3).any(|w| w == [0x44, 0x89, 0xC2])
            );
        }
    }

    #[test]
    fn thunks_fit_in_their_slots() {
        for thunk in ALL_THUNKS {
            assert!(thunk.code().len() <= THUNK_SLOT_SIZE);
        }
        let helper_end = CONSOLE_RESERVED_HELPER_OFFSET + CONSOLE_RESERVED_HELPER_CODE.len();
        assert!(
            CONSOLE_RESERVED_HELPER_OFFSET
                > Thunk::GetLastError.slot() * THUNK_SLOT_SIZE
                    + Thunk::GetLastError.code().len()
        );
        assert!(helper_end <= THUNK_COUNT * THUNK_SLOT_SIZE);
    }

    #[test]
    fn write_thunks_stages_code_and_poisons_unused_space() {
        let mut page = [0u8; 4096];
        write_thunks(&mut page).unwrap();
        assert_eq!(
            &page[..Thunk::GetStdHandle.code().len()],
            Thunk::GetStdHandle.code()
        );
        let wf = Thunk::WriteFile.slot() * THUNK_SLOT_SIZE;
        assert_eq!(
            &page[wf..wf + Thunk::WriteFile.code().len()],
            Thunk::WriteFile.code()
        );
        let ep = Thunk::ExitProcess.slot() * THUNK_SLOT_SIZE;
        assert_eq!(
            &page[ep..ep + Thunk::ExitProcess.code().len()],
            Thunk::ExitProcess.code()
        );
        assert_eq!(page[ep + Thunk::ExitProcess.code().len()], 0xCC);
        for thunk in [
            Thunk::WriteConsoleA,
            Thunk::WriteConsoleW,
            Thunk::GetLastError,
            Thunk::SetLastError,
            Thunk::GetTickCount,
            Thunk::GetTickCount64,
            Thunk::QueryPerformanceCounter,
            Thunk::QueryPerformanceFrequency,
            Thunk::GetConsoleMode,
            Thunk::GetFileType,
        ] {
            let start = thunk.slot() * THUNK_SLOT_SIZE;
            assert_eq!(&page[start..start + thunk.code().len()], thunk.code());
        }
        assert_eq!(page[CONSOLE_RESERVED_HELPER_OFFSET - 1], 0xCC);
        let helper_end = CONSOLE_RESERVED_HELPER_OFFSET + CONSOLE_RESERVED_HELPER_CODE.len();
        assert_eq!(
            &page[CONSOLE_RESERVED_HELPER_OFFSET..helper_end],
            &CONSOLE_RESERVED_HELPER_CODE
        );
        assert_eq!(page[helper_end], 0xCC);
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

    #[test]
    fn api_thunks_fit_with_compact_stride_and_keep_legacy_area() {
        let count = rustos_win_runtime::API_SPECS.len();
        assert!(count > 112, "expanded catalog exercises compact stride");
        assert!(count <= MAX_API_THUNKS);
        assert!(MAX_API_THUNKS <= 160);
        assert_eq!(API_THUNK_STRIDE, 16);
        assert!(API_THUNK_OFFSET >= (THUNK_COUNT * THUNK_SLOT_SIZE) + 16);
        assert_eq!(api_thunk_address(0x1000, 0), 0x1000 + 512);
        assert_eq!(api_thunk_address(0x1000, 1), 0x1000 + 528);
        assert_eq!(api_thunk_address(0x1000, 5), 0x1000 + 592);

        let mut page = [0u8; 4096];
        write_thunks(&mut page).unwrap();
        write_api_thunks(&mut page).unwrap();
        for id in 0..count {
            let start = API_THUNK_OFFSET + id * API_THUNK_STRIDE;
            assert_eq!(
                &page[start..start + API_THUNK_CODE_LEN],
                &api_thunk_code(id as u16)
            );
            assert!(page[start + API_THUNK_CODE_LEN..start + API_THUNK_STRIDE]
                .iter()
                .all(|&byte| byte == 0xCC));
        }
        assert_eq!(
            &page[DISPATCH_MESSAGE_W_OFFSET
                ..DISPATCH_MESSAGE_W_OFFSET + DISPATCH_MESSAGE_W_CODE.len()],
            &DISPATCH_MESSAGE_W_CODE
        );
        assert_eq!(dispatch_message_w_address(0x1000), 0x1000 + 3072);
        // The legacy thunk table and return trampoline remain below the
        // generated API table.
        assert_eq!(&page[..Thunk::GetStdHandle.code().len()], Thunk::GetStdHandle.code());
        let last_legacy = THUNK_COUNT * THUNK_SLOT_SIZE;
        assert!(API_THUNK_OFFSET > last_legacy);
    }

    #[test]
    fn api_thunk_page_rejects_a_short_buffer() {
        let mut page = [0u8; 600];
        let needed = core::cmp::max(
            API_THUNK_OFFSET
                + rustos_win_runtime::API_SPECS.len() * API_THUNK_STRIDE,
            DISPATCH_MESSAGE_W_OFFSET + DISPATCH_MESSAGE_W_CODE.len(),
        );
        assert_eq!(
            write_api_thunks(&mut page),
            Err(ThunkError::PageTooSmall {
                needed,
                available: 600,
            })
        );
    }
}
