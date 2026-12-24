//! `gui_paint.exe` — ordinary Win64 GUI test application using USER32/GDI.
//!
//! Exercises RegisterClassExW/CreateWindowExW, the GetMessage/Translate/
//! Dispatch loop, WM_PAINT with BeginPaint/EndPaint, GDI fills/rectangles/
//! ellipses/round-rects/polylines/polygons/text, mouse click redraw and
//! WM_CLOSE/WM_DESTROY ink to PostQuitMessage. No CRT.

#![no_std]
#![no_main]

mod winapi;
use core::mem::MaybeUninit;
use core::ptr::{addr_of_mut, null, null_mut};
use winapi::*;

static CLASS_NAME: [u16; 16] = wide::<16>("CompatPaint");
static TITLE: [u16; 24] = wide::<24>("RustOS GUI Paint");
static HEADER_TEXT: [u16; 40] = wide::<40>("Win64 GDI on RustOS");
static FOOTER_TEXT: [u16; 64] = wide::<64>("Click: change color    Q or Esc: close");
static PHASE_BLUE: [u16; 20] = wide::<20>("Blue phase");
static PHASE_GREEN: [u16; 20] = wide::<20>("Green phase");
static PHASE_ORANGE: [u16; 20] = wide::<20>("Orange phase");

static mut PHASE: u32 = 0;

unsafe fn phase_color(phase: u32) -> u32 {
    if phase == 0 {
        rgb(0, 120, 215)
    } else if phase == 1 {
        rgb(34, 160, 107)
    } else {
        rgb(224, 120, 50)
    }
}

unsafe fn paint(hwnd: Hwnd, hdc: Hdc) {
    let mut client = rect(0, 0, 0, 0);
    GetClientRect(hwnd, &mut client);
    let w = client.right;
    let h = client.bottom;

    // Background.
    let bg = CreateSolidBrush(rgb(245, 247, 250));
    let r_all = rect(0, 0, w, h);
    FillRect(hdc, &r_all, bg);
    DeleteObject(bg);

    // Header band.
    let header_bg = CreateSolidBrush(rgb(16, 99, 107));
    let r_header = rect(0, 0, w, 44);
    FillRect(hdc, &r_header, header_bg);
    DeleteObject(header_bg);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, rgb(255, 255, 255));
    let mut header_rect = rect(16, 0, w - 16, 44);
    DrawTextW(
        hdc,
        HEADER_TEXT.as_ptr(),
        -1,
        &mut header_rect,
        DT_VCENTER | DT_SINGLELINE,
    );

    // Main shapes using selected pen/brush.
    let phase = *addr_of_mut!(PHASE);
    let color = phase_color(phase);
    let brush = CreateSolidBrush(color);
    let pen = CreatePen(PS_SOLID, 3, rgb(25, 35, 50));
    let old_brush = SelectObject(hdc, brush);
    let old_pen = SelectObject(hdc, pen);
    Rectangle(hdc, 24, 64, 252, 232);
    Ellipse(hdc, 280, 64, 512, 232);
    RoundRect(hdc, 24, 250, 252, 344, 24, 24);
    MoveToEx(hdc, 280, 276, null_mut());
    LineTo(hdc, 330, 252);
    LineTo(hdc, 380, 340);
    LineTo(hdc, 430, 252);
    LineTo(hdc, 500, 330);
    let tri = [
        Point { x: 300, y: 344 },
        Point { x: 380, y: 306 },
        Point { x: 460, y: 344 },
    ];
    Polygon(hdc, tri.as_ptr(), 3);
    let zig = [
        Point { x: 40, y: 332 },
        Point { x: 80, y: 304 },
        Point { x: 120, y: 332 },
        Point { x: 160, y: 304 },
        Point { x: 200, y: 332 },
    ];
    Polyline(hdc, zig.as_ptr(), 5);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    DeleteObject(pen);
    DeleteObject(brush);

    // Accent ellipse using the stock DC pen/brush.
    let accent = CreateSolidBrush(rgb(255, 205, 80));
    let old = SelectObject(hdc, accent);
    let _ = SetPixel(hdc, 300, 100, rgb(255, 255, 255));
    let mut sz = Size { cx: 0, cy: 0 };
    let _ = GetTextExtentPoint32W(hdc, HEADER_TEXT.as_ptr(), 19, &mut sz);
    SelectObject(hdc, old);
    DeleteObject(accent);

    // Labels.
    SetTextColor(hdc, rgb(20, 43, 64));
    let label = if phase == 0 {
        PHASE_BLUE.as_ptr()
    } else if phase == 1 {
        PHASE_GREEN.as_ptr()
    } else {
        PHASE_ORANGE.as_ptr()
    };
    TextOutW(hdc, 24, 356, label, 10);
    TextOutW(hdc, 24, 380, FOOTER_TEXT.as_ptr(), 38);
}

#[no_mangle]
pub unsafe extern "win64" fn wnd_proc(
    hwnd: Hwnd,
    msg: u32,
    wparam: Wparam,
    lparam: Lparam,
) -> Lresult {
    match msg {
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
        WM_LBUTTONDOWN => {
            let p = addr_of_mut!(PHASE);
            let mut v = *p + 1;
            if v >= 3 {
                v = 0;
            }
            *p = v;
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_CHAR => {
            let ch = wparam as u32;
            if ch == b'q' as u32 || ch == b'Q' as u32 || ch == 27 {
                DestroyWindow(hwnd);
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
        hbr_background: (COLOR_WINDOW + 1) as u64,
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
        100,
        70,
        560,
        430,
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
