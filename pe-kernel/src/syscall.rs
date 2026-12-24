//! `int 0x80` ABI, user-pointer validation and the `kernel32` handlers.
//!
//! # ABI
//!
//! The host installs one DPL 3 interrupt gate on vector `0x80` whose target
//! is [`crate::usermode::syscall_entry`].
//!
//! | register | meaning                                              |
//! |----------|------------------------------------------------------|
//! | `rax`    | syscall number (in), return value (out)              |
//! | `rdi`    | argument 1                                           |
//! | `rsi`    | argument 2                                           |
//! | `rdx`    | argument 3                                           |
//! | `r10`    | argument 4                                           |
//!
//! The pure handler functions return small internal error codes (`-1` bad
//! handle, `-2` bad user pointer, `-3` invalid argument), while the Win32
//! syscalls return `BOOL` and record the corresponding Win32 error for
//! `GetLastError`. An unknown syscall returns `-38`.
//!
//! | nr | name             | arguments                             | returns        |
//! |----|------------------|---------------------------------------|----------------|
//! | 1  | `write_file`     | handle, buf, count, out_ptr           | BOOL           |
//! | 2  | `exit_process`   | code                                  | never returns  |
//! | 3  | `get_std_handle` | nStdHandle                            | pseudo handle  |
//! | 4  | `write_console_a`| handle, buf, count, out_ptr           | BOOL           |
//! | 5  | `write_console_w`| handle, buf, count, out_ptr           | BOOL           |
//! | 6  | `get_last_error` | none                                  | DWORD          |
//! | 7  | `set_last_error` | error code                            | 0              |
//! | 9  | `get_tick_count` | none                                  | DWORD          |
//! | 10 | `get_tick_count64`| none                                 | ULONGLONG      |
//! | 11 | `query_performance_counter` | out_ptr                    | BOOL           |
//! | 12 | `query_performance_frequency` | out_ptr                  | BOOL           |
//! | 13 | `get_console_mode` | handle, mode_ptr                    | BOOL           |
//! | 14 | `get_file_type` | handle                                  | DWORD          |

use core::fmt::{self, Write};

use crate::cell::SyncCell;
use crate::error::PeKernelError;
use crate::host::{ConsoleSink, PeKernelHost, UserAccess};
use crate::memory::{PageMap, UserRange};
use crate::usermode;

/// `write_file(handle, buf, count, out_ptr)`.
pub const SYS_WRITE_FILE: u64 = 1;
/// `exit_process(code)`.
pub const SYS_EXIT_PROCESS: u64 = 2;
/// `get_std_handle(nStdHandle)`.
pub const SYS_GET_STD_HANDLE: u64 = 3;
/// `write_console_a(handle, buf, count, out_ptr)`.
pub const SYS_WRITE_CONSOLE_A: u64 = 4;
/// `write_console_w(handle, buf, count, out_ptr)`.
pub const SYS_WRITE_CONSOLE_W: u64 = 5;
/// `get_last_error()`.
pub const SYS_GET_LAST_ERROR: u64 = 6;
/// `set_last_error(error)`.
pub const SYS_SET_LAST_ERROR: u64 = 7;

/// Private syscall raised by the `WriteConsoleA/W` thunks when the fifth
/// Win64 argument `lpReserved` is non-NULL.
pub(crate) const SYS_WRITE_CONSOLE_INVALID_RESERVED: u64 = 8;

/// `get_tick_count()`.
pub const SYS_GET_TICK_COUNT: u64 = 9;
/// `get_tick_count64()`.
pub const SYS_GET_TICK_COUNT_64: u64 = 10;
/// `query_performance_counter(out_ptr)`.
pub const SYS_QUERY_PERFORMANCE_COUNTER: u64 = 11;
/// `query_performance_frequency(out_ptr)`.
pub const SYS_QUERY_PERFORMANCE_FREQUENCY: u64 = 12;
/// `get_console_mode(handle, mode_ptr)`.
pub const SYS_GET_CONSOLE_MODE: u64 = 13;
/// `get_file_type(handle)`.
pub const SYS_GET_FILE_TYPE: u64 = 14;

/// Private guest query used by the special `DispatchMessageW` thunk:
/// `a1 = HWND`, returns the guest `WNDPROC` pointer or zero.
pub const SYS_WIN_GET_WNDPROC: u64 = 0x41;

/// Frequency reported by `QueryPerformanceFrequency`: one counter unit is
/// one millisecond, matching the host millisecond clock.
pub const QUERY_PERFORMANCE_FREQUENCY_HZ: u64 = 1000;

/// `GetConsoleMode` output flag: backspace, tab and bell are processed.
pub const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
/// `GetConsoleMode` output flag: output wraps at the end of a line.
pub const ENABLE_WRAP_AT_EOL_OUTPUT: u32 = 0x0002;
/// Console output mode reported for the service's stdout/stderr handles.
pub const CONSOLE_OUTPUT_MODE: u32 =
    ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT;

/// `GetFileType` result for an unknown or unsupported handle.
pub const FILE_TYPE_UNKNOWN: u32 = 0x0000;
/// `GetFileType` result for a guest file descriptor.
pub const FILE_TYPE_DISK: u32 = 0x0001;
/// `GetFileType` result for the service's character-console handles.
pub const FILE_TYPE_CHAR: u32 = 0x0002;

/// `STD_INPUT_HANDLE` (`(DWORD)-10`).
pub const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
/// `STD_OUTPUT_HANDLE` (`(DWORD)-11`).
pub const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
/// `STD_ERROR_HANDLE` (`(DWORD)-12`).
pub const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;

/// Bad file handle.
pub const ERR_BAD_HANDLE: i64 = -1;
/// User pointer outside the registered user ranges or page map.
pub const ERR_FAULT: i64 = -2;
/// Invalid argument.
pub const ERR_INVAL: i64 = -3;
/// Unknown syscall number.
pub const ERR_NOSYS: i64 = -38;

/// Win32 `ERROR_SUCCESS`.
pub const ERROR_SUCCESS: u32 = 0;
/// Win32 `ERROR_INVALID_HANDLE`.
pub const ERROR_INVALID_HANDLE: u32 = 6;
/// Win32 `ERROR_NOT_SUPPORTED`.
pub const ERROR_NOT_SUPPORTED: u32 = 50;
/// Win32 `ERROR_INVALID_PARAMETER`.
pub const ERROR_INVALID_PARAMETER: u32 = 87;
/// Win32 `ERROR_NOACCESS`.
pub const ERROR_NOACCESS: u32 = 998;

/// Size of the bounce buffer used to copy user memory.
pub const COPY_CHUNK: usize = 256;
/// Maximum number of registered user regions.
pub const MAX_USER_REGIONS: usize = 32;

/// A registered user mapping and whether `WriteFile` may write there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserRegion {
    /// The mapped address range.
    pub range: UserRange,
    /// Access rights the PE has through this range.
    pub access: UserAccess,
}

impl UserRegion {
    /// Build a region.
    pub const fn new(range: UserRange, access: UserAccess) -> Self {
        Self { range, access }
    }

    /// A region the PE may only read.
    pub const fn read_only(range: UserRange) -> Self {
        Self::new(range, UserAccess::ReadOnly)
    }

    /// A region the PE may read and write.
    pub const fn writable(range: UserRange) -> Self {
        Self::new(range, UserAccess::ReadWrite)
    }

    /// True when pointers into this region may be write targets.
    pub const fn is_writable(&self) -> bool {
        matches!(self.access, UserAccess::ReadWrite)
    }
}

/// Fixed-capacity table of user regions for one run.
#[derive(Clone, Copy, Debug)]
pub struct RegionTable {
    entries: [Option<UserRegion>; MAX_USER_REGIONS],
    len: usize,
}

impl RegionTable {
    /// An empty table.
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_USER_REGIONS],
            len: 0,
        }
    }

    /// Append a region.
    pub fn push(&mut self, region: UserRegion) -> Result<(), PeKernelError> {
        if self.len == MAX_USER_REGIONS {
            return Err(PeKernelError::TooManyRegions);
        }
        self.entries[self.len] = Some(region);
        self.len += 1;
        Ok(())
    }

    /// Number of registered regions.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True when no region is registered.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Iterate over the registered regions.
    pub fn iter(&self) -> impl Iterator<Item = UserRegion> + '_ {
        self.entries[..self.len].iter().flatten().copied()
    }
}

impl Default for RegionTable {
    fn default() -> Self {
        Self::new()
    }
}

/// True when `[addr, addr + len)` lies inside one of `regions`.
pub fn buffer_is_user_accessible(regions: &RegionTable, addr: u64, len: u64) -> bool {
    regions.iter().any(|region| region.range.contains(addr, len))
}

/// True when `[addr, addr + len)` lies inside a registered writable region.
pub fn buffer_is_user_writable(regions: &RegionTable, addr: u64, len: u64) -> bool {
    regions
        .iter()
        .any(|region| region.is_writable() && region.range.contains(addr, len))
}

/// Classification of a Win32 standard handle value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKind {
    /// `STD_INPUT_HANDLE`.
    Input,
    /// `STD_OUTPUT_HANDLE`.
    Output,
    /// `STD_ERROR_HANDLE`.
    Error,
    /// Anything else.
    Invalid,
}

/// Classify the low 32 bits of a handle (the PE passes `DWORD`s).
pub fn handle_kind(handle: u64) -> HandleKind {
    match handle as u32 {
        STD_INPUT_HANDLE => HandleKind::Input,
        STD_OUTPUT_HANDLE => HandleKind::Output,
        STD_ERROR_HANDLE => HandleKind::Error,
        _ => HandleKind::Invalid,
    }
}

/// Value returned by `GetStdHandle` for a requested standard handle.
///
/// The pseudo handles are the Windows `(DWORD)-10/-11/-12` values,
/// zero-extended; unknown requests return 0 (an invalid handle).
pub fn std_handle_value(request: u32) -> u64 {
    match request {
        STD_INPUT_HANDLE | STD_OUTPUT_HANDLE | STD_ERROR_HANDLE => request as u64,
        _ => 0,
    }
}

// --- service state ---------------------------------------------------------

struct ServiceState {
    pub(crate) console: Option<ConsoleSink>,
    pub(crate) regions: RegionTable,
    pub(crate) pages: PageMap,
}

impl ServiceState {
    const fn empty() -> Self {
        Self {
            console: None,
            regions: RegionTable::new(),
            pages: PageMap::new(),
        }
    }
}

static STATE: SyncCell<ServiceState> = SyncCell::new(ServiceState::empty());
static LAST_ERROR: SyncCell<u32> = SyncCell::new(0);
static MILLISECOND_CLOCK: SyncCell<Option<fn() -> u64>> = SyncCell::new(None);
static WIN_RUNTIME: SyncCell<rustos_win_runtime::Runtime> =
    SyncCell::new(rustos_win_runtime::Runtime::new());
static WIN_HOST: SyncCell<Option<*mut (dyn PeKernelHost + 'static)>> =
    SyncCell::new(None);
static WIN_THUNK_BASE: SyncCell<u64> = SyncCell::new(0);

fn state() -> &'static mut ServiceState {
    // SAFETY: single-threaded service; `begin` runs before ring 3 and the
    // interrupt gate serializes access afterwards.
    unsafe { &mut *STATE.get() }
}

fn win_state() -> &'static mut rustos_win_runtime::Runtime {
    // SAFETY: single-threaded service; see `state`.
    unsafe { &mut *WIN_RUNTIME.get() }
}

/// Install the console sink, user regions and page map for one run.
///
/// Called by [`crate::run_demo`] before entering ring 3.
pub fn begin(console: ConsoleSink, regions: RegionTable, pages: PageMap) {
    let state = state();
    *state = ServiceState {
        console: Some(console),
        regions,
        pages,
    };
    LAST_ERROR.set(0);
    WIN_HOST.set(None);
    WIN_THUNK_BASE.set(0);
    win_state().reset();
}

/// Remove the physical page references before the host reclaims a run.
pub(crate) fn end() {
    *state() = ServiceState::empty();
    LAST_ERROR.set(0);
    WIN_HOST.set(None);
    WIN_THUNK_BASE.set(0);
}

/// Install one Win32 runtime launch configuration before entering ring 3.
pub(crate) fn configure_win32(
    host: *mut (dyn PeKernelHost + 'static),
    image_base: u64,
    thunk_base: u64,
    imported_modules: u32,
    parameters: &rustos_win_runtime::LaunchParameters<'_>,
) -> Result<(), PeKernelError> {
    let runtime = win_state();
    runtime.reset();
    runtime.set_image_base(image_base);
    runtime.set_imported_modules(imported_modules);
    runtime
        .configure(*parameters)
        .map_err(PeKernelError::InvalidProgramParameters)?;
    WIN_THUNK_BASE.set(thunk_base);
    WIN_HOST.set(Some(host));
    let _ = rustos_win_gui::gateway::register_all();
    rustos_win_gui::api::set_now_ms_hook(Some(win_gui_now_ms));
    Ok(())
}

/// Drop the per-run host pointer before the host object is used again.
pub(crate) fn clear_win32_host() {
    WIN_HOST.set(None);
    WIN_THUNK_BASE.set(0);
}

/// Dispatch one generated Win32 API thunk.
///
/// `context` points to the six-word register frame saved by the assembly
/// entry stub; the call arrives only after the CPU ring-3 transition.
#[no_mangle]
pub extern "sysv64" fn rustos_pe_kernel_win32_dispatch(
    nr: u64,
    context: *const rustos_win_runtime::RawWinContext,
) -> u64 {
    if context.is_null() {
        return 0;
    }
    // SAFETY: the assembly stub passes a live stack frame for this call.
    let raw = unsafe { *context };
    if raw.user_cs & 3 != 3 {
        log(format_args!(
            "[pe-kernel] refused Win32 syscall from CPL={} (CS={:#x})\r\n",
            raw.user_cs & 3,
            raw.user_cs
        ));
        return 0;
    }
    let Some(relative) = nr.checked_sub(rustos_win_runtime::WIN32_SYSCALL_BASE) else {
        set_last_error(rustos_win_runtime::ERROR_CALL_NOT_IMPLEMENTED);
        return 0;
    };
    let Ok(id) = u16::try_from(relative) else {
        set_last_error(rustos_win_runtime::ERROR_CALL_NOT_IMPLEMENTED);
        return 0;
    };
    let Some(function) = rustos_win_runtime::ApiFunction::from_id(id) else {
        set_last_error(rustos_win_runtime::ERROR_CALL_NOT_IMPLEMENTED);
        return 0;
    };
    #[cfg(feature = "trace-syscalls")]
    log(format_args!(
        "[pe-kernel] Win32 syscall id {} ({:?}) from CPL=3 (CS={:#x})\r\n",
        id, function, raw.user_cs
    ));
    let Some(host) = WIN_HOST.get_copy() else {
        set_last_error(rustos_win_runtime::ERROR_NOT_SUPPORTED);
        return 0;
    };
    let state = state();
    let console = state.console;
    let thunk_base = WIN_THUNK_BASE.get_copy();
    let mut backend = crate::win32::GuestAdapter {
        host,
        regions: &mut state.regions,
        pages: &mut state.pages,
        console,
        thunk_base,
        exit_code: None,
    };
    let call = rustos_win_runtime::CallContext::from_raw(id, raw);
    let result = rustos_win_runtime::dispatch(function, &call, win_state(), &mut backend);
    #[cfg(feature = "trace-syscalls")]
    log(format_args!(
        "[pe-kernel] Win32 id {} -> {:#x}, error {}, exit {:?}\r\n",
        id, result.value, result.error, result.exit_code
    ));
    if let Some(code) = result.exit_code {
        usermode::exit_process(code as i32);
    }
    result.value
}

/// Read the current process's Win32 last-error value.
pub fn get_last_error() -> u32 {
    LAST_ERROR.get_copy()
}

/// Replace the current process's Win32 last-error value.
pub fn set_last_error(code: u32) {
    LAST_ERROR.set(code);
}

/// Install the host millisecond clock used by `GetTickCount`,
/// `GetTickCount64` and `QueryPerformanceCounter`.
///
/// The function must return elapsed milliseconds from the kernel's real time
/// source (for example PIT millisecond ticks). The service never supplies a
/// clock of its own and invokes the callback on each timestamp syscall.
/// Passing `None` explicitly disables the clock. The setting persists across
/// PE runs; [`begin`] and [`end`] do not change it. The callback runs in the
/// `int 0x80` syscall context and must not re-enter the service.
pub fn set_millisecond_clock(clock: Option<fn() -> u64>) {
    MILLISECOND_CLOCK.set(clock);
}

fn sample_millisecond_clock() -> Option<u64> {
    MILLISECOND_CLOCK.get_copy().map(|clock| clock())
}

fn win_gui_now_ms() -> u64 {
    sample_millisecond_clock().unwrap_or(0)
}

struct SinkWriter(ConsoleSink);

impl fmt::Write for SinkWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        (self.0)(text.as_bytes());
        Ok(())
    }
}

pub(crate) fn log(args: fmt::Arguments<'_>) {
    let sink = state().console;
    if let Some(sink) = sink {
        let _ = SinkWriter(sink).write_fmt(args);
    }
}

// --- handlers --------------------------------------------------------------

/// `WriteFile` with explicit regions, page map and output callback.
///
/// Pure apart from the memory it reads and writes, so the host tests can
/// exercise every branch with mock pages.
pub fn write_file(
    regions: &RegionTable,
    pages: &PageMap,
    handle: u64,
    buf: u64,
    count: u64,
    out_ptr: u64,
    writer: &mut dyn FnMut(&[u8]),
) -> i64 {
    if out_ptr != 0
        && (!buffer_is_user_writable(regions, out_ptr, 4)
            || !pages.writable_covers(out_ptr, 4))
    {
        return ERR_FAULT;
    }
    if count > u32::MAX as u64 {
        let _ = write_user_u32(pages, out_ptr, 0);
        return ERR_INVAL;
    }
    if count != 0
        && (!buffer_is_user_accessible(regions, buf, count) || !pages.covers(buf, count))
    {
        let _ = write_user_u32(pages, out_ptr, 0);
        return ERR_FAULT;
    }
    match handle_kind(handle) {
        HandleKind::Invalid => {
            let _ = write_user_u32(pages, out_ptr, 0);
            ERR_BAD_HANDLE
        }
        HandleKind::Input => {
            // No console input is implemented.
            let _ = write_user_u32(pages, out_ptr, 0);
            0
        }
        HandleKind::Output | HandleKind::Error => {
            let mut copied = 0u64;
            let mut chunk = [0u8; COPY_CHUNK];
            while copied < count {
                let n = core::cmp::min(COPY_CHUNK as u64, count - copied) as usize;
                let Some(source) = buf.checked_add(copied) else {
                    let _ = write_user_u32(pages, out_ptr, 0);
                    return ERR_FAULT;
                };
                if pages.read(source, &mut chunk[..n]).is_err() {
                    let _ = write_user_u32(pages, out_ptr, 0);
                    return ERR_FAULT;
                }
                writer(&chunk[..n]);
                copied += n as u64;
            }
            if write_user_u32(pages, out_ptr, count as u32).is_err() {
                return ERR_FAULT;
            }
            1
        }
    }
}

fn write_user_u32(pages: &PageMap, addr: u64, value: u32) -> Result<(), PeKernelError> {
    if addr == 0 {
        return Ok(());
    }
    pages.write_user(addr, &value.to_le_bytes())
}

fn console_output_pointer_ok(regions: &RegionTable, pages: &PageMap, out_ptr: u64) -> bool {
    out_ptr == 0
        || (buffer_is_user_writable(regions, out_ptr, 4) && pages.writable_covers(out_ptr, 4))
}

fn clear_console_count(pages: &PageMap, out_ptr: u64) {
    let _ = write_user_u32(pages, out_ptr, 0);
}

fn write_user_u64(pages: &PageMap, addr: u64, value: u64) -> Result<(), PeKernelError> {
    if addr == 0 {
        return Err(PeKernelError::TranslateFailed(addr));
    }
    pages.write_user(addr, &value.to_le_bytes())
}

fn large_integer_pointer_writable(
    regions: &RegionTable,
    pages: &PageMap,
    out_ptr: u64,
) -> bool {
    out_ptr != 0
        && buffer_is_user_writable(regions, out_ptr, 8)
        && pages.writable_covers(out_ptr, 8)
}

fn write_large_integer(
    regions: &RegionTable,
    pages: &PageMap,
    out_ptr: u64,
    value: u64,
) -> i64 {
    if !large_integer_pointer_writable(regions, pages, out_ptr) {
        return ERR_FAULT;
    }
    if write_user_u64(pages, out_ptr, value).is_err() {
        return ERR_FAULT;
    }
    1
}

/// `QueryPerformanceCounter`: validate `out_ptr` through both the registered
/// writable ranges and writable mapped pages, then store the 64-bit `ticks`
/// value. Returns `1` on success or [`ERR_FAULT`] without touching memory.
pub fn query_performance_counter(
    regions: &RegionTable,
    pages: &PageMap,
    out_ptr: u64,
    ticks: u64,
) -> i64 {
    write_large_integer(regions, pages, out_ptr, ticks)
}

/// `QueryPerformanceFrequency`: validate `out_ptr` and store the constant
/// [`QUERY_PERFORMANCE_FREQUENCY_HZ`] as a little-endian 64-bit value.
pub fn query_performance_frequency(
    regions: &RegionTable,
    pages: &PageMap,
    out_ptr: u64,
) -> i64 {
    write_large_integer(
        regions,
        pages,
        out_ptr,
        QUERY_PERFORMANCE_FREQUENCY_HZ,
    )
}

fn console_buffer_ok(
    regions: &RegionTable,
    pages: &PageMap,
    buf: u64,
    byte_len: u64,
) -> bool {
    byte_len == 0
        || (buf != 0
            && buffer_is_user_accessible(regions, buf, byte_len)
            && pages.covers(buf, byte_len))
}

fn console_handle_ok(handle: u64) -> bool {
    matches!(handle_kind(handle), HandleKind::Output | HandleKind::Error)
}

/// `GetConsoleMode` for the service's supported stdout/stderr console
/// handles.
///
/// Returns [`ERR_BAD_HANDLE`] for stdin and every other handle, and
/// [`ERR_FAULT`] unless `mode_ptr` is a non-null 4-byte range that is both
/// registered writable and backed by writable pages. On success the 32-bit
/// [`CONSOLE_OUTPUT_MODE`] is stored little-endian and memory is unchanged
/// on every failure.
pub fn get_console_mode(
    regions: &RegionTable,
    pages: &PageMap,
    handle: u64,
    mode_ptr: u64,
) -> i64 {
    if !console_handle_ok(handle) {
        return ERR_BAD_HANDLE;
    }
    if mode_ptr == 0
        || !buffer_is_user_writable(regions, mode_ptr, 4)
        || !pages.writable_covers(mode_ptr, 4)
    {
        return ERR_FAULT;
    }
    if write_user_u32(pages, mode_ptr, CONSOLE_OUTPUT_MODE).is_err() {
        return ERR_FAULT;
    }
    1
}

/// `GetFileType` result for `handle`.
///
/// Only the supported stdout/stderr console handles report
/// [`FILE_TYPE_CHAR`]; stdin and every other value report
/// [`FILE_TYPE_UNKNOWN`].
pub fn get_file_type(handle: u64) -> u32 {
    if console_handle_ok(handle) {
        FILE_TYPE_CHAR
    } else {
        FILE_TYPE_UNKNOWN
    }
}

/// `WriteConsoleA` with explicit regions, page map, output callback and
/// `reserved` flag.
///
/// `count` is the low `DWORD` (the upper 32 bits are ignored), in bytes /
/// single-byte characters. `reserved` must be zero. Pointer validation and
/// clearing `out_ptr` on failure mirror [`write_file`]; on success the
/// callback receives the bytes unchanged.
pub fn write_console_a(
    regions: &RegionTable,
    pages: &PageMap,
    handle: u64,
    buf: u64,
    count: u64,
    out_ptr: u64,
    reserved: u64,
    writer: &mut dyn FnMut(&[u8]),
) -> i64 {
    if reserved != 0 {
        if console_output_pointer_ok(regions, pages, out_ptr) {
            clear_console_count(pages, out_ptr);
        }
        return ERR_INVAL;
    }
    if !console_output_pointer_ok(regions, pages, out_ptr) {
        return ERR_FAULT;
    }
    if !console_handle_ok(handle) {
        clear_console_count(pages, out_ptr);
        return ERR_BAD_HANDLE;
    }

    // Win64 passes a DWORD in r8d; the upper half of r8 is unspecified.
    let count = count as u32;
    let byte_len = count as u64;
    if !console_buffer_ok(regions, pages, buf, byte_len) {
        clear_console_count(pages, out_ptr);
        return ERR_FAULT;
    }

    let mut copied = 0u32;
    let mut chunk = [0u8; COPY_CHUNK];
    while copied < count {
        let n = core::cmp::min(COPY_CHUNK as u32, count - copied) as usize;
        let Some(source) = buf.checked_add(copied as u64) else {
            clear_console_count(pages, out_ptr);
            return ERR_FAULT;
        };
        if pages.read(source, &mut chunk[..n]).is_err() {
            clear_console_count(pages, out_ptr);
            return ERR_FAULT;
        }
        writer(&chunk[..n]);
        copied += n as u32;
    }

    if write_user_u32(pages, out_ptr, count).is_err() {
        return ERR_FAULT;
    }
    1
}

struct Utf8Emitter<'a> {
    writer: &'a mut dyn FnMut(&[u8]),
    bytes: [u8; COPY_CHUNK * 2],
    len: usize,
}

impl<'a> Utf8Emitter<'a> {
    fn new(writer: &'a mut dyn FnMut(&[u8])) -> Self {
        Self {
            writer,
            bytes: [0u8; COPY_CHUNK * 2],
            len: 0,
        }
    }

    fn flush(&mut self) {
        if self.len != 0 {
            (self.writer)(&self.bytes[..self.len]);
            self.len = 0;
        }
    }

    fn push_scalar(&mut self, scalar: u32) {
        let ch = char::from_u32(scalar).unwrap_or(char::REPLACEMENT_CHARACTER);
        let mut encoded = [0u8; 4];
        let encoded = ch.encode_utf8(&mut encoded).as_bytes();
        if self.len + encoded.len() > self.bytes.len() {
            self.flush();
        }
        let start = self.len;
        self.bytes[start..start + encoded.len()].copy_from_slice(encoded);
        self.len += encoded.len();
    }
}

/// `WriteConsoleW` with explicit regions, page map, output callback and
/// `reserved` flag.
///
/// `count` is the low `DWORD` number of UTF-16 code units (not Unicode
/// scalar values and not UTF-8 bytes); the upper 32 bits are ignored. UTF-16
/// surrogate pairs are decoded and encoded as UTF-8 for the byte-oriented
/// console sink. Unpaired surrogates become U+FFFD. On success `out_ptr`
/// receives the number of UTF-16 code units written (`count`), including
/// both halves of a surrogate pair.
pub fn write_console_w(
    regions: &RegionTable,
    pages: &PageMap,
    handle: u64,
    buf: u64,
    count: u64,
    out_ptr: u64,
    reserved: u64,
    writer: &mut dyn FnMut(&[u8]),
) -> i64 {
    if reserved != 0 {
        if console_output_pointer_ok(regions, pages, out_ptr) {
            clear_console_count(pages, out_ptr);
        }
        return ERR_INVAL;
    }
    if !console_output_pointer_ok(regions, pages, out_ptr) {
        return ERR_FAULT;
    }
    if !console_handle_ok(handle) {
        clear_console_count(pages, out_ptr);
        return ERR_BAD_HANDLE;
    }

    let count = count as u32;
    let byte_len = (count as u64) * 2;
    if !console_buffer_ok(regions, pages, buf, byte_len) {
        clear_console_count(pages, out_ptr);
        return ERR_FAULT;
    }

    let mut emitter = Utf8Emitter::new(writer);
    let mut offset = 0u64;
    let mut raw = [0u8; COPY_CHUNK];
    let mut pending_high: Option<u16> = None;
    while offset < byte_len {
        let n = core::cmp::min(COPY_CHUNK as u64, byte_len - offset) as usize;
        let Some(source) = buf.checked_add(offset) else {
            clear_console_count(pages, out_ptr);
            return ERR_FAULT;
        };
        if pages.read(source, &mut raw[..n]).is_err() {
            clear_console_count(pages, out_ptr);
            return ERR_FAULT;
        }

        for pair in raw[..n].chunks_exact(2) {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if let Some(high) = pending_high.take() {
                if (0xDC00..=0xDFFF).contains(&unit) {
                    let scalar = 0x1_0000
                        + (((high - 0xD800) as u32) << 10)
                        + ((unit - 0xDC00) as u32);
                    emitter.push_scalar(scalar);
                    continue;
                }
                emitter.push_scalar(0xFFFD);
            }

            if (0xD800..=0xDBFF).contains(&unit) {
                pending_high = Some(unit);
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                emitter.push_scalar(0xFFFD);
            } else {
                emitter.push_scalar(unit as u32);
            }
        }
        offset += n as u64;
    }
    if pending_high.is_some() {
        emitter.push_scalar(0xFFFD);
    }
    emitter.flush();

    if write_user_u32(pages, out_ptr, count).is_err() {
        return ERR_FAULT;
    }
    1
}

fn finish_write_result(
    result: i64,
    wrote: bool,
    console_available: bool,
    pages: &PageMap,
    out_ptr: u64,
) -> u64 {
    match result {
        1 if wrote && !console_available => {
            clear_console_count(pages, out_ptr);
            set_last_error(ERROR_NOT_SUPPORTED);
            0
        }
        1 => 1,
        0 | ERR_BAD_HANDLE => {
            set_last_error(ERROR_INVALID_HANDLE);
            0
        }
        ERR_FAULT => {
            set_last_error(ERROR_NOACCESS);
            0
        }
        ERR_INVAL => {
            set_last_error(ERROR_INVALID_PARAMETER);
            0
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

fn finish_pointer_bool_result(result: i64) -> u64 {
    match result {
        1 => 1,
        ERR_FAULT => {
            set_last_error(ERROR_NOACCESS);
            0
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

/// The Rust entry point called by the `int 0x80` stub.
///
/// `user_cs` is the CS saved by the CPU in the interrupt frame (0x23 when
/// the call came from ring 3).
#[no_mangle]
pub extern "sysv64" fn rustos_pe_kernel_syscall_dispatch(
    nr: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    user_cs: u64,
) -> u64 {
    #[cfg(feature = "trace-syscalls")]
    log(format_args!(
        "[pe-kernel] int 0x80: syscall {} from CPL={} (CS={:#x})\r\n",
        nr,
        user_cs & 3,
        user_cs
    ));
    if user_cs & 3 != 3 {
        log(format_args!(
            "[pe-kernel] refused: syscall not issued from ring 3 (CS={:#x})\r\n",
            user_cs
        ));
        return ERR_INVAL as u64;
    }
    match nr {
        SYS_GET_STD_HANDLE => std_handle_value(a1 as u32) as i64 as u64,
        SYS_WRITE_FILE => {
            if win_state().is_file_handle(a1) {
                let Some(host) = WIN_HOST.get_copy() else {
                    set_last_error(ERROR_NOT_SUPPORTED);
                    return 0;
                };
                let state = state();
                let console = state.console;
                let thunk_base = WIN_THUNK_BASE.get_copy();
                let mut backend = crate::win32::GuestAdapter {
                    host,
                    regions: &mut state.regions,
                    pages: &mut state.pages,
                    console,
                    thunk_base,
                    exit_code: None,
                };
                let context = rustos_win_runtime::CallContext {
                    id: u16::MAX,
                    args: [a1, a2, a3, a4],
                    user_rsp: 0,
                };
                return rustos_win_runtime::write_file_guest(
                    &context,
                    win_state(),
                    &mut backend,
                )
                .value;
            }
            let state = state();
            let console = state.console;
            let mut wrote = false;
            let result = {
                let mut writer = |bytes: &[u8]| {
                    wrote = true;
                    if let Some(sink) = console {
                        sink(bytes);
                    }
                };
                write_file(
                    &state.regions,
                    &state.pages,
                    a1,
                    a2,
                    a3,
                    a4,
                    &mut writer,
                )
            };
            finish_write_result(result, wrote, console.is_some(), &state.pages, a4)
        }
        SYS_WRITE_CONSOLE_A => {
            let state = state();
            let console = state.console;
            let mut wrote = false;
            let result = {
                let mut writer = |bytes: &[u8]| {
                    wrote = true;
                    if let Some(sink) = console {
                        sink(bytes);
                    }
                };
                write_console_a(
                    &state.regions,
                    &state.pages,
                    a1,
                    a2,
                    a3,
                    a4,
                    0,
                    &mut writer,
                )
            };
            finish_write_result(result, wrote, console.is_some(), &state.pages, a4)
        }
        SYS_WRITE_CONSOLE_W => {
            let state = state();
            let console = state.console;
            let mut wrote = false;
            let result = {
                let mut writer = |bytes: &[u8]| {
                    wrote = true;
                    if let Some(sink) = console {
                        sink(bytes);
                    }
                };
                write_console_w(
                    &state.regions,
                    &state.pages,
                    a1,
                    a2,
                    a3,
                    a4,
                    0,
                    &mut writer,
                )
            };
            finish_write_result(result, wrote, console.is_some(), &state.pages, a4)
        }
        SYS_WRITE_CONSOLE_INVALID_RESERVED => {
            let state = state();
            if a4 != 0
                && buffer_is_user_writable(&state.regions, a4, 4)
                && state.pages.writable_covers(a4, 4)
            {
                let _ = write_user_u32(&state.pages, a4, 0);
            }
            set_last_error(ERROR_INVALID_PARAMETER);
            0
        }
        SYS_GET_LAST_ERROR => get_last_error() as u64,
        SYS_SET_LAST_ERROR => {
            set_last_error(a1 as u32);
            0
        }
        SYS_GET_TICK_COUNT => (sample_millisecond_clock().unwrap_or(0) as u32) as u64,
        SYS_GET_TICK_COUNT_64 => sample_millisecond_clock().unwrap_or(0),
        SYS_QUERY_PERFORMANCE_COUNTER => {
            let state = state();
            if !large_integer_pointer_writable(&state.regions, &state.pages, a1) {
                set_last_error(ERROR_NOACCESS);
                0
            } else {
                match sample_millisecond_clock() {
                    Some(ticks) => finish_pointer_bool_result(
                        query_performance_counter(&state.regions, &state.pages, a1, ticks),
                    ),
                    None => {
                        set_last_error(ERROR_NOT_SUPPORTED);
                        0
                    }
                }
            }
        }
        SYS_QUERY_PERFORMANCE_FREQUENCY => {
            let state = state();
            finish_pointer_bool_result(query_performance_frequency(
                &state.regions,
                &state.pages,
                a1,
            ))
        }
        SYS_GET_CONSOLE_MODE => {
            let state = state();
            match get_console_mode(&state.regions, &state.pages, a1, a2) {
                1 => 1,
                ERR_BAD_HANDLE => {
                    set_last_error(ERROR_INVALID_HANDLE);
                    0
                }
                ERR_FAULT => {
                    set_last_error(ERROR_NOACCESS);
                    0
                }
                _ => {
                    set_last_error(ERROR_INVALID_PARAMETER);
                    0
                }
            }
        }
        SYS_GET_FILE_TYPE => {
            let file_type = get_file_type(a1);
            if file_type == FILE_TYPE_UNKNOWN && win_state().is_file_handle(a1) {
                return FILE_TYPE_DISK as u64;
            }
            if file_type == FILE_TYPE_UNKNOWN {
                set_last_error(ERROR_INVALID_HANDLE);
            }
            file_type as u64
        }
        SYS_WIN_GET_WNDPROC => rustos_win_runtime::window::wndproc_for(a1),
        SYS_EXIT_PROCESS => {
            let code = a1 as i32;
            #[cfg(feature = "trace-syscalls")]
            log(format_args!(
                "[pe-kernel] ExitProcess({}) requested from ring 3\r\n",
                code
            ));
            usermode::exit_process(code)
        }
        _ => {
            log(format_args!("[pe-kernel] unknown syscall {}\r\n", nr));
            ERR_NOSYS as u64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::boxed::Box;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, MutexGuard};
    use std::vec::Vec;

    static STATE_LOCK: Mutex<()> = Mutex::new(());
    static CAPTURED: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    static FAKE_MILLIS: AtomicU64 = AtomicU64::new(0);

    fn incrementing_clock() -> u64 {
        FAKE_MILLIS.fetch_add(1, Ordering::SeqCst)
    }

    fn capture_sink(bytes: &[u8]) {
        CAPTURED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(bytes);
    }

    fn state_guard() -> MutexGuard<'static, ()> {
        let guard = STATE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        CAPTURED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        set_last_error(0);
        set_millisecond_clock(None);
        guard
    }

    fn captured() -> Vec<u8> {
        CAPTURED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn dispatch(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
        rustos_pe_kernel_syscall_dispatch(nr, a1, a2, a3, a4, 0x23)
    }

    fn utf16_bytes(units: &[u16]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(units.len() * 2);
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    fn regions() -> RegionTable {
        let mut table = RegionTable::new();
        table
            .push(UserRegion::read_only(
                UserRange::new(0x2000_0000, 0x2000_4000).unwrap(),
            ))
            .unwrap();
        table
            .push(UserRegion::writable(
                UserRange::new(0x3000_0000, 0x3000_1000).unwrap(),
            ))
            .unwrap();
        table
    }

    /// Two frames: one read-only "image" page, one writable "stack" page.
    fn pages() -> (PageMap, [Box<crate::test_support::TestFrame>; 2]) {
        let frames = [
            Box::new(crate::test_support::TestFrame([0u8; 4096])),
            Box::new(crate::test_support::TestFrame([0u8; 4096])),
        ];
        let mut map = PageMap::new();
        map.insert(0x2000_0000, frames[0].0.as_ptr() as u64, false)
            .unwrap();
        map.insert(0x3000_0000, frames[1].0.as_ptr() as u64, true)
            .unwrap();
        (map, frames)
    }

    /// Two adjacent writable pages, one registered region spanning both.
    fn writable_pages() -> (
        RegionTable,
        PageMap,
        [Box<crate::test_support::TestFrame>; 2],
    ) {
        let mut regions = RegionTable::new();
        regions
            .push(UserRegion::writable(
                UserRange::new(0x3000_0000, 0x3000_2000).unwrap(),
            ))
            .unwrap();
        let frames = [
            Box::new(crate::test_support::TestFrame([0xCC; 4096])),
            Box::new(crate::test_support::TestFrame([0xCC; 4096])),
        ];
        let mut map = PageMap::new();
        map.insert(0x3000_0000, frames[0].0.as_ptr() as u64, true)
            .unwrap();
        map.insert(0x3000_1000, frames[1].0.as_ptr() as u64, true)
            .unwrap();
        (regions, map, frames)
    }

    #[test]
    fn buffer_validation() {
        let regions = regions();
        assert!(buffer_is_user_accessible(&regions, 0x2000_0000, 0x4000));
        assert!(buffer_is_user_accessible(&regions, 0x2000_3FFF, 1));
        assert!(buffer_is_user_accessible(&regions, 0x3000_0000, 0x1000));
        assert!(!buffer_is_user_accessible(&regions, 0x2000_0000, 0x4001));
        assert!(!buffer_is_user_accessible(&regions, 0x2000_4000, 1));
        assert!(!buffer_is_user_accessible(&regions, u64::MAX, 2));
        assert!(!buffer_is_user_accessible(
            &RegionTable::new(),
            0x2000_0000,
            1
        ));
    }

    #[test]
    fn only_writable_regions_accept_writes() {
        let regions = regions();
        assert!(!buffer_is_user_writable(&regions, 0x2000_0000, 4));
        assert!(buffer_is_user_writable(&regions, 0x3000_0FFC, 4));
        assert!(!buffer_is_user_writable(&regions, 0x3000_1000, 4));
        assert!(buffer_is_user_accessible(&regions, 0x2000_0000, 4));
    }

    #[test]
    fn handle_classification_uses_the_low_dword() {
        assert_eq!(handle_kind(0xFFFF_FFF6), HandleKind::Input);
        assert_eq!(handle_kind(0xFFFF_FFF5), HandleKind::Output);
        assert_eq!(handle_kind(0xFFFF_FFF4), HandleKind::Error);
        assert_eq!(handle_kind(0x0000_0000_FFFF_FFF5), HandleKind::Output);
        assert_eq!(handle_kind(0), HandleKind::Invalid);
        assert_eq!(handle_kind(0x12), HandleKind::Invalid);
    }

    #[test]
    fn std_handle_values_are_the_windows_pseudo_handles() {
        assert_eq!(std_handle_value(STD_INPUT_HANDLE), 0xFFFF_FFF6);
        assert_eq!(std_handle_value(STD_OUTPUT_HANDLE), 0xFFFF_FFF5);
        assert_eq!(std_handle_value(STD_ERROR_HANDLE), 0xFFFF_FFF4);
        assert_eq!(std_handle_value(1234), 0);
    }

    #[test]
    fn write_file_copies_message_and_reports_count() {
        let regions = regions();
        let (pages, _frames) = pages();
        pages.write(0x2000_0000, b"hello from the PE").unwrap();
        let mut out = Vec::new();
        let result = write_file(
            &regions,
            &pages,
            STD_OUTPUT_HANDLE as u64,
            0x2000_0000,
            17,
            0x3000_0000,
            &mut |bytes| out.extend_from_slice(bytes),
        );
        assert_eq!(result, 1);
        assert_eq!(out, b"hello from the PE");
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 17);
    }

    #[test]
    fn write_file_rejects_bad_pointers_and_handles() {
        let regions = regions();
        let (pages, _frames) = pages();
        let mut out = Vec::new();
        let mut sink = |bytes: &[u8]| out.extend_from_slice(bytes);

        // Buffer outside every registered range.
        assert_eq!(
            write_file(&regions, &pages, 0xFFFF_FFF5, 0x4000_0000, 4, 0, &mut sink),
            ERR_FAULT
        );
        // out_ptr in a read-only range.
        assert_eq!(
            write_file(
                &regions,
                &pages,
                0xFFFF_FFF5,
                0x2000_0000,
                4,
                0x2000_0000,
                &mut sink
            ),
            ERR_FAULT
        );
        // Bad handle reports through out_ptr.
        assert_eq!(
            write_file(&regions, &pages, 0x1234, 0x2000_0000, 4, 0x3000_0000, &mut sink),
            ERR_BAD_HANDLE
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
        // stdin is valid but has no input.
        assert_eq!(
            write_file(
                &regions,
                &pages,
                0xFFFF_FFF6,
                0x2000_0000,
                4,
                0x3000_0000,
                &mut sink
            ),
            0
        );
        assert!(out.is_empty());
    }

    #[test]
    fn write_file_rejects_a_range_without_backing_pages() {
        // The region claims 0x2000_0000..0x2000_4000 but only one page is in
        // the page map: the second page fails when it is read.
        let regions = regions();
        let (pages, _frames) = pages();
        let mut out = Vec::new();
        assert_eq!(
            write_file(
                &regions,
                &pages,
                0xFFFF_FFF5,
                0x2000_0000,
                0x2000,
                0x3000_0000,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            ERR_FAULT
        );
        // The whole buffer and the output pointer are validated before any
        // byte reaches the console sink.
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
    }

    #[test]
    fn write_file_rejects_unbacked_output_pointer() {
        let mut regions = RegionTable::new();
        regions
            .push(UserRegion::writable(
                UserRange::new(0x3000_0000, 0x3000_2000).unwrap(),
            ))
            .unwrap();
        let (pages, _frames) = pages();
        let mut out = Vec::new();
        assert_eq!(
            write_file(
                &regions,
                &pages,
                0xFFFF_FFF5,
                0x2000_0000,
                4,
                0x3000_1000,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            ERR_FAULT
        );
        assert!(out.is_empty());
    }

    #[test]
    fn write_file_rejects_counts_larger_than_a_dword() {
        let regions = regions();
        let (pages, _frames) = pages();
        let mut out = Vec::new();
        assert_eq!(
            write_file(
                &regions,
                &pages,
                0xFFFF_FFF5,
                0x2000_0000,
                0x1_0000_0000,
                0x3000_0000,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            ERR_INVAL
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
    }

    #[test]
    fn write_console_a_writes_bytes_and_returns_character_count() {
        let regions = regions();
        let (pages, _frames) = pages();
        pages
            .write(0x2000_0000, b"hello\n")
            .unwrap();
        let mut out = Vec::new();
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                6,
                0x3000_0000,
                0,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            1
        );
        assert_eq!(out, b"hello\n");
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 6);

        // Only the low DWORD of nNumberOfCharsToWrite is significant.
        pages.write(0x2000_0000, b"x").unwrap();
        out.clear();
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                0x1_0000_0001,
                0x3000_0000,
                0,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            1
        );
        assert_eq!(out, b"x");
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 1);

        // A null output pointer is optional and a zero-length call is valid
        // with a null buffer.
        out.clear();
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0,
                0,
                0,
                0,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            1
        );
        assert!(out.is_empty());
    }

    #[test]
    fn write_console_a_rejects_invalid_arguments_and_pointers() {
        let regions = regions();
        let (pages, _frames) = pages();
        pages.write(0x2000_0000, b"data").unwrap();
        let mut out = Vec::new();

        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                4,
                0x3000_0000,
                1,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_INVAL
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);

        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_INPUT_HANDLE as u64,
                0x2000_0000,
                4,
                0x3000_0000,
                0,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_BAD_HANDLE
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);

        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x4000_0000,
                4,
                0x3000_0000,
                0,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_FAULT
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);

        // The RegionTable covers 0x2000_0000..0x2000_4000, but only its
        // first page is backed in the PageMap.
        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                0x2000,
                0x3000_0000,
                0,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_FAULT
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);

        // Output pointer in the read-only image range.
        assert_eq!(
            write_console_a(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                4,
                0x2000_0000,
                0,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_FAULT
        );
        assert!(out.is_empty());
    }

    #[test]
    fn write_console_w_converts_utf16_surrogates_to_utf8() {
        let regions = regions();
        let (pages, _frames) = pages();
        let bytes = utf16_bytes(&[0x0041, 0xD83D, 0xDE00, 0x0042]);
        pages.write(0x2000_0000, &bytes).unwrap();
        let mut out = Vec::new();
        assert_eq!(
            write_console_w(
                &regions,
                &pages,
                STD_ERROR_HANDLE as u64,
                0x2000_0000,
                4,
                0x3000_0000,
                0,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            1
        );
        assert_eq!(out, "A😀B".as_bytes());
        // The count is in UTF-16 code units: the surrogate pair is two.
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 4);
    }

    #[test]
    fn write_console_w_keeps_a_surrogate_pair_across_copy_chunks() {
        let regions = regions();
        let (pages, _frames) = pages();
        let mut units = Vec::new();
        units.resize(127, 0x0061);
        units.push(0xD83D);
        units.push(0xDE00);
        units.push(0x0062);
        let bytes = utf16_bytes(&units);
        pages.write(0x2000_0000, &bytes).unwrap();

        let mut out = Vec::new();
        assert_eq!(
            write_console_w(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                units.len() as u64,
                0x3000_0000,
                0,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            1
        );
        let mut expected = Vec::new();
        expected.resize(127, b'a');
        expected.extend_from_slice("😀b".as_bytes());
        assert_eq!(out, expected);
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 130);
    }

    #[test]
    fn write_console_w_replaces_unpaired_surrogates_and_truncates_count() {
        let regions = regions();
        let (pages, _frames) = pages();
        let bytes = utf16_bytes(&[0x0041, 0xD800, 0x0042, 0xDC00, 0xD83D]);
        pages.write(0x2000_0000, &bytes).unwrap();
        let mut out = Vec::new();
        assert_eq!(
            write_console_w(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                5,
                0x3000_0000,
                0,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            1
        );
        assert_eq!(out, "A�B��".as_bytes());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 5);

        // Upper DWORD bits are ignored for both the byte range and count.
        pages.write(0x2000_0000, &utf16_bytes(&[0x0059])).unwrap();
        out.clear();
        assert_eq!(
            write_console_w(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                0x1_0000_0001,
                0x3000_0000,
                0,
                &mut |bytes| out.extend_from_slice(bytes),
            ),
            1
        );
        assert_eq!(out, b"Y");
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 1);
    }

    #[test]
    fn write_console_w_validates_entire_utf16_range_before_writing() {
        let regions = regions();
        let (pages, _frames) = pages();
        pages.write(0x2000_0000, b"AB").unwrap();
        let mut out = Vec::new();

        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            write_console_w(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                1,
                0x3000_0000,
                1,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_INVAL
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);

        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            write_console_w(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                0x2000,
                0x3000_0000,
                0,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_FAULT
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);

        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            write_console_w(
                &regions,
                &pages,
                0x1234,
                0x2000_0000,
                1,
                0x3000_0000,
                0,
                &mut |bytes: &[u8]| out.extend_from_slice(bytes),
            ),
            ERR_BAD_HANDLE
        );
        assert!(out.is_empty());
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
    }

    #[test]
    fn last_error_round_trips_and_is_cleared_between_runs() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();

        begin(capture_sink, regions, pages);
        assert_eq!(get_last_error(), 0);
        assert_eq!(dispatch(SYS_GET_LAST_ERROR, 0, 0, 0, 0), 0);
        assert_eq!(
            dispatch(SYS_SET_LAST_ERROR, 0x1_2345_6789, 0, 0, 0),
            0
        );
        assert_eq!(get_last_error(), 0x2345_6789);
        assert_eq!(
            dispatch(SYS_GET_LAST_ERROR, 0, 0, 0, 0),
            0x2345_6789
        );

        // Starting another run clears the previous run's error.
        set_last_error(0xDEAD_BEEF);
        begin(capture_sink, regions, pages);
        assert_eq!(get_last_error(), 0);
        assert_eq!(dispatch(SYS_GET_LAST_ERROR, 0, 0, 0, 0), 0);

        // Ending a run also drops it.
        set_last_error(77);
        end();
        assert_eq!(get_last_error(), 0);
    }

    #[test]
    fn write_file_syscall_returns_bool_and_maps_win32_errors() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();
        begin(capture_sink, regions, pages);
        pages.write(0x2000_0000, b"hello").unwrap();

        set_last_error(1234);
        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            dispatch(
                SYS_WRITE_FILE,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                5,
                0x3000_0000,
            ),
            1
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 5);
        assert_eq!(get_last_error(), 1234);
        assert!(captured().ends_with(b"hello"));

        for (handle, buf, count, error) in [
            (0x1234, 0x2000_0000, 1, ERROR_INVALID_HANDLE),
            (
                STD_OUTPUT_HANDLE as u64,
                0x4000_0000,
                1,
                ERROR_NOACCESS,
            ),
            (
                STD_INPUT_HANDLE as u64,
                0x2000_0000,
                1,
                ERROR_INVALID_HANDLE,
            ),
            (
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                0x1_0000_0000,
                ERROR_INVALID_PARAMETER,
            ),
        ] {
            pages.write_u32(0x3000_0000, 99).unwrap();
            assert_eq!(
                dispatch(
                    SYS_WRITE_FILE,
                    handle,
                    buf,
                    count,
                    0x3000_0000,
                ),
                0
            );
            assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
            assert_eq!(get_last_error(), error);
        }
        end();
    }

    #[test]
    fn console_syscalls_preserve_success_errors_and_report_failures() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();
        begin(capture_sink, regions, pages);

        pages.write(0x2000_0000, b"Hi").unwrap();
        set_last_error(321);
        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            dispatch(
                SYS_WRITE_CONSOLE_A,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                2,
                0x3000_0000,
            ),
            1
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 2);
        assert_eq!(get_last_error(), 321);
        assert!(captured().ends_with(b"Hi"));

        let utf16 = utf16_bytes(&[0x0041, 0xD83D, 0xDE00, 0x0042]);
        pages
            .write(0x2000_0000, &utf16)
            .unwrap();
        set_last_error(777);
        pages.write_u32(0x3000_0000, 99).unwrap();
        assert_eq!(
            dispatch(
                SYS_WRITE_CONSOLE_W,
                STD_ERROR_HANDLE as u64,
                0x2000_0000,
                4,
                0x3000_0000,
            ),
            1
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 4);
        assert_eq!(get_last_error(), 777);
        assert!(captured().ends_with("A😀B".as_bytes()));

        // The thunk routes a non-null lpReserved here; Win32 reports
        // ERROR_INVALID_PARAMETER and zeroes a valid written-count pointer.
        pages.write(0x2000_0000, b"Hi").unwrap();
        pages.write_u32(0x3000_0000, 55).unwrap();
        assert_eq!(
            dispatch(
                SYS_WRITE_CONSOLE_INVALID_RESERVED,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
                2,
                0x3000_0000,
            ),
            0
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
        assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

        pages.write_u32(0x3000_0000, 55).unwrap();
        assert_eq!(
            dispatch(
                SYS_WRITE_CONSOLE_A,
                0x1234,
                0x2000_0000,
                2,
                0x3000_0000,
            ),
            0
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
        assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);

        pages.write_u32(0x3000_0000, 55).unwrap();
        assert_eq!(
            dispatch(
                SYS_WRITE_CONSOLE_W,
                STD_OUTPUT_HANDLE as u64,
                0x4000_0000,
                1,
                0x3000_0000,
            ),
            0
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
        assert_eq!(get_last_error(), ERROR_NOACCESS);
        end();
    }

    #[test]
    fn missing_console_fails_nonempty_writes_but_preserves_zero_length_writes() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();
        pages.write_u32(0x3000_0000, 99).unwrap();

        set_last_error(42);
        assert_eq!(
            finish_write_result(1, true, false, &pages, 0x3000_0000),
            0
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0);
        assert_eq!(get_last_error(), ERROR_NOT_SUPPORTED);

        set_last_error(42);
        assert_eq!(
            finish_write_result(1, false, false, &pages, 0x3000_0000),
            1
        );
        assert_eq!(get_last_error(), 42);
        let _ = regions;
    }

    #[test]
    fn performance_query_writers_validate_and_store_full_64_bit_values() {
        let (regions, pages, _frames) = writable_pages();
        const SENTINEL: [u8; 8] = [0xAA; 8];

        assert_eq!(
            query_performance_frequency(&regions, &pages, 0x3000_0010),
            1
        );
        assert_eq!(
            pages.read_u64(0x3000_0010).unwrap(),
            QUERY_PERFORMANCE_FREQUENCY_HZ
        );

        // Unaligned 8-byte write across the boundary of two writable pages.
        let ticks = 0x1122_3344_5566_7788;
        assert_eq!(
            query_performance_counter(&regions, &pages, 0x3000_0FFC, ticks),
            1
        );
        assert_eq!(pages.read_u64(0x3000_0FFC).unwrap(), ticks);
        assert_eq!(pages.read_u32(0x3000_0FF8).unwrap(), 0xCCCC_CCCC);
        assert_eq!(pages.read_u32(0x3000_1004).unwrap(), 0xCCCC_CCCC);

        assert_eq!(
            query_performance_counter(&regions, &pages, 0, ticks),
            ERR_FAULT
        );
        assert_eq!(
            query_performance_frequency(&regions, &pages, 0),
            ERR_FAULT
        );

        // A writable RegionTable entry whose backing page is read-only must
        // still fail without modifying the page.
        let mut ro_regions = RegionTable::new();
        ro_regions
            .push(UserRegion::writable(
                UserRange::new(0x2000_0000, 0x2000_1000).unwrap(),
            ))
            .unwrap();
        let ro_frames = [Box::new(crate::test_support::TestFrame([0xCC; 4096]))];
        let mut ro_pages = PageMap::new();
        ro_pages
            .insert(0x2000_0000, ro_frames[0].0.as_ptr() as u64, false)
            .unwrap();
        ro_pages.write(0x2000_0000, &SENTINEL).unwrap();
        assert_eq!(
            query_performance_counter(&ro_regions, &ro_pages, 0x2000_0000, ticks),
            ERR_FAULT
        );
        assert_eq!(
            query_performance_frequency(&ro_regions, &ro_pages, 0x2000_0000),
            ERR_FAULT
        );
        assert_eq!(
            ro_pages.read_u64(0x2000_0000).unwrap(),
            u64::from_le_bytes(SENTINEL)
        );

        // The registered range spans two pages, but only the first page is
        // writable backing. A boundary-crossing write must fail before any
        // byte of the first page is changed.
        let mut one_page_regions = RegionTable::new();
        one_page_regions
            .push(UserRegion::writable(
                UserRange::new(0x3000_0000, 0x3000_2000).unwrap(),
            ))
            .unwrap();
        let one_frame = [Box::new(crate::test_support::TestFrame([0xCC; 4096]))];
        let mut one_page_map = PageMap::new();
        one_page_map
            .insert(0x3000_0000, one_frame[0].0.as_ptr() as u64, true)
            .unwrap();
        assert_eq!(
            query_performance_counter(
                &one_page_regions,
                &one_page_map,
                0x3000_0FFC,
                ticks
            ),
            ERR_FAULT
        );
        assert_eq!(
            one_page_map.read_u32(0x3000_0FFC).unwrap(),
            0xCCCC_CCCC
        );
    }

    #[test]
    fn timer_syscalls_sample_clock_each_call_and_preserve_last_error() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();
        FAKE_MILLIS.store(1000, Ordering::SeqCst);
        set_millisecond_clock(Some(incrementing_clock));
        begin(capture_sink, regions, pages);

        set_last_error(1234);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT, 0, 0, 0, 0), 1000);
        assert_eq!(get_last_error(), 1234);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT_64, 0, 0, 0, 0), 1001);
        assert_eq!(get_last_error(), 1234);

        pages.write(0x3000_0000, &[0xAA; 8]).unwrap();
        assert_eq!(
            dispatch(SYS_QUERY_PERFORMANCE_COUNTER, 0x3000_0000, 0, 0, 0),
            1
        );
        assert_eq!(pages.read_u64(0x3000_0000).unwrap(), 1002);
        assert_eq!(get_last_error(), 1234);

        // Frequency is the fixed 1000 Hz contract and does not sample time.
        assert_eq!(
            dispatch(SYS_QUERY_PERFORMANCE_FREQUENCY, 0x3000_0010, 0, 0, 0),
            1
        );
        assert_eq!(pages.read_u64(0x3000_0010).unwrap(), 1000);
        assert_eq!(get_last_error(), 1234);

        set_last_error(4321);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT_64, 0, 0, 0, 0), 1003);
        assert_eq!(get_last_error(), 4321);

        // GetTickCount wraps at 32 bits; GetTickCount64 keeps the full value.
        FAKE_MILLIS.store(0x1_FFFF_FFFF, Ordering::SeqCst);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT, 0, 0, 0, 0), 0xFFFF_FFFF);
        assert_eq!(
            dispatch(SYS_GET_TICK_COUNT_64, 0, 0, 0, 0),
            0x2_0000_0000
        );
        end();
    }

    #[test]
    fn timer_query_syscalls_reject_unwritable_ranges_and_need_a_clock() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();
        begin(capture_sink, regions, pages);
        FAKE_MILLIS.store(55, Ordering::SeqCst);
        set_millisecond_clock(Some(incrementing_clock));

        pages.write(0x2000_0000, &[0xAA; 8]).unwrap();
        pages.write(0x3000_0FFC, &[0xCC; 4]).unwrap();
        for nr in [
            SYS_QUERY_PERFORMANCE_COUNTER,
            SYS_QUERY_PERFORMANCE_FREQUENCY,
        ] {
            for ptr in [0, 0x2000_0000, 0x3000_0FFF] {
                set_last_error(9);
                assert_eq!(dispatch(nr, ptr, 0, 0, 0), 0);
                assert_eq!(get_last_error(), ERROR_NOACCESS);
            }
        }
        assert_eq!(pages.read_u64(0x2000_0000).unwrap(), 0xAAAA_AAAA_AAAA_AAAA);
        assert_eq!(pages.read_u32(0x3000_0FFC).unwrap(), 0xCCCC_CCCC);

        set_millisecond_clock(None);
        pages.write(0x3000_0000, &[0xBB; 8]).unwrap();
        set_last_error(10);
        assert_eq!(
            dispatch(SYS_QUERY_PERFORMANCE_COUNTER, 0x3000_0000, 0, 0, 0),
            0
        );
        assert_eq!(get_last_error(), ERROR_NOT_SUPPORTED);
        assert_eq!(pages.read_u64(0x3000_0000).unwrap(), 0xBBBB_BBBB_BBBB_BBBB);

        // Invalid pointer is still an access error when no clock exists.
        set_last_error(10);
        assert_eq!(
            dispatch(SYS_QUERY_PERFORMANCE_COUNTER, 0, 0, 0, 0),
            0
        );
        assert_eq!(get_last_error(), ERROR_NOACCESS);

        // Frequency is fixed and available without a clock source.
        set_last_error(10);
        assert_eq!(
            dispatch(SYS_QUERY_PERFORMANCE_FREQUENCY, 0x3000_0000, 0, 0, 0),
            1
        );
        assert_eq!(pages.read_u64(0x3000_0000).unwrap(), 1000);
        assert_eq!(get_last_error(), 10);

        set_last_error(77);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT, 0, 0, 0, 0), 0);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT_64, 0, 0, 0, 0), 0);
        assert_eq!(get_last_error(), 77);
        end();
    }

    #[test]
    fn millisecond_clock_persists_across_runs_until_explicitly_disabled() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();
        FAKE_MILLIS.store(500, Ordering::SeqCst);
        set_millisecond_clock(Some(incrementing_clock));

        begin(capture_sink, regions, pages);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT_64, 0, 0, 0, 0), 500);
        end();

        // Neither end() nor the next begin() clears the host clock.
        begin(capture_sink, regions, pages);
        assert_eq!(dispatch(SYS_GET_TICK_COUNT_64, 0, 0, 0, 0), 501);
        assert_eq!(FAKE_MILLIS.load(Ordering::SeqCst), 502);
        end();

        set_millisecond_clock(None);
        begin(capture_sink, regions, pages);
        pages.write(0x3000_0000, &[0xDD; 8]).unwrap();
        assert_eq!(dispatch(SYS_GET_TICK_COUNT_64, 0, 0, 0, 0), 0);
        assert_eq!(FAKE_MILLIS.load(Ordering::SeqCst), 502);
        assert_eq!(
            dispatch(SYS_QUERY_PERFORMANCE_COUNTER, 0x3000_0000, 0, 0, 0),
            0
        );
        assert_eq!(get_last_error(), ERROR_NOT_SUPPORTED);
        assert_eq!(pages.read_u64(0x3000_0000).unwrap(), 0xDDDD_DDDD_DDDD_DDDD);
        end();
    }

    #[test]
    fn console_query_helpers_support_only_output_handles_and_checked_writes() {
        let regions = regions();
        let (pages, _frames) = pages();

        pages.write_u32(0x3000_0000, 0xAAAA_AAAA).unwrap();
        assert_eq!(
            get_console_mode(
                &regions,
                &pages,
                STD_OUTPUT_HANDLE as u64,
                0x3000_0000,
            ),
            1
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), CONSOLE_OUTPUT_MODE);
        assert_eq!(CONSOLE_OUTPUT_MODE, 0x0003);

        // Unaligned DWORD writes are byte-addressed through PageMap.
        assert_eq!(
            get_console_mode(
                &regions,
                &pages,
                STD_ERROR_HANDLE as u64,
                0x3000_0001,
            ),
            1
        );
        assert_eq!(pages.read_u32(0x3000_0001).unwrap(), CONSOLE_OUTPUT_MODE);

        // A 4-byte mode pointer can cross two validated writable pages.
        let (wide_regions, wide_pages, _wide_frames) = writable_pages();
        assert_eq!(
            get_console_mode(
                &wide_regions,
                &wide_pages,
                STD_OUTPUT_HANDLE as u64,
                0x3000_0FFE,
            ),
            1
        );
        assert_eq!(
            wide_pages.read_u32(0x3000_0FFE).unwrap(),
            CONSOLE_OUTPUT_MODE
        );
        let mut before = [0u8; 2];
        wide_pages.read(0x3000_0FFC, &mut before).unwrap();
        assert_eq!(before, [0xCC; 2]);
        let mut after = [0u8; 2];
        wide_pages.read(0x3000_1002, &mut after).unwrap();
        assert_eq!(after, [0xCC; 2]);

        // stdin and unknown handles fail before touching a valid mode slot.
        for handle in [STD_INPUT_HANDLE as u64, 0, 0x1234] {
            pages.write_u32(0x3000_0000, 0xAAAA_AAAA).unwrap();
            assert_eq!(
                get_console_mode(&regions, &pages, handle, 0x3000_0000),
                ERR_BAD_HANDLE
            );
            assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0xAAAA_AAAA);
        }
        assert_eq!(
            get_console_mode(&regions, &pages, STD_INPUT_HANDLE as u64, 0),
            ERR_BAD_HANDLE
        );

        // Null, read-only, out-of-range and non-writable backing fail.
        for ptr in [0, 0x2000_0000, 0x3000_0FFE] {
            pages.write_u32(0x2000_0000, 0xAAAA_AAAA).unwrap();
            assert_eq!(
                get_console_mode(&regions, &pages, STD_OUTPUT_HANDLE as u64, ptr),
                ERR_FAULT
            );
            assert_eq!(pages.read_u32(0x2000_0000).unwrap(), 0xAAAA_AAAA);
        }
        let mut ro_regions = RegionTable::new();
        ro_regions
            .push(UserRegion::writable(
                UserRange::new(0x2000_0000, 0x2000_1000).unwrap(),
            ))
            .unwrap();
        let ro_frames = [Box::new(crate::test_support::TestFrame([0xCC; 4096]))];
        let mut ro_pages = PageMap::new();
        ro_pages
            .insert(0x2000_0000, ro_frames[0].0.as_ptr() as u64, false)
            .unwrap();
        ro_pages
            .write(0x2000_0000, &[0xAA, 0xBB, 0xCC, 0xDD])
            .unwrap();
        assert_eq!(
            get_console_mode(
                &ro_regions,
                &ro_pages,
                STD_OUTPUT_HANDLE as u64,
                0x2000_0000,
            ),
            ERR_FAULT
        );
        assert_eq!(ro_pages.read_u32(0x2000_0000).unwrap(), 0xDDCC_BBAA);

        assert_eq!(get_file_type(STD_OUTPUT_HANDLE as u64), FILE_TYPE_CHAR);
        assert_eq!(get_file_type(STD_ERROR_HANDLE as u64), FILE_TYPE_CHAR);
        assert_eq!(get_file_type(STD_INPUT_HANDLE as u64), FILE_TYPE_UNKNOWN);
        assert_eq!(get_file_type(0), FILE_TYPE_UNKNOWN);
        assert_eq!(get_file_type(0x1234), FILE_TYPE_UNKNOWN);
        assert_eq!(FILE_TYPE_CHAR, 2);
        assert_eq!(FILE_TYPE_UNKNOWN, 0);
    }

    #[test]
    fn console_query_syscalls_return_values_and_correct_win32_errors() {
        let _guard = state_guard();
        let regions = regions();
        let (pages, _frames) = pages();
        begin(capture_sink, regions, pages);

        set_last_error(111);
        pages.write_u32(0x3000_0000, 0xAAAA_AAAA).unwrap();
        assert_eq!(
            dispatch(
                SYS_GET_CONSOLE_MODE,
                STD_OUTPUT_HANDLE as u64,
                0x3000_0000,
                0,
                0,
            ),
            1
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), CONSOLE_OUTPUT_MODE);
        assert_eq!(get_last_error(), 111);

        pages.write_u32(0x3000_0000, 0xAAAA_AAAA).unwrap();
        assert_eq!(
            dispatch(
                SYS_GET_CONSOLE_MODE,
                STD_ERROR_HANDLE as u64,
                0x3000_0000,
                0,
                0,
            ),
            1
        );
        assert_eq!(pages.read_u32(0x3000_0000).unwrap(), CONSOLE_OUTPUT_MODE);
        assert_eq!(get_last_error(), 111);

        for handle in [STD_INPUT_HANDLE as u64, 0, 0x1234] {
            pages.write_u32(0x3000_0000, 0xAAAA_AAAA).unwrap();
            set_last_error(222);
            assert_eq!(
                dispatch(SYS_GET_CONSOLE_MODE, handle, 0x3000_0000, 0, 0),
                0
            );
            assert_eq!(pages.read_u32(0x3000_0000).unwrap(), 0xAAAA_AAAA);
            assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);
        }
        set_last_error(222);
        assert_eq!(
            dispatch(SYS_GET_CONSOLE_MODE, STD_INPUT_HANDLE as u64, 0, 0, 0),
            0
        );
        assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);

        pages.write(0x2000_0000, &[0xAA; 4]).unwrap();
        for ptr in [0, 0x2000_0000, 0x3000_0FFE] {
            set_last_error(222);
            assert_eq!(
                dispatch(
                    SYS_GET_CONSOLE_MODE,
                    STD_OUTPUT_HANDLE as u64,
                    ptr,
                    0,
                    0,
                ),
                0
            );
            assert_eq!(get_last_error(), ERROR_NOACCESS);
            assert_eq!(pages.read_u32(0x2000_0000).unwrap(), 0xAAAA_AAAA);
        }

        set_last_error(333);
        assert_eq!(
            dispatch(SYS_GET_FILE_TYPE, STD_OUTPUT_HANDLE as u64, 0, 0, 0),
            FILE_TYPE_CHAR as u64
        );
        assert_eq!(get_last_error(), 333);
        assert_eq!(
            dispatch(SYS_GET_FILE_TYPE, STD_ERROR_HANDLE as u64, 0, 0, 0),
            FILE_TYPE_CHAR as u64
        );
        assert_eq!(get_last_error(), 333);
        for handle in [STD_INPUT_HANDLE as u64, 0, 0x1234] {
            set_last_error(333);
            assert_eq!(
                dispatch(SYS_GET_FILE_TYPE, handle, 0, 0, 0),
                FILE_TYPE_UNKNOWN as u64
            );
            assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);
        }
        end();
    }
}
