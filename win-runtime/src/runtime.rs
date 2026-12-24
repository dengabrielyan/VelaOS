//! Per-process Win32 runtime state: arguments, environment, modules, guest
//! handles and the guest heap.

use crate::backend::{GuestBackend, HostFileStat};
use crate::catalog::{lookup_export, ApiFunction};
use crate::error::*;
use crate::utf::{utf16_len, utf8_to_utf16};

/// Page size of the guest heap window.
pub const PAGE_SIZE: u64 = 4096;
/// Base of the guest-only heap/argument virtual-address window.
///
/// This lies in the free gap between the thunk page and the default stack.
/// The host backend maps pages lazily; no host pointer is ever exposed.
pub const HEAP_BASE: u64 = 0x0000_7FFF_0002_0000;
/// Size of the guest-only heap window (896 KiB).
pub const HEAP_SIZE: u64 = 0x0000_0000_000E_0000;
/// Exclusive end of the guest heap window.
pub const HEAP_END: u64 = HEAP_BASE + HEAP_SIZE;

pub const MAX_COMMAND_LINE: usize = 2048;
pub const MAX_EXECUTABLE_PATH: usize = 260;
pub const MAX_ENVIRONMENT: usize = 4096;
pub const MAX_GUEST_HANDLES: usize = 32;
pub const MAX_ALLOC_BLOCKS: usize = 128;
pub const MAX_ARGUMENTS: usize = 32;
pub const PROCESS_HEAP_HANDLE: u64 = 0x0000_7FFE_0000_0100;

pub const MODULE_KERNEL32: u32 = 1 << 0;
pub const MODULE_KERNELBASE: u32 = 1 << 1;
pub const MODULE_UCRTBASE: u32 = 1 << 2;
pub const MODULE_MSVCRT: u32 = 1 << 3;
pub const MODULE_USER32: u32 = 1 << 4;
pub const MODULE_GDI32: u32 = 1 << 5;

const MODULE_BASE: u64 = 0x0000_7FFE_0001_0000;
const MODULE_STRIDE: u64 = 0x0000_0000_0001_0000;
const MODULE_COUNT: usize = 6;
const FILE_HANDLE_BASE: u64 = 0x0000_0000_0000_0100;
const FILE_PTR_BASE: u64 = 0x0000_7FFE_FF00_0000;

/// One environment key/value pair passed at launch.
#[derive(Clone, Copy, Debug)]
pub struct EnvironmentVar<'a> {
    pub name: &'a str,
    pub value: &'a str,
}

/// Launch arguments copied into [`Runtime`].
#[derive(Clone, Copy, Debug)]
pub struct LaunchParameters<'a> {
    pub executable_path: &'a str,
    pub command_line: &'a str,
    pub environment: &'a [EnvironmentVar<'a>],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuiltinModule {
    Kernel32 = 0,
    KernelBase = 1,
    UcrtBase = 2,
    Msvcrt = 3,
    User32 = 4,
    Gdi32 = 5,
}

#[derive(Clone, Copy)]
struct ModuleSlot {
    loaded: bool,
    refs: u16,
}

const EMPTY_MODULE: ModuleSlot = ModuleSlot {
    loaded: false,
    refs: 0,
};

#[derive(Clone, Copy)]
struct GuestHandle {
    value: u64,
    fd: u32,
    access: u32,
    position: u64,
}

const EMPTY_HANDLE: Option<GuestHandle> = None;

#[derive(Clone, Copy)]
struct AllocBlock {
    addr: u64,
    size: u64,
    capacity: u64,
    free: bool,
}

const EMPTY_BLOCK: AllocBlock = AllocBlock {
    addr: 0,
    size: 0,
    capacity: 0,
    free: true,
};

/// Mutable per-run runtime state.
pub struct Runtime {
    executable: [u8; MAX_EXECUTABLE_PATH],
    executable_len: usize,
    command_line: [u8; MAX_COMMAND_LINE],
    command_line_len: usize,
    environment: [u8; MAX_ENVIRONMENT],
    environment_len: usize,

    image_base: u64,
    modules: [ModuleSlot; MODULE_COUNT],

    handles: [Option<GuestHandle>; MAX_GUEST_HANDLES],
    next_handle: u64,

    blocks: [AllocBlock; MAX_ALLOC_BLOCKS],
    block_count: usize,
    heap_next: u64,
    heap_mapped_end: u64,

    command_line_a: u64,
    command_line_w: u64,
    environment_a: u64,
    environment_w: u64,

    arg_text: [u8; MAX_COMMAND_LINE],
    arg_text_len: usize,
    arg_offsets: [u16; MAX_ARGUMENTS],
    arg_lengths: [u16; MAX_ARGUMENTS],
    argc: u8,
    args_parsed: bool,
    crt_argc_ptr: u64,
    crt_argv_cell: u64,
    crt_wargv_cell: u64,
    crt_env_a: u64,
    crt_env_w: u64,
    crt_app_type: u32,

}

impl Runtime {
    /// Empty state; large backing arrays are zero-initialized.
    pub const fn new() -> Self {
        Self {
            executable: [0; MAX_EXECUTABLE_PATH],
            executable_len: 0,
            command_line: [0; MAX_COMMAND_LINE],
            command_line_len: 0,
            environment: [0; MAX_ENVIRONMENT],
            environment_len: 0,
            image_base: 0,
            modules: [EMPTY_MODULE; MODULE_COUNT],
            handles: [EMPTY_HANDLE; MAX_GUEST_HANDLES],
            next_handle: FILE_HANDLE_BASE,
            blocks: [EMPTY_BLOCK; MAX_ALLOC_BLOCKS],
            block_count: 0,
            heap_next: HEAP_BASE,
            heap_mapped_end: HEAP_BASE,
            command_line_a: 0,
            command_line_w: 0,
            environment_a: 0,
            environment_w: 0,
            arg_text: [0; MAX_COMMAND_LINE],
            arg_text_len: 0,
            arg_offsets: [0; MAX_ARGUMENTS],
            arg_lengths: [0; MAX_ARGUMENTS],
            argc: 0,
            args_parsed: false,
            crt_argc_ptr: 0,
            crt_argv_cell: 0,
            crt_wargv_cell: 0,
            crt_env_a: 0,
            crt_env_w: 0,
            crt_app_type: 0,
        }
    }

    /// Clear per-process state without touching static route registrations.
    pub fn reset(&mut self) {
        self.executable_len = 0;
        self.command_line_len = 0;
        self.environment_len = 0;
        self.image_base = 0;
        self.modules = [EMPTY_MODULE; MODULE_COUNT];
        // kernel32 is always present in a Windows process.
        self.modules[BuiltinModule::Kernel32 as usize] = ModuleSlot {
            loaded: true,
            refs: 1,
        };
        self.handles = [EMPTY_HANDLE; MAX_GUEST_HANDLES];
        self.next_handle = FILE_HANDLE_BASE;
        self.blocks = [EMPTY_BLOCK; MAX_ALLOC_BLOCKS];
        self.block_count = 0;
        self.heap_next = HEAP_BASE;
        self.heap_mapped_end = HEAP_BASE;
        self.command_line_a = 0;
        self.command_line_w = 0;
        self.environment_a = 0;
        self.environment_w = 0;
        self.arg_text_len = 0;
        self.argc = 0;
        self.args_parsed = false;
        self.crt_argc_ptr = 0;
        self.crt_argv_cell = 0;
        self.crt_wargv_cell = 0;
        self.crt_env_a = 0;
        self.crt_env_w = 0;
        self.crt_app_type = 0;
    }

    /// Set the guest image base returned by `GetModuleHandle(NULL)`.
    pub fn set_image_base(&mut self, image_base: u64) {
        self.image_base = image_base;
    }

    /// Set the guest image base (alias used by the kernel adapter).
    pub fn image_base(&self) -> u64 {
        self.image_base
    }

    /// Mark modules named by the PE import table as loaded.
    pub fn set_imported_modules(&mut self, mask: u32) {
        for bit in 0..MODULE_COUNT {
            if mask & (1 << bit) != 0 {
                self.modules[bit] = ModuleSlot {
                    loaded: true,
                    refs: 1,
                };
            }
        }
        self.modules[BuiltinModule::Kernel32 as usize].loaded = true;
        if self.modules[BuiltinModule::Kernel32 as usize].refs == 0 {
            self.modules[BuiltinModule::Kernel32 as usize].refs = 1;
        }
    }

    /// Copy launch arguments and environment into fixed per-process storage.
    pub fn configure(&mut self, parameters: LaunchParameters<'_>) -> WinResult<()> {
        if parameters.executable_path.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let executable = parameters.executable_path.as_bytes();
        if executable.len() + 1 > self.executable.len() {
            return Err(ERROR_FILENAME_EXCED_RANGE);
        }
        self.executable[..executable.len()].copy_from_slice(executable);
        self.executable_len = executable.len();

        let command_line = if parameters.command_line.is_empty() {
            parameters.executable_path
        } else {
            parameters.command_line
        };
        let line = command_line.as_bytes();
        if line.len() + 1 > self.command_line.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        self.command_line[..line.len()].copy_from_slice(line);
        self.command_line_len = line.len();

        self.environment_len = 0;
        for entry in parameters.environment {
            if entry.name.is_empty()
                || entry.name.as_bytes().contains(&b'=')
                || entry.name.as_bytes().contains(&0)
                || entry.value.as_bytes().contains(&0)
            {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let needed = entry.name.len() + 1 + entry.value.len() + 1;
            if self.environment_len + needed + 1 > self.environment.len() {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            let mut at = self.environment_len;
            self.environment[at..at + entry.name.len()].copy_from_slice(entry.name.as_bytes());
            at += entry.name.len();
            self.environment[at] = b'=';
            at += 1;
            self.environment[at..at + entry.value.len()]
                .copy_from_slice(entry.value.as_bytes());
            at += entry.value.len();
            self.environment[at] = 0;
            at += 1;
            self.environment_len = at;
        }

        if !self.parse_arguments() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(())
    }

    /// Executable path as copied at launch.
    pub fn executable_path(&self) -> &str {
        core::str::from_utf8(&self.executable[..self.executable_len]).unwrap_or("")
    }

    /// Full command line as copied at launch.
    pub fn command_line(&self) -> &str {
        core::str::from_utf8(&self.command_line[..self.command_line_len]).unwrap_or("")
    }

    /// Number of parsed CRT arguments.
    pub fn argc(&self) -> usize {
        self.argc as usize
    }

    /// One parsed argument, if present.
    pub fn argument(&self, index: usize) -> Option<&str> {
        if index >= self.argc as usize {
            return None;
        }
        let start = self.arg_offsets[index] as usize;
        let len = self.arg_lengths[index] as usize;
        core::str::from_utf8(self.arg_text.get(start..start + len)?).ok()
    }

    /// Look up an environment variable (ASCII case-insensitive name).
    pub fn environment_value(&self, name: &str) -> Option<&str> {
        let mut offset = 0usize;
        while offset < self.environment_len {
            let end = self.environment[offset..self.environment_len]
                .iter()
                .position(|&b| b == 0)?
                + offset;
            let entry = &self.environment[offset..end];
            if let Some(eq) = entry.iter().position(|&b| b == b'=') {
                if entry[..eq].eq_ignore_ascii_case(name.as_bytes()) {
                    return core::str::from_utf8(&entry[eq + 1..]).ok();
                }
            }
            offset = end + 1;
        }
        None
    }

    /// Iterate environment entries including the terminating NUL.
    pub fn environment_entries(&self) -> &[u8] {
        &self.environment[..self.environment_len]
    }

    /// Parse the command line into argument text separated by NULs.
    fn parse_arguments(&mut self) -> bool {
        let mut source = [0u8; MAX_COMMAND_LINE];
        let len = self.command_line_len;
        source[..len].copy_from_slice(&self.command_line[..len]);
        let input = &source[..len];
        let mut at = 0usize;
        self.arg_text_len = 0;
        self.argc = 0;
        while at < input.len() {
            while at < input.len() && (input[at] == b' ' || input[at] == b'\t') {
                at += 1;
            }
            if at >= input.len() {
                break;
            }
            if self.argc as usize >= MAX_ARGUMENTS {
                return false;
            }
            let start = self.arg_text_len;
            let mut quoted = false;
            while at < input.len() {
                let byte = input[at];
                if !quoted && (byte == b' ' || byte == b'\t') {
                    break;
                }
                if byte == b'"' {
                    quoted = !quoted;
                    at += 1;
                    continue;
                }
                if byte == b'\\' {
                    let mut count = 0usize;
                    while at < input.len() && input[at] == b'\\' {
                        count += 1;
                        at += 1;
                    }
                    if at < input.len() && input[at] == b'"' {
                        for _ in 0..(count / 2) {
                            if self.arg_text_len >= self.arg_text.len() {
                                return false;
                            }
                            self.arg_text[self.arg_text_len] = b'\\';
                            self.arg_text_len += 1;
                        }
                        if count % 2 == 1 {
                            if self.arg_text_len >= self.arg_text.len() {
                                return false;
                            }
                            self.arg_text[self.arg_text_len] = b'"';
                            self.arg_text_len += 1;
                            at += 1;
                        } else {
                            quoted = !quoted;
                            at += 1;
                        }
                    } else {
                        for _ in 0..count {
                            if self.arg_text_len >= self.arg_text.len() {
                                return false;
                            }
                            self.arg_text[self.arg_text_len] = b'\\';
                            self.arg_text_len += 1;
                        }
                    }
                    continue;
                }
                if self.arg_text_len >= self.arg_text.len() {
                    return false;
                }
                self.arg_text[self.arg_text_len] = byte;
                self.arg_text_len += 1;
                at += 1;
            }
            if quoted {
                return false;
            }
            let arg_len = self.arg_text_len - start;
            self.arg_offsets[self.argc as usize] = start as u16;
            self.arg_lengths[self.argc as usize] = arg_len as u16;
            self.argc += 1;
            if self.arg_text_len >= self.arg_text.len() {
                return false;
            }
            self.arg_text[self.arg_text_len] = 0;
            self.arg_text_len += 1;
        }
        self.args_parsed = true;
        true
    }

    // --- module helpers ---------------------------------------------------

    fn module_index(module: BuiltinModule) -> usize {
        module as usize
    }

    fn module_handle_value(index: usize) -> u64 {
        MODULE_BASE + index as u64 * MODULE_STRIDE
    }

    /// Builtin module handle for a DLL name, or `None`.
    pub fn module_handle_for_name(&self, name: &str) -> Option<u64> {
        let module = module_from_name(name)?;
        Some(Self::module_handle_value(Self::module_index(module)))
    }

    /// Canonical DLL name for one module handle.
    pub fn module_dll_name(handle: u64) -> Option<&'static str> {
        if handle < MODULE_BASE {
            return None;
        }
        let offset = handle - MODULE_BASE;
        if offset % MODULE_STRIDE != 0 {
            return None;
        }
        let index = (offset / MODULE_STRIDE) as usize;
        module_name(index)
    }

    fn module_index_for_handle(handle: u64) -> Option<usize> {
        if handle < MODULE_BASE {
            return None;
        }
        let offset = handle - MODULE_BASE;
        if offset % MODULE_STRIDE != 0 {
            return None;
        }
        let index = (offset / MODULE_STRIDE) as usize;
        (index < MODULE_COUNT).then_some(index)
    }

    /// Implicit/exe module handle rule (`NULL` selects the executable).
    pub fn module_handle(&self, requested: u64) -> WinResult<u64> {
        if requested == 0 {
            return Ok(self.image_base);
        }
        let index = Self::module_index_for_handle(requested).ok_or(ERROR_MOD_NOT_FOUND)?;
        if self.modules[index].loaded {
            Ok(requested)
        } else {
            Err(ERROR_MOD_NOT_FOUND)
        }
    }

    /// Resolve a module handle to its canonical DLL name.
    pub fn module_name_for_handle(&self, handle: u64) -> Option<&'static str> {
        let index = Self::module_index_for_handle(handle)?;
        if !self.modules[index].loaded {
            return None;
        }
        module_name(index)
    }

    /// Load (or increment the reference count of) a built-in module.
    pub fn load_module(&mut self, name: &str) -> WinResult<u64> {
        let module = module_from_name(name).ok_or(ERROR_MOD_NOT_FOUND)?;
        let index = Self::module_index(module);
        if !self.modules[index].loaded {
            self.modules[index].loaded = true;
            self.modules[index].refs = 0;
        }
        self.modules[index].refs = self.modules[index].refs.saturating_add(1);
        Ok(Self::module_handle_value(index))
    }

    /// Release one reference to a built-in module.
    pub fn free_module(&mut self, handle: u64) -> WinResult<()> {
        let index = Self::module_index_for_handle(handle).ok_or(ERROR_INVALID_HANDLE)?;
        if !self.modules[index].loaded {
            return Err(ERROR_INVALID_HANDLE);
        }
        if self.modules[index].refs > 0 {
            self.modules[index].refs -= 1;
        }
        Ok(())
    }

    /// Catalog lookup for `GetProcAddress` on one module handle.
    pub fn resolve_export(
        &mut self,
        backend: &mut dyn GuestBackend,
        module_handle: u64,
        name: &str,
    ) -> WinResult<u64> {
        let dll = self
            .module_name_for_handle(module_handle)
            .ok_or(ERROR_MOD_NOT_FOUND)?;
        if dll == "kernel32.dll" || dll == "kernelbase.dll" {
            if let Some(address) = backend.legacy_export_address(dll, name) {
                return Ok(address);
            }
        }
        let spec = lookup_export(dll, name).ok_or(ERROR_PROC_NOT_FOUND)?;
        let address = backend
            .export_address(spec.function)
            .unwrap_or_else(|| backend.api_thunk_address(spec.function.id()));
        if address == 0 {
            return Err(ERROR_PROC_NOT_FOUND);
        }
        Ok(address)
    }

    // --- guest memory / heap ---------------------------------------------

    fn ensure_heap_pages(
        &mut self,
        backend: &mut dyn GuestBackend,
        end: u64,
    ) -> WinResult<()> {
        if end > HEAP_END {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let aligned = align_up(end, PAGE_SIZE).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        while self.heap_mapped_end < aligned {
            backend.map_zeroed_pages(self.heap_mapped_end, PAGE_SIZE, true)?;
            self.heap_mapped_end += PAGE_SIZE;
        }
        Ok(())
    }

    fn zero_guest(
        &mut self,
        backend: &mut dyn GuestBackend,
        address: u64,
        len: u64,
    ) -> WinResult<()> {
        let zeros = [0u8; 64];
        let mut done = 0u64;
        while done < len {
            let chunk = core::cmp::min(zeros.len() as u64, len - done) as usize;
            backend.write(address + done, &zeros[..chunk])?;
            done += chunk as u64;
        }
        Ok(())
    }

    /// Allocate from the guest heap window.
    pub(crate) fn alloc_block(
        &mut self,
        backend: &mut dyn GuestBackend,
        requested: u64,
        alignment: u64,
        zero: bool,
    ) -> WinResult<u64> {
        let align = alignment.max(16).next_power_of_two();
        let size = requested.max(1);
        let capacity = align_up(size, align).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        for index in 0..self.block_count {
            let block = self.blocks[index];
            if block.free && block.capacity >= capacity {
                let addr = block.addr;
                self.blocks[index].size = size;
                self.blocks[index].free = false;
                if zero {
                    self.zero_guest(backend, addr, size)?;
                }
                return Ok(addr);
            }
        }
        if self.block_count >= MAX_ALLOC_BLOCKS {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let addr = align_up(self.heap_next, align).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let end = addr.checked_add(capacity).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if end > HEAP_END {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        self.ensure_heap_pages(backend, end)?;
        self.heap_next = end;
        self.blocks[self.block_count] = AllocBlock {
            addr,
            size,
            capacity,
            free: false,
        };
        self.block_count += 1;
        if zero {
            self.zero_guest(backend, addr, size)?;
        }
        Ok(addr)
    }

    /// Free one guest heap block. Freed pages remain mapped until run teardown.
    pub(crate) fn free_block(&mut self, address: u64) -> WinResult<()> {
        if address == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        for block in &mut self.blocks[..self.block_count] {
            if block.addr == address && !block.free {
                block.free = true;
                block.size = 0;
                return Ok(());
            }
        }
        Err(ERROR_INVALID_PARAMETER)
    }

    /// Byte size of a live guest heap block.
    pub(crate) fn block_size(&self, address: u64) -> Option<u64> {
        self.blocks[..self.block_count]
            .iter()
            .find(|block| block.addr == address && !block.free)
            .map(|block| block.size)
    }

    /// Resize a guest heap block, preserving old bytes and leaving the old
    /// block untouched on failure.
    pub(crate) fn realloc_block(
        &mut self,
        backend: &mut dyn GuestBackend,
        address: u64,
        new_size: u64,
        zero_new: bool,
    ) -> WinResult<u64> {
        let Some(index) = self.blocks[..self.block_count]
            .iter()
            .position(|block| block.addr == address && !block.free)
        else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        let old_size = self.blocks[index].size;
        let capacity = self.blocks[index].capacity;
        let requested = new_size.max(1);
        if requested <= capacity {
            if zero_new && requested > old_size {
                self.zero_guest(backend, address + old_size, requested - old_size)?;
            }
            self.blocks[index].size = requested;
            return Ok(address);
        }
        let new_address = self.alloc_block(backend, requested, 16, false)?;
        let copy_len = core::cmp::min(old_size, requested);
        let mut offset = 0u64;
        let mut buffer = [0u8; 256];
        while offset < copy_len {
            let chunk = core::cmp::min(buffer.len() as u64, copy_len - offset) as usize;
            backend.read(address + offset, &mut buffer[..chunk])?;
            backend.write(new_address + offset, &buffer[..chunk])?;
            offset += chunk as u64;
        }
        if zero_new && requested > copy_len {
            self.zero_guest(backend, new_address + copy_len, requested - copy_len)?;
        }
        self.blocks[index].free = true;
        self.blocks[index].size = 0;
        Ok(new_address)
    }

    /// Check that `[address, address + len)` lies in one live heap block.
    pub(crate) fn block_contains(&self, address: u64, len: u64) -> bool {
        let end = match address.checked_add(len) {
            Some(end) => end,
            None => return false,
        };
        self.blocks[..self.block_count].iter().any(|block| {
            !block.free && address >= block.addr && end <= block.addr + block.capacity
        })
    }

    // --- guest handles ----------------------------------------------------

    /// Open a guest file descriptor through the backend and add a Win32
    /// handle-table entry. No host pointer enters this table.
    pub(crate) fn open_file_handle(
        &mut self,
        backend: &mut dyn GuestBackend,
        path: &str,
        desired_access: u32,
        disposition: u32,
    ) -> WinResult<u64> {
        let fd = backend.open_guest_file(path, desired_access, disposition)?;
        let Some(slot) = self.handles.iter_mut().find(|entry| entry.is_none()) else {
            let _ = backend.close_guest_file(fd);
            return Err(ERROR_TOO_MANY_OPEN_FILES);
        };
        let value = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(4);
        *slot = Some(GuestHandle {
            value,
            fd,
            access: desired_access,
            position: 0,
        });
        Ok(value)
    }

    /// Find a live guest file handle.
    pub(crate) fn file_handle(&self, value: u64) -> Option<GuestFileRef> {
        self.handles
            .iter()
            .flatten()
            .find(|entry| entry.value == value)
            .map(|entry| GuestFileRef {
                fd: entry.fd,
                access: entry.access,
                position: entry.position,
            })
    }

    /// Update one guest file handle's position.
    pub(crate) fn set_file_position(&mut self, value: u64, position: u64) -> bool {
        for entry in self.handles.iter_mut().flatten() {
            if entry.value == value {
                entry.position = position;
                return true;
            }
        }
        false
    }

    /// Close and remove one guest file handle.
    pub(crate) fn close_file_handle(
        &mut self,
        backend: &mut dyn GuestBackend,
        value: u64,
    ) -> WinResult<()> {
        let Some(index) = self
            .handles
            .iter()
            .position(|entry| entry.is_some_and(|handle| handle.value == value))
        else {
            return Err(ERROR_INVALID_HANDLE);
        };
        let handle = self.handles[index].take().unwrap();
        backend.close_guest_file(handle.fd)
    }

    /// True when `value` names a live guest file handle.
    pub fn is_file_handle(&self, value: u64) -> bool {
        self.file_handle(value).is_some()
    }

    // --- guest string caches ---------------------------------------------

    pub(crate) fn command_line_a(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.command_line_a == 0 {
            let len = self.command_line_len;
            let block = self.alloc_block(backend, len as u64 + 1, 16, false)?;
            backend.write(block, &self.command_line[..len])?;
            backend.write(block + len as u64, &[0])?;
            self.command_line_a = block;
        }
        Ok(self.command_line_a)
    }

    pub(crate) fn command_line_w(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.command_line_w == 0 {
            let len = self.command_line_len;
            let units = utf16_len(&self.command_line[..len])?;
            let mut wide = [0u16; 1024];
            if units + 1 > wide.len() {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            utf8_to_utf16(&self.command_line[..len], &mut wide)?;
            wide[units] = 0;
            let block = self.alloc_block(backend, (units as u64 + 1) * 2, 16, false)?;
            for (index, unit) in wide[..=units].iter().enumerate() {
                backend.write(block + index as u64 * 2, &unit.to_le_bytes())?;
            }
            self.command_line_w = block;
        }
        Ok(self.command_line_w)
    }

    pub(crate) fn environment_block_a(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.environment_a == 0 {
            let len = self.environment_len;
            let block = self.alloc_block(backend, len as u64 + 1, 16, false)?;
            if len != 0 {
                backend.write(block, &self.environment[..len])?;
            }
            backend.write(block + len as u64, &[0])?;
            self.environment_a = block;
        }
        Ok(self.environment_a)
    }

    pub(crate) fn environment_block_w(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.environment_w == 0 {
            let len = self.environment_len;
            let (block, total_units) = self.materialize_environment_w(backend, len)?;
            let _ = total_units;
            self.environment_w = block;
        }
        Ok(self.environment_w)
    }

    fn materialize_environment_w(
        &mut self,
        backend: &mut dyn GuestBackend,
        len: usize,
    ) -> WinResult<(u64, usize)> {
        let units = utf16_len(&self.environment[..len])?;
        if units + 1 > 2048 {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        let mut offset = 0usize;
        // Convert entry-by-entry so an empty environment still yields the
        // required double NUL.
        let block = self.alloc_block(backend, (units as u64 + 1) * 2, 16, false)?;
        let mut unit_index = 0usize;
        let mut scratch = [0u16; 1024];
        while offset < len {
            let end = self.environment[offset..len]
                .iter()
                .position(|&b| b == 0)
                .map(|pos| offset + pos)
                .ok_or(ERROR_INVALID_PARAMETER)?;
            let count = utf8_to_utf16(&self.environment[offset..end], &mut scratch)?;
            for unit in &scratch[..count] {
                backend.write(block + unit_index as u64 * 2, &unit.to_le_bytes())?;
                unit_index += 1;
            }
            backend.write(block + unit_index as u64 * 2, &0u16.to_le_bytes())?;
            unit_index += 1;
            offset = end + 1;
        }
        backend.write(block + unit_index as u64 * 2, &0u16.to_le_bytes())?;
        unit_index += 1;
        Ok((block, unit_index))
    }

    pub(crate) fn cached_environment_a(&self) -> u64 {
        self.environment_a
    }

    pub(crate) fn cached_environment_w(&self) -> u64 {
        self.environment_w
    }

    // --- CRT argv/environment materialization ----------------------------

    fn write_pointer(
        &self,
        backend: &mut dyn GuestBackend,
        address: u64,
        value: u64,
    ) -> WinResult<()> {
        backend.write(address, &value.to_le_bytes())
    }

    pub(crate) fn ensure_crt_argc(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.crt_argc_ptr == 0 {
            let pointer = self.alloc_block(backend, 4, 16, false)?;
            backend.write(pointer, &(self.argc as u32).to_le_bytes())?;
            self.crt_argc_ptr = pointer;
        }
        Ok(self.crt_argc_ptr)
    }

    pub(crate) fn ensure_crt_argv_a(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.crt_argv_cell == 0 {
            let argc = self.argc as usize;
            let string_bytes: usize = (0..argc)
                .map(|index| self.arg_lengths[index] as usize + 1)
                .sum();
            let array_bytes = (argc + 1) * 8;
            let block = self.alloc_block(
                backend,
                (array_bytes + string_bytes) as u64,
                16,
                false,
            )?;
            let strings_base = block + array_bytes as u64;
            let mut cursor = strings_base;
            for index in 0..argc {
                let start = self.arg_offsets[index] as usize;
                let len = self.arg_lengths[index] as usize;
                self.write_pointer(backend, block + index as u64 * 8, cursor)?;
                backend.write(cursor, &self.arg_text[start..start + len])?;
                backend.write(cursor + len as u64, &[0])?;
                cursor += len as u64 + 1;
            }
            self.write_pointer(backend, block + argc as u64 * 8, 0)?;
            let cell = self.alloc_block(backend, 8, 16, false)?;
            self.write_pointer(backend, cell, block)?;
            self.crt_argv_cell = cell;
        }
        Ok(self.crt_argv_cell)
    }

    pub(crate) fn ensure_crt_argv_w(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.crt_wargv_cell == 0 {
            let argc = self.argc as usize;
            let mut units_total = 0usize;
            for index in 0..argc {
                let start = self.arg_offsets[index] as usize;
                let len = self.arg_lengths[index] as usize;
                units_total += utf16_len(&self.arg_text[start..start + len])? + 1;
            }
            let array_bytes = (argc + 1) * 8;
            let block = self.alloc_block(
                backend,
                (array_bytes + units_total * 2) as u64,
                16,
                false,
            )?;
            let strings_base = block + array_bytes as u64;
            let mut cursor = strings_base;
            let mut wide = [0u16; 512];
            for index in 0..argc {
                let start = self.arg_offsets[index] as usize;
                let len = self.arg_lengths[index] as usize;
                let count = utf8_to_utf16(&self.arg_text[start..start + len], &mut wide)?;
                if count + 1 > wide.len() {
                    return Err(ERROR_INSUFFICIENT_BUFFER);
                }
                wide[count] = 0;
                self.write_pointer(backend, block + index as u64 * 8, cursor)?;
                for unit in &wide[..=count] {
                    backend.write(cursor, &unit.to_le_bytes())?;
                    cursor += 2;
                }
            }
            self.write_pointer(backend, block + argc as u64 * 8, 0)?;
            let cell = self.alloc_block(backend, 8, 16, false)?;
            self.write_pointer(backend, cell, block)?;
            self.crt_wargv_cell = cell;
        }
        Ok(self.crt_wargv_cell)
    }

    pub(crate) fn ensure_crt_env_a(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.crt_env_a == 0 {
            let mut entries = 0usize;
            let mut offset = 0usize;
            while offset < self.environment_len {
                let end = self.environment[offset..self.environment_len]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| p + offset)
                    .ok_or(ERROR_INVALID_PARAMETER)?;
                entries += 1;
                offset = end + 1;
            }
            let array_bytes = (entries + 1) * 8;
            let block = self.alloc_block(
                backend,
                (array_bytes + self.environment_len) as u64,
                16,
                false,
            )?;
            let strings = block + array_bytes as u64;
            if self.environment_len != 0 {
                backend.write(strings, &self.environment[..self.environment_len])?;
            }
            let mut index = 0usize;
            let mut offset = 0usize;
            while offset < self.environment_len {
                self.write_pointer(
                    backend,
                    block + index as u64 * 8,
                    strings + offset as u64,
                )?;
                let end = self.environment[offset..self.environment_len]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| p + offset)
                    .ok_or(ERROR_INVALID_PARAMETER)?;
                offset = end + 1;
                index += 1;
            }
            self.write_pointer(backend, block + index as u64 * 8, 0)?;
            self.crt_env_a = block;
        }
        Ok(self.crt_env_a)
    }

    pub(crate) fn ensure_crt_env_w(
        &mut self,
        backend: &mut dyn GuestBackend,
    ) -> WinResult<u64> {
        if self.crt_env_w == 0 {
            let count = self.environment_entry_count()?;
            let units = utf16_len(&self.environment[..self.environment_len])?;
            let array_bytes = (count + 1) * 8;
            let block = self.alloc_block(
                backend,
                (array_bytes + units * 2) as u64,
                16,
                false,
            )?;
            let strings = block + array_bytes as u64;
            let mut cursor = strings;
            let mut offset = 0usize;
            let mut index = 0usize;
            let mut wide = [0u16; 1024];
            while offset < self.environment_len {
                let end = self.environment[offset..self.environment_len]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| p + offset)
                    .ok_or(ERROR_INVALID_PARAMETER)?;
                let converted =
                    utf8_to_utf16(&self.environment[offset..end], &mut wide)?;
                self.write_pointer(backend, block + index as u64 * 8, cursor)?;
                for unit in &wide[..converted] {
                    backend.write(cursor, &unit.to_le_bytes())?;
                    cursor += 2;
                }
                backend.write(cursor, &0u16.to_le_bytes())?;
                cursor += 2;
                index += 1;
                offset = end + 1;
            }
            self.write_pointer(backend, block + index as u64 * 8, 0)?;
            self.crt_env_w = block;
        }
        Ok(self.crt_env_w)
    }

    fn environment_entry_count(&self) -> WinResult<usize> {
        let mut entries = 0usize;
        let mut offset = 0usize;
        while offset < self.environment_len {
            let end = self.environment[offset..self.environment_len]
                .iter()
                .position(|&b| b == 0)
                .map(|p| p + offset)
                .ok_or(ERROR_INVALID_PARAMETER)?;
            entries += 1;
            offset = end + 1;
        }
        Ok(entries)
    }

    pub(crate) fn set_crt_app_type(&mut self, value: u32) {
        self.crt_app_type = value;
    }
}

/// Snapshot of an open guest file handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GuestFileRef {
    pub fd: u32,
    pub access: u32,
    pub position: u64,
}

/// CRT `FILE*` synthetic console object selector.
pub(crate) fn crt_file_stream(pointer: u64) -> Option<crate::backend::ConsoleStream> {
    match pointer.wrapping_sub(FILE_PTR_BASE) {
        0 => None,
        0x100 => Some(crate::backend::ConsoleStream::Output),
        0x200 => Some(crate::backend::ConsoleStream::Error),
        _ => None,
    }
}

/// Convert stream index (0/1/2) to synthetic `FILE*`.
pub(crate) fn crt_file_pointer(index: u64) -> Option<u64> {
    if index <= 2 {
        Some(FILE_PTR_BASE + index * 0x100)
    } else {
        None
    }
}

/// Builtin module name for a DLL/path basename.
pub(crate) fn module_from_name(name: &str) -> Option<BuiltinModule> {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim_end_matches('\0');
    let stem = base
        .strip_suffix(".dll")
        .or_else(|| base.strip_suffix(".DLL"))
        .unwrap_or(base);
    if stem.eq_ignore_ascii_case("kernel32") {
        Some(BuiltinModule::Kernel32)
    } else if stem.eq_ignore_ascii_case("kernelbase") {
        Some(BuiltinModule::KernelBase)
    } else if stem.eq_ignore_ascii_case("ucrtbase") {
        Some(BuiltinModule::UcrtBase)
    } else if stem.eq_ignore_ascii_case("msvcrt") {
        Some(BuiltinModule::Msvcrt)
    } else if stem.eq_ignore_ascii_case("user32") {
        Some(BuiltinModule::User32)
    } else if stem.eq_ignore_ascii_case("gdi32") {
        Some(BuiltinModule::Gdi32)
    } else {
        None
    }
}

/// Import-module mask helper used by `pe_map`.
pub fn module_mask_for_dll(dll: &[u8]) -> u32 {
    let name = core::str::from_utf8(dll).unwrap_or("");
    if name.len() >= 15 && name.as_bytes()[..15].eq_ignore_ascii_case(b"api-ms-win-crt-") {
        return MODULE_UCRTBASE;
    }
    match module_from_name(name) {
        Some(BuiltinModule::Kernel32) => MODULE_KERNEL32,
        Some(BuiltinModule::KernelBase) => MODULE_KERNELBASE,
        Some(BuiltinModule::UcrtBase) => MODULE_UCRTBASE,
        Some(BuiltinModule::Msvcrt) => MODULE_MSVCRT,
        Some(BuiltinModule::User32) => MODULE_USER32,
        Some(BuiltinModule::Gdi32) => MODULE_GDI32,
        None => 0,
    }
}

fn module_name(index: usize) -> Option<&'static str> {
    match index {
        0 => Some("kernel32.dll"),
        1 => Some("kernelbase.dll"),
        2 => Some("ucrtbase.dll"),
        3 => Some("msvcrt.dll"),
        4 => Some("user32.dll"),
        5 => Some("gdi32.dll"),
        _ => None,
    }
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    let mask = alignment.checked_sub(1)?;
    value.checked_add(mask).map(|v| v & !mask)
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

/// Return the selected built-in module's canonical DLL name.
pub fn builtin_dll_name(function: ApiFunction) -> Option<&'static str> {
    crate::catalog::API_SPECS
        .get(function.id() as usize)
        .and_then(|spec| spec.dlls.first().copied())
}

/// Host file stat alias so downstream integration does not import backend
/// module paths directly.
pub type FileStat = HostFileStat;
