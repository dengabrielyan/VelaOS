//! Handler implementations for every entry in `catalog::API_SPECS`.

use crate::backend::{GuestBackend, HostFileStat};
use crate::call::{arg, CallContext};
use crate::catalog::ApiFunction;
use crate::error::*;
use crate::runtime::{
    crt_file_pointer, crt_file_stream, Runtime, HEAP_END, PROCESS_HEAP_HANDLE,
};
use crate::utf::{utf16_len, utf16_to_utf8, utf8_to_utf16};
use crate::window::{dispatch_window_call, WindowCall};

pub(crate) struct Outcome {
    pub value: u64,
    pub error: u32,
    pub exit_code: Option<u32>,
}

impl Outcome {
    fn ok(value: u64) -> Self {
        Self {
            value,
            error: 0,
            exit_code: None,
        }
    }
}

fn failure_value(function: ApiFunction) -> u64 {
    match function {
        ApiFunction::CreateFileA
        | ApiFunction::CreateFileW
        | ApiFunction::HeapSize => u64::MAX,
        ApiFunction::GetFileSize
        | ApiFunction::SetFilePointer
        | ApiFunction::GetFileAttributesA
        | ApiFunction::GetFileAttributesW => INVALID_FILE_SIZE as u64,
        _ => 0,
    }
}

fn classify(function: ApiFunction, result: WinResult<u64>) -> Outcome {
    match result {
        Ok(value) => Outcome::ok(value),
        Err(error) => Outcome {
            value: failure_value(function),
            error,
            exit_code: None,
        },
    }
}

pub(crate) fn dispatch(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> Outcome {
    match function {
        ApiFunction::CrtExit => {
            let code = context.args[0] as u32;
            return Outcome {
                value: 0,
                error: 0,
                exit_code: Some(code),
            };
        }
        ApiFunction::CrtAbort => {
            return Outcome {
                value: 0,
                error: 0,
                exit_code: Some(3),
            };
        }
        _ => {}
    }
    let result: WinResult<u64> = (|| {
    if function.is_window_gateway() {
        let call = WindowCall {
            function,
            args: context.args,
            user_rsp: context.user_rsp,
        };
        return dispatch_window_call(function, &call, backend);
    }
    match function {
        // --- arguments / environment / modules -------------------------
        ApiFunction::GetCommandLineA => {
            runtime.command_line_a(backend).map(|ptr| ptr)
        }
        ApiFunction::GetCommandLineW => {
            runtime.command_line_w(backend).map(|ptr| ptr)
        }
        ApiFunction::GetEnvironmentStringsA => {
            runtime.environment_block_a(backend).map(|ptr| ptr)
        }
        ApiFunction::GetEnvironmentStringsW => {
            runtime.environment_block_w(backend).map(|ptr| ptr)
        }
        ApiFunction::FreeEnvironmentStringsA => {
            Ok((context.args[0] != 0
                && context.args[0] == runtime.cached_environment_a()) as u64)
        }
        ApiFunction::FreeEnvironmentStringsW => {
            Ok((context.args[0] != 0
                && context.args[0] == runtime.cached_environment_w()) as u64)
        }
        ApiFunction::GetEnvironmentVariableA => {
            api_get_environment_variable(function, context, runtime, backend)
        }
        ApiFunction::GetEnvironmentVariableW => {
            api_get_environment_variable(function, context, runtime, backend)
        }
        ApiFunction::GetCurrentDirectoryA | ApiFunction::GetCurrentDirectoryW => {
            api_get_current_directory(function, context, backend)
        }
        ApiFunction::GetModuleFileNameA | ApiFunction::GetModuleFileNameW => {
            api_get_module_file_name(function, context, runtime, backend)
        }
        ApiFunction::GetModuleHandleA | ApiFunction::GetModuleHandleW => {
            api_get_module_handle(function, context, runtime, backend)
        }
        ApiFunction::LoadLibraryA | ApiFunction::LoadLibraryW => {
            api_load_library(function, context, runtime, backend)
        }
        ApiFunction::FreeLibrary => {
            let handle = context.args[0];
            runtime.free_module(handle)?;
            Ok(1)
        }
        ApiFunction::GetProcAddress => api_get_proc_address(context, runtime, backend),
        ApiFunction::GetStartupInfoA | ApiFunction::GetStartupInfoW => {
            api_get_startup_info(context, backend)
        }
        ApiFunction::GetCurrentProcess => Ok(u64::MAX),
        ApiFunction::GetCurrentProcessId | ApiFunction::GetCurrentThreadId => Ok(1),
        ApiFunction::GetCurrentThread => Ok(u64::MAX - 1),
        ApiFunction::GetSystemInfo | ApiFunction::GetNativeSystemInfo => {
            api_get_system_info(context, backend)
        }
        ApiFunction::GetOEMCP | ApiFunction::GetACP => Ok(65001),
        ApiFunction::GetConsoleCP | ApiFunction::GetConsoleOutputCP => Ok(CP_UTF8 as u64),
        ApiFunction::SetConsoleCP | ApiFunction::SetConsoleOutputCP => {
            if context.args[0] as u32 == CP_UTF8 {
                Ok(1)
            } else {
                Err(ERROR_INVALID_PARAMETER)
            }
        }
        ApiFunction::MultiByteToWideChar => {
            api_multi_byte_to_wide_char(context, runtime, backend)
        }
        ApiFunction::WideCharToMultiByte => {
            api_wide_char_to_multi_byte(context, runtime, backend)
        }

        // --- files ------------------------------------------------------
        ApiFunction::CreateFileA | ApiFunction::CreateFileW => {
            api_create_file(function, context, runtime, backend)
        }
        ApiFunction::ReadFile => api_read_file(context, runtime, backend),
        ApiFunction::CloseHandle => {
            runtime.close_file_handle(backend, context.args[0])?;
            Ok(1)
        }
        ApiFunction::SetFilePointer => api_set_file_pointer(context, runtime, backend),
        ApiFunction::SetFilePointerEx => api_set_file_pointer_ex(context, runtime, backend),
        ApiFunction::GetFileSize => api_get_file_size(context, runtime, backend),
        ApiFunction::GetFileSizeEx => api_get_file_size_ex(context, runtime, backend),
        ApiFunction::GetFileAttributesA | ApiFunction::GetFileAttributesW => {
            api_get_file_attributes(function, context, backend)
        }
        ApiFunction::GetFileAttributesExA | ApiFunction::GetFileAttributesExW => {
            api_get_file_attributes_ex(function, context, backend)
        }
        ApiFunction::GetTempPathA | ApiFunction::GetTempPathW => {
            api_get_temp_path(function, context, runtime, backend)
        }
        ApiFunction::ExpandEnvironmentStringsA | ApiFunction::ExpandEnvironmentStringsW => {
            api_expand_environment_strings(function, context, runtime, backend)
        }
        ApiFunction::FlushFileBuffers => {
            if runtime.is_file_handle(context.args[0]) {
                Ok(1)
            } else {
                Err(ERROR_INVALID_HANDLE)
            }
        }

        // --- guest heap / virtual memory -------------------------------
        ApiFunction::GetProcessHeap => Ok(PROCESS_HEAP_HANDLE),
        ApiFunction::HeapAlloc => api_heap_alloc(context, runtime, backend),
        ApiFunction::HeapReAlloc => api_heap_realloc(context, runtime, backend),
        ApiFunction::HeapFree => api_heap_free(context, runtime),
        ApiFunction::HeapSize => api_heap_size(context, runtime),
        ApiFunction::LocalAlloc | ApiFunction::GlobalAlloc => {
            api_local_global_alloc(function, context, runtime, backend)
        }
        ApiFunction::LocalFree | ApiFunction::GlobalFree => {
            let ptr = context.args[0];
            if ptr == 0 {
                Ok(0)
            } else {
                runtime.free_block(ptr)?;
                Ok(0)
            }
        }
        ApiFunction::VirtualAlloc => api_virtual_alloc(context, runtime, backend),
        ApiFunction::VirtualFree => api_virtual_free(context, runtime),
        ApiFunction::VirtualProtect => api_virtual_protect(context, runtime, backend),

        // --- CRT memory/string/startup ---------------------------------
        ApiFunction::CrtMalloc => api_crt_malloc(context, runtime, backend),
        ApiFunction::CrtCalloc => api_crt_calloc(context, runtime, backend),
        ApiFunction::CrtRealloc => api_crt_realloc(context, runtime, backend),
        ApiFunction::CrtFree => {
            let ptr = context.args[0];
            if ptr != 0 {
                runtime.free_block(ptr)?;
            }
            Ok(0)
        }
        ApiFunction::CrtMemcpy => api_crt_memcpy(context, backend, false),
        ApiFunction::CrtMemmove => api_crt_memcpy(context, backend, true),
        ApiFunction::CrtMemset => api_crt_memset(context, backend),
        ApiFunction::CrtMemcmp => api_crt_memcmp(context, backend),
        ApiFunction::CrtStrlen => api_crt_strlen(context, backend),
        ApiFunction::CrtStrcmp => api_crt_strcmp(context, backend, false),
        ApiFunction::CrtStrncmp => api_crt_strncmp(context, backend),
        ApiFunction::CrtStrchr => api_crt_strchr(context, backend),
        ApiFunction::CrtStrcspn => api_crt_strcspn(context, backend),
        ApiFunction::CrtStrdup => api_crt_strdup(context, runtime, backend, false),
        ApiFunction::CrtWcslen => api_crt_wcslen(context, backend),
        ApiFunction::CrtWcscmp => api_crt_wcscmp(context, backend, false),
        ApiFunction::CrtWcsicmp => api_crt_wcscmp(context, backend, true),
        ApiFunction::CrtWcsdup => api_crt_strdup(context, runtime, backend, true),
        ApiFunction::CrtIobFunc => {
            crt_file_pointer(context.args[0] & 0xFFFF_FFFF)
                .ok_or(ERROR_INVALID_PARAMETER)
        }
        ApiFunction::CrtFwrite => api_crt_fwrite(context, backend),
        ApiFunction::CrtPArgc => runtime.ensure_crt_argc(backend),
        ApiFunction::CrtPArgv => runtime.ensure_crt_argv_a(backend),
        ApiFunction::CrtPWargv => runtime.ensure_crt_argv_w(backend),
        ApiFunction::CrtInitialEnvA => runtime.ensure_crt_env_a(backend),
        ApiFunction::CrtInitialEnvW => runtime.ensure_crt_env_w(backend),
        ApiFunction::CrtConfigureArgvA => {
            match runtime.ensure_crt_argv_a(backend) {
                Ok(_) => Ok(0),
                Err(_) => Ok(12),
            }
        }
        ApiFunction::CrtInitializeEnvA => match runtime.ensure_crt_env_a(backend) {
            Ok(_) => Ok(0),
            Err(_) => Ok(12),
        },
        ApiFunction::CrtConfigureArgvW => {
            match runtime.ensure_crt_argv_w(backend) {
                Ok(_) => Ok(0),
                Err(_) => Ok(12),
            }
        }
        ApiFunction::CrtInitializeEnvW => match runtime.ensure_crt_env_w(backend) {
            Ok(_) => Ok(0),
            Err(_) => Ok(12),
        },
        ApiFunction::CrtGetenv => api_crt_getenv(context, runtime, backend),
        ApiFunction::CrtSetAppType => {
            runtime.set_crt_app_type(context.args[0] as u32);
            Ok(0)
        }
        ApiFunction::CrtWcschr => api_crt_wcschr(context, backend, false),
        ApiFunction::CrtWcsrchr => api_crt_wcschr(context, backend, true),
        ApiFunction::CrtWcscpy => api_crt_wcscpy(context, backend),
        ApiFunction::CrtWcscat => api_crt_wcscat(context, backend),
        ApiFunction::CrtWcsncmp => api_crt_wcsncmp(context, backend, false),
        ApiFunction::CrtWcsnicmp => api_crt_wcsncmp(context, backend, true),
        ApiFunction::CrtStrcpy => api_crt_strcpy(context, backend),
        ApiFunction::CrtStrcat => api_crt_strcat(context, backend),
        ApiFunction::CrtStrrchr => api_crt_strrchr(context, backend),
        ApiFunction::CrtStrstr => api_crt_strstr(context, backend),
        ApiFunction::CrtWcsncpy => api_crt_wcsncpy(context, backend),

        // --- classic kernel32 string helpers ---------------------------
        ApiFunction::IsBadStringPtrA | ApiFunction::IsBadStringPtrW => {
            api_is_bad_string_ptr(function, context, backend)
        }
        ApiFunction::LstrcmpA
        | ApiFunction::LstrcmpW
        | ApiFunction::LstrcmpiA
        | ApiFunction::LstrcmpiW => api_lstrcmp(function, context, backend),

        _ => Err(ERROR_CALL_NOT_IMPLEMENTED),
    }
    })();
    classify(function, result)
}

// ---------------------------------------------------------------------------
// Generic guest string helpers
// ---------------------------------------------------------------------------

fn read_cstr_a(
    backend: &mut dyn GuestBackend,
    pointer: u64,
    out: &mut [u8],
) -> WinResult<usize> {
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    for (index, slot) in out.iter_mut().enumerate() {
        let mut byte = 0u8;
        backend.read(pointer + index as u64, core::slice::from_mut(&mut byte))?;
        if byte == 0 {
            return Ok(index);
        }
        *slot = byte;
    }
    let mut extra = 0u8;
    backend.read(
        pointer + out.len() as u64,
        core::slice::from_mut(&mut extra),
    )?;
    if extra == 0 {
        Ok(out.len())
    } else {
        Err(ERROR_FILENAME_EXCED_RANGE)
    }
}

fn read_cstr_w(
    backend: &mut dyn GuestBackend,
    pointer: u64,
    out: &mut [u16],
) -> WinResult<usize> {
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    for (index, slot) in out.iter_mut().enumerate() {
        let mut bytes = [0u8; 2];
        backend.read(pointer + index as u64 * 2, &mut bytes)?;
        let unit = u16::from_le_bytes(bytes);
        if unit == 0 {
            return Ok(index);
        }
        *slot = unit;
    }
    let mut bytes = [0u8; 2];
    backend.read(pointer + out.len() as u64 * 2, &mut bytes)?;
    if u16::from_le_bytes(bytes) == 0 {
        Ok(out.len())
    } else {
        Err(ERROR_FILENAME_EXCED_RANGE)
    }
}

#[inline(never)]
fn read_path_utf8(
    function: ApiFunction,
    pointer: u64,
    backend: &mut dyn GuestBackend,
) -> WinResult<([u8; 1040], usize)> {
    let mut utf8 = [0u8; 1040];
    let len = match function {
        ApiFunction::CreateFileA
        | ApiFunction::GetModuleHandleA
        | ApiFunction::LoadLibraryA
        | ApiFunction::GetFileAttributesA
        | ApiFunction::GetFileAttributesExA
        | ApiFunction::GetEnvironmentVariableA
        | ApiFunction::CrtGetenv => {
            let mut bytes = [0u8; 260];
            let len = read_cstr_a(backend, pointer, &mut bytes)?;
            utf8[..len].copy_from_slice(&bytes[..len]);
            len
        }
        _ => {
            let mut wide = [0u16; 260];
            let units = read_cstr_w(backend, pointer, &mut wide)?;
            utf16_to_utf8(&wide[..units], &mut utf8)?
        }
    };
    Ok((utf8, len))
}

#[inline(never)]
fn path_from(function: ApiFunction, pointer: u64, backend: &mut dyn GuestBackend) -> WinResult<PathBuf> {
    let (bytes, len) = read_path_utf8(function, pointer, backend)?;
    core::str::from_utf8(&bytes[..len]).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?;
    Ok(PathBuf { bytes, len })
}

struct PathBuf {
    bytes: [u8; 1040],
    len: usize,
}

impl PathBuf {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

fn write_u32_if(
    backend: &mut dyn GuestBackend,
    pointer: u64,
    value: u32,
) -> WinResult<()> {
    if pointer != 0 {
        backend.validate_write(pointer, 4)?;
        backend.write(pointer, &value.to_le_bytes())?;
    }
    Ok(())
}

fn write_u64_if(
    backend: &mut dyn GuestBackend,
    pointer: u64,
    value: u64,
) -> WinResult<()> {
    if pointer != 0 {
        backend.validate_write(pointer, 8)?;
        backend.write(pointer, &value.to_le_bytes())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Arguments, environment, modules and system information
// ---------------------------------------------------------------------------

#[inline(never)]
fn api_get_environment_variable(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let (name_bytes, name_len) = read_path_utf8(
        function,
        context.args[0],
        backend,
    )?;
    let name = core::str::from_utf8(&name_bytes[..name_len])
        .map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?;
    let value = runtime
        .environment_value(name)
        .ok_or(ERROR_ENVVAR_NOT_FOUND)?;
    let buffer = context.args[1];
    let size = context.args[2] as u32;
    if function == ApiFunction::GetEnvironmentVariableA {
        let required = value.len() as u32 + 1;
        if buffer == 0 || size == 0 {
            return Ok(required as u64);
        }
        if size < required {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        backend.validate_write(buffer, size as u64)?;
        backend.write(buffer, value.as_bytes())?;
        backend.write(buffer + value.len() as u64, &[0])?;
        Ok(value.len() as u64)
    } else {
        let mut wide = [0u16; 520];
        let units = utf8_to_utf16(value.as_bytes(), &mut wide)?;
        if units + 1 > wide.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        let required = units as u32 + 1;
        if buffer == 0 || size == 0 {
            return Ok(required as u64);
        }
        if size < required {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        backend.validate_write(buffer, size as u64 * 2)?;
        for (index, unit) in wide[..=units].iter().enumerate() {
            let unit = if index == units { 0 } else { *unit };
            backend.write(buffer + index as u64 * 2, &unit.to_le_bytes())?;
        }
        Ok(units as u64)
    }
}

#[inline(never)]
fn api_get_current_directory(
    function: ApiFunction,
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let mut utf8 = [0u8; 520];
    let len = backend.current_directory(&mut utf8)?;
    if len > utf8.len() {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let text = core::str::from_utf8(&utf8[..len]).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?;
    let buffer = context.args[1];
    let size = context.args[0] as u32;
    if function == ApiFunction::GetCurrentDirectoryA {
        let required = len as u32 + 1;
        if buffer == 0 || size == 0 {
            return Ok(required as u64);
        }
        if size < required {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        backend.validate_write(buffer, size as u64)?;
        backend.write(buffer, text.as_bytes())?;
        backend.write(buffer + len as u64, &[0])?;
        Ok(len as u64)
    } else {
        let mut wide = [0u16; 520];
        let units = utf8_to_utf16(text.as_bytes(), &mut wide)?;
        if units + 1 > wide.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        let required = units as u32 + 1;
        if buffer == 0 || size == 0 {
            return Ok(required as u64);
        }
        if size < required {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        backend.validate_write(buffer, size as u64 * 2)?;
        for index in 0..=units {
            let unit = if index == units { 0 } else { wide[index] };
            backend.write(buffer + index as u64 * 2, &unit.to_le_bytes())?;
        }
        Ok(units as u64)
    }
}

fn first_environment_value<'a>(
    runtime: &'a Runtime,
    names: &[&str],
) -> Option<&'a str> {
    for name in names {
        if let Some(value) = runtime.environment_value(name) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn temp_path_bytes(
    runtime: &Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<([u8; 520], usize)> {
    let mut path = [0u8; 520];
    let len = if let Some(value) =
        first_environment_value(runtime, &["TMP", "TEMP", "USERPROFILE"])
    {
        let bytes = value.as_bytes();
        if bytes.len() >= path.len() {
            return Err(ERROR_FILENAME_EXCED_RANGE);
        }
        path[..bytes.len()].copy_from_slice(bytes);
        bytes.len()
    } else {
        let len = backend.current_directory(&mut path)?;
        if len > path.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        if len == 0 {
            return Err(ERROR_ENVVAR_NOT_FOUND);
        }
        len
    };
    let mut len = len;
    let last = path[len - 1];
    if last != b'\\' && last != b'/' {
        if len >= path.len() {
            return Err(ERROR_FILENAME_EXCED_RANGE);
        }
        path[len] = b'\\';
        len += 1;
    }
    Ok((path, len))
}

/// `GetTempPathA/W`: TMP, TEMP, USERPROFILE, then the host current directory.
///
/// The returned length follows Win32: on success it excludes the terminating
/// NUL; when the buffer is too small it reports the required size including
/// the terminator and does not touch guest memory.
#[inline(never)]
fn api_get_temp_path(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let (path, len) = temp_path_bytes(runtime, backend)?;
    let buffer = context.args[1];
    let capacity = context.args[0] as u32 as usize;
    if function == ApiFunction::GetTempPathA {
        let required = len + 1;
        if capacity < required {
            return Ok(required as u64);
        }
        if buffer == 0 {
            return Err(ERROR_NOACCESS);
        }
        backend.validate_write(buffer, required as u64)?;
        backend.write(buffer, &path[..len])?;
        backend.write(buffer + len as u64, &[0])?;
        Ok(len as u64)
    } else {
        let mut wide = [0u16; 520];
        let units = utf8_to_utf16(&path[..len], &mut wide)?;
        let required = units + 1;
        if capacity < required {
            return Ok(required as u64);
        }
        if buffer == 0 {
            return Err(ERROR_NOACCESS);
        }
        backend.validate_write(buffer, (required * 2) as u64)?;
        for (index, unit) in wide[..units].iter().enumerate() {
            backend.write(buffer + index as u64 * 2, &unit.to_le_bytes())?;
        }
        backend.write(buffer + units as u64 * 2, &0u16.to_le_bytes())?;
        Ok(units as u64)
    }
}

fn expand_environment_a_length(input: &[u8], runtime: &Runtime) -> WinResult<usize> {
    let mut length = 1usize; // terminating NUL
    let mut index = 0usize;
    while index < input.len() {
        if input[index] == b'%' {
            if let Some(relative) = input[index + 1..].iter().position(|&byte| byte == b'%') {
                let end = index + 1 + relative;
                if let Ok(name) = core::str::from_utf8(&input[index + 1..end]) {
                    if let Some(value) = runtime.environment_value(name) {
                        length = length
                            .checked_add(value.len())
                            .ok_or(ERROR_INSUFFICIENT_BUFFER)?;
                        index = end + 1;
                        continue;
                    }
                }
            }
        }
        length = length.checked_add(1).ok_or(ERROR_INSUFFICIENT_BUFFER)?;
        index += 1;
    }
    Ok(length)
}

fn expand_environment_w_length(input: &[u16], runtime: &Runtime) -> WinResult<usize> {
    let mut length = 1usize; // terminating NUL
    let mut index = 0usize;
    let mut name_bytes = [0u8; 260];
    while index < input.len() {
        if input[index] == b'%' as u16 {
            if let Some(relative) = input[index + 1..]
                .iter()
                .position(|&unit| unit == b'%' as u16)
            {
                let end = index + 1 + relative;
                if let Ok(name_len) =
                    utf16_to_utf8(&input[index + 1..end], &mut name_bytes)
                {
                    if let Ok(name) = core::str::from_utf8(&name_bytes[..name_len]) {
                        if let Some(value) = runtime.environment_value(name) {
                            length = length
                                .checked_add(value.encode_utf16().count())
                                .ok_or(ERROR_INSUFFICIENT_BUFFER)?;
                            index = end + 1;
                            continue;
                        }
                    }
                }
            }
        }
        length = length.checked_add(1).ok_or(ERROR_INSUFFICIENT_BUFFER)?;
        index += 1;
    }
    Ok(length)
}

fn write_expanded_environment_a(
    input: &[u8],
    runtime: &Runtime,
    destination: u64,
    backend: &mut dyn GuestBackend,
) -> WinResult<()> {
    let mut chunk = [0u8; 256];
    let mut used = 0usize;
    let mut offset = 0u64;
    let mut index = 0usize;
    while index < input.len() {
        let mut expanded = None;
        if input[index] == b'%' {
            if let Some(relative) = input[index + 1..].iter().position(|&byte| byte == b'%') {
                let end = index + 1 + relative;
                if let Ok(name) = core::str::from_utf8(&input[index + 1..end]) {
                    if let Some(value) = runtime.environment_value(name) {
                        expanded = Some((value.as_bytes(), end + 1));
                    }
                }
            }
        }
        if let Some((value, next)) = expanded {
            for &byte in value {
                chunk[used] = byte;
                used += 1;
                if used == chunk.len() {
                    backend.write(destination + offset, &chunk)?;
                    offset += used as u64;
                    used = 0;
                }
            }
            index = next;
        } else {
            chunk[used] = input[index];
            used += 1;
            if used == chunk.len() {
                backend.write(destination + offset, &chunk)?;
                offset += used as u64;
                used = 0;
            }
            index += 1;
        }
    }
    if used > 0 {
        backend.write(destination + offset, &chunk[..used])?;
        offset += used as u64;
    }
    backend.write(destination + offset, &[0])
}

fn write_expanded_environment_w(
    input: &[u16],
    runtime: &Runtime,
    destination: u64,
    backend: &mut dyn GuestBackend,
) -> WinResult<()> {
    let mut chunk = [0u16; 256];
    let mut used = 0usize;
    let mut offset = 0u64;
    let mut index = 0usize;
    let mut name_bytes = [0u8; 260];
    let mut pending_value: Option<&str> = None;
    while index < input.len() || used > 0 || pending_value.is_some() {
        if let Some(value) = pending_value.take() {
            for unit in value.encode_utf16() {
                chunk[used] = unit;
                used += 1;
                if used == chunk.len() {
                    for (slot, unit) in chunk.iter().enumerate() {
                        backend.write(
                            destination + offset + slot as u64 * 2,
                            &unit.to_le_bytes(),
                        )?;
                    }
                    offset += used as u64 * 2;
                    used = 0;
                }
            }
            continue;
        }
        if index >= input.len() {
            for (slot, unit) in chunk[..used].iter().enumerate() {
                backend.write(
                    destination + offset + slot as u64 * 2,
                    &unit.to_le_bytes(),
                )?;
            }
            offset += used as u64 * 2;
            break;
        }
        let mut expanded = false;
        if input[index] == b'%' as u16 {
            if let Some(relative) = input[index + 1..]
                .iter()
                .position(|&unit| unit == b'%' as u16)
            {
                let end = index + 1 + relative;
                if let Ok(name_len) =
                    utf16_to_utf8(&input[index + 1..end], &mut name_bytes)
                {
                    if let Ok(name) = core::str::from_utf8(&name_bytes[..name_len]) {
                        if let Some(value) = runtime.environment_value(name) {
                            pending_value = Some(value);
                            index = end + 1;
                            expanded = true;
                        }
                    }
                }
            }
        }
        if expanded {
            continue;
        }
        chunk[used] = input[index];
        used += 1;
        index += 1;
        if used == chunk.len() {
            for (slot, unit) in chunk.iter().enumerate() {
                backend.write(
                    destination + offset + slot as u64 * 2,
                    &unit.to_le_bytes(),
                )?;
            }
            offset += used as u64 * 2;
            used = 0;
        }
    }
    backend.write(destination + offset, &0u16.to_le_bytes())
}

/// `ExpandEnvironmentStringsA/W`.
///
/// Unmatched `%...%` sequences are copied literally. The return value is the
/// required size including the terminating NUL; a too-small destination is
/// left untouched and still returns the required size.
#[inline(never)]
fn api_expand_environment_strings(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let source = context.args[0];
    let destination = context.args[1];
    let capacity = context.args[2] as u32 as usize;
    if function == ApiFunction::ExpandEnvironmentStringsA {
        let mut input = [0u8; 4096];
        let len = read_ansi_limited(backend, source, &mut input)?;
        let required = expand_environment_a_length(&input[..len], runtime)?;
        if capacity < required {
            return Ok(required as u64);
        }
        if destination == 0 {
            return Err(ERROR_NOACCESS);
        }
        backend.validate_write(destination, required as u64)?;
        write_expanded_environment_a(&input[..len], runtime, destination, backend)?;
        Ok(required as u64)
    } else {
        let mut input = [0u16; 2048];
        let len = read_wide_limited(backend, source, &mut input)?;
        let required = expand_environment_w_length(&input[..len], runtime)?;
        if capacity < required {
            return Ok(required as u64);
        }
        if destination == 0 {
            return Err(ERROR_NOACCESS);
        }
        backend.validate_write(destination, (required * 2) as u64)?;
        write_expanded_environment_w(&input[..len], runtime, destination, backend)?;
        Ok(required as u64)
    }
}

#[inline(never)]
fn api_get_module_file_name(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let module = context.args[0];
    let buffer = context.args[1];
    let size = context.args[2] as u32;
    if size == 0 || buffer == 0 {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let path_buf;
    let path: &str = if module == 0 || module == runtime.image_base() {
        runtime.executable_path()
    } else {
        path_buf = runtime
            .module_name_for_handle(module)
            .ok_or(ERROR_INVALID_HANDLE)?;
        path_buf
    };
    if function == ApiFunction::GetModuleFileNameA {
        backend.validate_write(buffer, size as u64)?;
        let bytes = path.as_bytes();
        let copy = core::cmp::min(bytes.len(), size as usize - 1);
        backend.write(buffer, &bytes[..copy])?;
        backend.write(buffer + copy as u64, &[0])?;
        if copy < bytes.len() {
            // Vista+ truncation behaviour: return the destination capacity.
            return Ok(size as u64);
        }
        Ok(copy as u64)
    } else {
        let mut wide = [0u16; 520];
        let units = utf8_to_utf16(path.as_bytes(), &mut wide)?;
        if units >= wide.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        backend.validate_write(buffer, size as u64 * 2)?;
        let copy = core::cmp::min(units, size as usize - 1);
        for index in 0..copy {
            backend.write(buffer + index as u64 * 2, &wide[index].to_le_bytes())?;
        }
        backend.write(buffer + copy as u64 * 2, &0u16.to_le_bytes())?;
        if copy < units {
            return Ok(size as u64);
        }
        Ok(copy as u64)
    }
}

#[inline(never)]
fn api_get_module_handle(
    function: ApiFunction,
    context: &CallContext,
    runtime: &Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    if pointer == 0 {
        return Ok(runtime.image_base());
    }
    let path = path_from(function, pointer, backend)?;
    let handle = runtime
        .module_handle_for_name(path.as_str())
        .ok_or(ERROR_MOD_NOT_FOUND)?;
    runtime.module_handle(handle)
}

#[inline(never)]
fn api_load_library(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let path = path_from(function, context.args[0], backend)?;
    runtime.load_module(path.as_str())
}

#[inline(never)]
fn api_get_proc_address(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let module = context.args[0];
    let name_pointer = context.args[1];
    if name_pointer <= 0xFFFF {
        return Err(ERROR_PROC_NOT_FOUND);
    }
    let mut bytes = [0u8; 260];
    let len = read_cstr_a(backend, name_pointer, &mut bytes)?;
    let name = core::str::from_utf8(&bytes[..len]).map_err(|_| ERROR_PROC_NOT_FOUND)?;
    runtime.resolve_export(backend, module, name)
}

#[inline(never)]
fn api_get_startup_info(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    backend.validate_write(pointer, 104)?;
    let mut info = [0u8; 104];
    info[0..4].copy_from_slice(&104u32.to_le_bytes());
    // STARTF_USESTDHANDLES, with the same pseudo handles returned by
    // GetStdHandle: input -10, output -11, error -12.
    info[60..64].copy_from_slice(&0x0000_0100u32.to_le_bytes());
    info[80..88].copy_from_slice(&0xFFFF_FFF6u64.to_le_bytes());
    info[88..96].copy_from_slice(&0xFFFF_FFF5u64.to_le_bytes());
    info[96..104].copy_from_slice(&0xFFFF_FFF4u64.to_le_bytes());
    backend.write(pointer, &info)?;
    Ok(0)
}

#[inline(never)]
fn api_get_system_info(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    backend.validate_write(pointer, 48)?;
    let mut info = [0u8; 48];
    info[0..2].copy_from_slice(&9u16.to_le_bytes()); // PROCESSOR_ARCHITECTURE_AMD64
    info[4..8].copy_from_slice(&4096u32.to_le_bytes());
    info[8..16].copy_from_slice(&0x0001_0000u64.to_le_bytes());
    info[16..24].copy_from_slice(&0x0000_7FFF_FFFF_FFFFu64.to_le_bytes());
    info[24..32].copy_from_slice(&1u64.to_le_bytes());
    info[32..36].copy_from_slice(&1u32.to_le_bytes());
    info[36..40].copy_from_slice(&8664u32.to_le_bytes());
    info[40..44].copy_from_slice(&65536u32.to_le_bytes());
    info[44..46].copy_from_slice(&6u16.to_le_bytes());
    backend.write(pointer, &info)?;
    Ok(0)
}

#[inline(never)]
fn api_multi_byte_to_wide_char(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let codepage = context.args[0] as u32;
    let flags = context.args[1] as u32;
    if codepage != 0 && codepage != 65001 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & !0x8 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let source = context.args[2];
    let source_len = context.args[3] as u32 as i32;
    let destination = arg(context, backend, 4)?;
    let capacity = arg(context, backend, 5)? as u32 as i32;
    if source == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut local = [0u8; 2048];
    let include_nul;
    let bytes_len = if source_len == -1 {
        include_nul = true;
        read_cstr_a(backend, source, &mut local)?
    } else if source_len < 0 {
        return Err(ERROR_INVALID_PARAMETER);
    } else if source_len == 0 {
        return Ok(0);
    } else {
        include_nul = false;
        let len = source_len as usize;
        if len > local.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        backend.validate_read(source, len as u64)?;
        backend.read(source, &mut local[..len])?;
        len
    };
    let units = utf16_len(&local[..bytes_len])?;
    let total = units + include_nul as usize;
    if capacity == 0 {
        return Ok(total as u64);
    }
    if capacity < 0 || destination == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if (capacity as usize) < total {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    backend.validate_write(destination, total as u64 * 2)?;
    let mut wide = [0u16; 2049];
    if total > wide.len() {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let converted = utf8_to_utf16(&local[..bytes_len], &mut wide[..units])?;
    if include_nul {
        wide[converted] = 0;
    }
    for index in 0..total {
        backend.write(destination + index as u64 * 2, &wide[index].to_le_bytes())?;
    }
    let _ = runtime;
    Ok(total as u64)
}

#[inline(never)]
fn api_wide_char_to_multi_byte(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let codepage = context.args[0] as u32;
    let flags = context.args[1] as u32;
    if codepage != 0 && codepage != 65001 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & !0x80 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let source = context.args[2];
    let source_len = context.args[3] as u32 as i32;
    let destination = arg(context, backend, 4)?;
    let capacity = arg(context, backend, 5)? as u32 as i32;
    let default_char = arg(context, backend, 6)?;
    let used_default = arg(context, backend, 7)?;
    if source == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut wide = [0u16; 1025];
    let include_nul;
    let units = if source_len == -1 {
        include_nul = true;
        read_cstr_w(backend, source, &mut wide)?
    } else if source_len < 0 {
        return Err(ERROR_INVALID_PARAMETER);
    } else if source_len == 0 {
        return Ok(0);
    } else {
        include_nul = false;
        let len = source_len as usize;
        if len > wide.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        backend.validate_read(source, len as u64 * 2)?;
        for index in 0..len {
            let mut bytes = [0u8; 2];
            backend.read(source + index as u64 * 2, &mut bytes)?;
            wide[index] = u16::from_le_bytes(bytes);
        }
        len
    };
    let bytes_len = utf16_len_utf8(&wide[..units])?;
    let total = bytes_len + include_nul as usize;
    if capacity == 0 || destination == 0 {
        return Ok(total as u64);
    }
    if capacity < 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if (capacity as usize) < total {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    backend.validate_write(destination, total as u64)?;
    let mut local = [0u8; 2049];
    if total > local.len() {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let converted = utf16_to_utf8(&wide[..units], &mut local[..bytes_len])?;
    if include_nul {
        local[converted] = 0;
    }
    backend.write(destination, &local[..total])?;
    if used_default != 0 {
        write_u32_if(backend, used_default, 0)?;
    }
    let _ = default_char;
    let _ = runtime;
    Ok(total as u64)
}

fn utf16_len_utf8(units: &[u16]) -> WinResult<usize> {
    // Reuse the strict converter on a small chunk to validate surrogates
    // without allocating an output buffer of the final size.
    let mut scratch = [0u8; 4];
    let mut len = 0usize;
    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];
        let scalar = if (0xD800..=0xDBFF).contains(&unit) {
            let low = *units.get(index + 1).ok_or(ERROR_NO_UNICODE_TRANSLATION)?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(ERROR_NO_UNICODE_TRANSLATION);
            }
            index += 2;
            0x1_0000
                + (((unit - 0xD800) as u32) << 10)
                + ((low - 0xDC00) as u32)
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            return Err(ERROR_NO_UNICODE_TRANSLATION);
        } else {
            index += 1;
            unit as u32
        };
        let ch = char::from_u32(scalar).ok_or(ERROR_NO_UNICODE_TRANSLATION)?;
        len += ch.encode_utf8(&mut scratch).len();
    }
    Ok(len)
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

fn normalize_access(access: u32) -> (bool, bool) {
    let readable = access & (GENERIC_READ | FILE_READ_DATA) != 0;
    let writable = access
        & (GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA)
        != 0;
    (readable, writable)
}

#[inline(never)]
fn api_create_file(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let path = path_from(function, context.args[0], backend)?;
    let access = context.args[1] as u32;
    let security = context.args[3];
    let disposition = arg(context, backend, 4)? as u32;
    let template = arg(context, backend, 6)?;
    if security != 0 || template != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (readable, writable) = normalize_access(access);
    if !readable && !writable {
        return Err(ERROR_INVALID_PARAMETER);
    }
    runtime.open_file_handle(backend, path.as_str(), access, disposition)
}

#[inline(never)]
fn api_read_file(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let handle_value = context.args[0];
    let buffer = context.args[1];
    let count = context.args[2] as u32;
    let out_ptr = context.args[3];
    let overlapped = arg(context, backend, 4)?;
    if overlapped != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let Some(handle) = runtime.file_handle(handle_value) else {
        let _ = write_u32_if(backend, out_ptr, 0);
        return Err(ERROR_INVALID_HANDLE);
    };
    if handle.access & (GENERIC_READ | FILE_READ_DATA) == 0 {
        let _ = write_u32_if(backend, out_ptr, 0);
        return Err(ERROR_ACCESS_DENIED);
    }
    if count != 0 {
        if buffer == 0 {
            let _ = write_u32_if(backend, out_ptr, 0);
            return Err(ERROR_NOACCESS);
        }
        backend.validate_write(buffer, count as u64)?;
    }
    if out_ptr != 0 {
        backend.validate_write(out_ptr, 4)?;
    }
    let mut read_total = 0u32;
    let mut chunk = [0u8; 256];
    while read_total < count {
        let want = core::cmp::min(chunk.len() as u32, count - read_total) as usize;
        let got = backend.read_guest_file(
            handle.fd,
            handle.position + read_total as u64,
            &mut chunk[..want],
        )?;
        if got == 0 {
            break;
        }
        backend.write(buffer + read_total as u64, &chunk[..got])?;
        read_total += got as u32;
        if got < want {
            break;
        }
    }
    let _ = runtime.set_file_position(handle_value, handle.position + read_total as u64);
    write_u32_if(backend, out_ptr, read_total)?;
    Ok(1)
}

fn file_base_position(
    method: u32,
    handle_value: u64,
    runtime: &Runtime,
    backend: &mut dyn GuestBackend,
    handle: crate::runtime::GuestFileRef,
) -> WinResult<u64> {
    match method {
        FILE_BEGIN => Ok(0),
        FILE_CURRENT => Ok(handle.position),
        FILE_END => backend.guest_file_size(handle.fd),
        _ => {
            let _ = (handle_value, runtime);
            Err(ERROR_INVALID_PARAMETER)
        }
    }
}

#[inline(never)]
fn api_set_file_pointer_ex(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let handle_value = context.args[0];
    let distance = context.args[1] as i64;
    let new_ptr = context.args[2];
    let method = context.args[3] as u32;
    let Some(handle) = runtime.file_handle(handle_value) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let base = file_base_position(method, handle_value, runtime, backend, handle)?;
    let target = base
        .checked_add_signed(distance)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    if !runtime.set_file_position(handle_value, target) {
        return Err(ERROR_INVALID_HANDLE);
    }
    write_u64_if(backend, new_ptr, target)?;
    Ok(1)
}

#[inline(never)]
fn api_set_file_pointer(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let handle_value = context.args[0];
    let low = context.args[1] as u32;
    let high_ptr = context.args[2];
    let method = context.args[3] as u32;
    let Some(handle) = runtime.file_handle(handle_value) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let distance = if high_ptr == 0 {
        (low as i32) as i64
    } else {
        backend.validate_read(high_ptr, 4)?;
        let mut bytes = [0u8; 4];
        backend.read(high_ptr, &mut bytes)?;
        let high = i32::from_le_bytes(bytes);
        (((high as i64) & 0xFFFF_FFFF) << 32) | low as i64
    };
    let base = file_base_position(method, handle_value, runtime, backend, handle)?;
    let target = base
        .checked_add_signed(distance)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    if !runtime.set_file_position(handle_value, target) {
        return Err(ERROR_INVALID_HANDLE);
    }
    if high_ptr != 0 {
        write_u32_if(backend, high_ptr, (target >> 32) as u32)?;
    }
    Ok(target as u32 as u64)
}

#[inline(never)]
fn api_get_file_size_ex(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let Some(handle) = runtime.file_handle(context.args[0]) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let pointer = context.args[1];
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    let size = backend.guest_file_size(handle.fd)?;
    write_u64_if(backend, pointer, size)?;
    Ok(1)
}

#[inline(never)]
fn api_get_file_size(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let Some(handle) = runtime.file_handle(context.args[0]) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let size = backend.guest_file_size(handle.fd)?;
    let high_ptr = context.args[1];
    if size > u32::MAX as u64 && high_ptr == 0 {
        return Err(ERROR_FILE_TOO_LARGE);
    }
    if high_ptr != 0 {
        write_u32_if(backend, high_ptr, (size >> 32) as u32)?;
    }
    Ok((size as u32) as u64)
}

#[inline(never)]
fn api_get_file_attributes(
    function: ApiFunction,
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let path = path_from(function, context.args[0], backend)?;
    let stat: HostFileStat = backend.guest_file_stat(path.as_str())?;
    Ok(normalized_file_attributes(stat) as u64)
}

fn normalized_file_attributes(stat: HostFileStat) -> u32 {
    let mut attributes = stat.attributes;
    if attributes == 0 {
        attributes = if stat.is_dir {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_READONLY
        };
    }
    attributes
}

/// `GetFileAttributesExA/W` with `GetFileExInfoStandard` (0).
///
/// The runtime's host seam exposes size and attributes only; the three
/// FILETIME fields are zero until a backend gains timestamp support rather
/// than being filled with a fabricated wall-clock value.
#[inline(never)]
fn api_get_file_attributes_ex(
    function: ApiFunction,
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let path = path_from(function, context.args[0], backend)?;
    let info_level = context.args[1] as u32;
    if info_level != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let output = context.args[2];
    if output == 0 {
        return Err(ERROR_NOACCESS);
    }
    let stat = backend.guest_file_stat(path.as_str())?;
    let attributes = normalized_file_attributes(stat);
    // WIN32_FILE_ATTRIBUTE_DATA: DWORD + 3*FILETIME(8) + 2*DWORD = 36.
    let mut data = [0u8; 36];
    data[0..4].copy_from_slice(&attributes.to_le_bytes());
    data[28..32].copy_from_slice(&((stat.size >> 32) as u32).to_le_bytes());
    data[32..36].copy_from_slice(&(stat.size as u32).to_le_bytes());
    backend.validate_write(output, data.len() as u64)?;
    backend.write(output, &data)?;
    Ok(1)
}

// ---------------------------------------------------------------------------
// Heap and virtual memory
// ---------------------------------------------------------------------------

#[inline(never)]
fn api_heap_alloc(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    if context.args[0] != PROCESS_HEAP_HANDLE {
        return Err(ERROR_INVALID_HANDLE);
    }
    let flags = context.args[1] as u32;
    if flags & !HEAP_ZERO_MEMORY != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    runtime.alloc_block(
        backend,
        context.args[2],
        16,
        flags & HEAP_ZERO_MEMORY != 0,
    )
}

#[inline(never)]
fn api_heap_realloc(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    if context.args[0] != PROCESS_HEAP_HANDLE {
        return Err(ERROR_INVALID_HANDLE);
    }
    let flags = context.args[1] as u32;
    if flags & !HEAP_ZERO_MEMORY != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let pointer = context.args[2];
    if pointer == 0 {
        return runtime.alloc_block(
            backend,
            context.args[3],
            16,
            flags & HEAP_ZERO_MEMORY != 0,
        );
    }
    runtime.realloc_block(
        backend,
        pointer,
        context.args[3],
        flags & HEAP_ZERO_MEMORY != 0,
    )
}

#[inline(never)]
fn api_heap_free(
    context: &CallContext,
    runtime: &mut Runtime,
) -> WinResult<u64> {
    if context.args[0] != PROCESS_HEAP_HANDLE {
        return Err(ERROR_INVALID_HANDLE);
    }
    if context.args[1] as u32 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let pointer = context.args[2];
    if pointer != 0 {
        runtime.free_block(pointer)?;
    }
    Ok(1)
}

#[inline(never)]
fn api_heap_size(
    context: &CallContext,
    runtime: &Runtime,
) -> WinResult<u64> {
    if context.args[0] != PROCESS_HEAP_HANDLE {
        return Err(ERROR_INVALID_HANDLE);
    }
    if context.args[1] as u32 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    runtime
        .block_size(context.args[2])
        .ok_or(ERROR_INVALID_PARAMETER)
}

#[inline(never)]
fn api_local_global_alloc(
    function: ApiFunction,
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let flags = context.args[0] as u32;
    let zero_flag = if function == ApiFunction::LocalAlloc {
        LMEM_ZEROINIT
    } else {
        GMEM_ZEROINIT
    };
    if flags & !zero_flag != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    runtime.alloc_block(
        backend,
        context.args[1],
        16,
        flags & zero_flag != 0,
    )
}

#[inline(never)]
fn api_virtual_alloc(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let requested = context.args[0];
    let size = context.args[1];
    let kind = context.args[2] as u32;
    let protect = context.args[3] as u32;
    if requested != 0 {
        // The MVP heap has no separately reserved regions to commit into.
        return Err(ERROR_INVALID_ADDRESS);
    }
    if size == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if kind & (MEM_COMMIT | MEM_RESERVE) != (MEM_COMMIT | MEM_RESERVE) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if protect != PAGE_READWRITE {
        return Err(ERROR_NOT_SUPPORTED);
    }
    runtime.alloc_block(backend, size, 4096, true)
}

#[inline(never)]
fn api_virtual_free(
    context: &CallContext,
    runtime: &mut Runtime,
) -> WinResult<u64> {
    let pointer = context.args[0];
    let size = context.args[1];
    let free_type = context.args[2] as u32;
    if pointer == 0 || free_type != MEM_RELEASE || size != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if pointer < crate::runtime::HEAP_BASE || pointer >= HEAP_END {
        return Err(ERROR_INVALID_ADDRESS);
    }
    runtime.free_block(pointer)?;
    Ok(1)
}

#[inline(never)]
fn api_virtual_protect(
    context: &CallContext,
    runtime: &Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    let size = context.args[1];
    let new_protect = context.args[2] as u32;
    let old_ptr = context.args[3];
    if new_protect != PAGE_READWRITE {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if !runtime.block_contains(pointer, size) {
        return Err(ERROR_INVALID_ADDRESS);
    }
    write_u32_if(backend, old_ptr, PAGE_READWRITE)?;
    Ok(1)
}

// ---------------------------------------------------------------------------
// CRT helpers
// ---------------------------------------------------------------------------

#[inline(never)]
fn api_crt_malloc(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    runtime.alloc_block(backend, context.args[0], 16, false)
}

#[inline(never)]
fn api_crt_calloc(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let total = context
        .args[0]
        .checked_mul(context.args[1])
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    runtime.alloc_block(backend, total, 16, true)
}

#[inline(never)]
fn api_crt_realloc(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    let size = context.args[1];
    if pointer == 0 {
        return runtime.alloc_block(backend, size, 16, false);
    }
    if size == 0 {
        runtime.free_block(pointer)?;
        return Ok(0);
    }
    runtime.realloc_block(backend, pointer, size, false)
}

#[inline(never)]
fn api_crt_memcpy(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
    may_overlap: bool,
) -> WinResult<u64> {
    let destination = context.args[0];
    let source = context.args[1];
    let count = context.args[2];
    if count == 0 {
        return Ok(destination);
    }
    backend.validate_read(source, count)?;
    backend.validate_write(destination, count)?;
    if may_overlap && destination > source && destination < source.saturating_add(count) {
        let mut remaining = count;
        let mut chunk = [0u8; 256];
        while remaining > 0 {
            let n = core::cmp::min(chunk.len() as u64, remaining) as usize;
            let offset = remaining - n as u64;
            backend.read(source + offset, &mut chunk[..n])?;
            backend.write(destination + offset, &chunk[..n])?;
            remaining -= n as u64;
        }
    } else {
        let mut offset = 0u64;
        let mut chunk = [0u8; 256];
        while offset < count {
            let n = core::cmp::min(chunk.len() as u64, count - offset) as usize;
            backend.read(source + offset, &mut chunk[..n])?;
            backend.write(destination + offset, &chunk[..n])?;
            offset += n as u64;
        }
    }
    Ok(destination)
}

#[inline(never)]
fn api_crt_memset(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let destination = context.args[0];
    let value = context.args[1] as u8;
    let count = context.args[2];
    if count == 0 {
        return Ok(destination);
    }
    backend.validate_write(destination, count)?;
    let chunk = [value; 256];
    let mut offset = 0u64;
    while offset < count {
        let n = core::cmp::min(chunk.len() as u64, count - offset) as usize;
        backend.write(destination + offset, &chunk[..n])?;
        offset += n as u64;
    }
    Ok(destination)
}

#[inline(never)]
fn api_crt_memcmp(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let left = context.args[0];
    let right = context.args[1];
    let count = context.args[2];
    if count == 0 {
        return Ok(0);
    }
    backend.validate_read(left, count)?;
    backend.validate_read(right, count)?;
    let mut offset = 0u64;
    let mut a = [0u8; 128];
    let mut b = [0u8; 128];
    while offset < count {
        let n = core::cmp::min(a.len() as u64, count - offset) as usize;
        backend.read(left + offset, &mut a[..n])?;
        backend.read(right + offset, &mut b[..n])?;
        for index in 0..n {
            if a[index] != b[index] {
                let diff = a[index] as i32 - b[index] as i32;
                return Ok(diff as i64 as u64);
            }
        }
        offset += n as u64;
    }
    Ok(0)
}

#[inline(never)]
fn api_crt_strlen(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut offset = 0u64;
    let mut chunk = [0u8; 256];
    loop {
        backend.read(pointer + offset, &mut chunk)?;
        if let Some(index) = chunk.iter().position(|&b| b == 0) {
            return Ok(offset + index as u64);
        }
        offset += chunk.len() as u64;
    }
}

#[inline(never)]
fn api_crt_strcmp(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
    case_insensitive: bool,
) -> WinResult<u64> {
    let mut left = context.args[0];
    let mut right = context.args[1];
    if left == 0 || right == 0 {
        return Err(ERROR_NOACCESS);
    }
    loop {
        let mut a = [0u8; 1];
        let mut b = [0u8; 1];
        backend.read(left, &mut a)?;
        backend.read(right, &mut b)?;
        let (ca, cb) = if case_insensitive {
            (a[0].to_ascii_lowercase(), b[0].to_ascii_lowercase())
        } else {
            (a[0], b[0])
        };
        if ca != cb || ca == 0 {
            let diff = ca as i32 - cb as i32;
            return Ok(diff as i64 as u64);
        }
        left += 1;
        right += 1;
    }
}

#[inline(never)]
fn api_crt_strncmp(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let mut left = context.args[0];
    let mut right = context.args[1];
    let mut remaining = context.args[2];
    if left == 0 || right == 0 {
        return Err(ERROR_NOACCESS);
    }
    while remaining > 0 {
        let mut a = [0u8; 1];
        let mut b = [0u8; 1];
        backend.read(left, &mut a)?;
        backend.read(right, &mut b)?;
        if a[0] != b[0] || a[0] == 0 {
            let diff = a[0] as i32 - b[0] as i32;
            return Ok(diff as i64 as u64);
        }
        left += 1;
        right += 1;
        remaining -= 1;
    }
    Ok(0)
}

#[inline(never)]
fn api_crt_strchr(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    let wanted = context.args[1] as u8;
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut at = pointer;
    loop {
        let mut byte = [0u8; 1];
        backend.read(at, &mut byte)?;
        if wanted != 0 && byte[0] == wanted {
            return Ok(at);
        }
        if byte[0] == 0 {
            return Ok(if wanted == 0 { at } else { 0 });
        }
        at += 1;
    }
}

#[inline(never)]
fn api_crt_strcspn(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let input = context.args[0];
    let reject = context.args[1];
    if input == 0 || reject == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut at = input;
    let mut count = 0u64;
    loop {
        let mut byte = [0u8; 1];
        backend.read(at, &mut byte)?;
        if byte[0] == 0 {
            return Ok(count);
        }
        let mut reject_at = reject;
        loop {
            let mut candidate = [0u8; 1];
            backend.read(reject_at, &mut candidate)?;
            if candidate[0] == 0 {
                break;
            }
            if candidate[0] == byte[0] {
                return Ok(count);
            }
            reject_at += 1;
        }
        at += 1;
        count += 1;
    }
}

#[inline(never)]
fn api_crt_wcslen(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut count = 0u64;
    loop {
        let mut bytes = [0u8; 2];
        backend.read(pointer + count * 2, &mut bytes)?;
        if u16::from_le_bytes(bytes) == 0 {
            return Ok(count);
        }
        count += 1;
    }
}

#[inline(never)]
fn api_crt_wcscmp(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
    case_insensitive: bool,
) -> WinResult<u64> {
    let mut left = context.args[0];
    let mut right = context.args[1];
    if left == 0 || right == 0 {
        return Err(ERROR_NOACCESS);
    }
    loop {
        let mut a = [0u8; 2];
        let mut b = [0u8; 2];
        backend.read(left, &mut a)?;
        backend.read(right, &mut b)?;
        let ua = u16::from_le_bytes(a);
        let ub = u16::from_le_bytes(b);
        if ua != ub || ua == 0 {
            let diff = if case_insensitive {
                let ca = char::from_u32(ua as u32).map(|c| c.to_ascii_lowercase()).unwrap_or('\0');
                let cb = char::from_u32(ub as u32).map(|c| c.to_ascii_lowercase()).unwrap_or('\0');
                ca as i32 - cb as i32
            } else {
                ua as i32 - ub as i32
            };
            return Ok(diff as i64 as u64);
        }
        left += 2;
        right += 2;
    }
}

#[inline(never)]
fn api_crt_strdup(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
    wide: bool,
) -> WinResult<u64> {
    let pointer = context.args[0];
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    if !wide {
        let mut length = 0u64;
        loop {
            let mut byte = [0u8; 1];
            backend.read(pointer + length, &mut byte)?;
            if byte[0] == 0 {
                break;
            }
            length += 1;
        }
        let block = runtime.alloc_block(backend, length + 1, 16, false)?;
        let mut offset = 0u64;
        let mut chunk = [0u8; 256];
        while offset < length {
            let n = core::cmp::min(chunk.len() as u64, length - offset) as usize;
            backend.read(pointer + offset, &mut chunk[..n])?;
            backend.write(block + offset, &chunk[..n])?;
            offset += n as u64;
        }
        backend.write(block + length, &[0])?;
        Ok(block)
    } else {
        let units = api_crt_wcslen(context, backend)?;
        let block = runtime.alloc_block(backend, (units + 1) * 2, 16, false)?;
        let mut offset = 0u64;
        while offset < units {
            let mut bytes = [0u8; 2];
            backend.read(pointer + offset * 2, &mut bytes)?;
            backend.write(block + offset * 2, &bytes)?;
            offset += 1;
        }
        backend.write(block + units * 2, &0u16.to_le_bytes())?;
        Ok(block)
    }
}

#[inline(never)]
fn api_crt_fwrite(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let buffer = context.args[0];
    let size = context.args[1];
    let count = context.args[2];
    let stream = context.args[3];
    let Some(console) = crt_file_stream(stream) else {
        return Ok(0);
    };
    let total = size
        .checked_mul(count)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    if total == 0 {
        return Ok(0);
    }
    backend.validate_read(buffer, total)?;
    let mut offset = 0u64;
    let mut chunk = [0u8; 256];
    while offset < total {
        let n = core::cmp::min(chunk.len() as u64, total - offset) as usize;
        backend.read(buffer + offset, &mut chunk[..n])?;
        backend.console_write(console, &chunk[..n])?;
        offset += n as u64;
    }
    Ok(count)
}

#[inline(never)]
fn api_crt_getenv(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let mut name_bytes = [0u8; 260];
    let name_len = read_cstr_a(backend, context.args[0], &mut name_bytes)?;
    let name = core::str::from_utf8(&name_bytes[..name_len])
        .map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?;
    let Some(value) = runtime.environment_value(name) else {
        return Ok(0);
    };
    let mut local = [0u8; 512];
    let bytes = value.as_bytes();
    if bytes.len() > local.len() {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    local[..bytes.len()].copy_from_slice(bytes);
    let bytes = &local[..bytes.len()];
    let block = runtime.alloc_block(backend, bytes.len() as u64 + 1, 16, false)?;
    if !bytes.is_empty() {
        backend.write(block, bytes)?;
    }
    backend.write(block + bytes.len() as u64, &[0])?;
    Ok(block)
}

fn read_wide_limited(
    backend: &mut dyn GuestBackend,
    pointer: u64,
    out: &mut [u16],
) -> WinResult<usize> {
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    let max_units = core::cmp::min(out.len(), 65_536);
    for index in 0..max_units {
        let mut bytes = [0u8; 2];
        backend.read(pointer + index as u64 * 2, &mut bytes)?;
        let unit = u16::from_le_bytes(bytes);
        if unit == 0 {
            return Ok(index);
        }
        out[index] = unit;
    }
    if max_units == 0 {
        return Ok(0);
    }
    // The buffer is full; accept exactly `max_units` when the next unit is
    // the NUL terminator.
    let mut terminator = [0u8; 2];
    backend.read(pointer + max_units as u64 * 2, &mut terminator)?;
    if u16::from_le_bytes(terminator) == 0 {
        Ok(max_units.min(out.len()))
    } else {
        Err(ERROR_FILENAME_EXCED_RANGE)
    }
}

fn read_ansi_limited(
    backend: &mut dyn GuestBackend,
    pointer: u64,
    out: &mut [u8],
) -> WinResult<usize> {
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    for (index, slot) in out.iter_mut().enumerate() {
        backend.read(pointer + index as u64, core::slice::from_mut(slot))?;
        if *slot == 0 {
            return Ok(index);
        }
    }
    let mut extra = 0u8;
    backend.read(pointer + out.len() as u64, core::slice::from_mut(&mut extra))?;
    if extra == 0 {
        Ok(out.len())
    } else {
        Err(ERROR_FILENAME_EXCED_RANGE)
    }
}

fn api_is_bad_string_ptr(
    function: ApiFunction,
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    if pointer == 0 {
        return Ok(1);
    }
    let limit = context.args[1].min(1_000_000);
    if limit == 0 {
        let mut probe = [0u8; 2];
        let width = if function == ApiFunction::IsBadStringPtrA {
            1
        } else {
            2
        };
        return Ok((backend.read(pointer, &mut probe[..width]).is_err()) as u64);
    }
    if function == ApiFunction::IsBadStringPtrA {
        let mut offset = 0u64;
        while offset < limit {
            let mut byte = [0u8; 1];
            if backend.read(pointer + offset, &mut byte).is_err() {
                return Ok(1);
            }
            if byte[0] == 0 {
                return Ok(0);
            }
            offset += 1;
        }
    } else {
        let mut offset = 0u64;
        while offset < limit {
            let mut bytes = [0u8; 2];
            if backend.read(pointer + offset * 2, &mut bytes).is_err() {
                return Ok(1);
            }
            if u16::from_le_bytes(bytes) == 0 {
                return Ok(0);
            }
            offset += 1;
        }
    }
    Ok(0)
}

fn api_lstrcmp(
    function: ApiFunction,
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let wide = matches!(function, ApiFunction::LstrcmpW | ApiFunction::LstrcmpiW);
    let insensitive = matches!(function, ApiFunction::LstrcmpiA | ApiFunction::LstrcmpiW);
    if wide {
        let mut left = [0u16; 1024];
        let mut right = [0u16; 1024];
        let llen = read_wide_limited(backend, context.args[0], &mut left)?;
        let rlen = read_wide_limited(backend, context.args[1], &mut right)?;
        let max = core::cmp::max(llen, rlen);
        for index in 0..=max {
            let mut a = if index < llen { left[index] } else { 0 };
            let mut b = if index < rlen { right[index] } else { 0 };
            if insensitive {
                if (b'A' as u16..=b'Z' as u16).contains(&a) {
                    a += 32;
                }
                if (b'A' as u16..=b'Z' as u16).contains(&b) {
                    b += 32;
                }
            }
            if a != b || a == 0 {
                let diff = a as i32 - b as i32;
                return Ok((diff as i32) as u32 as u64);
            }
        }
    } else {
        let mut left = [0u8; 1024];
        let mut right = [0u8; 1024];
        let llen = read_ansi_limited(backend, context.args[0], &mut left)?;
        let rlen = read_ansi_limited(backend, context.args[1], &mut right)?;
        let max = core::cmp::max(llen, rlen);
        for index in 0..=max {
            let mut a = if index < llen { left[index] } else { 0 };
            let mut b = if index < rlen { right[index] } else { 0 };
            if insensitive {
                a = a.to_ascii_lowercase();
                b = b.to_ascii_lowercase();
            }
            if a != b || a == 0 {
                let diff = a as i32 - b as i32;
                return Ok((diff as i32) as u32 as u64);
            }
        }
    }
    Ok(0)
}

fn api_crt_wcschr(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
    reverse: bool,
) -> WinResult<u64> {
    let pointer = context.args[0];
    let wanted = context.args[1] as u16;
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut found = 0u64;
    let mut index = 0u64;
    loop {
        let mut bytes = [0u8; 2];
        backend.read(pointer + index * 2, &mut bytes)?;
        let unit = u16::from_le_bytes(bytes);
        let current = pointer + index * 2;
        if unit == wanted {
            found = current;
            if !reverse {
                return Ok(found);
            }
        }
        if unit == 0 {
            return Ok(if wanted == 0 { current } else { found });
        }
        index += 1;
        if index >= 65_536 {
            return Ok(found);
        }
    }
}

fn api_crt_wcscpy(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let destination = context.args[0];
    let source = context.args[1];
    if destination == 0 || source == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut units = [0u16; 1024];
    let len = read_wide_limited(backend, source, &mut units)?;
    backend.validate_write(destination, (len as u64 + 1) * 2)?;
    for (index, unit) in units[..len].iter().enumerate() {
        backend.write(destination + index as u64 * 2, &unit.to_le_bytes())?;
    }
    backend.write(destination + len as u64 * 2, &0u16.to_le_bytes())?;
    Ok(destination)
}

fn api_crt_wcscat(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let destination = context.args[0];
    let source = context.args[1];
    if destination == 0 || source == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut existing = [0u16; 1024];
    let existing_len = read_wide_limited(backend, destination, &mut existing)?;
    let mut units = [0u16; 1024];
    let add_len = read_wide_limited(backend, source, &mut units)?;
    backend.validate_write(destination, (existing_len + add_len + 1) as u64 * 2)?;
    for (index, unit) in units[..add_len].iter().enumerate() {
        let target = destination + (existing_len + index) as u64 * 2;
        backend.write(target, &unit.to_le_bytes())?;
    }
    backend.write(
        destination + (existing_len + add_len) as u64 * 2,
        &0u16.to_le_bytes(),
    )?;
    Ok(destination)
}

fn api_crt_wcsncmp(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
    insensitive: bool,
) -> WinResult<u64> {
    let mut left = context.args[0];
    let mut right = context.args[1];
    let mut remaining = context.args[2];
    if left == 0 || right == 0 {
        return Err(ERROR_NOACCESS);
    }
    while remaining > 0 {
        let mut a = [0u8; 2];
        let mut b = [0u8; 2];
        backend.read(left, &mut a)?;
        backend.read(right, &mut b)?;
        let mut ua = u16::from_le_bytes(a);
        let mut ub = u16::from_le_bytes(b);
        if insensitive {
            if (b'A' as u16..=b'Z' as u16).contains(&ua) {
                ua += 32;
            }
            if (b'A' as u16..=b'Z' as u16).contains(&ub) {
                ub += 32;
            }
        }
        if ua != ub || ua == 0 {
            let diff = ua as i32 - ub as i32;
            return Ok((diff as i32) as u32 as u64);
        }
        left += 2;
        right += 2;
        remaining -= 1;
    }
    Ok(0)
}

#[inline(never)]
fn api_crt_strcpy(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let destination = context.args[0];
    let source = context.args[1];
    if destination == 0 || source == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut bytes = [0u8; 4096];
    let len = read_ansi_limited(backend, source, &mut bytes)?;
    backend.validate_write(destination, len as u64 + 1)?;
    if len > 0 {
        backend.write(destination, &bytes[..len])?;
    }
    backend.write(destination + len as u64, &[0])?;
    Ok(destination)
}

#[inline(never)]
fn api_crt_strcat(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let destination = context.args[0];
    let source = context.args[1];
    if destination == 0 || source == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut existing = [0u8; 4096];
    let existing_len = read_ansi_limited(backend, destination, &mut existing)?;
    let mut bytes = [0u8; 4096];
    let len = read_ansi_limited(backend, source, &mut bytes)?;
    backend.validate_write(destination, (existing_len + len + 1) as u64)?;
    if len > 0 {
        backend.write(destination + existing_len as u64, &bytes[..len])?;
    }
    backend.write(destination + (existing_len + len) as u64, &[0])?;
    Ok(destination)
}

#[inline(never)]
fn api_crt_strrchr(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let pointer = context.args[0];
    let wanted = context.args[1] as u8;
    if pointer == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut at = pointer;
    let mut found = 0u64;
    for _ in 0..65_536 {
        let mut byte = [0u8; 1];
        backend.read(at, &mut byte)?;
        if byte[0] == wanted {
            found = at;
        }
        if byte[0] == 0 {
            return Ok(found);
        }
        at += 1;
    }
    Ok(found)
}

#[inline(never)]
fn api_crt_strstr(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let mut haystack = context.args[0];
    let needle = context.args[1];
    if haystack == 0 || needle == 0 {
        return Err(ERROR_NOACCESS);
    }
    let mut needle_bytes = [0u8; 1024];
    let needle_len = read_ansi_limited(backend, needle, &mut needle_bytes)?;
    if needle_len == 0 {
        return Ok(haystack);
    }
    for _ in 0..65_536 {
        let mut first = [0u8; 1];
        backend.read(haystack, &mut first)?;
        if first[0] == 0 {
            return Ok(0);
        }
        if first[0] == needle_bytes[0] {
            let mut matched = true;
            for index in 1..needle_len {
                let mut byte = [0u8; 1];
                backend.read(haystack + index as u64, &mut byte)?;
                if byte[0] == 0 || byte[0] != needle_bytes[index] {
                    matched = false;
                    break;
                }
            }
            if matched {
                return Ok(haystack);
            }
        }
        haystack += 1;
    }
    Ok(0)
}

#[inline(never)]
fn api_crt_wcsncpy(
    context: &CallContext,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let destination = context.args[0];
    let source = context.args[1];
    let count = context.args[2];
    if destination == 0 {
        return Err(ERROR_NOACCESS);
    }
    if count == 0 {
        return Ok(destination);
    }
    if source == 0 {
        return Err(ERROR_NOACCESS);
    }
    let bytes = count.checked_mul(2).ok_or(ERROR_INVALID_PARAMETER)?;
    backend.validate_write(destination, bytes)?;
    let mut copied = 0u64;
    let mut ended = false;
    while copied < count {
        if ended {
            let remaining = count - copied;
            let batch = core::cmp::min(remaining, 256);
            for index in 0..batch {
                backend.write(
                    destination + (copied + index) * 2,
                    &0u16.to_le_bytes(),
                )?;
            }
            copied += batch;
        } else {
            let mut unit_bytes = [0u8; 2];
            backend.read(source + copied * 2, &mut unit_bytes)?;
            backend.write(destination + copied * 2, &unit_bytes)?;
            copied += 1;
            if u16::from_le_bytes(unit_bytes) == 0 {
                ended = true;
            }
        }
    }
    Ok(destination)
}

/// Legacy `WriteFile` path for handles that name a guest file descriptor.
pub(crate) fn write_file_guest(
    context: &CallContext,
    runtime: &mut Runtime,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let handle_value = context.args[0];
    let buffer = context.args[1];
    let count = context.args[2] as u32;
    let out_ptr = context.args[3];
    let Some(handle) = runtime.file_handle(handle_value) else {
        let _ = write_u32_if(backend, out_ptr, 0);
        return Err(ERROR_INVALID_HANDLE);
    };
    if handle.access & (GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA) == 0 {
        let _ = write_u32_if(backend, out_ptr, 0);
        return Err(ERROR_ACCESS_DENIED);
    }
    if count != 0 {
        if buffer == 0 || backend.validate_read(buffer, count as u64).is_err() {
            let _ = write_u32_if(backend, out_ptr, 0);
            return Err(ERROR_NOACCESS);
        }
    }
    if out_ptr != 0 && backend.validate_write(out_ptr, 4).is_err() {
        return Err(ERROR_NOACCESS);
    }
    let mut written = 0u32;
    let mut chunk = [0u8; 256];
    while written < count {
        let want = core::cmp::min(chunk.len() as u32, count - written) as usize;
        backend.read(buffer + written as u64, &mut chunk[..want])?;
        let wrote = backend.write_guest_file(
            handle.fd,
            handle.position + written as u64,
            &chunk[..want],
        )?;
        written += wrote as u32;
        if wrote < want {
            break;
        }
    }
    let _ = runtime.set_file_position(handle_value, handle.position + written as u64);
    write_u32_if(backend, out_ptr, written)?;
    Ok(1)
}
