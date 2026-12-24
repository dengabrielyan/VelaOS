//! `gui_timer.exe` — Win64 GUI timer/animation fixture.
//!
//! Sets a 100 ms timer in WM_CREATE, redraws a progress strip and moving
//! marker on every WM_TIMER, and closes itself cleanly after 8 ticks (~0.8 s)
//! through DestroyWindow -> WM_DESTROY -> PostQuitMessage. It also closes on
//! WM_CLOSE or Q/Esc.

#![no_std]
#![no_main]

mod winapi;
use core::mem::MaybeUninit;
use core::ptr::{addr_of_mut, null, null_mut};
use winapi::*;

const TOTAL_TICKS: u32 = 8;
const TIMER_ID: u64 = 1;

static CLASS_NAME: [u16; 16] = wide::<16>("CompatTimer");
static TITLE: [u16; 24] = wide::<24>("RustOS GUI Timer");
static HEADER_TEXT: [u16; 40] = wide::<40>("Timer-driven Win64 window");
static FOOTER_TEXT: [u16; 48] = wide::<48>("WM_TIMER 100 ms    Q/Esc: close");

static mut TICKS: u32 = 0;

unsafe fn paint(hwnd: Hwnd, hdc: Hdc) {
    let mut client = rect(0, 0, 0, 0);
    GetClientRect(hwnd, &mut client);
    let w = client.right;
    let h = client.bottom;

    let bg = CreateSolidBrush(rgb(18, 32, 48));
    let full = rect(0, 0, w, h);
    FillRect(hdc, &full, bg);
    DeleteObject(bg);

    let ticks = *addr_of_mut!(TICKS);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, rgb(230, 238, 250));
    TextOutW(hdc, 20, 18, HEADER_TEXT.as_ptr(), 25);

    // Progress strip: 8 cells, elapsed ones teal, pending ones slate.
    let mut i = 0u32;
    while i < TOTAL_TICKS {
        let color = if i < ticks {
            rgb(107, 220, 216)
        } else {
            rgb(52, 74, 100)
        };
        let brush = CreateSolidBrush(color);
        let cell = rect(20 + (i as i32) * 42, 70, 20 + (i as i32) * 42 + 34, 112);
        FillRect(hdc, &cell, brush);
        DeleteObject(brush);
        i += 1;
    }

    // Moving marker inside a track.
    let track = CreateSolidBrush(rgb(36, 54, 78));
    let track_rect = rect(20, 136, w - 20, 188);
    FillRect(hdc, &track_rect, track);
    DeleteObject(track);
    let span = (w - 40 - 32).max(0);
    let x = 20 + if TOTAL_TICKS == 0 {
        0
    } else {
        span * (ticks as i32) / (TOTAL_TICKS as i32)
    };
    let marker = CreateSolidBrush(rgb(255, 205, 80));
    let marker_rect = rect(x, 140, x + 32, 184);
    FillRect(hdc, &marker_rect, marker);
    DeleteObject(marker);

    SetTextColor(hdc, rgb(160, 180, 208));
    TextOutW(hdc, 20, 204, FOOTER_TEXT.as_ptr(), 31);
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
            *addr_of_mut!(TICKS) = 0;
            if SetTimer(hwnd, TIMER_ID, 100, 0) == 0 {
                ExitProcess(4);
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ID {
                let t = addr_of_mut!(TICKS);
                *t = (*t).wrapping_add(1);
                if *t >= TOTAL_TICKS {
                    DestroyWindow(hwnd);
                } else {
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
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_ID);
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
        140,
        90,
        400,
        286,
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
