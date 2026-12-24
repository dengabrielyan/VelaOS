//! Minimal ordinary Win32 declarations shared by the `fixtures/compat` GUI
//! executables. No Rust runtime/CRT is used; every function resolves through
//! normal `user32.dll`, `gdi32.dll` or `kernel32.dll` import tables.

#![allow(dead_code)]

use core::ffi::c_void;

pub type Hwnd = u64;
pub type Hdc = u64;
pub type Hinstance = u64;
pub type Hicon = u64;
pub type Hcursor = u64;
pub type Hbrush = u64;
pub type Hpen = u64;
pub type Hfont = u64;
pub type Hgdiobj = u64;
pub type Wparam = u64;
pub type Lparam = i64;
pub type Lresult = i64;
pub type WndProc = unsafe extern "win64" fn(Hwnd, u32, Wparam, Lparam) -> Lresult;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Size {
    pub cx: i32,
    pub cy: i32,
}

#[repr(C)]
pub struct Msg {
    pub hwnd: Hwnd,
    pub message: u32,
    pub wparam: Wparam,
    pub lparam: Lparam,
    pub time: u32,
    pub pt_x: i32,
    pub pt_y: i32,
    pub lprivate: u32,
}

#[repr(C)]
pub struct WndClassExW {
    pub cb_size: u32,
    pub style: u32,
    pub wnd_proc: u64,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub hinstance: Hinstance,
    pub hicon: Hicon,
    pub hcursor: Hcursor,
    pub hbr_background: Hbrush,
    pub menu_name: *const u16,
    pub class_name: *const u16,
    pub hicon_sm: Hicon,
}

#[repr(C)]
pub struct PaintStruct {
    pub hdc: Hdc,
    pub f_erase: i32,
    pub rc_paint: Rect,
    pub f_restore: i32,
    pub f_inc_update: i32,
    pub reserved: [u8; 32],
}

pub const WS_OVERLAPPED: u32 = 0;
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_DISABLED: u32 = 0x0800_0000;
pub const WS_CAPTION: u32 = 0x00C0_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
pub const WS_OVERLAPPEDWINDOW: u32 =
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;

pub const BS_PUSHBUTTON: u32 = 0;
pub const BS_DEFPUSHBUTTON: u32 = 1;
pub const BS_CHECKBOX: u32 = 2;
pub const BS_AUTOCHECKBOX: u32 = 3;
pub const BS_RADIOBUTTON: u32 = 4;
pub const BS_AUTORADIOBUTTON: u32 = 9;
pub const SS_LEFT: u32 = 0;
pub const SS_CENTER: u32 = 1;
pub const SS_RIGHT: u32 = 2;
pub const SS_SUNKEN: u32 = 0x1000;
pub const ES_READONLY: u32 = 0x800;

pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOW: i32 = 5;
pub const SW_RESTORE: i32 = 9;

pub const WM_CREATE: u32 = 0x0001;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_SETFOCUS: u32 = 0x0007;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_COMMAND: u32 = 0x0111;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MOUSEWHEEL: u32 = 0x020A;

pub const BN_CLICKED: u32 = 0;
pub const BM_GETCHECK: u32 = 0x00F0;
pub const BM_SETCHECK: u32 = 0x00F1;
pub const BM_CLICK: u32 = 0x00F5;
pub const BST_UNCHECKED: u32 = 0;
pub const BST_CHECKED: u32 = 1;
pub const MK_LBUTTON: u32 = 1;
pub const MK_RBUTTON: u32 = 2;

pub const COLOR_WINDOW: u32 = 5;
pub const COLOR_WINDOWTEXT: u32 = 8;
pub const COLOR_BTNFACE: u32 = 15;
pub const COLOR_BTNTEXT: u32 = 18;
pub const TRANSPARENT: i32 = 1;
pub const OPAQUE: i32 = 2;
pub const PS_SOLID: i32 = 0;
pub const WHITE_BRUSH: u32 = 0;
pub const LTGRAY_BRUSH: u32 = 1;
pub const GRAY_BRUSH: u32 = 2;
pub const NULL_BRUSH: u32 = 5;
pub const NULL_PEN: u32 = 8;
pub const BLACK_PEN: u32 = 7;
pub const WHITE_PEN: u32 = 6;
pub const DEFAULT_GUI_FONT: u32 = 17;

pub const PM_REMOVE: u32 = 1;
pub const DT_CENTER: u32 = 0x1;
pub const DT_VCENTER: u32 = 0x4;
pub const DT_SINGLELINE: u32 = 0x20;
pub const DT_NOPREFIX: u32 = 0x800;
pub const DT_CALCRECT: u32 = 0x400;

pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;

/// Encode ASCII `s` (max `N-1` characters) as NUL-terminated UTF-16.
pub const fn wide<const N: usize>(s: &str) -> [u16; N] {
    let bytes = s.as_bytes();
    let mut out = [0u16; N];
    let mut i = 0usize;
    while i < bytes.len() && i + 1 < N {
        out[i] = bytes[i] as u16;
        i += 1;
    }
    out
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub const fn loword(v: u64) -> u32 {
    v as u32 & 0xFFFF
}

pub const fn hiword(v: u64) -> u32 {
    ((v >> 16) & 0xFFFF) as u32
}

pub fn rect(l: i32, t: i32, r: i32, b: i32) -> Rect {
    Rect {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

extern "win64" {
    // kernel32.dll
    #[link_name = "ExitProcess"]
    pub fn ExitProcess(code: u32) -> !;

    // user32.dll
    #[link_name = "RegisterClassExW"]
    pub fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    #[link_name = "CreateWindowExW"]
    pub fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: u64,
        instance: Hinstance,
        param: *mut c_void,
    ) -> Hwnd;
    #[link_name = "DestroyWindow"]
    pub fn DestroyWindow(hwnd: Hwnd) -> i32;
    #[link_name = "ShowWindow"]
    pub fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    #[link_name = "UpdateWindow"]
    pub fn UpdateWindow(hwnd: Hwnd) -> i32;
    #[link_name = "InvalidateRect"]
    pub fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
    #[link_name = "GetClientRect"]
    pub fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    #[link_name = "SetWindowTextW"]
    pub fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    #[link_name = "GetWindowTextW"]
    pub fn GetWindowTextW(hwnd: Hwnd, buf: *mut u16, max_count: i32) -> i32;
    #[link_name = "GetWindowTextLengthW"]
    pub fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
    #[link_name = "IsDlgButtonChecked"]
    pub fn IsDlgButtonChecked(hwnd: Hwnd, id: i32) -> u32;
    #[link_name = "SendMessageW"]
    pub fn SendMessageW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    #[link_name = "PostMessageW"]
    pub fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> i32;
    #[link_name = "DefWindowProcW"]
    pub fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    #[link_name = "GetMessageW"]
    pub fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    #[link_name = "PeekMessageW"]
    pub fn PeekMessageW(
        msg: *mut Msg,
        hwnd: Hwnd,
        min: u32,
        max: u32,
        remove: u32,
    ) -> i32;
    #[link_name = "TranslateMessage"]
    pub fn TranslateMessage(msg: *const Msg) -> i32;
    #[link_name = "DispatchMessageW"]
    pub fn DispatchMessageW(msg: *const Msg) -> Lresult;
    #[link_name = "PostQuitMessage"]
    pub fn PostQuitMessage(code: i32);
    #[link_name = "BeginPaint"]
    pub fn BeginPaint(hwnd: Hwnd, paint: *mut PaintStruct) -> Hdc;
    #[link_name = "EndPaint"]
    pub fn EndPaint(hwnd: Hwnd, paint: *const PaintStruct) -> i32;
    #[link_name = "GetDC"]
    pub fn GetDC(hwnd: Hwnd) -> Hdc;
    #[link_name = "ReleaseDC"]
    pub fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
    #[link_name = "FillRect"]
    pub fn FillRect(hdc: Hdc, rect: *const Rect, brush: Hbrush) -> i32;
    #[link_name = "FrameRect"]
    pub fn FrameRect(hdc: Hdc, rect: *const Rect, brush: Hbrush) -> i32;
    #[link_name = "DrawTextW"]
    pub fn DrawTextW(hdc: Hdc, text: *const u16, count: i32, rect: *mut Rect, format: u32) -> i32;
    #[link_name = "GetSystemMetrics"]
    pub fn GetSystemMetrics(index: i32) -> i32;
    #[link_name = "SetTimer"]
    pub fn SetTimer(hwnd: Hwnd, id: u64, elapse: u32, func: u64) -> u64;
    #[link_name = "KillTimer"]
    pub fn KillTimer(hwnd: Hwnd, id: u64) -> i32;
    #[link_name = "LoadCursorW"]
    pub fn LoadCursorW(instance: Hinst, name: *const u16) -> Hcursor;
    #[link_name = "LoadIconW"]
    pub fn LoadIconW(instance: Hinst, name: *const u16) -> Hicon;
    #[link_name = "GetSysColorBrush"]
    pub fn GetSysColorBrush(index: i32) -> Hbrush;
    #[link_name = "SetFocus"]
    pub fn SetFocus(hwnd: Hwnd) -> Hwnd;
    #[link_name = "GetFocus"]
    pub fn GetFocus() -> Hwnd;
    #[link_name = "MessageBoxW"]
    pub fn MessageBoxW(hwnd: Hwnd, text: *const u16, caption: *const u16, flags: u32) -> i32;

    // gdi32.dll
    #[link_name = "CreateSolidBrush"]
    pub fn CreateSolidBrush(color: u32) -> Hbrush;
    #[link_name = "CreatePen"]
    pub fn CreatePen(style: i32, width: i32, color: u32) -> Hpen;
    #[link_name = "SelectObject"]
    pub fn SelectObject(hdc: Hdc, obj: Hgdiobj) -> Hgdiobj;
    #[link_name = "DeleteObject"]
    pub fn DeleteObject(obj: Hgdiobj) -> i32;
    #[link_name = "GetStockObject"]
    pub fn GetStockObject(index: u32) -> Hgdiobj;
    #[link_name = "SetTextColor"]
    pub fn SetTextColor(hdc: Hdc, color: u32) -> u32;
    #[link_name = "SetBkColor"]
    pub fn SetBkColor(hdc: Hdc, color: u32) -> u32;
    #[link_name = "SetBkMode"]
    pub fn SetBkMode(hdc: Hdc, mode: i32) -> i32;
    #[link_name = "Rectangle"]
    pub fn Rectangle(hdc: Hdc, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    #[link_name = "Ellipse"]
    pub fn Ellipse(hdc: Hdc, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    #[link_name = "RoundRect"]
    pub fn RoundRect(hdc: Hdc, left: i32, top: i32, right: i32, bottom: i32, w: i32, h: i32)
        -> i32;
    #[link_name = "MoveToEx"]
    pub fn MoveToEx(hdc: Hdc, x: i32, y: i32, old: *mut Point) -> i32;
    #[link_name = "LineTo"]
    pub fn LineTo(hdc: Hdc, x: i32, y: i32) -> i32;
    #[link_name = "Polygon"]
    pub fn Polygon(hdc: Hdc, points: *const Point, count: i32) -> i32;
    #[link_name = "Polyline"]
    pub fn Polyline(hdc: Hdc, points: *const Point, count: i32) -> i32;
    #[link_name = "SetPixel"]
    pub fn SetPixel(hdc: Hdc, x: i32, y: i32, color: u32) -> u32;
    #[link_name = "TextOutW"]
    pub fn TextOutW(hdc: Hdc, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    #[link_name = "GetTextExtentPoint32W"]
    pub fn GetTextExtentPoint32W(
        hdc: Hdc,
        text: *const u16,
        count: i32,
        size: *mut Size,
    ) -> i32;
    #[link_name = "GetDeviceCaps"]
    pub fn GetDeviceCaps(hdc: Hdc, index: i32) -> i32;
    #[link_name = "CreateFontW"]
    pub fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> Hfont;
}

// Alias used by LoadCursorW/LoadIconW declarations.
pub type Hinst = u64;
