//! `gui_events.exe` — interactive Win64 GUI test application.
//!
//! Creates standard BUTTON, AUTOCHECKBOX, STATIC and EDIT child controls in
//! WM_CREATE, handles WM_COMMAND notifications, mouse/keyboard input,
//! BM_CLICK/BM_SETCHECK via SendMessageW, updates static text with
//! SetWindowTextW, repaints a colored panel in WM_PAINT and closes through
//! WM_CLOSE -> DestroyWindow -> WM_DESTROY -> PostQuitMessage.

#![no_std]
#![no_main]

mod winapi;
use core::mem::MaybeUninit;
use core::ptr::{addr_of_mut, null, null_mut};
use winapi::*;

static CLASS_NAME: [u16; 16] = wide::<16>("CompatEvents");
static TITLE: [u16; 24] = wide::<24>("RustOS GUI Events");
static BUTTON_TEXT: [u16; 16] = wide::<16>("Increment");
static CHECK_TEXT: [u16; 16] = wide::<16>("Highlight");
static LABEL_INIT: [u16; 16] = wide::<16>("Clicks: 0");
static EDIT_TEXT: [u16; 48] = wide::<48>("Read-only EDIT control");
static HEADER_TEXT: [u16; 32] = wide::<32>("Win64 controls & events");
static FOOTER_TEXT: [u16; 64] = wide::<64>("Click button    H: highlight    Space: click     Q: close");
static PANEL_LABEL: [u16; 32] = wide::<32>("Colored panel");
static STATIC_CLASS: [u16; 16] = wide::<16>("STATIC");
static EDIT_CLASS: [u16; 16] = wide::<16>("EDIT");
static BUTTON_CLASS: [u16; 16] = wide::<16>("BUTTON");

static mut CLICKS: u32 = 0;
static mut HIGHLIGHT: u32 = 0;
static mut BUTTON_HWND: Hwnd = 0;
static mut CHECK_HWND: Hwnd = 0;
static mut LABEL_HWND: Hwnd = 0;
static mut EDIT_HWND: Hwnd = 0;
static mut LABEL_BUF: [u16; 32] = [0; 32];

unsafe fn set_clicks_label(value: u32) {
    let p = addr_of_mut!(LABEL_BUF) as *mut u16;
    *p.add(0) = b'C' as u16;
    *p.add(1) = b'l' as u16;
    *p.add(2) = b'i' as u16;
    *p.add(3) = b'c' as u16;
    *p.add(4) = b'k' as u16;
    *p.add(5) = b's' as u16;
    *p.add(6) = b':' as u16;
    *p.add(7) = b' ' as u16;
    let mut digits = [0u16; 10];
    let mut n = 0usize;
    let mut v = value;
    if v == 0 {
        *digits.as_mut_ptr() = b'0' as u16;
        n = 1;
    } else {
        while v > 0 && n < 10 {
            *digits.as_mut_ptr().add(n) = (b'0' as u16) + (v % 10) as u16;
            v /= 10;
            n += 1;
        }
    }
    let mut i = 0usize;
    while i < n {
        *p.add(8 + i) = *digits.as_ptr().add(n - 1 - i);
        i += 1;
    }
    *p.add(8 + n) = 0;
    let label = *addr_of_mut!(LABEL_HWND);
    if label != 0 {
        SetWindowTextW(label, p);
    }
}

unsafe fn increment(hwnd: Hwnd) {
    let c = addr_of_mut!(CLICKS);
    *c = (*c).wrapping_add(1);
    set_clicks_label(*c);
    InvalidateRect(hwnd, null(), 0);
}

unsafe fn paint(hwnd: Hwnd, hdc: Hdc) {
    let mut client = rect(0, 0, 0, 0);
    GetClientRect(hwnd, &mut client);
    let w = client.right;
    let h = client.bottom;
    let bg = CreateSolidBrush(rgb(240, 240, 240));
    let full = rect(0, 0, w, h);
    FillRect(hdc, &full, bg);
    DeleteObject(bg);

    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, rgb(20, 43, 64));
    TextOutW(hdc, 24, 24, HEADER_TEXT.as_ptr(), 23);

    // Right-side colored panel: cycles blue/green/orange with clicks.
    let p = rect(260, 52, 440, 214);
    let phase = *addr_of_mut!(CLICKS) % 3;
    let fill_color = if phase == 0 {
        rgb(0, 120, 215)
    } else if phase == 1 {
        rgb(34, 160, 107)
    } else {
        rgb(224, 120, 50)
    };
    let fill = CreateSolidBrush(fill_color);
    FillRect(hdc, &p, fill);
    DeleteObject(fill);
    if *addr_of_mut!(HIGHLIGHT) != 0 {
        let frame = CreateSolidBrush(rgb(255, 205, 50));
        FrameRect(hdc, &p, frame);
        // Thicker highlight: draw four bars.
        let bar = CreateSolidBrush(rgb(255, 205, 50));
        let top = rect(p.left - 4, p.top - 4, p.right + 4, p.top);
        let bot = rect(p.left - 4, p.bottom, p.right + 4, p.bottom + 4);
        let lef = rect(p.left - 4, p.top - 4, p.left, p.bottom + 4);
        let rig = rect(p.right, p.top - 4, p.right + 4, p.bottom + 4);
        FillRect(hdc, &top, bar);
        FillRect(hdc, &bot, bar);
        FillRect(hdc, &lef, bar);
        FillRect(hdc, &rig, bar);
        DeleteObject(bar);
        DeleteObject(frame);
    }
    SetTextColor(hdc, rgb(255, 255, 255));
    TextOutW(hdc, 284, 122, PANEL_LABEL.as_ptr(), 13);
    SetTextColor(hdc, rgb(20, 43, 64));

    let _ = GetTextExtentPoint32W(hdc, HEADER_TEXT.as_ptr(), 23, &mut Size { cx: 0, cy: 0 });
    TextOutW(hdc, 24, 294, FOOTER_TEXT.as_ptr(), 57);
}

#[no_mangle]
pub unsafe extern "win64" fn wnd_proc(
    hwnd: Hwnd,
    msg: u32,
    wparam: Wparam,
    lparam: Lparam,
) -> Lresult {
    match msg {
        WM_CREATE => {
            *addr_of_mut!(CLICKS) = 0;
            *addr_of_mut!(HIGHLIGHT) = 0;
            set_clicks_label(0);
            let label = CreateWindowExW(
                0,
                STATIC_CLASS.as_ptr(),
                LABEL_INIT.as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT | SS_SUNKEN,
                24,
                56,
                160,
                24,
                hwnd,
                103,
                0,
                null_mut(),
            );
            *addr_of_mut!(LABEL_HWND) = label;
            let edit = CreateWindowExW(
                0,
                EDIT_CLASS.as_ptr(),
                EDIT_TEXT.as_ptr(),
                WS_CHILD | WS_VISIBLE | ES_READONLY,
                24,
                90,
                200,
                26,
                hwnd,
                104,
                0,
                null_mut(),
            );
            *addr_of_mut!(EDIT_HWND) = edit;
            let button = CreateWindowExW(
                0,
                BUTTON_CLASS.as_ptr(),
                BUTTON_TEXT.as_ptr(),
                WS_CHILD | WS_VISIBLE | BS_DEFPUSHBUTTON,
                24,
                230,
                140,
                34,
                hwnd,
                101,
                0,
                null_mut(),
            );
            *addr_of_mut!(BUTTON_HWND) = button;
            let check = CreateWindowExW(
                0,
                BUTTON_CLASS.as_ptr(),
                CHECK_TEXT.as_ptr(),
                WS_CHILD | WS_VISIBLE | BS_AUTOCHECKBOX,
                24,
                270,
                150,
                24,
                hwnd,
                102,
                0,
                null_mut(),
            );
            *addr_of_mut!(CHECK_HWND) = check;
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_COMMAND => {
            let id = loword(wparam);
            let code = hiword(wparam);
            if code == BN_CLICKED {
                if id == 101 {
                    increment(hwnd);
                } else if id == 102 {
                    let checked = IsDlgButtonChecked(hwnd, 102);
                    *addr_of_mut!(HIGHLIGHT) = if checked != 0 { 1 } else { 0 };
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_PAINT => {
            let mut ps = MaybeUninit::<PaintStruct>::uninit();
            let hdc = BeginPaint(hwnd, ps.as_mut_ptr());
            if hdc != 0 {
                paint(hwnd, hdc);
                EndPaint(hwnd, ps.as_ptr());
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_CHAR => {
            let ch = wparam as u32;
            if ch == b'q' as u32 || ch == b'Q' as u32 || ch == 27 {
                DestroyWindow(hwnd);
            } else if ch == b' ' as u32 {
                let b = *addr_of_mut!(BUTTON_HWND);
                if b != 0 {
                    SendMessageW(b, BM_CLICK, 0, 0);
                }
            } else if ch == b'h' as u32 || ch == b'H' as u32 {
                let c = *addr_of_mut!(CHECK_HWND);
                if c != 0 {
                    SendMessageW(c, BM_CLICK, 0, 0);
                }
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[no_mangle]
pub unsafe extern "win64" fn entry() -> u32 {
    let wc = WndClassExW {
        cb_size: 80,
        style: 0,
        wnd_proc: wnd_proc as *const () as usize as u64,
        cls_extra: 0,
        wnd_extra: 0,
        hinstance: 0,
        hicon: LoadIconW(0, 32512usize as *const u16),
        hcursor: LoadCursorW(0, 32512usize as *const u16),
        hbr_background: (COLOR_BTNFACE + 1) as u64,
        menu_name: null(),
        class_name: CLASS_NAME.as_ptr(),
        hicon_sm: 0,
    };
    if RegisterClassExW(&wc) == 0 {
        ExitProcess(1);
    }
    let hwnd = CreateWindowExW(
        0,
        CLASS_NAME.as_ptr(),
        TITLE.as_ptr(),
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        120,
        80,
        470,
        340,
        0,
        0,
        0,
        null_mut(),
    );
    if hwnd == 0 {
        ExitProcess(2);
    }
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);
    let mut msg = MaybeUninit::<Msg>::uninit();
    loop {
        let r = GetMessageW(msg.as_mut_ptr(), 0, 0, 0);
        if r == 0 {
            break;
        }
        if r < 0 {
            ExitProcess(3);
        }
        let m = &*msg.as_ptr();
        TranslateMessage(m);
        DispatchMessageW(m);
    }
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    unsafe { ExitProcess(99) }
}
