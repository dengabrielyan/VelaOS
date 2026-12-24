use std::boxed::Box;
use std::vec;
use std::vec::Vec;

use crate::backend::{ConsoleStream, GuestBackend, HostFileStat};
use crate::call::CallContext;
use crate::catalog::ApiFunction;
use crate::error::*;
use crate::runtime::{
    EnvironmentVar, LaunchParameters, Runtime, HEAP_BASE, MODULE_KERNEL32, MODULE_UCRTBASE,
    PROCESS_HEAP_HANDLE,
};
use crate::window::{clear_window_calls, register_window_call, WindowCall};
use crate::DispatchResult;

const TEST_BASE: u64 = 0x0000_0000_3000_0000;
const TEST_PAGES: u64 = 24;
const STACK_RSP: u64 = TEST_BASE + 0x1_0000;
const THUNK_BASE: u64 = 0x0000_7FFF_0001_0000;
const IMAGE_BASE: u64 = 0x0000_7FFF_0000_0000;

struct MockFile {
    fd: u32,
    data: Vec<u8>,
}

struct MockBackend {
    pages: Vec<(u64, Box<[u8; 4096]>, bool)>,
    files: Vec<MockFile>,
    next_fd: u32,
    console: Vec<u8>,
    last_error: u32,
    exit_code: Option<u32>,
}

impl MockBackend {
    fn new() -> Self {
        let mut backend = Self {
            pages: Vec::new(),
            files: Vec::new(),
            next_fd: 1,
            console: Vec::new(),
            last_error: 0,
            exit_code: None,
        };
        backend
            .map_zeroed_pages(TEST_BASE, TEST_PAGES * 4096, true)
            .unwrap();
        backend
    }

    fn page_mut(&mut self, va: u64) -> Option<&mut Box<[u8; 4096]>> {
        let page = va & !0xFFF;
        self.pages
            .iter_mut()
            .find(|(mapped, _, _)| *mapped == page)
            .map(|(_, data, _)| data)
    }

    fn write_at(&mut self, va: u64, bytes: &[u8]) {
        self.write(va, bytes).unwrap();
    }

    fn write_u32_at(&mut self, va: u64, value: u32) {
        self.write_at(va, &value.to_le_bytes());
    }

    fn write_u64_at(&mut self, va: u64, value: u64) {
        self.write_at(va, &value.to_le_bytes());
    }

    fn read_bytes(&mut self, va: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; len];
        self.read(va, &mut bytes).unwrap();
        bytes
    }

    fn read_u32(&mut self, va: u64) -> u32 {
        let bytes = self.read_bytes(va, 4);
        u32::from_le_bytes(bytes.try_into().unwrap())
    }

    fn read_u64(&mut self, va: u64) -> u64 {
        let bytes = self.read_bytes(va, 8);
        u64::from_le_bytes(bytes.try_into().unwrap())
    }

    fn write_utf16(&mut self, va: u64, text: &str) -> u64 {
        let mut offset = 0u64;
        for unit in text.encode_utf16().chain(core::iter::once(0)) {
            self.write_at(va + offset, &unit.to_le_bytes());
            offset += 2;
        }
        va
    }

    fn read_utf16_z(&mut self, va: u64) -> String {
        let mut units = Vec::new();
        let mut offset = 0u64;
        loop {
            let bytes = self.read_bytes(va + offset, 2);
            let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
            if unit == 0 {
                break;
            }
            units.push(unit);
            offset += 2;
        }
        String::from_utf16(&units).unwrap()
    }
}

impl GuestBackend for MockBackend {
    fn read(&mut self, va: u64, out: &mut [u8]) -> WinResult<()> {
        self.validate_read(va, out.len() as u64)?;
        let mut done = 0usize;
        while done < out.len() {
            let current = va + done as u64;
            let offset = (current & 0xFFF) as usize;
            let page = self.page_mut(current).ok_or(ERROR_NOACCESS)?;
            let chunk = core::cmp::min(out.len() - done, 4096 - offset);
            out[done..done + chunk].copy_from_slice(&page[offset..offset + chunk]);
            done += chunk;
        }
        Ok(())
    }

    fn write(&mut self, va: u64, data: &[u8]) -> WinResult<()> {
        self.validate_write(va, data.len() as u64)?;
        let mut done = 0usize;
        while done < data.len() {
            let current = va + done as u64;
            let offset = (current & 0xFFF) as usize;
            let page = self.page_mut(current).ok_or(ERROR_NOACCESS)?;
            let chunk = core::cmp::min(data.len() - done, 4096 - offset);
            page[offset..offset + chunk].copy_from_slice(&data[done..done + chunk]);
            done += chunk;
        }
        Ok(())
    }

    fn validate_read(&mut self, va: u64, len: u64) -> WinResult<()> {
        if len == 0 {
            return Ok(());
        }
        va.checked_add(len).ok_or(ERROR_NOACCESS)?;
        let mut page = va & !0xFFF;
        let end = va + len;
        while page < end {
            if !self.pages.iter().any(|(mapped, _, _)| *mapped == page) {
                return Err(ERROR_NOACCESS);
            }
            page += 4096;
        }
        Ok(())
    }

    fn validate_write(&mut self, va: u64, len: u64) -> WinResult<()> {
        if len == 0 {
            return Ok(());
        }
        va.checked_add(len).ok_or(ERROR_NOACCESS)?;
        let mut page = va & !0xFFF;
        let end = va + len;
        while page < end {
            let Some((_, _, writable)) = self
                .pages
                .iter()
                .find(|(mapped, _, _)| *mapped == page)
            else {
                return Err(ERROR_NOACCESS);
            };
            if !writable {
                return Err(ERROR_NOACCESS);
            }
            page += 4096;
        }
        Ok(())
    }

    fn map_zeroed_pages(&mut self, va: u64, len: u64, writable: bool) -> WinResult<()> {
        if va & 0xFFF != 0 || len & 0xFFF != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut page = va;
        while page < va + len {
            if !self.pages.iter().any(|(mapped, _, _)| *mapped == page) {
                self.pages.push((page, Box::new([0u8; 4096]), writable));
            }
            page += 4096;
        }
        Ok(())
    }

    fn console_write(&mut self, _stream: ConsoleStream, bytes: &[u8]) -> WinResult<()> {
        self.console.extend_from_slice(bytes);
        Ok(())
    }

    fn set_last_error(&mut self, code: u32) {
        self.last_error = code;
    }

    fn last_error(&self) -> u32 {
        self.last_error
    }

    fn request_exit(&mut self, code: u32) {
        self.exit_code = Some(code);
    }

    fn api_thunk_address(&self, id: u16) -> u64 {
        THUNK_BASE + 512 + id as u64 * 16
    }

    fn legacy_export_address(&mut self, module: &str, name: &str) -> Option<u64> {
        if module.eq_ignore_ascii_case("kernel32.dll") && name == "GetStdHandle" {
            Some(THUNK_BASE)
        } else {
            None
        }
    }

    fn open_guest_file(
        &mut self,
        path: &str,
        desired_access: u32,
        _disposition: u32,
    ) -> WinResult<u32> {
        if desired_access & (GENERIC_WRITE | FILE_WRITE_DATA) != 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        if path.eq_ignore_ascii_case("C:\\DATA\\HELLO.TXT")
            || path.eq_ignore_ascii_case("HELLO.TXT")
        {
            let fd = self.next_fd;
            self.next_fd += 1;
            self.files.push(MockFile {
                fd,
                data: b"Hello world".to_vec(),
            });
            Ok(fd)
        } else {
            Err(ERROR_FILE_NOT_FOUND)
        }
    }

    fn read_guest_file(
        &mut self,
        fd: u32,
        offset: u64,
        out: &mut [u8],
    ) -> WinResult<usize> {
        let file = self.files.iter().find(|f| f.fd == fd).ok_or(ERROR_INVALID_HANDLE)?;
        let offset = offset as usize;
        if offset >= file.data.len() {
            return Ok(0);
        }
        let count = core::cmp::min(out.len(), file.data.len() - offset);
        out[..count].copy_from_slice(&file.data[offset..offset + count]);
        Ok(count)
    }

    fn write_guest_file(
        &mut self,
        _fd: u32,
        _offset: u64,
        _data: &[u8],
    ) -> WinResult<usize> {
        Err(ERROR_ACCESS_DENIED)
    }

    fn guest_file_size(&mut self, fd: u32) -> WinResult<u64> {
        self.files
            .iter()
            .find(|f| f.fd == fd)
            .map(|f| f.data.len() as u64)
            .ok_or(ERROR_INVALID_HANDLE)
    }

    fn close_guest_file(&mut self, fd: u32) -> WinResult<()> {
        let index = self
            .files
            .iter()
            .position(|f| f.fd == fd)
            .ok_or(ERROR_INVALID_HANDLE)?;
        self.files.swap_remove(index);
        Ok(())
    }

    fn guest_file_stat(&mut self, path: &str) -> WinResult<HostFileStat> {
        if path.eq_ignore_ascii_case("C:\\DATA\\HELLO.TXT")
            || path.eq_ignore_ascii_case("HELLO.TXT")
        {
            Ok(HostFileStat {
                size: 11,
                is_dir: false,
                attributes: FILE_ATTRIBUTE_READONLY,
            })
        } else {
            Err(ERROR_FILE_NOT_FOUND)
        }
    }

    fn current_directory(&mut self, out: &mut [u8]) -> WinResult<usize> {
        let path = b"\\EFI\\RUSTOS";
        if out.len() < path.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        out[..path.len()].copy_from_slice(path);
        Ok(path.len())
    }
}

fn runtime() -> Runtime {
    let environment = [
        EnvironmentVar {
            name: "PATH",
            value: "C:\\BIN",
        },
        EnvironmentVar {
            name: "MODE",
            value: "test",
        },
    ];
    let parameters = LaunchParameters {
        executable_path: "C:\\APPS\\demo.exe",
        command_line: "\"C:\\Apps\\demo.exe\" \"hello world\" 42",
        environment: &environment,
    };
    let mut runtime = Runtime::new();
    runtime.reset();
    runtime.configure(parameters).unwrap();
    runtime.set_image_base(IMAGE_BASE);
    runtime.set_imported_modules(MODULE_KERNEL32 | MODULE_UCRTBASE);
    runtime
}

fn invoke(
    runtime: &mut Runtime,
    backend: &mut MockBackend,
    function: ApiFunction,
    args: [u64; 4],
    stack_args: &[u64],
) -> DispatchResult {
    for (index, value) in stack_args.iter().enumerate() {
        backend.write_u64_at(STACK_RSP + 0x38 + index as u64 * 8, *value);
    }
    let context = CallContext {
        id: function.id(),
        args,
        user_rsp: STACK_RSP,
    };
    crate::dispatch(function, &context, runtime, backend)
}

fn write_bytes(backend: &mut MockBackend, at: u64, bytes: &[u8]) -> u64 {
    backend.write_at(at, bytes);
    backend.write_at(at + bytes.len() as u64, &[0]);
    at
}

fn read_cstr(backend: &mut MockBackend, at: u64) -> String {
    let mut bytes = Vec::new();
    let mut offset = 0u64;
    loop {
        let byte = backend.read_bytes(at + offset, 1)[0];
        if byte == 0 {
            break;
        }
        bytes.push(byte);
        offset += 1;
    }
    String::from_utf8(bytes).unwrap()
}

#[test]
fn arguments_environment_and_crt_startup_values_are_real() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();

    let cmd = invoke(&mut runtime, &mut backend, ApiFunction::GetCommandLineA, [0; 4], &[]);
    assert_eq!(cmd.error, 0);
    assert_eq!(
        read_cstr(&mut backend, cmd.value),
        "\"C:\\Apps\\demo.exe\" \"hello world\" 42"
    );

    let cmd_w = invoke(&mut runtime, &mut backend, ApiFunction::GetCommandLineW, [0; 4], &[]);
    assert_eq!(cmd_w.error, 0);
    assert_eq!(
        backend.read_utf16_z(cmd_w.value),
        "\"C:\\Apps\\demo.exe\" \"hello world\" 42"
    );

    let path_ptr = write_bytes(&mut backend, TEST_BASE + 0x100, b"PATH");
    let out = TEST_BASE + 0x200;
    let result = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetEnvironmentVariableA,
        [path_ptr, out, 260, 0],
        &[],
    );
    assert_eq!(result.value, 6);
    assert_eq!(read_cstr(&mut backend, out), "C:\\BIN");

    let missing = write_bytes(&mut backend, TEST_BASE + 0x120, b"NOPE");
    let result = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetEnvironmentVariableA,
        [missing, out, 260, 0],
        &[],
    );
    assert_eq!(result.value, 0);
    assert_eq!(result.error, ERROR_ENVVAR_NOT_FOUND);

    let mode = TEST_BASE + 0x140;
    backend.write_utf16(mode, "MODE");
    let wide_out = TEST_BASE + 0x400;
    let result = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetEnvironmentVariableW,
        [mode, wide_out, 64, 0],
        &[],
    );
    assert_eq!(result.value, 4);
    assert_eq!(backend.read_utf16_z(wide_out), "test");

    let result = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetEnvironmentStringsW,
        [0; 4],
        &[],
    );
    assert_eq!(result.error, 0);
    let env_ptr = result.value;
    assert!(env_ptr >= HEAP_BASE);
    let mut found_path = false;
    let mut found_mode = false;
    let mut cursor = env_ptr;
    loop {
        let value = backend.read_utf16_z(cursor);
        if value.is_empty() {
            break;
        }
        found_path |= value == "PATH=C:\\BIN";
        found_mode |= value == "MODE=test";
        cursor += (value.encode_utf16().count() as u64 + 1) * 2;
    }
    assert!(found_path && found_mode);
    let free = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::FreeEnvironmentStringsW,
        [env_ptr, 0, 0, 0],
        &[],
    );
    assert_eq!(free.value, 1);

    let argc_ptr = invoke(&mut runtime, &mut backend, ApiFunction::CrtPArgc, [0; 4], &[])
        .value;
    assert_eq!(backend.read_u32(argc_ptr), 3);
    let argv_cell = invoke(&mut runtime, &mut backend, ApiFunction::CrtPArgv, [0; 4], &[])
        .value;
    let argv = backend.read_u64(argv_cell);
    let arg0 = backend.read_u64(argv);
    let arg1 = backend.read_u64(argv + 8);
    let arg2 = backend.read_u64(argv + 16);
    assert_eq!(read_cstr(&mut backend, arg0), "C:\\Apps\\demo.exe");
    assert_eq!(read_cstr(&mut backend, arg1), "hello world");
    assert_eq!(read_cstr(&mut backend, arg2), "42");
    assert_eq!(backend.read_u64(argv + 24), 0);

    let wargv_cell = invoke(&mut runtime, &mut backend, ApiFunction::CrtPWargv, [0; 4], &[])
        .value;
    let wargv = backend.read_u64(wargv_cell);
    let warg2 = backend.read_u64(wargv + 16);
    assert_eq!(backend.read_utf16_z(warg2), "42");

    let mode_name = write_bytes(&mut backend, TEST_BASE + 0x160, b"MODE");
    let env_value = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtGetenv,
        [mode_name, 0, 0, 0],
        &[],
    );
    assert_ne!(env_value.value, 0);
    assert_eq!(read_cstr(&mut backend, env_value.value), "test");

    let dir = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetCurrentDirectoryW,
        [64, wide_out, 0, 0],
        &[],
    );
    assert_eq!(dir.value, 11);
    assert_eq!(backend.read_utf16_z(wide_out), "\\EFI\\RUSTOS");
}

#[test]
fn guest_file_io_uses_descriptor_handles_and_checks_every_pointer() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();
    let path = TEST_BASE + 0x100;
    backend.write_utf16(path, "C:\\DATA\\HELLO.TXT");

    let created = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CreateFileW,
        [path, GENERIC_READ as u64, 0, 0],
        &[OPEN_EXISTING as u64, 0, 0],
    );
    assert_eq!(created.error, 0);
    let handle = created.value;
    assert_ne!(handle, u64::MAX);
    assert!(runtime.is_file_handle(handle));

    let size_ptr = TEST_BASE + 0x300;
    let size = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetFileSizeEx,
        [handle, size_ptr, 0, 0],
        &[],
    );
    assert_eq!(size.value, 1);
    assert_eq!(backend.read_u64(size_ptr), 11);

    let new_pos = TEST_BASE + 0x308;
    let seek = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::SetFilePointerEx,
        [handle, 2, new_pos, FILE_BEGIN as u64],
        &[],
    );
    assert_eq!(seek.value, 1);
    assert_eq!(backend.read_u64(new_pos), 2);

    let buffer = TEST_BASE + 0x400;
    let count = TEST_BASE + 0x310;
    let read = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::ReadFile,
        [handle, buffer, 4, count],
        &[0],
    );
    assert_eq!(read.value, 1);
    assert_eq!(backend.read_u32(count), 4);
    assert_eq!(backend.read_bytes(buffer, 4), b"llo ");

    let bad_read = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::ReadFile,
        [handle, 0, 1, count],
        &[0],
    );
    assert_eq!(bad_read.value, 0);
    assert_eq!(bad_read.error, ERROR_NOACCESS);
    assert_eq!(backend.read_u32(count), 0);

    let read_only_attrs = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetFileAttributesW,
        [path, 0, 0, 0],
        &[],
    );
    assert_eq!(read_only_attrs.value, FILE_ATTRIBUTE_READONLY as u64);

    let closed = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CloseHandle,
        [handle, 0, 0, 0],
        &[],
    );
    assert_eq!(closed.value, 1);
    let after_close = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::ReadFile,
        [handle, buffer, 1, count],
        &[0],
    );
    assert_eq!(after_close.value, 0);
    assert_eq!(after_close.error, ERROR_INVALID_HANDLE);
    assert_eq!(backend.read_u32(count), 0);

    let missing_path = TEST_BASE + 0x120;
    backend.write_utf16(missing_path, "C:\\DATA\\MISSING.TXT");
    let missing = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CreateFileW,
        [missing_path, GENERIC_READ as u64, 0, 0],
        &[OPEN_EXISTING as u64, 0, 0],
    );
    assert_eq!(missing.value, u64::MAX);
    assert_eq!(missing.error, ERROR_FILE_NOT_FOUND);

    let writable = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CreateFileW,
        [path, GENERIC_WRITE as u64, 0, 0],
        &[CREATE_ALWAYS as u64, 0, 0],
    );
    assert_eq!(writable.value, u64::MAX);
    assert_eq!(writable.error, ERROR_ACCESS_DENIED);
}

#[test]
fn guest_heap_virtual_memory_and_crt_memory_are_backed_by_mapped_pages() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();

    let heap = invoke(&mut runtime, &mut backend, ApiFunction::GetProcessHeap, [0; 4], &[]);
    assert_eq!(heap.value, PROCESS_HEAP_HANDLE);
    let block = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::HeapAlloc,
        [heap.value, HEAP_ZERO_MEMORY as u64, 64, 0],
        &[],
    );
    assert_eq!(block.error, 0);
    assert!(block.value >= HEAP_BASE);
    assert_eq!(backend.read_bytes(block.value, 64), vec![0u8; 64]);
    backend.write_at(block.value, b"pattern");
    let size = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::HeapSize,
        [heap.value, 0, block.value, 0],
        &[],
    );
    assert_eq!(size.value, 64);

    let grown = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::HeapReAlloc,
        [heap.value, HEAP_ZERO_MEMORY as u64, block.value, 128],
        &[],
    );
    assert_eq!(grown.error, 0);
    assert_eq!(backend.read_bytes(grown.value, 7), b"pattern");
    assert_eq!(backend.read_bytes(grown.value + 64, 8), vec![0u8; 8]);
    let freed = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::HeapFree,
        [heap.value, 0, grown.value, 0],
        &[],
    );
    assert_eq!(freed.value, 1);

    let invalid_heap = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::HeapAlloc,
        [123, 0, 8, 0],
        &[],
    );
    assert_eq!(invalid_heap.value, 0);
    assert_eq!(invalid_heap.error, ERROR_INVALID_HANDLE);

    let virt = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualAlloc,
        [0, 8192, (MEM_COMMIT | MEM_RESERVE) as u64, PAGE_READWRITE as u64],
        &[],
    );
    assert_eq!(virt.error, 0);
    assert_eq!(virt.value & 0xFFF, 0);
    assert_eq!(backend.read_bytes(virt.value, 32), vec![0u8; 32]);
    backend.write_u32_at(virt.value + 16, 0x1234_5678);
    let old_protect = TEST_BASE + 0x500;
    let protect = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualProtect,
        [virt.value, 8192, PAGE_READWRITE as u64, old_protect],
        &[],
    );
    assert_eq!(protect.value, 1);
    assert_eq!(backend.read_u32(old_protect), PAGE_READWRITE);
    let vfree = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualFree,
        [virt.value, 0, MEM_RELEASE as u64, 0],
        &[],
    );
    assert_eq!(vfree.value, 1);

    let zero = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtCalloc,
        [8, 4, 0, 0],
        &[],
    );
    assert_ne!(zero.value, 0);
    assert_eq!(backend.read_bytes(zero.value, 32), vec![0u8; 32]);
    let source = TEST_BASE + 0x600;
    backend.write_at(source, b"abcdefgh");
    let copied = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtMemcpy,
        [zero.value, source, 8, 0],
        &[],
    );
    assert_eq!(copied.value, zero.value);
    assert_eq!(backend.read_bytes(zero.value, 8), b"abcdefgh");
    let memset = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtMemset,
        [zero.value + 4, b'X' as u64, 4, 0],
        &[],
    );
    assert_eq!(memset.value, zero.value + 4);
    assert_eq!(backend.read_bytes(zero.value, 8), b"abcdXXXX");
    let cmp = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtMemcmp,
        [zero.value, source, 4, 0],
        &[],
    );
    assert_eq!(cmp.value, 0);
    let strlen = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtStrlen,
        [source, 0, 0, 0],
        &[],
    );
    assert_eq!(strlen.value, 8);
    let realloc = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtRealloc,
        [zero.value, 64, 0, 0],
        &[],
    );
    assert_eq!(realloc.error, 0);
    assert_eq!(backend.read_bytes(realloc.value, 4), b"abcd");
    let crt_free = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtFree,
        [realloc.value, 0, 0, 0],
        &[],
    );
    assert_eq!(crt_free.error, 0);
}

fn window_probe(
    context: usize,
    call: &WindowCall,
    _backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    assert_eq!(call.function, ApiFunction::UserGetSystemMetrics);
    Ok(context as u64 + call.args[0])
}

#[test]
fn dll_resolution_crt_stdio_and_window_gateway_are_real_dispatch() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();
    clear_window_calls();

    let module = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetModuleHandleA,
        [0; 4],
        &[],
    );
    assert_eq!(module.value, IMAGE_BASE);

    let ucrt = TEST_BASE + 0x100;
    backend.write_utf16(ucrt, "ucrtbase.dll");
    let handle = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetModuleHandleW,
        [ucrt, 0, 0, 0],
        &[],
    );
    assert_ne!(handle.value, 0);

    let proc_name = write_bytes(&mut backend, TEST_BASE + 0x140, b"strlen");
    let proc = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetProcAddress,
        [handle.value, proc_name, 0, 0],
        &[],
    );
    assert_eq!(
        proc.value,
        backend.api_thunk_address(ApiFunction::CrtStrlen.id())
    );
    let legacy_name = write_bytes(&mut backend, TEST_BASE + 0x160, b"GetStdHandle");
    let kernel32_path = write_bytes(&mut backend, TEST_BASE + 0x180, b"kernel32.dll");
    let k32 = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::LoadLibraryA,
        [kernel32_path, 0, 0, 0],
        &[],
    );
    assert_ne!(k32.value, 0);
    let legacy = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetProcAddress,
        [k32.value, legacy_name, 0, 0],
        &[],
    );
    assert_eq!(legacy.value, THUNK_BASE);
    let missing_name = write_bytes(&mut backend, TEST_BASE + 0x1A0, b"NotReal");
    let missing = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetProcAddress,
        [handle.value, missing_name, 0, 0],
        &[],
    );
    assert_eq!(missing.value, 0);
    assert_eq!(missing.error, ERROR_PROC_NOT_FOUND);
    let freed = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::FreeLibrary,
        [k32.value, 0, 0, 0],
        &[],
    );
    assert_eq!(freed.value, 1);

    let file = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtIobFunc,
        [1, 0, 0, 0],
        &[],
    );
    assert_ne!(file.value, 0);
    let message = TEST_BASE + 0x200;
    backend.write_at(message, b"stdout\n");
    let written = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtFwrite,
        [message, 1, 7, file.value],
        &[],
    );
    assert_eq!(written.value, 7);
    assert_eq!(backend.console, b"stdout\n");

    let exit = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtExit,
        [17, 0, 0, 0],
        &[],
    );
    assert_eq!(exit.exit_code, Some(17));

    let call = crate::CallContext {
        id: ApiFunction::UserGetSystemMetrics.id(),
        args: [4, 0, 0, 0],
        user_rsp: STACK_RSP,
    };
    let missing_gateway = crate::dispatch(
        ApiFunction::UserGetSystemMetrics,
        &call,
        &mut runtime,
        &mut backend,
    );
    assert_eq!(missing_gateway.value, 0);
    assert_eq!(missing_gateway.error, ERROR_CALL_NOT_IMPLEMENTED);

    assert!(register_window_call(
        ApiFunction::UserGetSystemMetrics,
        100,
        window_probe
    ));
    let proxied = crate::dispatch(
        ApiFunction::UserGetSystemMetrics,
        &call,
        &mut runtime,
        &mut backend,
    );
    assert_eq!(proxied.value, 104);
    assert_eq!(proxied.error, 0);
    clear_window_calls();
}

#[test]
fn first_missing_kernel32_and_ucrt_string_calls_work() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();
    let wide_a = TEST_BASE + 0x100;
    let wide_b = TEST_BASE + 0x180;
    let wide_out = TEST_BASE + 0x200;
    backend.write_utf16(wide_a, "Hello");
    backend.write_utf16(wide_b, "hello");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::LstrcmpW,
            [wide_a, wide_b, 0, 0],
            &[],
        )
        .value,
        0xFFFF_FFE0
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::LstrcmpiW,
            [wide_a, wide_b, 0, 0],
            &[],
        )
        .value,
        0
    );
    let ansi_a = write_bytes(&mut backend, TEST_BASE + 0x240, b"abc");
    let ansi_b = write_bytes(&mut backend, TEST_BASE + 0x260, b"ABC");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::LstrcmpA,
            [ansi_a, ansi_b, 0, 0],
            &[],
        )
        .value,
        32
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::LstrcmpiA,
            [ansi_a, ansi_b, 0, 0],
            &[],
        )
        .value,
        0
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::IsBadStringPtrW,
            [wide_a, 32, 0, 0],
            &[],
        )
        .value,
        0
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::IsBadStringPtrA,
            [0x4000_0000, 32, 0, 0],
            &[],
        )
        .value,
        1
    );
    let found = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtWcschr,
        [wide_a, b'l' as u64, 0, 0],
        &[],
    );
    assert_eq!(found.value, wide_a + 4);
    let last = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtWcsrchr,
        [wide_a, b'l' as u64, 0, 0],
        &[],
    );
    assert_eq!(last.value, wide_a + 6);
    let copied = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtWcscpy,
        [wide_out, wide_a, 0, 0],
        &[],
    );
    assert_eq!(copied.value, wide_out);
    assert_eq!(backend.read_utf16_z(wide_out), "Hello");
    let space = TEST_BASE + 0x300;
    backend.write_utf16(space, " world");
    let appended = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtWcscat,
        [wide_out, space, 0, 0],
        &[],
    );
    assert_eq!(appended.value, wide_out);
    assert_eq!(backend.read_utf16_z(wide_out), "Hello world");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtWcsnicmp,
            [wide_a, wide_b, 5, 0],
            &[],
        )
        .value,
        0
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtWcsncmp,
            [wide_a, wide_b, 5, 0],
            &[],
        )
        .value,
        0xFFFF_FFE0
    );
}

#[test]
fn file_offsets_reach_eof_cleanly_and_virtual_release_is_exact() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();
    let path = TEST_BASE + 0x100;
    backend.write_utf16(path, "c:\\data\\hello.txt");
    let handle = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CreateFileW,
        [path, GENERIC_READ as u64, 0, 0],
        &[OPEN_EXISTING as u64, 0, 0],
    )
    .value;
    assert_ne!(handle, u64::MAX);
    let buffer = TEST_BASE + 0x300;
    let count = TEST_BASE + 0x400;
    let pos = TEST_BASE + 0x408;
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::SetFilePointerEx,
            [handle, 2, pos, FILE_BEGIN as u64],
            &[],
        )
        .value,
        1
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ReadFile,
            [handle, buffer, 4, count],
            &[0],
        )
        .value,
        1
    );
    assert_eq!(backend.read_bytes(buffer, 4), b"llo ");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ReadFile,
            [handle, buffer, 8, count],
            &[0],
        )
        .value,
        1
    );
    assert_eq!(backend.read_u32(count), 5);
    assert_eq!(backend.read_bytes(buffer, 5), b"world");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ReadFile,
            [handle, buffer, 8, count],
            &[0],
        )
        .value,
        1
    );
    assert_eq!(backend.read_u32(count), 0);
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CloseHandle,
            [handle, 0, 0, 0],
            &[],
        )
        .value,
        1
    );

    let base = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualAlloc,
        [0, 8192, (MEM_COMMIT | MEM_RESERVE) as u64, PAGE_READWRITE as u64],
        &[],
    )
    .value;
    assert_ne!(base, 0);
    let wrong_base = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualFree,
        [base + 4096, 0, MEM_RELEASE as u64, 0],
        &[],
    );
    assert_eq!(wrong_base.value, 0);
    assert_eq!(wrong_base.error, ERROR_INVALID_PARAMETER);
    let wrong_size = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualFree,
        [base, 4096, MEM_RELEASE as u64, 0],
        &[],
    );
    assert_eq!(wrong_size.value, 0);
    assert_eq!(wrong_size.error, ERROR_INVALID_PARAMETER);
    backend.write_at(base, b"still-live");
    assert_eq!(backend.read_bytes(base, 10), b"still-live");
    let decommit = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualFree,
        [base, 4096, MEM_DECOMMIT as u64, 0],
        &[],
    );
    assert_eq!(decommit.value, 0);
    assert_eq!(decommit.error, ERROR_INVALID_PARAMETER);
    let released = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::VirtualFree,
        [base, 0, MEM_RELEASE as u64, 0],
        &[],
    );
    assert_eq!(released.value, 1);
}

#[test]
fn console_codepages_and_file_attributes_ex_are_real() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();

    assert_eq!(
        invoke(&mut runtime, &mut backend, ApiFunction::GetConsoleCP, [0; 4], &[]).value,
        CP_UTF8 as u64
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::GetConsoleOutputCP,
            [0; 4],
            &[],
        )
        .value,
        CP_UTF8 as u64
    );
    let set_ok = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::SetConsoleCP,
        [CP_UTF8 as u64, 0, 0, 0],
        &[],
    );
    assert_eq!(set_ok.value, 1);
    assert_eq!(set_ok.error, 0);
    let set_output = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::SetConsoleOutputCP,
        [CP_UTF8 as u64, 0, 0, 0],
        &[],
    );
    assert_eq!(set_output.value, 1);
    let unsupported = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::SetConsoleOutputCP,
        [1252, 0, 0, 0],
        &[],
    );
    assert_eq!(unsupported.value, 0);
    assert_eq!(unsupported.error, ERROR_INVALID_PARAMETER);

    let wide_path = TEST_BASE + 0x2000;
    backend.write_utf16(wide_path, "c:\\data\\hello.txt");
    let info = TEST_BASE + 0x2200;
    backend.write_at(info, &[0xAA; 36]);
    let result = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetFileAttributesExW,
        [wide_path, 0, info, 0],
        &[],
    );
    assert_eq!(result.value, 1);
    assert_eq!(result.error, 0);
    assert_eq!(backend.read_u32(info), FILE_ATTRIBUTE_READONLY);
    assert_eq!(backend.read_bytes(info + 4, 24), [0u8; 24]);
    assert_eq!(backend.read_u32(info + 28), 0);
    assert_eq!(backend.read_u32(info + 32), 11);

    backend.write_at(info, &[0x55; 36]);
    let bad_level = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetFileAttributesExW,
        [wide_path, 1, info, 0],
        &[],
    );
    assert_eq!(bad_level.value, 0);
    assert_eq!(bad_level.error, ERROR_INVALID_PARAMETER);
    assert_eq!(backend.read_bytes(info, 36), [0x55; 36]);

    let missing_path = TEST_BASE + 0x2300;
    backend.write_utf16(missing_path, "C:\\MISSING.TXT");
    let missing = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetFileAttributesExW,
        [missing_path, 0, info, 0],
        &[],
    );
    assert_eq!(missing.value, 0);
    assert_eq!(missing.error, ERROR_FILE_NOT_FOUND);
    assert_eq!(backend.read_bytes(info, 36), [0x55; 36]);

    let ansi_path = write_bytes(&mut backend, TEST_BASE + 0x2400, b"HELLO.TXT");
    let info_a = TEST_BASE + 0x2500;
    let result_a = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::GetFileAttributesExA,
        [ansi_path, 0, info_a, 0],
        &[],
    );
    assert_eq!(result_a.value, 1);
    assert_eq!(backend.read_u32(info_a), FILE_ATTRIBUTE_READONLY);
    assert_eq!(backend.read_u32(info_a + 32), 11);
}

#[test]
fn temp_path_and_environment_expansion_follow_win32_buffer_rules() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();

    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::GetTempPathA,
            [0, 0, 0, 0],
            &[],
        )
        .value,
        13
    );
    let temp_a = TEST_BASE + 0x1000;
    backend.write_at(temp_a, b"KEEP");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::GetTempPathA,
            [4, temp_a, 0, 0],
            &[],
        )
        .value,
        13
    );
    assert_eq!(backend.read_bytes(temp_a, 4), b"KEEP");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::GetTempPathA,
            [32, temp_a, 0, 0],
            &[],
        )
        .value,
        12
    );
    assert_eq!(read_cstr(&mut backend, temp_a), "\\EFI\\RUSTOS\\");

    let temp_w = TEST_BASE + 0x1300;
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::GetTempPathW,
            [0, 0, 0, 0],
            &[],
        )
        .value,
        13
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::GetTempPathW,
            [32, temp_w, 0, 0],
            &[],
        )
        .value,
        12
    );
    assert_eq!(backend.read_utf16_z(temp_w), "\\EFI\\RUSTOS\\");

    let tmp_environment = [
        EnvironmentVar {
            name: "TMP",
            value: "C:\\TMP",
        },
        EnvironmentVar {
            name: "PATH",
            value: "C:\\BIN",
        },
    ];
    let mut tmp_runtime = Runtime::new();
    tmp_runtime.reset();
    tmp_runtime
        .configure(LaunchParameters {
            executable_path: "C:\\APPS\\demo.exe",
            command_line: "demo.exe",
            environment: &tmp_environment,
        })
        .unwrap();
    tmp_runtime.set_image_base(IMAGE_BASE);
    let temp_from_env = TEST_BASE + 0x1500;
    assert_eq!(
        invoke(
            &mut tmp_runtime,
            &mut backend,
            ApiFunction::GetTempPathW,
            [0, 0, 0, 0],
            &[],
        )
        .value,
        8
    );
    assert_eq!(
        invoke(
            &mut tmp_runtime,
            &mut backend,
            ApiFunction::GetTempPathW,
            [32, temp_from_env, 0, 0],
            &[],
        )
        .value,
        7
    );
    assert_eq!(backend.read_utf16_z(temp_from_env), "C:\\TMP\\");

    let source_a = write_bytes(
        &mut backend,
        TEST_BASE + 0x1800,
        b"P=%PATH%;M=%MODE%;U=%NOPE%;L=100%",
    );
    let expected_a = "P=C:\\BIN;M=test;U=%NOPE%;L=100%";
    let required_a = expected_a.len() as u64 + 1;
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ExpandEnvironmentStringsA,
            [source_a, 0, 0, 0],
            &[],
        )
        .value,
        required_a
    );
    let output_a = TEST_BASE + 0x1A00;
    backend.write_at(output_a, b"KEEP");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ExpandEnvironmentStringsA,
            [source_a, output_a, 4, 0],
            &[],
        )
        .value,
        required_a
    );
    assert_eq!(backend.read_bytes(output_a, 4), b"KEEP");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ExpandEnvironmentStringsA,
            [source_a, output_a, 128, 0],
            &[],
        )
        .value,
        required_a
    );
    assert_eq!(read_cstr(&mut backend, output_a), expected_a);

    let source_w = TEST_BASE + 0x1D00;
    backend.write_utf16(source_w, "P=%PATH%;M=%MODE%");
    let expected_w = "P=C:\\BIN;M=test";
    let required_w = expected_w.encode_utf16().count() as u64 + 1;
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ExpandEnvironmentStringsW,
            [source_w, 0, 0, 0],
            &[],
        )
        .value,
        required_w
    );
    let output_w = TEST_BASE + 0x1E00;
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::ExpandEnvironmentStringsW,
            [source_w, output_w, 64, 0],
            &[],
        )
        .value,
        required_w
    );
    assert_eq!(backend.read_utf16_z(output_w), expected_w);
}

#[test]
fn crt_string_copy_concat_search_and_wcsncpy_are_real() {
    let mut runtime = runtime();
    let mut backend = MockBackend::new();

    let source = write_bytes(&mut backend, TEST_BASE + 0x3000, b"Hello");
    let destination = TEST_BASE + 0x3100;
    let copied = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtStrcpy,
        [destination, source, 0, 0],
        &[],
    );
    assert_eq!(copied.value, destination);
    assert_eq!(read_cstr(&mut backend, destination), "Hello");

    let suffix = write_bytes(&mut backend, TEST_BASE + 0x3200, b" world");
    let appended = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtStrcat,
        [destination, suffix, 0, 0],
        &[],
    );
    assert_eq!(appended.value, destination);
    assert_eq!(read_cstr(&mut backend, destination), "Hello world");

    let invalid = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtStrcpy,
        [0, source, 0, 0],
        &[],
    );
    assert_eq!(invalid.value, 0);
    assert_eq!(invalid.error, ERROR_NOACCESS);

    let search_source = write_bytes(&mut backend, TEST_BASE + 0x3300, b"abca");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtStrrchr,
            [search_source, b'a' as u64, 0, 0],
            &[],
        )
        .value,
        search_source + 3
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtStrrchr,
            [search_source, b'z' as u64, 0, 0],
            &[],
        )
        .value,
        0
    );
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtStrrchr,
            [search_source, 0, 0, 0],
            &[],
        )
        .value,
        search_source + 4
    );

    let haystack = write_bytes(&mut backend, TEST_BASE + 0x3400, b"hello world");
    let needle = write_bytes(&mut backend, TEST_BASE + 0x3500, b"world");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtStrstr,
            [haystack, needle, 0, 0],
            &[],
        )
        .value,
        haystack + 6
    );
    let absent = write_bytes(&mut backend, TEST_BASE + 0x3600, b"xyz");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtStrstr,
            [haystack, absent, 0, 0],
            &[],
        )
        .value,
        0
    );
    let empty = write_bytes(&mut backend, TEST_BASE + 0x3700, b"");
    assert_eq!(
        invoke(
            &mut runtime,
            &mut backend,
            ApiFunction::CrtStrstr,
            [haystack, empty, 0, 0],
            &[],
        )
        .value,
        haystack
    );

    let wide_source = TEST_BASE + 0x3800;
    backend.write_utf16(wide_source, "Hi");
    let wide_destination = TEST_BASE + 0x3900;
    let mut prefill = [0u8; 12];
    for (index, unit) in "XXXXXX".encode_utf16().enumerate() {
        prefill[index * 2..index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    backend.write_at(wide_destination, &prefill);
    let wide_copied = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtWcsncpy,
        [wide_destination, wide_source, 5, 0],
        &[],
    );
    assert_eq!(wide_copied.value, wide_destination);
    assert_eq!(
        backend.read_bytes(wide_destination, 10),
        [b'H', 0, b'i', 0, 0, 0, 0, 0, 0, 0]
    );

    let mut prefill = [0u8; 10];
    for (index, unit) in "ABCDE".encode_utf16().enumerate() {
        prefill[index * 2..index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    backend.write_at(wide_destination, &prefill);
    let exact = invoke(
        &mut runtime,
        &mut backend,
        ApiFunction::CrtWcsncpy,
        [wide_destination, wide_source, 2, 0],
        &[],
    );
    assert_eq!(exact.value, wide_destination);
    assert_eq!(
        backend.read_bytes(wide_destination, 10),
        [b'H', 0, b'i', 0, b'C', 0, b'D', 0, b'E', 0]
    );
}
