//! Extensible gateway for `user32`/window calls owned by `win-apps`.
//!
//! The runtime only defines the transport: every user32 catalog entry is
//! routed through a handler registered here. With no registration the call
//! fails with `ERROR_CALL_NOT_IMPLEMENTED`; no window API pretends success.

use crate::backend::GuestBackend;
use crate::catalog::ApiFunction;
use crate::cell::SyncCell;
use crate::error::{ERROR_CALL_NOT_IMPLEMENTED, WinResult};

/// Maximum number of simultaneously registered window call handlers.
pub const MAX_WINDOW_ROUTES: usize = 64;

/// One call routed to a registered `win-apps` handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowCall {
    /// Which user32 export was called.
    pub function: ApiFunction,
    /// First four Win64 arguments.
    pub args: [u64; 4],
    /// Saved user RSP (see [`crate::call::arg`] for stack arguments).
    pub user_rsp: u64,
}

/// Registered window handler.
///
/// `context` is the value passed at registration time; `win-apps` may use it
/// for an integer slot id or a pointer it controls. The handler must not
/// unwind and must validate any guest memory through `backend`.
pub type WindowCallHandler =
    fn(context: usize, call: &WindowCall, backend: &mut dyn GuestBackend) -> WinResult<u64>;

#[derive(Clone, Copy)]
struct WindowRoute {
    function: ApiFunction,
    context: usize,
    handler: WindowCallHandler,
}

impl WindowRoute {
    const EMPTY: Option<Self> = None;
}

static ROUTES: SyncCell<[Option<WindowRoute>; MAX_WINDOW_ROUTES]> =
    SyncCell::new([WindowRoute::EMPTY; MAX_WINDOW_ROUTES]);

/// Lookup installed by `win-apps` to return the guest `WNDPROC` pointer for
/// one `HWND`. It is called by the special `DispatchMessageW` thunk path.
pub type WndProcLookup = fn(hwnd: u64) -> u64;

static WNDPROC_LOOKUP: SyncCell<Option<WndProcLookup>> = SyncCell::new(None);

/// Install or clear the `WNDPROC` lookup used by `DispatchMessageW`.
pub fn register_wndproc_lookup(lookup: Option<WndProcLookup>) {
    WNDPROC_LOOKUP.set(lookup);
}

/// Resolve the guest `WNDPROC` for `hwnd`, or zero when no lookup is
/// registered or the window has none.
pub fn wndproc_for(hwnd: u64) -> u64 {
    match WNDPROC_LOOKUP.get_copy() {
        Some(lookup) if hwnd != 0 => lookup(hwnd),
        _ => 0,
    }
}

/// Register or replace the handler for one user32 catalog function.
///
/// Returns false only when all route slots are occupied.
pub fn register_window_call(
    function: ApiFunction,
    context: usize,
    handler: WindowCallHandler,
) -> bool {
    let mut routes = ROUTES.get_copy();
    for slot in &mut routes {
        if let Some(route) = slot {
            if route.function == function {
                *slot = Some(WindowRoute {
                    function,
                    context,
                    handler,
                });
                ROUTES.set(routes);
                return true;
            }
        }
    }
    for slot in &mut routes {
        if slot.is_none() {
            *slot = Some(WindowRoute {
                function,
                context,
                handler,
            });
            ROUTES.set(routes);
            return true;
        }
    }
    false
}

/// Remove one registered handler.
pub fn unregister_window_call(function: ApiFunction) -> bool {
    let mut routes = ROUTES.get_copy();
    for slot in &mut routes {
        if let Some(route) = *slot {
            if route.function == function {
                *slot = None;
                ROUTES.set(routes);
                return true;
            }
        }
    }
    false
}

/// Remove every registered window handler.
pub fn clear_window_calls() {
    ROUTES.set([WindowRoute::EMPTY; MAX_WINDOW_ROUTES]);
}

/// Number of currently registered handlers.
pub fn registered_window_calls() -> usize {
    ROUTES
        .get_copy()
        .iter()
        .filter(|slot| slot.is_some())
        .count()
}

/// Route one user32 call, or fail strictly when it is not registered.
pub fn dispatch_window_call(
    function: ApiFunction,
    call: &WindowCall,
    backend: &mut dyn GuestBackend,
) -> WinResult<u64> {
    let route = ROUTES
        .get_copy()
        .iter()
        .flatten()
        .copied()
        .find(|route| route.function == function)
        .ok_or(ERROR_CALL_NOT_IMPLEMENTED)?;
    (route.handler)(route.context, call, backend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::ConsoleStream;
    use crate::error::WinResult;

    struct DummyBackend;

    impl GuestBackend for DummyBackend {
        fn read(&mut self, _: u64, _: &mut [u8]) -> WinResult<()> {
            Ok(())
        }
        fn write(&mut self, _: u64, _: &[u8]) -> WinResult<()> {
            Ok(())
        }
        fn validate_read(&mut self, _: u64, _: u64) -> WinResult<()> {
            Ok(())
        }
        fn validate_write(&mut self, _: u64, _: u64) -> WinResult<()> {
            Ok(())
        }
        fn map_zeroed_pages(&mut self, _: u64, _: u64, _: bool) -> WinResult<()> {
            Ok(())
        }
        fn console_write(&mut self, _: ConsoleStream, _: &[u8]) -> WinResult<()> {
            Ok(())
        }
        fn set_last_error(&mut self, _: u32) {}
        fn last_error(&self) -> u32 {
            0
        }
        fn request_exit(&mut self, _: u32) {}
        fn api_thunk_address(&self, _: u16) -> u64 {
            0
        }
    }

    fn handler(context: usize, call: &WindowCall, _: &mut dyn GuestBackend) -> WinResult<u64> {
        Ok(context as u64 + call.args[0])
    }

    #[test]
    fn unregistered_calls_fail_strictly() {
        clear_window_calls();
        let call = WindowCall {
            function: ApiFunction::UserGetSystemMetrics,
            args: [4, 0, 0, 0],
            user_rsp: 0,
        };
        assert_eq!(
            dispatch_window_call(ApiFunction::UserGetSystemMetrics, &call, &mut DummyBackend),
            Err(ERROR_CALL_NOT_IMPLEMENTED)
        );
        assert_eq!(registered_window_calls(), 0);
    }

    #[test]
    fn wndproc_lookup_is_explicit_and_clearable() {
        fn lookup(hwnd: u64) -> u64 {
            if hwnd == 7 {
                0x1234
            } else {
                0
            }
        }
        register_wndproc_lookup(None);
        assert_eq!(wndproc_for(7), 0);
        register_wndproc_lookup(Some(lookup));
        assert_eq!(wndproc_for(0), 0);
        assert_eq!(wndproc_for(7), 0x1234);
        assert_eq!(wndproc_for(8), 0);
        register_wndproc_lookup(None);
        assert_eq!(wndproc_for(7), 0);
    }

    #[test]
    fn registration_replaces_and_dispatches() {
        clear_window_calls();
        assert!(register_window_call(
            ApiFunction::UserGetSystemMetrics,
            100,
            handler
        ));
        assert_eq!(registered_window_calls(), 1);
        let call = WindowCall {
            function: ApiFunction::UserGetSystemMetrics,
            args: [23, 0, 0, 0],
            user_rsp: 0,
        };
        assert_eq!(
            dispatch_window_call(ApiFunction::UserGetSystemMetrics, &call, &mut DummyBackend),
            Ok(123)
        );
        assert!(register_window_call(
            ApiFunction::UserGetSystemMetrics,
            200,
            handler
        ));
        assert_eq!(registered_window_calls(), 1);
        assert_eq!(
            dispatch_window_call(ApiFunction::UserGetSystemMetrics, &call, &mut DummyBackend),
            Ok(223)
        );
        assert!(unregister_window_call(ApiFunction::UserGetSystemMetrics));
        assert_eq!(
            dispatch_window_call(ApiFunction::UserGetSystemMetrics, &call, &mut DummyBackend),
            Err(ERROR_CALL_NOT_IMPLEMENTED)
        );
        clear_window_calls();
    }
}
