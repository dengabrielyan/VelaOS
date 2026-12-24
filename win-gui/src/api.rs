//! USER32/GDI API dispatcher.
//!
//! `pe-kernel` calls [`dispatch`] from its `int 0x80` handler with the
//! generic Win64 argument pointer (`&args[0]` on the guest stack) and a
//! [`GuestMemory`] adapter. This module owns all argument decoding, user
//! pointer validation and Win32 result semantics.

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::abi::*;
use crate::server::*;
use crate::{server, MAX_API_ARGS};

/// User-memory access used for structs/strings. `read` accepts only
/// guest-readable mapped memory; `write` accepts only guest-writable mapped
/// memory. Implementations return `false` on any unmapped/invalid range.
pub trait GuestMemory {
    fn read(&self, va: u64, dst: &mut [u8]) -> bool;
    fn write(&mut self, va: u64, src: &[u8]) -> bool;

    fn read_u64(&self, va: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read(va, &mut b).then(|| u64::from_le_bytes(b))
    }
    fn read_u32(&self, va: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read(va, &mut b).then(|| u32::from_le_bytes(b))
    }
    fn read_u16(&self, va: u64) -> Option<u16> {
        let mut b = [0u8; 2];
        self.read(va, &mut b).then(|| u16::from_le_bytes(b))
    }
    fn write_u32(&mut self, va: u64, value: u32) -> bool {
        self.write(va, &value.to_le_bytes())
    }
    fn write_u64(&mut self, va: u64, value: u64) -> bool {
        self.write(va, &value.to_le_bytes())
    }
}

static WAIT_HOOK: AtomicUsize = AtomicUsize::new(0);
static NOW_MS_HOOK: AtomicUsize = AtomicUsize::new(0);
static LAST_ERROR: AtomicU32 = AtomicU32::new(0);

pub type WaitHook = fn() -> bool;
pub type NowMsHook = fn() -> u64;

/// Install the host pump called by blocking `GetMessageW` when the queue is
/// empty (or `None` to disable blocking, e.g. host tests).
pub fn set_wait_hook(hook: Option<WaitHook>) {
    WAIT_HOOK.store(
        hook.map(|f| f as usize).unwrap_or(0),
        Ordering::Release,
    );
}

/// Install the host millisecond clock used for timers/double-click.
pub fn set_now_ms_hook(hook: Option<NowMsHook>) {
    NOW_MS_HOOK.store(
        hook.map(|f| f as usize).unwrap_or(0),
        Ordering::Release,
    );
}

pub(crate) fn now_ms() -> u64 {
    let raw = NOW_MS_HOOK.load(Ordering::Acquire);
    if raw == 0 {
        0
    } else {
        // SAFETY: stored only via set_now_ms_hook from a valid fn pointer.
        unsafe { core::mem::transmute::<usize, NowMsHook>(raw)() }
    }
}

/// Take and clear the Win32 last-error code recorded by the last dispatch.
///
/// `pe-kernel` folds a nonzero value into its process `LAST_ERROR` (the
/// existing `GetLastError` implementation). Successful calls leave it zero so
/// the previous process last-error value is preserved.
pub fn take_error() -> u32 {
    LAST_ERROR.swap(0, Ordering::Relaxed)
}

fn set_error(code: u32) {
    LAST_ERROR.store(code, Ordering::Relaxed);
}

/// Read the `WNDPROC` pointer for `hwnd` for the special `DispatchMessageW`
/// thunk. Works for destroyed windows while WM_DESTROY is still queued.
pub fn wndproc_for(hwnd: u64) -> u64 {
    if hwnd == 0 || hwnd == DESKTOP_HWND {
        return 0;
    }
    server::with(|s| s.window(hwnd).map(|w| w.wndproc).unwrap_or(0))
}

/// Clean up all guest windows/state when the PE exits (normally or by
/// timeout/fault). Called by the host after `run_program`.
pub fn on_process_exit() {
    LAST_ERROR.store(0, Ordering::Relaxed);
    server::with(|s| s.clear_for_new_process());
}

/// Set the virtual screen size reported by `GetSystemMetrics`/`GetDeviceCaps`.
pub fn set_screen_size(w: i32, h: i32) {
    server::with(|s| {
        if w > 0 && h > 0 {
            s.screen_w = w;
            s.screen_h = h;
        }
    });
}

// --- argument / string helpers ----------------------------------------------

type RawArgs = [u64; MAX_API_ARGS];

fn read_args(mem: &dyn GuestMemory, args_ptr: u64, n: usize) -> Result<RawArgs, u32> {
    if args_ptr == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = [0u64; MAX_API_ARGS];
    let count = n.min(MAX_API_ARGS);
    let mut i = 0usize;
    while i < count {
        let Some(v) = mem.read_u64(args_ptr + (i as u64) * 8) else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        out[i] = v;
        i += 1;
    }
    Ok(out)
}

fn read_wide(mem: &dyn GuestMemory, ptr: u64, out: &mut [u16]) -> usize {
    if ptr == 0 {
        return 0;
    }
    let mut n = 0usize;
    while n < out.len() {
        let Some(u) = mem.read_u16(ptr + (n as u64) * 2) else {
            break;
        };
        if u == 0 {
            break;
        }
        out[n] = u;
        n += 1;
    }
    n
}

fn read_wide_explicit(mem: &dyn GuestMemory, ptr: u64, count: usize, out: &mut [u16]) -> usize {
    if ptr == 0 || count == 0 {
        return 0;
    }
    let max = count.min(out.len());
    let mut n = 0usize;
    while n < max {
        let Some(u) = mem.read_u16(ptr + (n as u64) * 2) else {
            break;
        };
        out[n] = u;
        n += 1;
    }
    n
}

fn read_ansi(mem: &dyn GuestMemory, ptr: u64, out: &mut [u16]) -> usize {
    if ptr == 0 {
        return 0;
    }
    let mut n = 0usize;
    while n < out.len() {
        let mut b = [0u8; 1];
        if !mem.read(ptr + n as u64, &mut b) || b[0] == 0 {
            break;
        }
        out[n] = b[0] as u16;
        n += 1;
    }
    n
}

fn read_ansi_explicit(mem: &dyn GuestMemory, ptr: u64, count: usize, out: &mut [u16]) -> usize {
    if ptr == 0 || count == 0 {
        return 0;
    }
    let max = count.min(out.len());
    let mut n = 0usize;
    while n < max {
        let mut b = [0u8; 1];
        if !mem.read(ptr + n as u64, &mut b) {
            break;
        }
        out[n] = if b[0] == 0 { b' ' as u16 } else { b[0] as u16 };
        n += 1;
    }
    n
}

fn write_wide(mem: &mut dyn GuestMemory, ptr: u64, maxcount: usize, units: &[u16]) -> usize {
    if ptr == 0 || maxcount == 0 {
        return 0;
    }
    let n = units.len().min(maxcount.saturating_sub(1));
    let mut buf = [0u8; 256 * 2];
    let capped = n.min(256);
    let mut i = 0usize;
    while i < capped {
        let b = units[i].to_le_bytes();
        buf[i * 2] = b[0];
        buf[i * 2 + 1] = b[1];
        i += 1;
    }
    if !mem.write(ptr, &buf[..capped * 2]) {
        return 0;
    }
    let _ = mem.write(ptr + (capped as u64) * 2, &[0u8, 0]);
    capped
}

fn write_ansi(mem: &mut dyn GuestMemory, ptr: u64, maxcount: usize, units: &[u16]) -> usize {
    if ptr == 0 || maxcount == 0 {
        return 0;
    }
    let n = units.len().min(maxcount.saturating_sub(1)).min(256);
    let mut buf = [0u8; 257];
    let mut i = 0usize;
    while i < n {
        let u = units[i];
        buf[i] = if u <= 0x7F { u as u8 } else { b'?' };
        i += 1;
    }
    if !mem.write(ptr, &buf[..n]) {
        return 0;
    }
    let _ = mem.write(ptr + n as u64, &[0u8]);
    n
}

fn read_rect(mem: &dyn GuestMemory, ptr: u64) -> Result<Rect, u32> {
    let mut b = [0u8; 16];
    if ptr == 0 || !mem.read(ptr, &mut b) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(Rect::from_bytes(&b))
}

fn write_rect(mem: &mut dyn GuestMemory, ptr: u64, rect: Rect) -> bool {
    ptr != 0 && mem.write(ptr, &rect.to_bytes())
}

fn write_point(mem: &mut dyn GuestMemory, ptr: u64, x: i32, y: i32) -> bool {
    if ptr == 0 {
        return false;
    }
    let mut b = [0u8; 8];
    b[0..4].copy_from_slice(&x.to_le_bytes());
    b[4..8].copy_from_slice(&y.to_le_bytes());
    mem.write(ptr, &b)
}

fn read_point(mem: &dyn GuestMemory, ptr: u64) -> Result<(i32, i32), u32> {
    let mut b = [0u8; 8];
    if ptr == 0 || !mem.read(ptr, &mut b) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((
        i32::from_le_bytes(b[0..4].try_into().unwrap()),
        i32::from_le_bytes(b[4..8].try_into().unwrap()),
    ))
}

fn read_points(mem: &dyn GuestMemory, ptr: u64, count: usize) -> Result<[(i32, i32); MAX_POLY_POINTS], u32> {
    if ptr == 0 && count > 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = [(0i32, 0i32); MAX_POLY_POINTS];
    let n = count.min(MAX_POLY_POINTS);
    let mut i = 0usize;
    while i < n {
        let (x, y) = read_point(mem, ptr + (i as u64) * 8)?;
        out[i] = (x, y);
        i += 1;
    }
    Ok(out)
}

fn arg_u32(a: &RawArgs, i: usize) -> u32 {
    a[i] as u32
}
fn arg_i32(a: &RawArgs, i: usize) -> i32 {
    a[i] as u32 as i32
}

// --- modal MessageBox --------------------------------------------------------

fn message_box(
    mem: &mut dyn GuestMemory,
    hwnd: u64,
    text_ptr: u64,
    caption_ptr: u64,
    flags: u32,
) -> u64 {
    let mut text = [0u16; 160];
    let mut caption = [0u16; MAX_TITLE];
    let text_len = read_wide(mem, text_ptr, &mut text);
    let caption_len = read_wide(mem, caption_ptr, &mut caption);
    let _ = hwnd;
    let hook = WAIT_HOOK.load(Ordering::Acquire);
    if hook == 0 {
        // Without a host pump (unit tests) return the default button.
        return 1;
    }
    server::with(|s| {
        s.modal_kind = Some(MessageBoxState {
            caption,
            caption_len: caption_len as u8,
            text,
            text_len: text_len as u8,
            buttons: flags,
            result: 1,
            done: false,
        });
        s.touch_frame();
    });
    loop {
        let done = server::with(|s| {
            if let Some(m) = s.modal_kind {
                if m.done {
                    let r = m.result;
                    s.modal_kind = None;
                    s.touch_frame();
                    return Some(r);
                }
            }
            None
        });
        if let Some(r) = done {
            return r;
        }
        // Pump timers when present, without holding the lock over the hook.
        let now = now_ms();
        server::with(|s| {
            s.pump_timers(now);
        });
        let raw = WAIT_HOOK.load(Ordering::Acquire);
        if raw == 0 {
            server::with(|s| s.modal_kind = None);
            return 1;
        }
        // SAFETY: installed through set_wait_hook.
        let f = unsafe { core::mem::transmute::<usize, WaitHook>(raw) };
        let _ = f();
    }
}

// --- main dispatcher ---------------------------------------------------------

/// Dispatch one USER32/GDI call.
///
/// `args_ptr` points at the eight-byte Win64 argument slots captured by the
/// generic thunk (`args[0]` = RCX, `args[1]` = RDX, ...). Returns the Win32
/// result in RAX format (BOOL as 0/1, handles/pointers zero-extended,
/// negative LRESULT values as two's complement).
pub fn dispatch(api_id: u32, args_ptr: u64, mem: &mut dyn GuestMemory) -> u64 {
    LAST_ERROR.store(0, Ordering::Relaxed);
    let Some(api) = Api::from_id(api_id) else {
        set_error(ERROR_CALL_NOT_IMPLEMENTED);
        return 0;
    };

    macro_rules! args {
        ($n:expr) => {
            match read_args(mem, args_ptr, $n) {
                Ok(a) => a,
                Err(e) => {
                    set_error(e);
                    return 0;
                }
            }
        };
    }

    match api {
        // ------------------------------------------------------------- classes
        Api::RegisterClassW | Api::RegisterClassA => {
            let a = args!(1);
            let mut raw = [0u8; 72];
            if a[0] == 0 || !mem.read(a[0], &mut raw) {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let wc = WndClassW::from_bytes(&raw);
            let mut name = [0u16; MAX_CLASS_NAME - 1];
            let n = if matches!(api, Api::RegisterClassW) {
                read_wide(mem, wc.class_name, &mut name)
            } else {
                read_ansi(mem, wc.class_name, &mut name)
            };
            let res = server::with(|s| {
                s.register_class(
                    &name[..n],
                    wc.wndproc,
                    wc.style,
                    wc.cls_extra,
                    wc.wnd_extra,
                    wc.hinstance,
                    wc.hicon,
                    wc.hcursor,
                    wc.hbr_background,
                )
            });
            match res {
                Ok(atom) => atom as u64,
                Err(e) => {
                    set_error(e);
                    0
                }
            }
        }
        Api::RegisterClassExW | Api::RegisterClassExA => {
            let a = args!(1);
            let mut raw = [0u8; 80];
            if a[0] == 0 || !mem.read(a[0], &mut raw) {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let wc = WndClassEx::from_bytes(&raw);
            let mut name = [0u16; MAX_CLASS_NAME - 1];
            let n = if matches!(api, Api::RegisterClassExW) {
                read_wide(mem, wc.class_name, &mut name)
            } else {
                read_ansi(mem, wc.class_name, &mut name)
            };
            let res = server::with(|s| {
                s.register_class(
                    &name[..n],
                    wc.wndproc,
                    wc.style,
                    wc.cls_extra,
                    wc.wnd_extra,
                    wc.hinstance,
                    wc.hicon,
                    wc.hcursor,
                    wc.hbr_background,
                )
            });
            match res {
                Ok(atom) => atom as u64,
                Err(e) => {
                    set_error(e);
                    0
                }
            }
        }
        Api::UnregisterClassW => {
            let a = args!(2);
            let mut name = [0u16; MAX_CLASS_NAME - 1];
            if a[0] <= 0xFFFF && a[0] != 0 {
                let ok = server::with(|s| s.unregister_class(&[], a[0] as u16));
                if !ok {
                    set_error(ERROR_CLASS_DOES_NOT_EXIST);
                }
                return ok as u64;
            }
            let n = read_wide(mem, a[0], &mut name);
            let ok = server::with(|s| s.unregister_class(&name[..n], 0));
            if !ok {
                set_error(ERROR_CLASS_DOES_NOT_EXIST);
            }
            ok as u64
        }
        // ------------------------------------------------------------- creation
        Api::CreateWindowExW | Api::CreateWindowExA => {
            let a = args!(12);
            let wide = matches!(api, Api::CreateWindowExW);
            let class_ptr = a[1];
            let mut name = [0u16; MAX_CLASS_NAME - 1];
            let mut atom = 0u16;
            let mut name_slice: &[u16] = &[];
            if class_ptr != 0 && class_ptr <= 0xFFFF {
                atom = class_ptr as u16;
            } else {
                let n = if wide {
                    read_wide(mem, class_ptr, &mut name)
                } else {
                    read_ansi(mem, class_ptr, &mut name)
                };
                name_slice = &name[..n];
            }
            let mut title = [0u16; MAX_TITLE - 1];
            let tlen = if wide {
                read_wide(mem, a[2], &mut title)
            } else {
                read_ansi(mem, a[2], &mut title)
            };
            let res = server::with(|s| {
                s.create_window(
                    arg_u32(&a, 0),
                    name_slice,
                    atom,
                    &title[..tlen],
                    arg_u32(&a, 3),
                    arg_i32(&a, 4),
                    arg_i32(&a, 5),
                    arg_i32(&a, 6),
                    arg_i32(&a, 7),
                    a[8],
                    a[9],
                    a[10],
                )
            });
            match res {
                Ok(hwnd) => hwnd,
                Err(e) => {
                    set_error(e);
                    0
                }
            }
        }
        Api::DestroyWindow => {
            let a = args!(1);
            if server::with(|s| s.destroy_window(a[0])) {
                1
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        Api::ShowWindow => {
            let a = args!(2);
            let ok = server::with(|s| s.show_window(a[0], arg_i32(&a, 1)));
            if ok {
                1
            } else {
                0
            }
        }
        Api::UpdateWindow => {
            let a = args!(1);
            server::with(|s| s.update_window(a[0])) as u64
        }
        Api::InvalidateRect => {
            let a = args!(3);
            let rect = if a[1] == 0 {
                None
            } else {
                match read_rect(mem, a[1]) {
                    Ok(r) => Some(r),
                    Err(e) => {
                        set_error(e);
                        return 0;
                    }
                }
            };
            if server::with(|s| s.invalidate(a[0], rect)) {
                1
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        Api::GetClientRect => {
            let a = args!(2);
            if a[0] == DESKTOP_HWND {
                let (w, h) = server::with(|s| (s.screen_w, s.screen_h));
                if write_rect(mem, a[1], Rect::new(0, 0, w, h)) {
                    1
                } else {
                    set_error(ERROR_INVALID_PARAMETER);
                    0
                }
            } else {
                let rect = server::with(|s| s.window(a[0]).map(|w| Rect::new(0, 0, w.w, w.h)));
                match rect {
                    Some(r) => {
                        if write_rect(mem, a[1], r) {
                            1
                        } else {
                            set_error(ERROR_INVALID_PARAMETER);
                            0
                        }
                    }
                    None => {
                        set_error(ERROR_INVALID_WINDOW_HANDLE);
                        0
                    }
                }
            }
        }
        Api::GetWindowRect => {
            let a = args!(2);
            if a[0] == DESKTOP_HWND {
                let (w, h) = server::with(|s| (s.screen_w, s.screen_h));
                if write_rect(mem, a[1], Rect::new(0, 0, w, h)) {
                    return 1;
                }
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let rect = server::with(|s| s.window(a[0]).map(|w| Rect::new(w.x, w.y, w.x + w.w, w.y + w.h)));
            match rect {
                Some(r) => {
                    if write_rect(mem, a[1], r) {
                        1
                    } else {
                        set_error(ERROR_INVALID_PARAMETER);
                        0
                    }
                }
                None => {
                    set_error(ERROR_INVALID_WINDOW_HANDLE);
                    0
                }
            }
        }
        Api::MoveWindow => {
            let a = args!(6);
            let ok = server::with(|s| {
                s.move_window(
                    a[0],
                    arg_i32(&a, 1),
                    arg_i32(&a, 2),
                    arg_i32(&a, 3),
                    arg_i32(&a, 4),
                    a[5] != 0,
                )
            });
            if ok {
                1
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        Api::SetWindowPos => {
            let a = args!(7);
            let hwnd = a[0];
            let flags = arg_u32(&a, 6);
            let old = server::with(|s| s.window(hwnd).map(|w| (w.x, w.y, w.w, w.h)));
            let Some((ox, oy, ow, oh)) = old else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            };
            let x = if flags & SWP_NOMOVE != 0 { ox } else { arg_i32(&a, 1) };
            let y = if flags & SWP_NOMOVE != 0 { oy } else { arg_i32(&a, 2) };
            let w = if flags & SWP_NOSIZE != 0 { ow } else { arg_i32(&a, 3) };
            let h = if flags & SWP_NOSIZE != 0 { oh } else { arg_i32(&a, 4) };
            let ok = server::with(|s| {
                let moved = s.move_window(hwnd, x, y, w, h, flags & SWP_NOREDRAW == 0);
                if flags & SWP_SHOWWINDOW != 0 {
                    s.show_window(hwnd, SW_SHOW);
                } else if flags & SWP_HIDEWINDOW != 0 {
                    s.show_window(hwnd, SW_HIDE);
                }
                moved
            });
            if ok {
                1
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        // ------------------------------------------------------------- text/long
        Api::SetWindowTextW | Api::SetWindowTextA => {
            let a = args!(2);
            let mut buf = [0u16; MAX_TITLE - 1];
            let n = if matches!(api, Api::SetWindowTextW) {
                read_wide(mem, a[1], &mut buf)
            } else {
                read_ansi(mem, a[1], &mut buf)
            };
            if server::with(|s| s.set_window_text(a[0], &buf[..n])) {
                1
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        Api::GetWindowTextW => {
            let a = args!(3);
            // Copy the slice first because `mem` is borrowed mutably for writing.
            let mut buf = [0u16; 256];
            let n = server::with(|s| {
                if let Some(t) = s.get_window_text(a[0]) {
                    let c = t.len().min(buf.len());
                    buf[..c].copy_from_slice(&t[..c]);
                    Some(c)
                } else {
                    None
                }
            });
            match n {
                Some(c) => write_wide(mem, a[1], arg_u32(&a, 2) as usize, &buf[..c]) as u64,
                None => {
                    set_error(ERROR_INVALID_WINDOW_HANDLE);
                    0
                }
            }
        }
        Api::GetWindowTextA => {
            let a = args!(3);
            let mut buf = [0u16; 256];
            let n = server::with(|s| {
                if let Some(t) = s.get_window_text(a[0]) {
                    let c = t.len().min(buf.len());
                    buf[..c].copy_from_slice(&t[..c]);
                    Some(c)
                } else {
                    None
                }
            });
            match n {
                Some(c) => write_ansi(mem, a[1], arg_u32(&a, 2) as usize, &buf[..c]) as u64,
                None => {
                    set_error(ERROR_INVALID_WINDOW_HANDLE);
                    0
                }
            }
        }
        Api::GetWindowTextLengthW | Api::GetWindowTextLengthA => {
            let a = args!(1);
            let n = server::with(|s| s.get_window_text(a[0]).map(|t| t.len()));
            match n {
                Some(l) => l as u64,
                None => {
                    set_error(ERROR_INVALID_WINDOW_HANDLE);
                    0
                }
            }
        }
        Api::GetWindowLongPtrW | Api::GetWindowLongPtrA => {
            let a = args!(2);
            if server::with(|s| s.window(a[0]).map(|w| !w.destroyed).unwrap_or(a[0] == DESKTOP_HWND)) {
                server::with(|s| s.window_long(a[0], arg_i32(&a, 1)))
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        Api::GetWindowLongW | Api::GetWindowLongA => {
            let a = args!(2);
            if server::with(|s| s.window(a[0]).map(|w| !w.destroyed).unwrap_or(a[0] == DESKTOP_HWND)) {
                server::with(|s| s.window_long(a[0], arg_i32(&a, 1))) & 0xFFFF_FFFF
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        Api::SetWindowLongPtrW | Api::SetWindowLongPtrA => {
            let a = args!(3);
            if server::with(|s| s.window_mut(a[0]).is_some()) {
                server::with(|s| s.set_window_long(a[0], arg_i32(&a, 1), a[2]))
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        Api::SetWindowLongW | Api::SetWindowLongA => {
            let a = args!(3);
            if server::with(|s| s.window_mut(a[0]).is_some()) {
                server::with(|s| s.set_window_long(a[0], arg_i32(&a, 1), arg_u32(&a, 2) as u64)) & 0xFFFF_FFFF
            } else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                0
            }
        }
        // ------------------------------------------------------------- defaults
        Api::DefWindowProcW | Api::DefWindowProcA => {
            let a = args!(4);
            let hwnd = a[0];
            let msg = arg_u32(&a, 1);
            let wparam = a[2];
            let lparam = a[3] as i64;
            match msg {
                WM_SETTEXT => {
                    let mut buf = [0u16; MAX_TITLE - 1];
                    let n = if matches!(api, Api::DefWindowProcW) {
                        read_wide(mem, lparam as u64, &mut buf)
                    } else {
                        read_ansi(mem, lparam as u64, &mut buf)
                    };
                    server::with(|s| s.set_window_text(hwnd, &buf[..n])) as u64
                }
                WM_GETTEXT => {
                    let mut buf = [0u16; 256];
                    let n = server::with(|s| {
                        if let Some(t) = s.get_window_text(hwnd) {
                            let c = t.len().min(buf.len());
                            buf[..c].copy_from_slice(&t[..c]);
                            Some(c)
                        } else {
                            None
                        }
                    });
                    match n {
                        Some(c) => {
                            if matches!(api, Api::DefWindowProcW) {
                                write_wide(mem, lparam as u64, wparam as usize, &buf[..c]) as u64
                            } else {
                                write_ansi(mem, lparam as u64, wparam as usize, &buf[..c]) as u64
                            }
                        }
                        None => 0,
                    }
                }
                WM_GETTEXTLENGTH => server::with(|s| {
                    s.get_window_text(hwnd).map(|t| t.len() as u64).unwrap_or(0)
                }),
                _ => server::with(|s| s.def_window_proc(hwnd, msg, wparam, lparam)) as u64,
            }
        }
        Api::GetMessageW | Api::GetMessageA => {
            let a = args!(4);
            let msg_ptr = a[0];
            let hwnd_filter = a[1];
            let min = arg_u32(&a, 2);
            let max = arg_u32(&a, 3);
            if msg_ptr == 0 {
                set_error(ERROR_INVALID_PARAMETER);
                return 0xFFFF_FFFF;
            }
            loop {
                let now = now_ms();
                let msg = server::with(|s| {
                    s.pump_timers(now);
                    s.peek_message(hwnd_filter, min, max, true)
                });
                if let Some(msg) = msg {
                    if !mem.write(msg_ptr, &msg.to_bytes()) {
                        set_error(ERROR_INVALID_PARAMETER);
                        return 0xFFFF_FFFF;
                    }
                    if msg.message == WM_QUIT {
                        return 0;
                    }
                    return 1;
                }
                let raw = WAIT_HOOK.load(Ordering::Acquire);
                if raw == 0 {
                    // No host pump (host tests / non-interactive): signal no
                    // message as GetMessage error rather than spinning.
                    return 0xFFFF_FFFF;
                }
                // SAFETY: installed via set_wait_hook.
                let hook = unsafe { core::mem::transmute::<usize, WaitHook>(raw) };
                let _ = hook();
            }
        }
        Api::PeekMessageW | Api::PeekMessageA => {
            let a = args!(5);
            let msg_ptr = a[0];
            let hwnd_filter = a[1];
            let min = arg_u32(&a, 2);
            let max = arg_u32(&a, 3);
            let remove = arg_u32(&a, 4) & PM_REMOVE != 0;
            let now = now_ms();
            let msg = server::with(|s| {
                s.pump_timers(now);
                s.peek_message(hwnd_filter, min, max, remove)
            });
            match msg {
                Some(msg) => {
                    if msg_ptr != 0 && !mem.write(msg_ptr, &msg.to_bytes()) {
                        set_error(ERROR_INVALID_PARAMETER);
                        return 0;
                    }
                    1
                }
                None => 0,
            }
        }
        Api::TranslateMessage => {
            let a = args!(1);
            let mut b = [0u8; Msg::SIZE];
            if a[0] == 0 || !mem.read(a[0], &mut b) {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let msg = Msg::from_bytes(&b);
            server::with(|s| s.translate_key(&msg)) as u64
        }
        Api::DispatchMessageW | Api::DispatchMessageA => {
            // The real dispatch is performed by the special guest thunk in
            // pe-kernel; reaching this syscall means the import was wired to
            // the generic thunk by mistake.
            set_error(ERROR_CALL_NOT_IMPLEMENTED);
            0
        }
        Api::PostQuitMessage => {
            let a = args!(1);
            server::with(|s| {
                s.post_message(0, WM_QUIT, arg_u32(&a, 0) as u64, 0);
            });
            0
        }
        Api::PostMessageW | Api::PostMessageA => {
            let a = args!(4);
            let hwnd = a[0];
            if hwnd != 0 && server::with(|s| s.window(hwnd).is_some()) == false {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            }
            server::with(|s| s.post_message(hwnd, arg_u32(&a, 1), a[2], a[3] as i64)) as u64
        }
        Api::SendMessageW | Api::SendMessageA => {
            let a = args!(4);
            let hwnd = a[0];
            let msg = arg_u32(&a, 1);
            let wparam = a[2];
            let lparam = a[3] as i64;
            let wide = matches!(api, Api::SendMessageW);
            if hwnd != 0 && server::with(|s| s.window(hwnd).is_some()) == false {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            }
            let send_text = |mem: &mut dyn GuestMemory, s: &mut WindowServer| -> u64 {
                let mut buf = [0u16; 256];
                let n = if wide {
                    read_wide(mem, lparam as u64, &mut buf)
                } else {
                    read_ansi(mem, lparam as u64, &mut buf)
                };
                s.set_window_text(hwnd, &buf[..n]) as u64
            };
            match msg {
                WM_SETTEXT => server::with(|s| send_text(mem, s)),
                WM_GETTEXT => {
                    let mut buf = [0u16; 256];
                    let n = server::with(|s| {
                        if let Some(t) = s.get_window_text(hwnd) {
                            let c = t.len().min(buf.len());
                            buf[..c].copy_from_slice(&t[..c]);
                            Some(c)
                        } else {
                            None
                        }
                    });
                    match n {
                        Some(c) => {
                            if wide {
                                write_wide(mem, lparam as u64, wparam as usize, &buf[..c]) as u64
                            } else {
                                write_ansi(mem, lparam as u64, wparam as usize, &buf[..c]) as u64
                            }
                        }
                        None => 0,
                    }
                }
                WM_GETTEXTLENGTH => server::with(|s| {
                    s.get_window_text(hwnd).map(|t| t.len() as u64).unwrap_or(0)
                }),
                WM_CLOSE => server::with(|s| {
                    s.destroy_window(hwnd) as u64
                }),
                BM_GETCHECK => server::with(|s| {
                    s.window(hwnd).map(|w| w.check_state as u64).unwrap_or(0)
                }),
                BM_SETCHECK => server::with(|s| {
                    if let Some(w) = s.window_mut(hwnd) {
                        w.check_state = arg_u32(&a, 2) & 3;
                        s.touch_frame();
                        0
                    } else {
                        0
                    }
                }),
                BM_CLICK => server::with(|s| {
                    s.control_click_by_hwnd(hwnd) as u64
                }),
                WM_SETFONT => 0,
                WM_GETFONT => 0,
                EM_SETREADONLY => server::with(|s| {
                    if let Some(w) = s.window_mut(hwnd) {
                        if wparam != 0 {
                            w.style |= ES_READONLY;
                        } else {
                            w.style &= !ES_READONLY;
                        }
                        s.touch_frame();
                        1
                    } else {
                        0
                    }
                }),
                _ => server::with(|s| s.def_window_proc(hwnd, msg, wparam, lparam)) as u64,
            }
        }
        // ------------------------------------------------------------- paint/dc
        Api::BeginPaint => {
            let a = args!(2);
            let hwnd = a[0];
            let ps_ptr = a[1];
            let info = server::with(|s| {
                let hdc = s.begin_paint(hwnd)?;
                let w = s.window(hwnd)?;
                Some((hdc, w.w, w.h))
            });
            let Some((hdc, w, h)) = info else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            };
            if ps_ptr != 0 {
                let ps = PaintStruct {
                    hdc,
                    f_erase: 1,
                    rc_paint: Rect::new(0, 0, w, h),
                    f_restore: 0,
                    f_inc_update: 0,
                };
                if !mem.write(ps_ptr, &ps.to_bytes()) {
                    set_error(ERROR_INVALID_PARAMETER);
                    return 0;
                }
            }
            hdc
        }
        Api::EndPaint => {
            let a = args!(2);
            server::with(|s| s.end_paint(a[0])) as u64
        }
        Api::GetDC => {
            let a = args!(1);
            let hdc = server::with(|s| {
                let hwnd = if a[0] == 0 || a[0] == DESKTOP_HWND {
                    s.active_top_level().unwrap_or(0)
                } else {
                    a[0]
                };
                if hwnd == 0 {
                    0
                } else {
                    s.get_dc(hwnd)
                }
            });
            if hdc == 0 {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
            }
            hdc
        }
        Api::ReleaseDC => {
            let _ = args!(2);
            1
        }
        Api::FillRect => {
            let a = args!(3);
            let rect = match read_rect(mem, a[1]) {
                Ok(r) => r,
                Err(e) => {
                    set_error(e);
                    return 0;
                }
            };
            server::with(|s| s.gdi_fill_rect_brush(a[0], rect, a[2])) as u64
        }
        Api::FrameRect => {
            let a = args!(3);
            let rect = match read_rect(mem, a[1]) {
                Ok(r) => r,
                Err(e) => {
                    set_error(e);
                    return 0;
                }
            };
            server::with(|s| s.gdi_frame_rect(a[0], rect, a[2])) as u64
        }
        Api::DrawTextW | Api::DrawTextA => {
            let a = args!(5);
            let hdc = a[0];
            let text_ptr = a[1];
            let count = arg_i32(&a, 2);
            let rect_ptr = a[3];
            let flags = arg_u32(&a, 4);
            let mut rect = match read_rect(mem, rect_ptr) {
                Ok(r) => r,
                Err(e) => {
                    set_error(e);
                    return 0;
                }
            };
            let mut buf = [0u16; 512];
            let units = if count < 0 {
                let n = if matches!(api, Api::DrawTextW) {
                    read_wide(mem, text_ptr, &mut buf)
                } else {
                    read_ansi(mem, text_ptr, &mut buf)
                };
                &buf[..n]
            } else {
                let n = if matches!(api, Api::DrawTextW) {
                    read_wide_explicit(mem, text_ptr, count as usize, &mut buf)
                } else {
                    read_ansi_explicit(mem, text_ptr, count as usize, &mut buf)
                };
                &buf[..n]
            };
            let calc = flags & DT_CALCRECT != 0;
            let (height, out_rect) = server::with(|s| s.gdi_draw_text(hdc, units, rect, flags, false));
            if calc {
                rect = out_rect;
                let _ = write_rect(mem, rect_ptr, rect);
            }
            height.max(0) as u64
        }
        // ------------------------------------------------------------- misc user32
        Api::MessageBoxW | Api::MessageBoxA => {
            let a = args!(4);
            let mut text = [0u16; 160];
            let mut caption = [0u16; MAX_TITLE];
            let tlen = if matches!(api, Api::MessageBoxW) {
                read_wide(mem, a[1], &mut text)
            } else {
                read_ansi(mem, a[1], &mut text)
            };
            let clen = if matches!(api, Api::MessageBoxW) {
                read_wide(mem, a[2], &mut caption)
            } else {
                read_ansi(mem, a[2], &mut caption)
            };
            // Pass only the populated slices through a tiny temporary copy
            // because read_wide/read_ansi already zero the rest.
            let _ = (tlen, clen);
            message_box(mem, a[0], a[1], a[2], arg_u32(&a, 3))
        }
        Api::GetSystemMetrics => {
            let a = args!(1);
            let idx = arg_i32(&a, 0);
            let (sw, sh) = server::with(|s| (s.screen_w, s.screen_h));
            let v = match idx {
                SM_CXSCREEN => sw,
                SM_CYSCREEN => sh,
                SM_CXVSCROLL => 17,
                SM_CYHSCROLL => 17,
                SM_CYCAPTION => 24,
                SM_CXBORDER | SM_CYBORDER => 1,
                SM_CXICON | SM_CYICON => 32,
                SM_CXCURSOR | SM_CYCURSOR => 32,
                SM_CXMINTRACK => 112,
                SM_CYMINTRACK => 27,
                SM_CXDOUBLECLK | SM_CYDOUBLECLK => 4,
                SM_CXDRAG | SM_CYDRAG => 4,
                SM_CXFRAME | SM_CYFRAME => 8,
                _ => 0,
            };
            (v as i64) as u64
        }
        Api::EnableWindow => {
            let a = args!(2);
            let prev = server::with(|s| {
                if let Some(w) = s.window_mut(a[0]) {
                    let old = w.enabled;
                    w.enabled = a[1] != 0;
                    s.touch_frame();
                    Some(old)
                } else {
                    None
                }
            });
            match prev {
                Some(old) => old as u64,
                None => {
                    set_error(ERROR_INVALID_WINDOW_HANDLE);
                    0
                }
            }
        }
        Api::IsWindow => {
            let a = args!(1);
            let ok = server::with(|s| {
                a[0] == DESKTOP_HWND
                    || s.window(a[0]).is_some_and(|w| !w.destroyed)
            });
            ok as u64
        }
        Api::IsWindowVisible => {
            let a = args!(1);
            let ok = server::with(|s| {
                a[0] == DESKTOP_HWND
                    || s.window(a[0]).is_some_and(|w| !w.destroyed && w.visible)
            });
            ok as u64
        }
        Api::IsWindowEnabled => {
            let a = args!(1);
            let ok = server::with(|s| {
                a[0] == DESKTOP_HWND
                    || s.window(a[0]).is_some_and(|w| !w.destroyed && w.enabled)
            });
            ok as u64
        }
        Api::GetDesktopWindow => DESKTOP_HWND,
        Api::SetTimer => {
            let a = args!(4);
            let id = server::with(|s| s.set_timer(a[0], a[1], arg_u32(&a, 2), a[3]));
            if id == 0 {
                set_error(ERROR_INVALID_PARAMETER);
            }
            id
        }
        Api::KillTimer => {
            let a = args!(2);
            server::with(|s| s.kill_timer(a[0], a[1])) as u64
        }
        Api::GetFocus => server::with(|s| s.focus),
        Api::SetFocus => {
            let a = args!(1);
            let old = server::with(|s| {
                if a[0] == 0 || s.window(a[0]).is_some_and(|w| !w.destroyed) {
                    let old = s.focus;
                    s.focus = a[0];
                    old
                } else {
                    0
                }
            });
            old
        }
        Api::SetCapture => {
            let a = args!(1);
            server::with(|s| {
                let old = s.capture;
                s.capture = a[0];
                old
            })
        }
        Api::ReleaseCapture => {
            let _ = args!(0);
            server::with(|s| {
                s.capture = 0;
            });
            1
        }
        Api::ClientToScreen | Api::ScreenToClient => {
            let a = args!(2);
            let (mut x, mut y) = match read_point(mem, a[1]) {
                Ok(p) => p,
                Err(e) => {
                    set_error(e);
                    return 0;
                }
            };
            let off = server::with(|s| {
                if a[0] == DESKTOP_HWND {
                    Some((0, 0))
                } else {
                    s.window(a[0]).map(|w| (w.x, w.y))
                }
            });
            let Some((wx, wy)) = off else {
                set_error(ERROR_INVALID_WINDOW_HANDLE);
                return 0;
            };
            if matches!(api, Api::ClientToScreen) {
                x = x.saturating_add(wx);
                y = y.saturating_add(wy);
            } else {
                x = x.saturating_sub(wx);
                y = y.saturating_sub(wy);
            }
            if write_point(mem, a[1], x, y) {
                1
            } else {
                set_error(ERROR_INVALID_PARAMETER);
                0
            }
        }
        Api::LoadCursorW | Api::LoadCursorA => 0x0000_0000_7000_0001,
        Api::LoadIconW | Api::LoadIconA => 0x0000_0000_7000_0002,
        Api::SetCursor => {
            let _ = args!(1);
            0
        }
        Api::GetSysColorBrush => {
            let a = args!(1);
            WindowServer::sys_brush_handle(arg_u32(&a, 0))
        }
        Api::CheckDlgButton => {
            let a = args!(3);
            let ok = server::with(|s| {
                let id = arg_i32(&a, 1) as u32;
                for i in 0..MAX_WINDOWS {
                    if s.windows[i].used
                        && !s.windows[i].destroyed
                        && s.windows[i].parent == a[0]
                        && s.windows[i].control_id == id
                    {
                        s.windows[i].check_state = arg_u32(&a, 2) & 3;
                        s.touch_frame();
                        return true;
                    }
                }
                false
            });
            ok as u64
        }
        Api::IsDlgButtonChecked => {
            let a = args!(2);
            let id = arg_i32(&a, 1) as u32;
            server::with(|s| {
                for i in 0..MAX_WINDOWS {
                    if s.windows[i].used
                        && !s.windows[i].destroyed
                        && s.windows[i].parent == a[0]
                        && s.windows[i].control_id == id
                    {
                        return s.windows[i].check_state as u64;
                    }
                }
                0
            })
        }
        Api::GetParent => {
            let a = args!(1);
            server::with(|s| s.window(a[0]).map(|w| w.parent).unwrap_or(0))
        }
        Api::AdjustWindowRectEx => {
            let a = args!(4);
            // Our CreateWindowExW consumes client-style sizes directly; leave
            // the rect unchanged but validate/write it back for callers.
            let rect = match read_rect(mem, a[0]) {
                Ok(r) => r,
                Err(e) => {
                    set_error(e);
                    return 0;
                }
            };
            let _ = write_rect(mem, a[0], rect);
            1
        }
        // ------------------------------------------------------------- GDI
        Api::SetPixel => {
            let a = args!(4);
            let result = server::with(|s| s.gdi_set_pixel(a[0], arg_i32(&a, 1), arg_i32(&a, 2), arg_u32(&a, 3)));
            if result == CLR_INVALID {
                set_error(ERROR_INVALID_PARAMETER);
                0xFFFF_FFFF
            } else {
                result as u64
            }
        }
        Api::GetPixel => {
            let a = args!(3);
            let c = server::with(|s| s.gdi_get_pixel(a[0], arg_i32(&a, 1), arg_i32(&a, 2)));
            if c == CLR_INVALID {
                set_error(ERROR_INVALID_PARAMETER);
            }
            c as u64
        }
        Api::MoveToEx => {
            let a = args!(4);
            let old = server::with(|s| s.gdi_set_cur(a[0], arg_i32(&a, 1), arg_i32(&a, 2)));
            match old {
                Some((ox, oy)) => {
                    if a[3] != 0 {
                        let _ = write_point(mem, a[3], ox, oy);
                    }
                    1
                }
                None => {
                    set_error(ERROR_INVALID_PARAMETER);
                    0
                }
            }
        }
        Api::LineTo => {
            let a = args!(3);
            let ok = server::with(|s| s.gdi_line_to(a[0], arg_i32(&a, 1), arg_i32(&a, 2)));
            if !ok {
                set_error(ERROR_INVALID_PARAMETER);
            }
            ok as u64
        }
        Api::Rectangle => {
            let a = args!(5);
            let ok = server::with(|s| {
                s.gdi_rectangle(
                    a[0],
                    arg_i32(&a, 1),
                    arg_i32(&a, 2),
                    arg_i32(&a, 3),
                    arg_i32(&a, 4),
                )
            });
            if !ok {
                set_error(ERROR_INVALID_PARAMETER);
            }
            ok as u64
        }
        Api::Ellipse => {
            let a = args!(5);
            let ok = server::with(|s| {
                s.gdi_ellipse(
                    a[0],
                    arg_i32(&a, 1),
                    arg_i32(&a, 2),
                    arg_i32(&a, 3),
                    arg_i32(&a, 4),
                )
            });
            if !ok {
                set_error(ERROR_INVALID_PARAMETER);
            }
            ok as u64
        }
        Api::RoundRect => {
            let a = args!(7);
            let ok = server::with(|s| {
                s.gdi_round_rect(
                    a[0],
                    arg_i32(&a, 1),
                    arg_i32(&a, 2),
                    arg_i32(&a, 3),
                    arg_i32(&a, 4),
                    arg_i32(&a, 5),
                    arg_i32(&a, 6),
                )
            });
            if !ok {
                set_error(ERROR_INVALID_PARAMETER);
            }
            ok as u64
        }
        Api::Polygon | Api::Polyline => {
            let a = args!(3);
            let count = arg_i32(&a, 2);
            if count <= 0 {
                return 1;
            }
            let pts = match read_points(mem, a[1], count as usize) {
                Ok(p) => p,
                Err(e) => {
                    set_error(e);
                    return 0;
                }
            };
            let n = (count as usize).min(MAX_POLY_POINTS);
            let ok = server::with(|s| {
                if matches!(api, Api::Polygon) {
                    s.gdi_polygon(a[0], &pts[..n])
                } else {
                    s.gdi_polyline(a[0], &pts[..n])
                }
            });
            if !ok {
                set_error(ERROR_INVALID_PARAMETER);
            }
            ok as u64
        }
        Api::CreateSolidBrush => {
            let a = args!(1);
            let h = server::with(|s| s.gdi_alloc(GdiObj::Brush { color: arg_u32(&a, 0) }));
            if h == 0 {
                set_error(ERROR_OUTOFMEMORY);
            }
            h
        }
        Api::CreatePen => {
            let a = args!(3);
            let style = arg_u32(&a, 0);
            let width = arg_i32(&a, 1).max(1);
            let h = server::with(|s| {
                s.gdi_alloc(GdiObj::Pen {
                    color: arg_u32(&a, 2),
                    width,
                    style,
                })
            });
            if h == 0 {
                set_error(ERROR_OUTOFMEMORY);
            }
            h
        }
        Api::CreateBrushIndirect => {
            let a = args!(1);
            let mut b = [0u8; 16];
            if a[0] == 0 || !mem.read(a[0], &mut b) {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let style = u32::from_le_bytes(b[0..4].try_into().unwrap());
            let color = u32::from_le_bytes(b[4..8].try_into().unwrap());
            if style == 1 {
                return WindowServer::stock_handle(NULL_BRUSH);
            }
            let h = server::with(|s| s.gdi_alloc(GdiObj::Brush { color }));
            if h == 0 {
                set_error(ERROR_OUTOFMEMORY);
            }
            h
        }
        Api::CreatePenIndirect => {
            let a = args!(1);
            let mut b = [0u8; 16];
            if a[0] == 0 || !mem.read(a[0], &mut b) {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let style = u32::from_le_bytes(b[0..4].try_into().unwrap());
            let x = i32::from_le_bytes(b[4..8].try_into().unwrap());
            let color = u32::from_le_bytes(b[12..16].try_into().unwrap());
            let h = server::with(|s| {
                s.gdi_alloc(GdiObj::Pen {
                    color,
                    width: x.abs().max(1),
                    style,
                })
            });
            if h == 0 {
                set_error(ERROR_OUTOFMEMORY);
            }
            h
        }
        Api::SelectObject => {
            let a = args!(2);
            server::with(|s| s.gdi_select(a[0], a[1]))
        }
        Api::DeleteObject => {
            let a = args!(1);
            server::with(|s| s.gdi_delete(a[0])) as u64
        }
        Api::GetStockObject => {
            let a = args!(1);
            let h = server::with(|s| s.gdi_get_stock(arg_u32(&a, 0)));
            if h == 0 {
                set_error(ERROR_INVALID_PARAMETER);
            }
            h
        }
        Api::SetTextColor => {
            let a = args!(2);
            server::with(|s| {
                if let Some(dc) = s.dc_slot_mut(a[0]) {
                    let old = dc.text_color;
                    dc.text_color = arg_u32(&a, 1);
                    old as u64
                } else {
                    CLR_INVALID as u64
                }
            })
        }
        Api::SetBkColor => {
            let a = args!(2);
            server::with(|s| {
                if let Some(dc) = s.dc_slot_mut(a[0]) {
                    let old = dc.bk_color;
                    dc.bk_color = arg_u32(&a, 1);
                    old as u64
                } else {
                    CLR_INVALID as u64
                }
            })
        }
        Api::SetBkMode => {
            let a = args!(2);
            server::with(|s| {
                if let Some(dc) = s.dc_slot_mut(a[0]) {
                    let old = dc.bk_mode;
                    dc.bk_mode = arg_i32(&a, 1);
                    old as i64 as u64
                } else {
                    0
                }
            })
        }
        Api::SetROP2 => {
            let a = args!(2);
            server::with(|s| {
                if let Some(dc) = s.dc_slot_mut(a[0]) {
                    let old = dc.rop2;
                    dc.rop2 = arg_i32(&a, 1);
                    old as i64 as u64
                } else {
                    0
                }
            })
        }
        Api::TextOutW | Api::TextOutA => {
            let a = args!(5);
            let count = arg_i32(&a, 4).max(0) as usize;
            if count == 0 {
                return 1;
            }
            let mut buf = [0u16; 256];
            let n = if matches!(api, Api::TextOutW) {
                read_wide_explicit(mem, a[3], count, &mut buf)
            } else {
                read_ansi_explicit(mem, a[3], count, &mut buf)
            };
            let ok = server::with(|s| s.gdi_text_out(a[0], arg_i32(&a, 1), arg_i32(&a, 2), &buf[..n]));
            if !ok {
                set_error(ERROR_INVALID_PARAMETER);
            }
            ok as u64
        }
        Api::GetTextExtentPoint32W | Api::GetTextExtentPoint32A => {
            let a = args!(4);
            let count = arg_i32(&a, 2).max(0) as usize;
            let mut buf = [0u16; 256];
            let n = if matches!(api, Api::GetTextExtentPoint32W) {
                read_wide_explicit(mem, a[1], count, &mut buf)
            } else {
                read_ansi_explicit(mem, a[1], count, &mut buf)
            };
            let (w, h) = server::with(|s| s.measure_units(a[0], &buf[..n]));
            if a[3] == 0 || !write_point(mem, a[3], w, h) {
                set_error(ERROR_INVALID_PARAMETER);
                0
            } else {
                1
            }
        }
        Api::GetDeviceCaps => {
            let a = args!(2);
            let idx = arg_i32(&a, 1);
            let (sw, sh) = server::with(|s| (s.screen_w, s.screen_h));
            let v = match idx {
                LOGPIXELSX | LOGPIXELSY => 96,
                HORZRES => sw,
                VERTRES => sh,
                BITSPIXEL => 32,
                PLANES => 1,
                _ => 0,
            };
            v as u64
        }
        Api::CreateFontW | Api::CreateFontA => {
            let a = args!(14);
            let height = arg_i32(&a, 0);
            let weight = arg_i32(&a, 4);
            let italic = a[5] != 0;
            let face_ptr = a[13];
            let mut face = [0u16; 32];
            let flen = if matches!(api, Api::CreateFontW) {
                read_wide(mem, face_ptr, &mut face)
            } else {
                read_ansi(mem, face_ptr, &mut face)
            };
            let h = server::with(|s| {
                s.gdi_alloc(GdiObj::Font {
                    height: if height == 0 { 14 } else { height },
                    weight,
                    italic,
                    face,
                    face_len: flen as u8,
                })
            });
            if h == 0 {
                set_error(ERROR_OUTOFMEMORY);
            }
            h
        }
        Api::CreateFontIndirectW => {
            let a = args!(1);
            let mut raw = [0u8; LogFontW::SIZE];
            if a[0] == 0 || !mem.read(a[0], &mut raw) {
                set_error(ERROR_INVALID_PARAMETER);
                return 0;
            }
            let lf = LogFontW::from_bytes(&raw);
            let mut face_len = 0usize;
            while face_len < lf.face_name.len() && lf.face_name[face_len] != 0 {
                face_len += 1;
            }
            let h = server::with(|s| {
                s.gdi_alloc(GdiObj::Font {
                    height: if lf.height == 0 { 14 } else { lf.height },
                    weight: lf.weight,
                    italic: lf.italic != 0,
                    face: lf.face_name,
                    face_len: face_len as u8,
                })
            });
            if h == 0 {
                set_error(ERROR_OUTOFMEMORY);
            }
            h
        }
        Api::CreateCompatibleDC => {
            let a = args!(1);
            let ok = server::with(|s| s.slot_of_hdc(a[0]).is_some());
            if ok {
                a[0]
            } else {
                set_error(ERROR_INVALID_PARAMETER);
                0
            }
        }
        Api::DeleteDC => {
            let _ = args!(1);
            1
        }
        Api::PatBlt => {
            let a = args!(6);
            let ok = server::with(|s| {
                s.gdi_pat_blt(
                    a[0],
                    arg_i32(&a, 1),
                    arg_i32(&a, 2),
                    arg_i32(&a, 3),
                    arg_i32(&a, 4),
                    arg_u32(&a, 5),
                )
            });
            ok as u64
        }
        Api::SaveDC => {
            let _ = args!(1);
            1
        }
        Api::RestoreDC => {
            let _ = args!(2);
            1
        }
        Api::BitBlt | Api::GetObjectW => {
            set_error(ERROR_CALL_NOT_IMPLEMENTED);
            0
        }
    }
}

/// Address used internally to make an already-decoded argument array look
/// like Win64 argument slots to [`dispatch`]. It is above the canonical user
/// address range, so no real guest pointer can alias it.
const ARGS_ARRAY_BASE: u64 = 0xFFFF_FFFF_FFFF_0000;

struct ArgsView<'a, 'b> {
    args: &'a [u64; MAX_API_ARGS],
    inner: &'b mut dyn GuestMemory,
}

impl GuestMemory for ArgsView<'_, '_> {
    fn read(&self, va: u64, dst: &mut [u8]) -> bool {
        if let Some(offset) = va.checked_sub(ARGS_ARRAY_BASE) {
            let start = offset as usize;
            let total = MAX_API_ARGS * 8;
            if start <= total && dst.len() <= total - start {
                let mut bytes = [0u8; MAX_API_ARGS * 8];
                for (index, value) in self.args.iter().enumerate() {
                    bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
                }
                dst.copy_from_slice(&bytes[start..start + dst.len()]);
                return true;
            }
        }
        self.inner.read(va, dst)
    }

    fn write(&mut self, va: u64, src: &[u8]) -> bool {
        self.inner.write(va, src)
    }
}

/// Dispatch one USER32/GDI call whose Win64 arguments have already been
/// decoded into a fixed array (first four register arguments plus stack
/// arguments). Returns the Win32 result in RAX format; the caller obtains a
/// failure code through [`take_error`].
pub fn dispatch_args(api_id: u32, args: &[u64; MAX_API_ARGS], mem: &mut dyn GuestMemory) -> u64 {
    let mut view = ArgsView { args, inner: mem };
    dispatch(api_id, ARGS_ARRAY_BASE, &mut view)
}
