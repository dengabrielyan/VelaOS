//! Bridge from `rustos-win-runtime`'s window gateway to the USER32/GDI
//! implementation in this crate.
//!
//! `win-runtime` decodes the first four Win64 register arguments and saves
//! `user_rsp`; this adapter validates and reads argument 5 and later from
//! guest memory through `GuestBackend`, converts guest memory access into
//! [`GuestMemory`], and maps Win32 failures back to `WinResult` so the
//! process-wide `GetLastError` value is updated by the runtime.

use core::cell::RefCell;

use rustos_win_runtime::{
    arg, register_window_call, register_wndproc_lookup, unregister_window_call, ApiFunction,
    CallContext, GuestBackend, WindowCall, WinResult, API_SPECS,
    ERROR_CALL_NOT_IMPLEMENTED,
};

use crate::abi;
use crate::api::{self, GuestMemory};
use crate::MAX_API_ARGS;

struct BackendMemory<'a> {
    backend: RefCell<&'a mut dyn GuestBackend>,
}

impl GuestMemory for BackendMemory<'_> {
    fn read(&self, va: u64, dst: &mut [u8]) -> bool {
        self.backend.borrow_mut().read(va, dst).is_ok()
    }

    fn write(&mut self, va: u64, src: &[u8]) -> bool {
        self.backend.borrow_mut().write(va, src).is_ok()
    }
}

/// Translate a `win-runtime` catalog entry to the stable `win-gui` API id.
///
/// Both catalogs share export names; deriving the id from the catalog DLL
/// and export name avoids a second hand-maintained mapping table.
pub fn api_id_for(function: ApiFunction) -> Option<u32> {
    let spec = API_SPECS.get(function.id() as usize)?;
    let name = spec.names.first()?;
    let dll = spec.dlls.first()?;
    abi::lookup_import(dll.as_bytes(), name.as_bytes())
}

fn window_call_handler(
    _context: usize,
    call: &WindowCall,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let Some(api_id) = api_id_for(call.function) else {
        return Err(ERROR_CALL_NOT_IMPLEMENTED);
    };
    let mut args = [0u64; MAX_API_ARGS];
    args[..4].copy_from_slice(&call.args);
    let context = CallContext {
        id: call.function.id(),
        args: call.args,
        user_rsp: call.user_rsp,
    };
    for (index, slot) in args.iter_mut().enumerate().skip(4) {
        match arg(&context, backend, index) {
            Ok(value) => *slot = value,
            Err(_) => break,
        }
    }

    let mut memory = BackendMemory {
        backend: RefCell::new(backend),
    };
    let value = api::dispatch_args(api_id, &args, &mut memory);
    let error = api::take_error();
    if error != 0 {
        return Err(error);
    }
    Ok(value)
}

/// Register every supported USER32/GDI catalog entry with `win-runtime`.
///
/// Safe to call more than once: `register_window_call` replaces an existing
/// route for the same function. Returns the number of mapped functions.
pub fn register_all() -> usize {
    let mut registered = 0usize;
    register_wndproc_lookup(Some(api::wndproc_for));
    for spec in API_SPECS {
        if spec.function.is_window_gateway()
            && api_id_for(spec.function).is_some()
            && register_window_call(spec.function, 0, window_call_handler)
        {
            registered += 1;
        }
    }
    registered
}

/// Remove all routes installed by [`register_all`].
pub fn unregister_all() {
    register_wndproc_lookup(None);
    for spec in API_SPECS {
        if spec.function.is_window_gateway() {
            let _ = unregister_window_call(spec.function);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::WS_OVERLAPPEDWINDOW;
    use crate::server;
    use rustos_win_runtime::window::{clear_window_calls, dispatch_window_call};
    use rustos_win_runtime::{CallContext, ConsoleStream, Runtime};
    use std::vec::Vec;

    const MEM_BASE: u64 = 0x1000_0000;
    const STACK_RSP: u64 = MEM_BASE + 0x10000;
    const WIDE_CLASS: u64 = MEM_BASE + 0x100;
    const WIDE_TITLE: u64 = MEM_BASE + 0x200;
    const CLASS_WND: u64 = MEM_BASE + 0x300;
    const WIDE_CUSTOM_CLASS: u64 = MEM_BASE + 0x400;
    const WIDE_CUSTOM_TITLE: u64 = MEM_BASE + 0x500;
    const GUEST_WNDPROC: u64 = 0x0000_0001_4000_1234;

    struct TestBackend {
        memory: Vec<u8>,
        last_error: u32,
    }

    impl TestBackend {
        fn new() -> Self {
            Self {
                memory: std::vec![0u8; 0x20000],
                last_error: 0,
            }
        }

        fn put(&mut self, va: u64, bytes: &[u8]) {
            let off = (va - MEM_BASE) as usize;
            self.memory[off..off + bytes.len()].copy_from_slice(bytes);
        }

        fn put_wide(&mut self, va: u64, text: &str) {
            let mut encoded = Vec::new();
            for unit in text.encode_utf16() {
                encoded.extend_from_slice(&unit.to_le_bytes());
            }
            encoded.extend_from_slice(&0u16.to_le_bytes());
            self.put(va, &encoded);
        }
    }

    impl GuestBackend for TestBackend {
        fn read(&mut self, va: u64, out: &mut [u8]) -> rustos_win_runtime::WinResult<()> {
            if va < MEM_BASE {
                return Err(rustos_win_runtime::ERROR_NOACCESS);
            }
            let off = (va - MEM_BASE) as usize;
            if off + out.len() > self.memory.len() {
                return Err(rustos_win_runtime::ERROR_NOACCESS);
            }
            out.copy_from_slice(&self.memory[off..off + out.len()]);
            Ok(())
        }

        fn write(&mut self, va: u64, data: &[u8]) -> rustos_win_runtime::WinResult<()> {
            if va < MEM_BASE {
                return Err(rustos_win_runtime::ERROR_NOACCESS);
            }
            let off = (va - MEM_BASE) as usize;
            if off + data.len() > self.memory.len() {
                return Err(rustos_win_runtime::ERROR_NOACCESS);
            }
            self.memory[off..off + data.len()].copy_from_slice(data);
            Ok(())
        }

        fn validate_read(&mut self, _: u64, _: u64) -> rustos_win_runtime::WinResult<()> {
            Ok(())
        }
        fn validate_write(&mut self, _: u64, _: u64) -> rustos_win_runtime::WinResult<()> {
            Ok(())
        }
        fn map_zeroed_pages(
            &mut self,
            _: u64,
            _: u64,
            _: bool,
        ) -> rustos_win_runtime::WinResult<()> {
            Err(rustos_win_runtime::ERROR_NOT_SUPPORTED)
        }
        fn console_write(
            &mut self,
            _: ConsoleStream,
            _: &[u8],
        ) -> rustos_win_runtime::WinResult<()> {
            Ok(())
        }
        fn set_last_error(&mut self, code: u32) {
            self.last_error = code;
        }
        fn last_error(&self) -> u32 {
            self.last_error
        }
        fn request_exit(&mut self, _: u32) {}
        fn api_thunk_address(&self, _: u16) -> u64 {
            0
        }
    }

    fn invoke(
        function: ApiFunction,
        args: &[u64],
        backend: &mut TestBackend,
    ) -> Result<u64, u32> {
        let mut regs = [0u64; 4];
        for (index, value) in args.iter().take(4).enumerate() {
            regs[index] = *value;
        }
        let stack = STACK_RSP + 0x38;
        for (index, value) in args.iter().skip(4).enumerate() {
            backend.put(stack + (index as u64) * 8, &value.to_le_bytes());
        }
        let call = WindowCall {
            function,
            args: regs,
            user_rsp: STACK_RSP,
        };
        dispatch_window_call(function, &call, backend)
    }

    #[test]
    fn gateway_uses_guest_stack_arguments_and_preserves_last_error() {
        clear_window_calls();
        server::reset_for_test();
        let mut backend = TestBackend::new();
        backend.put_wide(WIDE_CLASS, "STATIC");
        backend.put_wide(WIDE_TITLE, "Gateway test");
        let registered = register_all();
        assert!(registered >= 40);

        let hwnd = invoke(
            ApiFunction::UserCreateWindowExW,
            &[
                0,
                WIDE_CLASS,
                WIDE_TITLE,
                (WS_OVERLAPPEDWINDOW | crate::abi::WS_VISIBLE) as u64,
                22,
                33,
                240,
                120,
                0,
                0,
                0,
                0,
            ],
            &mut backend,
        )
        .expect("CreateWindowExW through gateway");
        assert_ne!(hwnd, 0);
        let (x, y, w, h, title) = server::with(|s| {
            let window = s.window(hwnd).expect("created window");
            let title = s.get_window_text(hwnd).unwrap_or(&[]).to_vec();
            (window.x, window.y, window.w, window.h, title)
        });
        assert_eq!((x, y, w, h), (22, 33, 240, 120));
        let title: std::string::String = std::char::decode_utf16(title)
            .map(|r| r.unwrap_or('?'))
            .collect();
        assert_eq!(title, "Gateway test");

        // A real guest class must expose its WndProc through the lookup used
        // by the special DispatchMessageW thunk (syscall 0x41).
        backend.put_wide(WIDE_CUSTOM_CLASS, "GuestClass");
        backend.put_wide(WIDE_CUSTOM_TITLE, "Custom window");
        let mut wc = [0u8; 80];
        wc[0..4].copy_from_slice(&80u32.to_le_bytes());
        wc[8..16].copy_from_slice(&GUEST_WNDPROC.to_le_bytes());
        wc[64..72].copy_from_slice(&WIDE_CUSTOM_CLASS.to_le_bytes());
        backend.put(CLASS_WND, &wc);
        assert_ne!(
            invoke(ApiFunction::UserRegisterClassExW, &[CLASS_WND], &mut backend)
                .expect("RegisterClassExW"),
            0
        );
        let custom_hwnd = invoke(
            ApiFunction::UserCreateWindowExW,
            &[
                0,
                WIDE_CUSTOM_CLASS,
                WIDE_CUSTOM_TITLE,
                (WS_OVERLAPPEDWINDOW | crate::abi::WS_VISIBLE) as u64,
                10,
                10,
                200,
                100,
                0,
                0,
                0,
                0,
            ],
            &mut backend,
        )
        .expect("CreateWindowExW custom class");
        assert_eq!(rustos_win_runtime::wndproc_for(custom_hwnd), GUEST_WNDPROC);
        assert_eq!(rustos_win_runtime::wndproc_for(0), 0);

        let metrics = WindowCall {
            function: ApiFunction::UserGetSystemMetrics,
            args: [0, 0, 0, 0],
            user_rsp: 0,
        };
        backend.last_error = 0x1234;
        assert_eq!(
            dispatch_window_call(ApiFunction::UserGetSystemMetrics, &metrics, &mut backend),
            Ok(1024)
        );
        assert_eq!(backend.last_error, 0x1234);

        let bad = WindowCall {
            function: ApiFunction::UserDestroyWindow,
            args: [0xDEAD_BEEF, 0, 0, 0],
            user_rsp: 0,
        };
        let mut runtime = Runtime::new();
        let bad_context = CallContext {
            id: bad.function.id(),
            args: bad.args,
            user_rsp: 0,
        };
        let result = rustos_win_runtime::dispatch(
            bad.function,
            &bad_context,
            &mut runtime,
            &mut backend,
        );
        assert_eq!(result.value, 0);
        assert_eq!(result.error, crate::server::ERROR_INVALID_WINDOW_HANDLE);
        assert_eq!(backend.last_error, crate::server::ERROR_INVALID_WINDOW_HANDLE);
        unregister_all();
        server::reset_for_test();
    }
}
