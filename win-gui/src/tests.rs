use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::vec::Vec;

use crate::abi::*;
use crate::api::*;
use crate::render::*;
use crate::server;
use crate::server::*;

static LOCK: Mutex<()> = Mutex::new(());
static FAKE_NOW: AtomicU64 = AtomicU64::new(0);

fn fake_now() -> u64 {
    FAKE_NOW.load(Ordering::Relaxed)
}

const ARGS: u64 = 0x0100;
const STR_A: u64 = 0x10000;
const STR_B: u64 = 0x11000;
const STR_C: u64 = 0x12000;
const OUT: u64 = 0x13000;
const OUT2: u64 = 0x13200;

struct Mem {
    bytes: Vec<u8>,
}

impl Mem {
    fn new() -> Self {
        Self {
            bytes: vec![0u8; 0x14000],
        }
    }
    fn put_u64(&mut self, va: u64, v: u64) {
        let o = va as usize;
        self.bytes[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u32(&mut self, va: u64, v: u32) {
        let o = va as usize;
        self.bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_wide(&mut self, va: u64, s: &str) {
        let mut o = va as usize;
        for u in s.encode_utf16() {
            self.bytes[o..o + 2].copy_from_slice(&u.to_le_bytes());
            o += 2;
        }
        self.bytes[o..o + 2].copy_from_slice(&0u16.to_le_bytes());
    }
    fn get_u64(&self, va: u64) -> u64 {
        let o = va as usize;
        u64::from_le_bytes(self.bytes[o..o + 8].try_into().unwrap())
    }
    fn wide(&self, va: u64) -> Vec<u16> {
        let mut out = Vec::new();
        let mut o = va as usize;
        loop {
            let u = u16::from_le_bytes([self.bytes[o], self.bytes[o + 1]]);
            if u == 0 {
                break;
            }
            out.push(u);
            o += 2;
        }
        out
    }
}

impl GuestMemory for Mem {
    fn read(&self, va: u64, dst: &mut [u8]) -> bool {
        let Some(start) = usize::try_from(va).ok() else {
            return false;
        };
        let Some(end) = start.checked_add(dst.len()) else {
            return false;
        };
        if end > self.bytes.len() {
            return false;
        }
        dst.copy_from_slice(&self.bytes[start..end]);
        true
    }
    fn write(&mut self, va: u64, src: &[u8]) -> bool {
        let Some(start) = usize::try_from(va).ok() else {
            return false;
        };
        let Some(end) = start.checked_add(src.len()) else {
            return false;
        };
        if end > self.bytes.len() || va < ARGS {
            return false;
        }
        self.bytes[start..end].copy_from_slice(src);
        true
    }
}

fn call(mem: &mut Mem, api: Api, args: &[u64]) -> u64 {
    for (i, v) in args.iter().enumerate() {
        mem.put_u64(ARGS + (i as u64) * 8, *v);
    }
    let r = dispatch(api.id(), ARGS, mem);
    r
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn setup() -> (std::sync::MutexGuard<'static, ()>, Mem) {
    let g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    server::reset_for_test();
    set_wait_hook(None);
    set_now_ms_hook(None);
    FAKE_NOW.store(0, Ordering::Relaxed);
    (g, Mem::new())
}

fn register_and_create(mem: &mut Mem, title: &str) -> u64 {
    mem.put_wide(STR_A, "TestClass");
    mem.put_wide(STR_C, title);
    // WNDCLASSEXW at OUT
    let mut wc = [0u8; 80];
    wc[0..4].copy_from_slice(&80u32.to_le_bytes());
    wc[4..8].copy_from_slice(&0u32.to_le_bytes());
    wc[8..16].copy_from_slice(&(wnd_proc as usize as u64).to_le_bytes());
    wc[48..56].copy_from_slice(&((COLOR_WINDOW + 1) as u64).to_le_bytes());
    wc[64..72].copy_from_slice(&STR_A.to_le_bytes());
    for i in 0..80 {
        mem.bytes[OUT as usize + i] = wc[i];
    }
    let atom = call(mem, Api::RegisterClassExW, &[OUT]);
    assert_ne!(atom, 0);
    call(
        mem,
        Api::CreateWindowExW,
        &[
            0,
            STR_A,
            STR_C,
            (WS_OVERLAPPEDWINDOW | WS_VISIBLE) as u64,
            20,
            20,
            400,
            300,
            0,
            0,
            0,
            0,
        ],
    )
}

unsafe extern "win64" fn wnd_proc(_h: u64, _m: u32, _w: u64, _l: i64) -> i64 {
    0
}

fn next_msg(mem: &mut Mem) -> Option<Msg> {
    let mut b = [0u8; Msg::SIZE];
    let r = call(mem, Api::PeekMessageW, &[OUT2, 0, 0, 0, PM_REMOVE as u64]);
    if r == 0 {
        return None;
    }
    assert!(mem.read(OUT2, &mut b));
    Some(Msg::from_bytes(&b))
}

#[test]
fn window_lifecycle_message_order_and_destroy() {
    let (_g, mut mem) = setup();
    let hwnd = register_and_create(&mut mem, "Lifecycle");
    assert_ne!(hwnd, 0);
    let m1 = next_msg(&mut mem).unwrap();
    assert_eq!(m1.message, WM_CREATE);
    assert_eq!(m1.hwnd, hwnd);
    let m2 = next_msg(&mut mem).unwrap();
    assert_eq!(m2.message, WM_SHOWWINDOW);
    let m3 = next_msg(&mut mem).unwrap();
    assert_eq!(m3.message, WM_PAINT);

    // DestroyWindow posts WM_DESTROY and then PostQuitMessage posts WM_QUIT.
    assert_eq!(call(&mut mem, Api::DestroyWindow, &[hwnd]), 1);
    let d = next_msg(&mut mem).unwrap();
    assert_eq!(d.message, WM_DESTROY);
    assert_eq!(d.hwnd, hwnd);
    assert_eq!(call(&mut mem, Api::IsWindow, &[hwnd]), 0);
    assert_eq!(call(&mut mem, Api::PostQuitMessage, &[7]), 0);
    // GetMessage removes WM_QUIT and returns 0, filling MSG.
    let r = call(&mut mem, Api::GetMessageW, &[OUT2, 0, 0, 0]);
    assert_eq!(r, 0);
    let mut b = [0u8; Msg::SIZE];
    mem.read(OUT2, &mut b);
    let q = Msg::from_bytes(&b);
    assert_eq!(q.message, WM_QUIT);
    assert_eq!(q.wparam, 7);
}

#[test]
fn def_window_proc_close_destroys_and_getmessage_end() {
    let (_g, mut mem) = setup();
    let hwnd = register_and_create(&mut mem, "CloseTest");
    while next_msg(&mut mem).is_some() {}
    assert_eq!(
        call(&mut mem, Api::DefWindowProcW, &[hwnd, WM_CLOSE as u64, 0, 0]),
        0
    );
    let d = next_msg(&mut mem).unwrap();
    assert_eq!(d.message, WM_DESTROY);
    call(&mut mem, Api::PostQuitMessage, &[0]);
    assert_eq!(call(&mut mem, Api::GetMessageW, &[OUT2, 0, 0, 0]), 0);
}

struct TestSink {
    w: i32,
    h: i32,
    pixels: Vec<u32>,
    texts: Vec<(i32, i32, Vec<u16>, u32, u8, bool)>,
}

impl TestSink {
    fn new(w: i32, h: i32) -> Self {
        Self {
            w,
            h,
            pixels: vec![0; (w * h) as usize],
            texts: Vec::new(),
        }
    }
    fn pixel(&self, x: i32, y: i32) -> u32 {
        self.pixels[(y * self.w + x) as usize]
    }
}

impl PixelSink for TestSink {
    fn width(&self) -> i32 {
        self.w
    }
    fn height(&self) -> i32 {
        self.h
    }
    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        let x0 = x.max(0).min(self.w);
        let y0 = y.max(0).min(self.h);
        let x1 = (x + w).max(0).min(self.w);
        let y1 = (y + h).max(0).min(self.h);
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.pixels[(yy * self.w + xx) as usize] = rgb;
            }
        }
    }
    fn draw_text(&mut self, x: i32, y: i32, text: &[u16], rgb: u32, font_px: u8, bold: bool) {
        self.texts.push((x, y, text.to_vec(), rgb, font_px, bold));
    }
}

#[test]
fn paint_gdi_records_display_list_and_renders_pixels() {
    let (_g, mut mem) = setup();
    let hwnd = register_and_create(&mut mem, "Paint");
    while next_msg(&mut mem).is_some() {}

    let mut ps = [0u8; 80];
    for (i, b) in ps.iter_mut().enumerate() {
        *b = i as u8;
    }
    let hdc = call(&mut mem, Api::BeginPaint, &[hwnd, OUT]);
    assert_ne!(hdc, 0);
    assert_eq!(mem.get_u64(OUT), hdc);
    assert_eq!(mem.bytes[OUT as usize + 8], 1); // fErase

    // FillRect with a created blue brush.
    let blue = rgb(0, 120, 215);
    let hblue = call(&mut mem, Api::CreateSolidBrush, &[blue as u64]);
    assert_ne!(hblue, 0);
    let mut r = [0u8; 16];
    r[0..4].copy_from_slice(&10i32.to_le_bytes());
    r[4..8].copy_from_slice(&10i32.to_le_bytes());
    r[8..12].copy_from_slice(&110i32.to_le_bytes());
    r[12..16].copy_from_slice(&70i32.to_le_bytes());
    for i in 0..16 {
        mem.bytes[OUT2 as usize + i] = r[i];
    }
    assert_eq!(call(&mut mem, Api::FillRect, &[hdc, OUT2, hblue]), 1);

    // Select red pen, green fill; draw rectangle.
    let hred = call(&mut mem, Api::CreateSolidBrush, &[rgb(220, 30, 30) as u64]);
    let hgreen = call(&mut mem, Api::CreateSolidBrush, &[rgb(0, 160, 80) as u64]);
    let hpen = call(
        &mut mem,
        Api::CreatePen,
        &[PS_SOLID as u64, 3, rgb(200, 0, 0) as u64],
    );
    assert_ne!(hpen, 0);
    let oldb = call(&mut mem, Api::SelectObject, &[hdc, hgreen]);
    assert_ne!(oldb, 0);
    let oldp = call(&mut mem, Api::SelectObject, &[hdc, hpen]);
    assert_ne!(oldp, 0);
    assert_eq!(
        call(
            &mut mem,
            Api::Rectangle,
            &[hdc, 140, 10, 260, 80]
        ),
        1
    );

    // Ellipse with red fill / red pen.
    assert_eq!(call(&mut mem, Api::SelectObject, &[hdc, hred]), hgreen);
    assert_eq!(
        call(&mut mem, Api::Ellipse, &[hdc, 280, 10, 380, 80]),
        1
    );

    // Polyline.
    let pts: [(i32, i32); 3] = [(20, 110), (80, 140), (140, 110)];
    for (i, (x, y)) in pts.iter().enumerate() {
        mem.put_u32(OUT2 + 32 + (i as u64) * 8, *x as u32);
        mem.put_u32(OUT2 + 36 + (i as u64) * 8, *y as u32);
    }
    assert_eq!(call(&mut mem, Api::Polyline, &[hdc, OUT2 + 32, 3]), 1);

    // TextOutW.
    mem.put_wide(STR_B, "Hello GUI");
    assert_eq!(call(&mut mem, Api::TextOutW, &[hdc, 20, 170, STR_B, 9]), 1);

    assert_eq!(call(&mut mem, Api::EndPaint, &[hwnd, OUT]), 1);

    let mut sink = TestSink::new(400, 300);
    server::with(|s| render_window(s, hwnd, &mut sink));
    assert_eq!(sink.pixel(20, 20), 0x0078_D7); // RGB(0,120,215)
    assert_eq!(sink.pixel(5, 5), 0x00FF_FFFF); // background
    assert_eq!(sink.pixel(200, 45), 0x00A0_50); // RGB(0,160,80)
    assert_eq!(sink.pixel(330, 45), 0x00DC_1E1E); // red fill
    assert_eq!(sink.texts.len() >= 1, true);
    let (tx, ty, text, color, px, bold) = &sink.texts[0];
    assert_eq!(*tx, 20);
    assert_eq!(*ty, 170);
    assert_eq!(text, &wide("Hello GUI"));
    assert_eq!(*color, 0);
    assert_eq!(*px, 14);
    assert!(!*bold);
}

#[test]
fn mouse_keyboard_messages_and_translate() {
    let (_g, mut mem) = setup();
    let hwnd = register_and_create(&mut mem, "Input");
    while next_msg(&mut mem).is_some() {}
    server::with(|s| s.mouse_move(hwnd, 50, 60, 0));
    server::with(|s| s.mouse_button(hwnd, 50, 60, 0, true, 0));
    server::with(|s| s.mouse_button(hwnd, 50, 60, 0, false, 0));
    let m1 = next_msg(&mut mem).unwrap();
    assert_eq!(m1.message, WM_MOUSEMOVE);
    assert_eq!((lparam_x(m1.lparam), lparam_y(m1.lparam)), (50, 60));
    let m2 = next_msg(&mut mem).unwrap();
    assert_eq!(m2.message, WM_LBUTTONDOWN);
    assert_eq!(m2.wparam & MK_LBUTTON as u64, MK_LBUTTON as u64);
    let m3 = next_msg(&mut mem).unwrap();
    assert_eq!(m3.message, WM_LBUTTONUP);

    server::with(|s| s.key_event(hwnd, b'A' as u32, true, b'a' as u16, false, false));
    server::with(|s| s.key_event(hwnd, b'A' as u32, false, 0, false, false));
    // Peek without removing fills MSG at OUT2; TranslateMessage enqueues WM_CHAR.
    assert_eq!(call(&mut mem, Api::PeekMessageW, &[OUT2, 0, 0, 0, 0]), 1);
    assert_eq!(call(&mut mem, Api::TranslateMessage, &[OUT2]), 1);
    let kd = next_msg(&mut mem).unwrap();
    assert_eq!(kd.message, WM_KEYDOWN);
    assert_eq!(kd.wparam, b'A' as u64);
    // key-up was injected before TranslateMessage ran; the translated
    // WM_CHAR is posted after the already queued key-up.
    let ku = next_msg(&mut mem).unwrap();
    assert_eq!(ku.message, WM_KEYUP);
    let ch = next_msg(&mut mem).unwrap();
    assert_eq!(ch.message, WM_CHAR);
    assert_eq!(ch.wparam, b'a' as u64);
}

#[test]
fn child_button_checkbox_commands_and_window_text() {
    let (_g, mut mem) = setup();
    let hwnd = register_and_create(&mut mem, "Controls");
    while next_msg(&mut mem).is_some() {}

    mem.put_wide(STR_A, "BUTTON");
    mem.put_wide(STR_B, "Click");
    let button = call(
        &mut mem,
        Api::CreateWindowExW,
        &[
            0,
            STR_A,
            STR_B,
            (WS_CHILD | WS_VISIBLE | BS_DEFPUSHBUTTON) as u64,
            10,
            10,
            120,
            32,
            hwnd,
            101,
            0,
            0,
        ],
    );
    assert_ne!(button, 0);
    assert_eq!(call(&mut mem, Api::GetParent, &[button]), hwnd);
    mem.put_wide(STR_C, "Hover");
    let check = call(
        &mut mem,
        Api::CreateWindowExW,
        &[
            0,
            STR_A,
            STR_C,
            (WS_CHILD | WS_VISIBLE | BS_AUTOCHECKBOX) as u64,
            10,
            50,
            120,
            24,
            hwnd,
            102,
            0,
            0,
        ],
    );
    assert_ne!(check, 0);

    // Click button with mouse.
    server::with(|s| s.mouse_button(hwnd, 30, 20, 0, true, 0));
    server::with(|s| s.mouse_button(hwnd, 30, 20, 0, false, 0));
    let cmd = next_msg(&mut mem).unwrap();
    assert_eq!(cmd.message, WM_COMMAND);
    assert_eq!(loword(cmd.wparam), 101);
    assert_eq!(hiword(cmd.wparam), BN_CLICKED as u16);
    assert_eq!(cmd.lparam, button as i64);
    // mouse up was also posted after click
    let up = next_msg(&mut mem).unwrap();
    assert_eq!(up.message, WM_LBUTTONUP);

    // Click checkbox (down+up) -> auto check toggles, WM_COMMAND id 102.
    server::with(|s| s.mouse_button(hwnd, 30, 60, 0, true, 0));
    server::with(|s| s.mouse_button(hwnd, 30, 60, 0, false, 0));
    while let Some(m) = next_msg(&mut mem) {
        if m.message == WM_COMMAND {
            assert_eq!(loword(m.wparam), 102);
        }
    }
    assert_eq!(
        call(&mut mem, Api::IsDlgButtonChecked, &[hwnd, 102]),
        BST_CHECKED as u64
    );
    assert_eq!(
        call(&mut mem, Api::SendMessageW, &[check, BM_GETCHECK as u64, 0, 0]),
        BST_CHECKED as u64
    );
    assert_eq!(
        call(&mut mem, Api::SendMessageW, &[check, BM_SETCHECK as u64, BST_UNCHECKED as u64, 0]),
        0
    );
    assert_eq!(call(&mut mem, Api::IsDlgButtonChecked, &[hwnd, 102]), 0);

    // BM_CLICK via SendMessage.
    assert_eq!(
        call(&mut mem, Api::SendMessageW, &[button, BM_CLICK as u64, 0, 0]),
        1
    );
    let cmd = next_msg(&mut mem).unwrap();
    assert_eq!(cmd.message, WM_COMMAND);
    assert_eq!(loword(cmd.wparam), 101);

    // SetWindowTextW/GetWindowTextW/Length.
    mem.put_wide(STR_B, "Clicks: 1");
    assert_eq!(call(&mut mem, Api::SetWindowTextW, &[button, STR_B]), 1);
    assert_eq!(
        call(&mut mem, Api::GetWindowTextLengthW, &[button]),
        9
    );
    assert_eq!(
        call(&mut mem, Api::GetWindowTextW, &[button, OUT, 32]),
        9
    );
    assert_eq!(mem.wide(OUT), wide("Clicks: 1"));

    // Child controls render and parent semantics work.
    let mut sink = TestSink::new(400, 300);
    server::with(|s| render_window(s, hwnd, &mut sink));
    // Button face (hovered after the click) at a spot not covered by text.
    assert_eq!(sink.pixel(12, 15), 0x00E0_EFF8);
    assert!(sink.texts.iter().any(|t| t.2 == wide("Clicks: 1")));
}

#[test]
fn timers_fire_and_stop_without_fake_clock() {
    let (_g, mut mem) = setup();
    set_now_ms_hook(Some(fake_now));
    FAKE_NOW.store(100, Ordering::Relaxed);
    let hwnd = register_and_create(&mut mem, "Timer");
    while next_msg(&mut mem).is_some() {}
    assert_eq!(
        call(&mut mem, Api::SetTimer, &[hwnd, 1, 50, 0]),
        1
    );
    assert_eq!(call(&mut mem, Api::PeekMessageW, &[OUT2, 0, 0, 0, PM_REMOVE as u64]), 0);
    FAKE_NOW.store(150, Ordering::Relaxed);
    assert_eq!(call(&mut mem, Api::PeekMessageW, &[OUT2, 0, 0, 0, PM_REMOVE as u64]), 1);
    let mut b = [0u8; Msg::SIZE];
    mem.read(OUT2, &mut b);
    let m = Msg::from_bytes(&b);
    assert_eq!(m.message, WM_TIMER);
    assert_eq!(m.wparam, 1);
    assert_eq!(call(&mut mem, Api::KillTimer, &[hwnd, 1]), 1);
    FAKE_NOW.store(400, Ordering::Relaxed);
    assert_eq!(call(&mut mem, Api::PeekMessageW, &[OUT2, 0, 0, 0, PM_REMOVE as u64]), 0);
    set_now_ms_hook(None);
}

#[test]
fn import_lookup_matches_supported_names() {
    assert_eq!(
        lookup_import(b"user32.dll", b"CreateWindowExW"),
        Some(Api::CreateWindowExW.id())
    );
    assert_eq!(
        lookup_import(b"GDI32.DLL", b"Rectangle"),
        Some(Api::Rectangle.id())
    );
    assert_eq!(
        lookup_import(b"user32.dll", b"DispatchMessageW"),
        Some(Api::DispatchMessageW.id())
    );
    assert_eq!(lookup_import(b"kernel32.dll", b"CreateWindowExW"), None);
    assert_eq!(lookup_import(b"user32.dll", b"NoSuchFunction"), None);
}
