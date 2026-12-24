//! The host-side window server: classes, windows, message queue, controls,
//! timers and GDI object table. Single-threaded; accessed through the
//! [`with`]/[`reset_for_test`] singleton helpers.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::abi::*;

pub const MAX_CLASSES: usize = 16;
pub const MAX_WINDOWS: usize = 16;
pub const MAX_MESSAGES: usize = 128;
pub const MAX_DISPLAY_CMDS: usize = 512;
pub const MAX_GDI_OBJS: usize = 48;
pub const MAX_TIMERS: usize = 8;
pub const MAX_TITLE: usize = 80;
pub const MAX_CLASS_NAME: usize = 48;
pub const MAX_POLY_POINTS: usize = 32;
pub const TEXT_INLINE: usize = 32;

pub const ERROR_OUTOFMEMORY: u32 = 14;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
pub const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
pub const ERROR_CLASS_DOES_NOT_EXIST: u32 = 1411;

/// Base values of our synthetic handles.
pub const HWND_BASE: u64 = 0x0000_0000_0001_0001;
pub const DESKTOP_HWND: u64 = 0x0000_0000_0000_1000;
pub const HDC_BASE: u64 = 0x0000_0000_5000_0001;
pub const GDI_HANDLE_BASE: u64 = 0x0000_0000_0002_0000;
pub const STOCK_HANDLE_BASE: u64 = 0x0000_0000_0001_0000;
pub const SYS_BRUSH_BASE: u64 = 0x0000_0000_0003_0000;
pub const STOCK_MAX: u32 = 17;

pub const SCREEN_DEFAULT_W: i32 = 1024;
pub const SCREEN_DEFAULT_H: i32 = 768;
pub const DOUBLE_CLICK_MS: u32 = 500;

/// A display-list command recorded by GDI calls. Coordinates are relative to
/// the owning window's client area; colors are `0x00RRGGBB` (converted from
/// Win32 `COLORREF` at emission time).
#[derive(Clone, Copy)]
pub enum DisplayCmd {
    Fill {
        hwnd: u32,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        color: u32,
    },
    Line {
        hwnd: u32,
        x1: i16,
        y1: i16,
        x2: i16,
        y2: i16,
        color: u32,
        width: u8,
    },
    Ellipse {
        hwnd: u32,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        fill: u32,
        fill_ok: bool,
        outline: u32,
        outline_ok: bool,
        width: u8,
    },
    RoundRect {
        hwnd: u32,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        rx: u16,
        ry: u16,
        fill: u32,
        fill_ok: bool,
        outline: u32,
        outline_ok: bool,
        width: u8,
    },
    Text {
        hwnd: u32,
        x: i16,
        y: i16,
        color: u32,
        bg: u32,
        bg_ok: bool,
        font_px: u8,
        bold: bool,
        count: u8,
        units: [u16; TEXT_INLINE],
    },
}

impl DisplayCmd {
    pub const EMPTY: Self = Self::Fill {
        hwnd: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        color: 0,
    };

    pub fn owner(&self) -> u32 {
        match *self {
            Self::Fill { hwnd, .. }
            | Self::Line { hwnd, .. }
            | Self::Ellipse { hwnd, .. }
            | Self::RoundRect { hwnd, .. }
            | Self::Text { hwnd, .. } => hwnd,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChildKind {
    Button,
    Static,
    Edit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WindowRole {
    TopLevel,
    Child(ChildKind),
    GuestChild,
}

#[derive(Clone, Copy)]
pub enum GdiObj {
    None,
    Brush { color: u32 },
    Pen { color: u32, width: i32, style: u32 },
    Font {
        height: i32,
        weight: i32,
        italic: bool,
        face: [u16; 32],
        face_len: u8,
    },
}

#[derive(Clone, Copy)]
pub struct DcState {
    pub brush: u64,
    pub pen: u64,
    pub font: u64,
    pub text_color: u32,
    pub bk_color: u32,
    pub bk_mode: i32,
    pub rop2: i32,
    pub cur_x: i32,
    pub cur_y: i32,
}

impl DcState {
    pub const fn new() -> Self {
        Self {
            brush: STOCK_HANDLE_BASE + WHITE_BRUSH as u64,
            pen: STOCK_HANDLE_BASE + BLACK_PEN as u64,
            font: STOCK_HANDLE_BASE + DEFAULT_GUI_FONT as u64,
            text_color: rgb(0, 0, 0),
            bk_color: rgb(255, 255, 255),
            bk_mode: OPAQUE,
            rop2: R2_COPYPEN,
            cur_x: 0,
            cur_y: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub struct WindowClass {
    pub used: bool,
    pub atom: u16,
    pub style: u32,
    pub wndproc: u64,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub hinstance: u64,
    pub hicon: u64,
    pub hcursor: u64,
    pub hbr_background: u64,
    pub name: [u16; MAX_CLASS_NAME],
    pub name_len: u8,
}

impl WindowClass {
    pub const EMPTY: Self = Self {
        used: false,
        atom: 0,
        style: 0,
        wndproc: 0,
        cls_extra: 0,
        wnd_extra: 0,
        hinstance: 0,
        hicon: 0,
        hcursor: 0,
        hbr_background: 0,
        name: [0; MAX_CLASS_NAME],
        name_len: 0,
    };
}

#[derive(Clone, Copy)]
pub struct Window {
    pub used: bool,
    pub hwnd: u64,
    pub parent: u64,
    pub class_atom: u16,
    pub class_name: [u16; MAX_CLASS_NAME],
    pub class_len: u8,
    pub wndproc: u64,
    pub title: [u16; MAX_TITLE],
    pub title_len: u8,
    pub style: u32,
    pub exstyle: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub visible: bool,
    pub enabled: bool,
    pub destroyed: bool,
    pub role: WindowRole,
    pub bg_rgb: u32,
    pub hinstance: u64,
    pub control_id: u32,
    pub userdata: u64,
    pub check_state: u32,
    pub pressed: bool,
    pub hot: bool,
    pub invalid: bool,
    pub paint_queued: bool,
    pub paint_active: bool,
    pub dc: DcState,
    pub wndproc_set: bool,
}

impl Window {
    pub const EMPTY: Self = Self {
        used: false,
        hwnd: 0,
        parent: 0,
        class_atom: 0,
        class_name: [0; MAX_CLASS_NAME],
        class_len: 0,
        wndproc: 0,
        title: [0; MAX_TITLE],
        title_len: 0,
        style: 0,
        exstyle: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        visible: false,
        enabled: true,
        destroyed: false,
        role: WindowRole::TopLevel,
        bg_rgb: 0x00FF_FFFF,
        hinstance: 0,
        control_id: 0,
        userdata: 0,
        check_state: 0,
        pressed: false,
        hot: false,
        invalid: false,
        paint_queued: false,
        paint_active: false,
        dc: DcState::new(),
        wndproc_set: false,
    };
}

#[derive(Clone, Copy)]
pub struct TimerEntry {
    pub active: bool,
    pub hwnd: u64,
    pub id: u64,
    pub interval_ms: u64,
    pub next_ms: u64,
    pub callback: u64,
}

impl TimerEntry {
    pub const EMPTY: Self = Self {
        active: false,
        hwnd: 0,
        id: 0,
        interval_ms: 0,
        next_ms: 0,
        callback: 0,
    };
}

/// Snapshot for the RustOS window manager adapter.
#[derive(Clone, Copy)]
pub struct TopLevelInfo {
    pub hwnd: u64,
    pub title: [u16; MAX_TITLE],
    pub title_len: u8,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl TopLevelInfo {
    pub const EMPTY: Self = Self {
        hwnd: 0,
        title: [0; MAX_TITLE],
        title_len: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };
}

pub struct WindowServer {
    pub classes: [WindowClass; MAX_CLASSES],
    pub windows: [Window; MAX_WINDOWS],
    pub messages: [Msg; MAX_MESSAGES],
    pub message_len: usize,
    pub display: [DisplayCmd; MAX_DISPLAY_CMDS],
    pub display_len: usize,
    pub gdi: [GdiObj; MAX_GDI_OBJS],
    pub timers: [TimerEntry; MAX_TIMERS],
    pub screen_w: i32,
    pub screen_h: i32,
    pub active: u64,
    pub focus: u64,
    pub capture: u64,
    pub pressed_child: u64,
    pub last_mouse_x: i32,
    pub last_mouse_y: i32,
    pub last_buttons: u32,
    pub last_click_ms: u32,
    pub last_click_x: i32,
    pub last_click_y: i32,
    pub last_key_vk: u32,
    pub last_key_char: u16,
    pub last_shift: bool,
    pub last_ctrl: bool,
    pub next_auto_timer: u64,
    pub generation: u32, // bumped on any visible/state change
    pub frame_generation: u32, // bumped when display content changes
    pub modal_kind: Option<MessageBoxState>,
    pub exit_requested: bool,
}

#[derive(Clone, Copy)]
pub struct MessageBoxState {
    pub caption: [u16; MAX_TITLE],
    pub caption_len: u8,
    pub text: [u16; 160],
    pub text_len: u8,
    pub buttons: u32,
    pub result: u64,
    pub done: bool,
}

impl WindowServer {
    pub fn new() -> Self {
        Self {
            classes: [WindowClass::EMPTY; MAX_CLASSES],
            windows: [Window::EMPTY; MAX_WINDOWS],
            messages: [Msg::default(); MAX_MESSAGES],
            message_len: 0,
            display: [DisplayCmd::EMPTY; MAX_DISPLAY_CMDS],
            display_len: 0,
            gdi: [GdiObj::None; MAX_GDI_OBJS],
            timers: [TimerEntry::EMPTY; MAX_TIMERS],
            screen_w: SCREEN_DEFAULT_W,
            screen_h: SCREEN_DEFAULT_H,
            active: 0,
            focus: 0,
            capture: 0,
            pressed_child: 0,
            last_mouse_x: 0,
            last_mouse_y: 0,
            last_buttons: 0,
            last_click_ms: 0,
            last_click_x: 0,
            last_click_y: 0,
            last_key_vk: 0,
            last_key_char: 0,
            last_shift: false,
            last_ctrl: false,
            next_auto_timer: 1,
            generation: 1,
            frame_generation: 1,
            modal_kind: None,
            exit_requested: false,
        }
    }

    pub fn touch(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn touch_frame(&mut self) {
        self.frame_generation = self.frame_generation.wrapping_add(1);
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn clear_for_new_process(&mut self) {
        *self = Self::new();
    }

    // --- handles -----------------------------------------------------------
    pub fn hwnd_for_slot(slot: usize) -> u64 {
        HWND_BASE + slot as u64
    }

    pub fn slot_of_hwnd(&self, hwnd: u64) -> Option<usize> {
        if hwnd == DESKTOP_HWND {
            return None;
        }
        let idx = hwnd.checked_sub(HWND_BASE)? as usize;
        if idx < MAX_WINDOWS && self.windows[idx].used && self.windows[idx].hwnd == hwnd {
            Some(idx)
        } else {
            None
        }
    }

    pub fn window(&self, hwnd: u64) -> Option<&Window> {
        self.slot_of_hwnd(hwnd).map(|i| &self.windows[i])
    }

    pub fn window_mut(&mut self, hwnd: u64) -> Option<&mut Window> {
        let i = self.slot_of_hwnd(hwnd)?;
        Some(&mut self.windows[i])
    }

    pub fn hdc_for_slot(slot: usize) -> u64 {
        HDC_BASE + slot as u64
    }

    pub fn slot_of_hdc(&self, hdc: u64) -> Option<usize> {
        let idx = hdc.checked_sub(HDC_BASE)? as usize;
        if idx < MAX_WINDOWS && self.windows[idx].used && !self.windows[idx].destroyed {
            Some(idx)
        } else {
            None
        }
    }

    // --- classes -----------------------------------------------------------
    pub fn register_class(
        &mut self,
        name: &[u16],
        wndproc: u64,
        style: u32,
        cls_extra: i32,
        wnd_extra: i32,
        hinstance: u64,
        hicon: u64,
        hcursor: u64,
        hbr_background: u64,
    ) -> Result<u16, u32> {
        if name.is_empty() || wndproc == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // Existing name? Windows rejects duplicate class names.
        for c in self.classes.iter() {
            if c.used && utf16_slice_eq(&c.name[..c.name_len as usize], name) {
                return Err(1410); // ERROR_CLASS_ALREADY_EXISTS
            }
        }
        for (i, slot) in self.classes.iter_mut().enumerate() {
            if !slot.used {
                let atom = 0xC001u16.wrapping_add(i as u16);
                let mut n = [0u16; MAX_CLASS_NAME];
                let len = name.len().min(MAX_CLASS_NAME - 1);
                n[..len].copy_from_slice(&name[..len]);
                *slot = WindowClass {
                    used: true,
                    atom,
                    style,
                    wndproc,
                    cls_extra,
                    wnd_extra,
                    hinstance,
                    hicon,
                    hcursor,
                    hbr_background,
                    name: n,
                    name_len: len as u8,
                };
                return Ok(atom);
            }
        }
        Err(ERROR_OUTOFMEMORY)
    }

    pub fn find_class_by_name(&self, name: &[u16]) -> Option<WindowClass> {
        self.classes
            .iter()
            .find(|c| c.used && utf16_slice_eq(&c.name[..c.name_len as usize], name))
            .copied()
    }

    pub fn find_class_by_atom(&self, atom: u16) -> Option<WindowClass> {
        self.classes
            .iter()
            .find(|c| c.used && c.atom == atom)
            .copied()
    }

    pub fn unregister_class(&mut self, name: &[u16], atom: u16) -> bool {
        for c in self.classes.iter_mut() {
            let matches = if atom != 0 {
                c.atom == atom
            } else {
                !name.is_empty() && utf16_slice_eq(&c.name[..c.name_len as usize], name)
            };
            if c.used && matches {
                // Windows fails if any window still uses the class; keep simple.
                let used_by_window = self.windows.iter().any(|w| {
                    w.used
                        && !w.destroyed
                        && (w.class_atom == c.atom
                            || utf16_slice_eq(&w.class_name[..w.class_len as usize], &c.name[..c.name_len as usize]))
                });
                if used_by_window {
                    return false;
                }
                c.used = false;
                return true;
            }
        }
        false
    }

    pub fn builtin_kind(name: &[u16]) -> Option<ChildKind> {
        if utf16_ascii_eq(name, "BUTTON") {
            Some(ChildKind::Button)
        } else if utf16_ascii_eq(name, "STATIC") {
            Some(ChildKind::Static)
        } else if utf16_ascii_eq(name, "EDIT") {
            Some(ChildKind::Edit)
        } else {
            None
        }
    }

    // --- background/system colors -----------------------------------------
    pub fn system_color_rgb(index: u32) -> u32 {
        match index {
            COLOR_WINDOW | COLOR_MENUTEXT => 0x00FF_FFFF,
            COLOR_WINDOWTEXT | COLOR_BTNTEXT | COLOR_CAPTIONTEXT => 0x0000_0000,
            COLOR_BTNFACE | COLOR_BTNHIGHLIGHT | COLOR_BTNSHADOW => 0x00F0_F0F0,
            COLOR_GRAYTEXT => 0x0080_8080,
            COLOR_HIGHLIGHT | COLOR_ACTIVECAPTION => 0x00D7_7800 & 0x00FF_FFFF, // RGB(0,120,215) = 0x0078D7
            COLOR_HIGHLIGHTTEXT | COLOR_INFOTEXT => 0x00FF_FFFF,
            COLOR_INFOBK | COLOR_APPWORKSPACE => 0x00FF_FFFF,
            COLOR_DESKTOP => 0x00F0_E6E6,
            COLOR_INACTIVECAPTION | COLOR_INACTIVEBORDER | COLOR_SCROLLBAR | COLOR_WINDOWFRAME => 0x00D0_D0D0,
            _ => 0x00FF_FFFF,
        }
    }

    pub fn resolve_bg(hbr: u64) -> u32 {
        if hbr == 0 {
            return 0x00FF_FFFF;
        }
        // Windows idiom: system color brush is encoded as index+1.
        if hbr <= 25 {
            return Self::system_color_rgb((hbr - 1) as u32);
        }
        if hbr & 0xFFFF_0000 == STOCK_HANDLE_BASE {
            let id = (hbr & 0xFFFF) as u32;
            return match id {
                WHITE_BRUSH => 0x00FF_FFFF,
                LTGRAY_BRUSH => 0x00C0_C0C0,
                GRAY_BRUSH => 0x0080_8080,
                DKGRAY_BRUSH => 0x0040_4040,
                BLACK_BRUSH => 0x0000_0000,
                _ => 0x00FF_FFFF,
            };
        }
        if hbr & 0xFFFF_0000 == SYS_BRUSH_BASE {
            return Self::system_color_rgb((hbr & 0xFFFF) as u32);
        }
        0x00FF_FFFF
    }

    // --- measure/string helpers for controls and GDI -----------------------
    pub fn char_width(font_px: u8) -> i32 {
        (font_px.max(8) as i32 / 2).max(4)
    }

    pub fn line_height(font_px: u8) -> i32 {
        font_px.max(10) as i32 + 2
    }

    pub fn measure_units(&self, hdc: u64, units: &[u16]) -> (i32, i32) {
        let (px, bold) = self.dc_font_info(hdc);
        let w = Self::char_width(px) + if bold { 1 } else { 0 };
        (units.len() as i32 * w, Self::line_height(px))
    }

    // --- window creation ---------------------------------------------------
    #[allow(clippy::too_many_arguments)]
    pub fn create_window(
        &mut self,
        exstyle: u32,
        class_name: &[u16],
        class_atom: u16,
        title: &[u16],
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: u64,
        menu: u64,
        hinstance: u64,
    ) -> Result<u64, u32> {
        let builtin = if !class_name.is_empty() {
            Self::builtin_kind(class_name)
        } else {
            None
        };
        let mut wndproc = 0u64;
        let mut hbr_background = 0u64;
        let mut stored_name = [0u16; MAX_CLASS_NAME];
        let mut stored_len = 0u8;
        let mut stored_atom = class_atom;
        let is_child = style & WS_CHILD != 0 && parent != 0;

        if let Some(kind) = builtin {
            let _ = kind;
            // Canonical builtin name is stored as lowercase-insensitive name.
            let canonical = match Self::builtin_kind(class_name).unwrap() {
                ChildKind::Button => "button",
                ChildKind::Static => "static",
                ChildKind::Edit => "edit",
            };
            let enc = encode_u16(canonical);
            stored_len = enc.len().min(MAX_CLASS_NAME - 1) as u8;
            stored_name[..stored_len as usize].copy_from_slice(&enc[..stored_len as usize]);
            hbr_background = (COLOR_BTNFACE + 1) as u64;
        } else if class_atom != 0 {
            let class = self
                .find_class_by_atom(class_atom)
                .ok_or(ERROR_CLASS_DOES_NOT_EXIST)?;
            wndproc = class.wndproc;
            hbr_background = class.hbr_background;
            stored_name = class.name;
            stored_len = class.name_len;
            stored_atom = class.atom;
        } else {
            let class = self
                .find_class_by_name(class_name)
                .ok_or(ERROR_CLASS_DOES_NOT_EXIST)?;
            wndproc = class.wndproc;
            hbr_background = class.hbr_background;
            stored_name = class.name;
            stored_len = class.name_len;
            stored_atom = class.atom;
        }

        let slot = self
            .windows
            .iter()
            .position(|w| !w.used || (w.destroyed && !self.has_pending_for(w.hwnd)))
            .ok_or(ERROR_OUTOFMEMORY)?;
        let hwnd = Self::hwnd_for_slot(slot);

        let (mut wx, mut wy, mut ww, mut wh) = (x, y, w, h);
        if ww == CW_USEDEFAULT || ww <= 0 {
            ww = 640;
        }
        if wh == CW_USEDEFAULT || wh <= 0 {
            wh = 420;
        }
        if ww > self.screen_w {
            ww = self.screen_w;
        }
        if wh > self.screen_h {
            wh = self.screen_h;
        }
        if ww < 80 {
            ww = 80;
        }
        if wh < 60 {
            wh = 60;
        }
        if wx == CW_USEDEFAULT {
            wx = ((self.screen_w - ww) / 2).max(0);
        }
        if wy == CW_USEDEFAULT {
            wy = ((self.screen_h - wh) / 2).max(0);
        }

        let title_len = title.len().min(MAX_TITLE - 1);
        let mut t = [0u16; MAX_TITLE];
        t[..title_len].copy_from_slice(&title[..title_len]);

        let role = if builtin.is_some() {
            if is_child {
                WindowRole::Child(builtin.unwrap())
            } else {
                // A top-level BUTTON/STATIC/EDIT is unusual; draw as a
                // host-managed child-like window anyway.
                WindowRole::Child(builtin.unwrap())
            }
        } else if is_child {
            WindowRole::GuestChild
        } else {
            WindowRole::TopLevel
        };

        let mut win = Window::EMPTY;
        win.used = true;
        win.hwnd = hwnd;
        win.parent = parent;
        win.class_atom = stored_atom;
        win.class_name = stored_name;
        win.class_len = stored_len;
        win.wndproc = wndproc;
        win.wndproc_set = wndproc != 0;
        win.title = t;
        win.title_len = title_len as u8;
        win.style = style;
        win.exstyle = exstyle;
        win.x = wx;
        win.y = wy;
        win.w = ww;
        win.h = wh;
        win.role = role;
        win.bg_rgb = if builtin.is_some() {
            match builtin {
                Some(ChildKind::Edit) => 0x00FF_FFFF,
                _ => Self::resolve_bg(hbr_background),
            }
        } else {
            Self::resolve_bg(hbr_background)
        };
        win.hinstance = hinstance;
        win.control_id = if is_child { menu as u32 } else { 0 };
        win.enabled = style & WS_DISABLED == 0;
        win.visible = style & WS_VISIBLE != 0;
        self.windows[slot] = win;
        self.touch();

        if matches!(role, WindowRole::TopLevel | WindowRole::GuestChild) && wndproc != 0 {
            self.post_message(hwnd, WM_CREATE, 0, 0);
        }
        if self.windows[slot].visible && matches!(role, WindowRole::TopLevel | WindowRole::GuestChild) {
            self.active = hwnd;
            self.focus = hwnd;
            self.post_message(hwnd, WM_SHOWWINDOW, 1, 0);
            if wndproc != 0 {
                self.invalidate(hwnd, None);
            }
        } else if matches!(role, WindowRole::Child(_)) && self.windows[slot].visible {
            self.touch_frame();
        }
        Ok(hwnd)
    }

    fn has_pending_for(&self, hwnd: u64) -> bool {
        self.messages[..self.message_len].iter().any(|m| m.hwnd == hwnd)
    }

    // --- messaging ---------------------------------------------------------
    pub fn post_message(&mut self, hwnd: u64, message: u32, wparam: u64, lparam: i64) -> bool {
        if message == WM_MOUSEMOVE && self.message_len > 0 {
            if let Some(last) = self.messages.get_mut(self.message_len - 1) {
                if last.message == WM_MOUSEMOVE && last.hwnd == hwnd {
                    last.wparam = wparam;
                    last.lparam = lparam;
                    last.pt_x = lparam_x(lparam);
                    last.pt_y = lparam_y(lparam);
                    return true;
                }
            }
        }
        if self.message_len >= MAX_MESSAGES {
            // Never drop WM_QUIT or WM_DESTROY if possible: overwrite the
            // oldest mouse-move message.
            if let Some(pos) = self.messages[..self.message_len]
                .iter()
                .position(|m| m.message == WM_MOUSEMOVE || m.message == WM_TIMER)
            {
                for i in pos + 1..self.message_len {
                    self.messages[i - 1] = self.messages[i];
                }
                self.message_len -= 1;
            } else if message != WM_QUIT && message != WM_DESTROY {
                return false;
            } else {
                for i in 1..self.message_len {
                    self.messages[i - 1] = self.messages[i];
                }
                self.message_len -= 1;
            }
        }
        let msg = Msg {
            hwnd,
            message,
            wparam,
            lparam,
            time: 0,
            pt_x: lparam_x(lparam),
            pt_y: lparam_y(lparam),
        };
        self.messages[self.message_len] = msg;
        self.message_len += 1;
        true
    }

    fn remove_message_at(&mut self, index: usize) -> Msg {
        let msg = self.messages[index];
        for i in index + 1..self.message_len {
            self.messages[i - 1] = self.messages[i];
        }
        self.message_len -= 1;
        msg
    }

    fn message_matches(msg: &Msg, hwnd: u64, min: u32, max: u32) -> bool {
        if msg.message == WM_QUIT && hwnd == 0 {
            return true;
        }
        if hwnd != 0 && msg.hwnd != hwnd {
            return false;
        }
        if min != 0 || max != 0 {
            if msg.message < min || msg.message > max {
                return false;
            }
        }
        true
    }

    pub fn peek_message(
        &mut self,
        hwnd: u64,
        min: u32,
        max: u32,
        remove: bool,
    ) -> Option<Msg> {
        let pos = self.messages[..self.message_len]
            .iter()
            .position(|m| Self::message_matches(m, hwnd, min, max))?;
        let msg = if remove {
            let msg = self.remove_message_at(pos);
            if msg.message == WM_PAINT {
                if let Some(w) = self.window_mut(msg.hwnd) {
                    w.paint_queued = false;
                }
            }
            msg
        } else {
            self.messages[pos]
        };
        Some(msg)
    }

    pub fn has_messages(&self) -> bool {
        self.message_len != 0
    }

    pub fn invalidate(&mut self, hwnd: u64, rect: Option<Rect>) -> bool {
        let Some(w) = self.window_mut(hwnd) else {
            return false;
        };
        if w.destroyed {
            return false;
        }
        let _ = rect;
        w.invalid = true;
        let q = w.paint_queued;
        if !q {
            if let Some(w) = self.window_mut(hwnd) {
                w.paint_queued = true;
            }
            self.post_message(hwnd, WM_PAINT, 0, 0);
        }
        true
    }

    pub fn update_window(&mut self, hwnd: u64) -> bool {
        let Some(w) = self.window_mut(hwnd) else {
            return false;
        };
        if w.destroyed {
            return false;
        }
        w.invalid = true;
        let queued = w.paint_queued;
        if !queued {
            if let Some(w) = self.window_mut(hwnd) {
                w.paint_queued = true;
            }
            self.post_message(hwnd, WM_PAINT, 0, 0);
        }
        true
    }

    pub fn show_window(&mut self, hwnd: u64, cmd: i32) -> bool {
        let Some(slot) = self.slot_of_hwnd(hwnd) else {
            return false;
        };
        let was_visible = self.windows[slot].visible;
        let hide = cmd == SW_HIDE;
        self.windows[slot].visible = !hide;
        if hide {
            self.touch();
        } else {
            self.active = hwnd;
            self.focus = hwnd;
            self.touch();
            if !was_visible {
                self.post_message(hwnd, WM_SHOWWINDOW, 1, 0);
            }
            self.invalidate(hwnd, None);
        }
        was_visible
    }

    pub fn destroy_window(&mut self, hwnd: u64) -> bool {
        let Some(slot) = self.slot_of_hwnd(hwnd) else {
            return false;
        };
        if self.windows[slot].destroyed {
            return false;
        }
        let is_builtin_child = matches!(self.windows[slot].role, WindowRole::Child(_));
        let parent = self.windows[slot].parent;
        let wndproc = self.windows[slot].wndproc;
        // Destroy children first.
        let mut child_hwnds = [0u64; MAX_WINDOWS];
        let mut n = 0;
        for i in 0..MAX_WINDOWS {
            if self.windows[i].used
                && !self.windows[i].destroyed
                && self.windows[i].parent == hwnd
            {
                child_hwnds[n] = self.windows[i].hwnd;
                n += 1;
            }
        }
        for i in 0..n {
            self.destroy_window(child_hwnds[i]);
        }
        self.windows[slot].destroyed = true;
        self.windows[slot].visible = false;
        self.windows[slot].pressed = false;
        self.windows[slot].invalid = false;
        self.windows[slot].paint_queued = false;
        if self.active == hwnd {
            self.active = 0;
        }
        if self.focus == hwnd {
            self.focus = 0;
        }
        if self.capture == hwnd {
            self.capture = 0;
        }
        if self.pressed_child == hwnd {
            self.pressed_child = 0;
        }
        // Drop stale queued input for this window.
        let mut i = 0;
        while i < self.message_len {
            let m = self.messages[i];
            if m.hwnd == hwnd
                && m.message != WM_DESTROY
                && m.message != WM_QUIT
            {
                self.remove_message_at(i);
            } else {
                i += 1;
            }
        }
        self.touch();
        if !is_builtin_child && wndproc != 0 {
            self.post_message(hwnd, WM_DESTROY, 0, 0);
        } else if is_builtin_child {
            let _ = parent;
        }
        true
    }

    pub fn request_close(&mut self, hwnd: u64) -> bool {
        let Some(w) = self.window(hwnd) else {
            return false;
        };
        if w.destroyed || w.wndproc == 0 {
            return false;
        }
        self.post_message(hwnd, WM_CLOSE, 0, 0);
        true
    }

    pub fn set_window_text(&mut self, hwnd: u64, text: &[u16]) -> bool {
        let Some(w) = self.window_mut(hwnd) else {
            return false;
        };
        if w.destroyed {
            return false;
        }
        let len = text.len().min(MAX_TITLE - 1);
        for slot in w.title.iter_mut() {
            *slot = 0;
        }
        w.title[..len].copy_from_slice(&text[..len]);
        w.title_len = len as u8;
        if matches!(w.role, WindowRole::Child(_)) {
            w.invalid = true;
        }
        self.touch_frame();
        true
    }

    pub fn get_window_text(&self, hwnd: u64) -> Option<&[u16]> {
        if hwnd == DESKTOP_HWND {
            return Some(&[]);
        }
        let w = self.window(hwnd)?;
        Some(&w.title[..w.title_len as usize])
    }

    pub fn window_long(&self, hwnd: u64, index: i32) -> u64 {
        if hwnd == DESKTOP_HWND {
            return 0;
        }
        let Some(w) = self.window(hwnd) else {
            return 0;
        };
        match index {
            GWLP_WNDPROC => w.wndproc,
            GWLP_HINSTANCE => w.hinstance,
            GWLP_HWNDPARENT => w.parent,
            GWLP_ID => w.control_id as u64,
            GWL_STYLE => w.style as u64,
            GWL_EXSTYLE => w.exstyle as u64,
            GWLP_USERDATA => w.userdata,
            _ => 0,
        }
    }

    pub fn set_window_long(&mut self, hwnd: u64, index: i32, value: u64) -> u64 {
        let Some(slot) = self.slot_of_hwnd(hwnd) else {
            return 0;
        };
        let old = self.window_long(hwnd, index);
        match index {
            GWLP_WNDPROC => {
                self.windows[slot].wndproc = value;
                self.windows[slot].wndproc_set = value != 0;
            }
            GWL_STYLE => {
                self.windows[slot].style = value as u32;
            }
            GWL_EXSTYLE => {
                self.windows[slot].exstyle = value as u32;
            }
            GWLP_ID => {
                self.windows[slot].control_id = value as u32;
            }
            GWLP_USERDATA => {
                self.windows[slot].userdata = value;
            }
            _ => {}
        }
        old
    }

    pub fn move_window(
        &mut self,
        hwnd: u64,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        repaint: bool,
    ) -> bool {
        let Some(wnd) = self.window_mut(hwnd) else {
            return false;
        };
        if wnd.destroyed {
            return false;
        }
        let resized = w > 0 && h > 0 && (wnd.w != w || wnd.h != h);
        if x != wnd.x || y != wnd.y {
            wnd.x = x;
            wnd.y = y;
        }
        if w > 0 {
            wnd.w = w;
        }
        if h > 0 {
            wnd.h = h;
        }
        wnd.invalid = true;
        let queued = wnd.paint_queued;
        if resized {
            let ww = wnd.w;
            let hh = wnd.h;
            if let Some(w2) = self.window_mut(hwnd) {
                w2.invalid = true;
            }
            self.post_message(hwnd, WM_SIZE, 0, make_lparam(ww, hh));
        }
        if repaint && !queued {
            if let Some(w2) = self.window_mut(hwnd) {
                w2.paint_queued = true;
            }
            self.post_message(hwnd, WM_PAINT, 0, 0);
        }
        self.touch_frame();
        true
    }

    pub fn active_top_level(&self) -> Option<u64> {
        if let Some(w) = self.window(self.active) {
            if !w.destroyed && w.visible {
                return Some(w.hwnd);
            }
        }
        self.windows
            .iter()
            .find(|w| {
                w.used
                    && !w.destroyed
                    && w.visible
                    && matches!(w.role, WindowRole::TopLevel)
            })
            .map(|w| w.hwnd)
    }

    pub fn visible_top_levels(&self, out: &mut [TopLevelInfo]) -> usize {
        let mut n = 0usize;
        for w in self.windows.iter() {
            if n >= out.len() {
                break;
            }
            if w.used
                && !w.destroyed
                && w.visible
                && matches!(w.role, WindowRole::TopLevel)
            {
                out[n] = TopLevelInfo {
                    hwnd: w.hwnd,
                    title: w.title,
                    title_len: w.title_len,
                    x: w.x,
                    y: w.y,
                    w: w.w,
                    h: w.h,
                };
                n += 1;
            }
        }
        n
    }

    pub fn has_live_windows(&self) -> bool {
        self.windows.iter().any(|w| w.used && !w.destroyed)
    }

    // --- input -------------------------------------------------------------
    pub fn set_active(&mut self, hwnd: u64) {
        if let Some(w) = self.window(hwnd) {
            if !w.destroyed && w.visible {
                self.active = hwnd;
                self.focus = hwnd;
                self.touch();
            }
        }
    }

    fn top_for_input(&self, hwnd: u64) -> Option<usize> {
        if let Some(slot) = self.slot_of_hwnd(hwnd) {
            let w = &self.windows[slot];
            if !w.destroyed && w.visible && matches!(w.role, WindowRole::TopLevel) {
                return Some(slot);
            }
        }
        self.active_top_level().and_then(|h| self.slot_of_hwnd(h))
    }

    fn child_at(&self, top_slot: usize, x: i32, y: i32) -> Option<usize> {
        let parent = self.windows[top_slot].hwnd;
        for i in (0..MAX_WINDOWS).rev() {
            let w = &self.windows[i];
            if w.used
                && !w.destroyed
                && w.visible
                && matches!(w.role, WindowRole::Child(_))
                && w.parent == parent
            {
                if x >= w.x && y >= w.y && x < w.x + w.w && y < w.y + w.h {
                    return Some(i);
                }
            }
        }
        // Guest children (custom WndProc) also count for hit testing.
        for i in (0..MAX_WINDOWS).rev() {
            let w = &self.windows[i];
            if w.used
                && !w.destroyed
                && w.visible
                && matches!(w.role, WindowRole::GuestChild)
                && w.parent == parent
            {
                if x >= w.x && y >= w.y && x < w.x + w.w && y < w.y + w.h {
                    return Some(i);
                }
            }
        }
        None
    }

    pub fn mouse_move(&mut self, hwnd: u64, x: i32, y: i32, buttons: u32) {
        let Some(top) = self.top_for_input(hwnd) else {
            return;
        };
        let top_hwnd = self.windows[top].hwnd;
        self.last_mouse_x = x;
        self.last_mouse_y = y;
        self.last_buttons = buttons;
        let hit = self.child_at(top, x, y);
        let mut changed = false;
        for i in 0..MAX_WINDOWS {
            if matches!(self.windows[i].role, WindowRole::Child(_)) && self.windows[i].used {
                let hot = hit == Some(i);
                let pressed = self.windows[i].pressed
                    && hot
                    && self.pressed_child == self.windows[i].hwnd;
                if self.windows[i].hot != hot || (self.windows[i].pressed && !pressed && hit != Some(i)) {
                    // Keep pressed until release even if pointer leaves;
                    // only visual hot changes.
                    if self.windows[i].hot != hot {
                        self.windows[i].hot = hot;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.touch_frame();
        }
        // Mouse moves go to the top-level client with coordinates relative to
        // that window; clients can also use GetCursorPos-like tracking.
        self.post_message(top_hwnd, WM_MOUSEMOVE, buttons as u64, make_lparam(x, y));
    }

    pub fn mouse_button(
        &mut self,
        hwnd: u64,
        x: i32,
        y: i32,
        button: u8,
        down: bool,
        flags: u32,
    ) {
        let Some(top) = self.top_for_input(hwnd) else {
            return;
        };
        let top_hwnd = self.windows[top].hwnd;
        self.last_mouse_x = x;
        self.last_mouse_y = y;
        self.last_buttons = flags;

        if self.modal_kind.is_some() {
            if button == 0 && down {
                let ok = crate::render::modal_ok_rect(self.windows[top].w, self.windows[top].h);
                if x >= ok.left && y >= ok.top && x < ok.right && y < ok.bottom {
                    if let Some(m) = self.modal_kind.as_mut() {
                        m.done = true;
                        m.result = IDOK as u64;
                    }
                    self.touch_frame();
                }
            }
            return;
        }

        if button == 0 {
            if down {
                if let Some(ci) = self.child_at(top, x, y) {
                    if matches!(self.windows[ci].role, WindowRole::Child(_)) {
                        if !self.windows[ci].enabled {
                            return;
                        }
                        self.windows[ci].pressed = true;
                        self.windows[ci].hot = true;
                        self.pressed_child = self.windows[ci].hwnd;
                        self.touch_frame();
                        return;
                    }
                }
                // Double-click detection for the client area.
                let now = self.now_ms_low() as u32;
                let quick = now.wrapping_sub(self.last_click_ms) <= DOUBLE_CLICK_MS
                    && (x - self.last_click_x).abs() <= 4
                    && (y - self.last_click_y).abs() <= 4
                    && self.last_click_ms != 0;
                let click_was_recent = quick;
                if !quick {
                    self.last_click_ms = now;
                    self.last_click_x = x;
                    self.last_click_y = y;
                } else {
                    self.last_click_ms = 0;
                }
                if click_was_recent {
                    self.post_message(
                        top_hwnd,
                        WM_LBUTTONDBLCLK,
                        (flags | MK_LBUTTON) as u64,
                        make_lparam(x, y),
                    );
                } else {
                    self.post_message(
                        top_hwnd,
                        WM_LBUTTONDOWN,
                        (flags | MK_LBUTTON) as u64,
                        make_lparam(x, y),
                    );
                }
            } else {
                if self.pressed_child != 0 {
                    let child_hwnd = self.pressed_child;
                    self.pressed_child = 0;
                    if let Some(ci) = self.slot_of_hwnd(child_hwnd) {
                        self.windows[ci].pressed = false;
                        let inside = x >= self.windows[ci].x
                            && y >= self.windows[ci].y
                            && x < self.windows[ci].x + self.windows[ci].w
                            && y < self.windows[ci].y + self.windows[ci].h;
                        if inside {
                            self.activate_control(ci);
                        }
                        self.touch_frame();
                    }
                    // Also deliver the up event to the top-level client so
                    // apps that track button release work.
                    self.post_message(
                        self.windows[top].hwnd,
                        WM_LBUTTONUP,
                        (flags & !MK_LBUTTON) as u64,
                        make_lparam(x, y),
                    );
                    return;
                }
                self.post_message(
                    top_hwnd,
                    WM_LBUTTONUP,
                    (flags & !MK_LBUTTON) as u64,
                    make_lparam(x, y),
                );
            }
        } else if button == 1 {
            if down {
                self.post_message(
                    top_hwnd,
                    WM_RBUTTONDOWN,
                    (flags | MK_RBUTTON) as u64,
                    make_lparam(x, y),
                );
            } else {
                self.post_message(
                    top_hwnd,
                    WM_RBUTTONUP,
                    flags as u64,
                    make_lparam(x, y),
                );
            }
        } else if button == 2 {
            let msg = if down { WM_MBUTTONDOWN } else { WM_MBUTTONUP };
            self.post_message(top_hwnd, msg, flags as u64, make_lparam(x, y));
        }
    }

    fn now_ms_low(&self) -> u64 {
        crate::api::now_ms()
    }

    fn activate_control(&mut self, ci: usize) {
        let hwnd = self.windows[ci].hwnd;
        let parent = self.windows[ci].parent;
        let id = self.windows[ci].control_id;
        let style = self.windows[ci].style;
        let kind = self.windows[ci].role;
        if kind != WindowRole::Child(ChildKind::Button) {
            return;
        }
        let ty = style & BS_TYPEMASK;
        match ty {
            BS_AUTOCHECKBOX | BS_CHECKBOX => {
                if ty == BS_AUTOCHECKBOX {
                    self.windows[ci].check_state =
                        if self.windows[ci].check_state == BST_CHECKED { 0 } else { 1 };
                } else {
                    self.windows[ci].check_state =
                        if self.windows[ci].check_state == BST_CHECKED { 0 } else { 1 };
                }
                self.notify_parent(parent, id, BN_CLICKED, hwnd);
            }
            BS_AUTORADIOBUTTON | BS_RADIOBUTTON => {
                // Uncheck sibling radio buttons of the same parent.
                for i in 0..MAX_WINDOWS {
                    if i != ci
                        && self.windows[i].used
                        && !self.windows[i].destroyed
                        && self.windows[i].parent == parent
                        && matches!(self.windows[i].role, WindowRole::Child(ChildKind::Button))
                        && matches!(
                            self.windows[i].style & BS_TYPEMASK,
                            BS_AUTORADIOBUTTON | BS_RADIOBUTTON
                        )
                    {
                        self.windows[i].check_state = 0;
                    }
                }
                self.windows[ci].check_state = BST_CHECKED;
                self.notify_parent(parent, id, BN_CLICKED, hwnd);
            }
            _ => {
                if self.windows[ci].enabled {
                    self.notify_parent(parent, id, BN_CLICKED, hwnd);
                }
            }
        }
        self.touch_frame();
    }

    /// Programmatic button activation (`SendMessage(hwnd, BM_CLICK, ...)`).
    pub fn control_click_by_hwnd(&mut self, hwnd: u64) -> bool {
        let Some(ci) = self.slot_of_hwnd(hwnd) else {
            return false;
        };
        if !matches!(self.windows[ci].role, WindowRole::Child(ChildKind::Button)) {
            return false;
        }
        if !self.windows[ci].enabled {
            return false;
        }
        self.activate_control(ci);
        true
    }

    fn notify_parent(&mut self, parent: u64, id: u32, code: u32, child: u64) {
        if parent == 0 {
            return;
        }
        let wparam = ((code & 0xFFFF) as u64) << 16 | (id & 0xFFFF) as u64;
        self.post_message(parent, WM_COMMAND, wparam, child as i64);
    }

    pub fn mouse_wheel(&mut self, hwnd: u64, x: i32, y: i32, delta: i16, flags: u32) {
        let Some(top) = self.top_for_input(hwnd) else {
            return;
        };
        let top_hwnd = self.windows[top].hwnd;
        let wparam = (((delta as u16) as u64) << 16) | (flags as u64 & 0xFFFF);
        self.post_message(top_hwnd, WM_MOUSEWHEEL, wparam, make_lparam(x, y));
    }

    pub fn key_event(
        &mut self,
        hwnd: u64,
        vk: u32,
        down: bool,
        ch: u16,
        shift: bool,
        ctrl: bool,
    ) {
        let Some(top) = self.top_for_input(hwnd) else {
            return;
        };
        let top_hwnd = self.windows[top].hwnd;
        self.last_shift = shift;
        self.last_ctrl = ctrl;
        if self.modal_kind.is_some() {
            if down && matches!(vk, VK_RETURN | VK_SPACE | VK_ESCAPE) {
                let buttons = self.modal_kind.map(|m| m.buttons).unwrap_or(0);
                if let Some(m) = self.modal_kind.as_mut() {
                    m.done = true;
                    m.result = if vk == VK_ESCAPE && buttons & MB_OKCANCEL != 0 {
                        IDCANCEL as u64
                    } else {
                        IDOK as u64
                    };
                }
                self.touch_frame();
            }
            return;
        }
        if down {
            self.last_key_vk = vk;
            self.last_key_char = ch;
            let (msg, wparam) = if vk == VK_MENU {
                (WM_SYSKEYDOWN, vk as u64)
            } else {
                (WM_KEYDOWN, vk as u64)
            };
            // lParam: repeat=1, scan code = vk, extended bit ignored.
            let lparam = (1u64 | ((vk as u64 & 0xFF) << 16)) as i64;
            self.post_message(top_hwnd, msg, wparam, lparam);
        } else {
            let msg = if vk == VK_MENU { WM_SYSKEYUP } else { WM_KEYUP };
            let lparam = (1u64 | ((vk as u64 & 0xFF) << 16) | (1u64 << 30) | (1u64 << 31)) as i64;
            self.post_message(top_hwnd, msg, vk as u64, lparam);
        }
    }

    pub fn translate_key(&mut self, msg: &Msg) -> bool {
        if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
            return false;
        }
        let vk = msg.wparam as u32;
        let ch = if vk == self.last_key_vk {
            self.last_key_char
        } else {
            match vk {
                VK_RETURN => b'\r' as u16,
                VK_BACK => 0x08,
                VK_TAB => b'\t' as u16,
                VK_ESCAPE => 0x1B,
                _ => 0,
            }
        };
        if ch == 0 {
            return false;
        }
        let wparam = if self.last_ctrl && ch <= 0x7F && (ch as u8).is_ascii_alphabetic() {
            ((ch as u8).to_ascii_uppercase() & 0x1F) as u64
        } else {
            ch as u64
        };
        self.post_message(msg.hwnd, WM_CHAR, wparam, 1);
        true
    }

    // --- timers ------------------------------------------------------------
    pub fn set_timer(&mut self, hwnd: u64, id: u64, elapse_ms: u32, callback: u64) -> u64 {
        if self.slot_of_hwnd(hwnd).is_none() {
            return 0;
        }
        if elapse_ms == 0 {
            self.kill_timer(hwnd, id);
            return 0;
        }
        let id = if id == 0 {
            let mut chosen = self.next_auto_timer.max(1);
            loop {
                let used = self
                    .timers
                    .iter()
                    .any(|t| t.active && t.hwnd == hwnd && t.id == chosen);
                if !used {
                    break;
                }
                chosen = chosen.wrapping_add(1).max(1);
            }
            self.next_auto_timer = chosen.wrapping_add(1).max(1);
            chosen
        } else {
            id
        };
        let now = self.now_ms_low();
        let interval = elapse_ms as u64;
        // Replace an existing timer with the same (hwnd,id).
        for t in self.timers.iter_mut() {
            if t.active && t.hwnd == hwnd && t.id == id {
                t.interval_ms = interval;
                t.next_ms = now.saturating_add(interval);
                t.callback = callback;
                return id;
            }
        }
        for t in self.timers.iter_mut() {
            if !t.active {
                *t = TimerEntry {
                    active: true,
                    hwnd,
                    id,
                    interval_ms: interval,
                    next_ms: now.saturating_add(interval),
                    callback,
                };
                return id;
            }
        }
        0
    }

    pub fn kill_timer(&mut self, hwnd: u64, id: u64) -> bool {
        let mut found = false;
        for t in self.timers.iter_mut() {
            if t.active && t.hwnd == hwnd && t.id == id {
                t.active = false;
                found = true;
            }
        }
        found
    }

    pub fn pump_timers(&mut self, now_ms: u64) -> bool {
        let mut fired = false;
        for i in 0..MAX_TIMERS {
            let t = self.timers[i];
            if !t.active || t.interval_ms == 0 {
                continue;
            }
            if now_ms >= t.next_ms {
                // Advance by interval; if we fell far behind, resync.
                let mut next = t.next_ms.saturating_add(t.interval_ms);
                if next < now_ms {
                    next = now_ms.saturating_add(t.interval_ms);
                }
                self.timers[i].next_ms = next;
                if self
                    .window(t.hwnd)
                    .is_some_and(|w| !w.destroyed && w.visible)
                {
                    self.post_message(t.hwnd, WM_TIMER, t.id, t.callback as i64);
                    fired = true;
                } else {
                    self.timers[i].active = false;
                }
            }
        }
        fired
    }

    pub fn tick_control_hover(&mut self, hwnd: u64, x: i32, y: i32) {
        if let Some(top) = self.top_for_input(hwnd) {
            let hit = self.child_at(top, x, y);
            let mut changed = false;
            for i in 0..MAX_WINDOWS {
                if matches!(self.windows[i].role, WindowRole::Child(_)) && self.windows[i].used {
                    let hot = hit == Some(i);
                    if self.windows[i].hot != hot && self.pressed_child == 0 {
                        self.windows[i].hot = hot;
                        changed = true;
                    }
                }
            }
            if changed {
                self.touch_frame();
            }
        }
    }

    // --- default window proc (host-side) -----------------------------------
    pub fn def_window_proc(&mut self, hwnd: u64, message: u32, wparam: u64, lparam: i64) -> i64 {
        match message {
            WM_CLOSE => {
                self.destroy_window(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                if self.begin_paint(hwnd).is_some() {
                    self.end_paint(hwnd);
                }
                0
            }
            WM_SETTEXT => {
                // Handled in API layer where the guest string is available.
                0
            }
            WM_GETTEXT | WM_GETTEXTLENGTH => 0,
            WM_DESTROY | WM_NCDESTROY | WM_CREATE | WM_SHOWWINDOW | WM_SIZE => 0,
            WM_SETFOCUS | WM_KILLFOCUS => 0,
            _ => {
                let _ = (wparam, lparam);
                0
            }
        }
    }

    // --- host sync helpers -------------------------------------------------
    pub fn resize_client(&mut self, hwnd: u64, w: i32, h: i32) {
        if let Some(wnd) = self.window_mut(hwnd) {
            if wnd.destroyed || w > 0 && wnd.w == w && h > 0 && wnd.h == h {
                return;
            }
            let nw = if w > 0 { w } else { wnd.w };
            let nh = if h > 0 { h } else { wnd.h };
            if wnd.w == nw && wnd.h == nh {
                return;
            }
            wnd.w = nw;
            wnd.h = nh;
            wnd.invalid = true;
        } else {
            return;
        }
        self.post_message(hwnd, WM_SIZE, 0, make_lparam(w, h));
        self.invalidate(hwnd, None);
        self.touch_frame();
    }
}

/// Convert ASCII string to UTF-16 into a fixed array, returning the slice.
pub fn encode_u16(s: &str) -> [u16; MAX_CLASS_NAME] {
    let mut out = [0u16; MAX_CLASS_NAME];
    let mut n = 0usize;
    for b in s.bytes() {
        if n + 1 >= out.len() {
            break;
        }
        out[n] = b as u16;
        n += 1;
    }
    out
}

pub fn utf16_slice_eq(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for i in 0..a.len() {
        let (x, y) = (a[i], b[i]);
        if x > 0x7F || y > 0x7F {
            if x != y {
                return false;
            }
        } else if (x as u8).to_ascii_lowercase() != (y as u8).to_ascii_lowercase() {
            return false;
        }
    }
    true
}

/// Convenience predicate for ASCII names stored as UTF-16 slices.
pub fn utf16_ascii_eq(units: &[u16], s: &str) -> bool {
    let bytes = s.as_bytes();
    if units.len() != bytes.len() {
        return false;
    }
    units
        .iter()
        .zip(bytes)
        .all(|(&u, &b)| u <= 0x7F && (u as u8).eq_ignore_ascii_case(&b))
}

// --- singleton --------------------------------------------------------------

struct SpinLock {
    locked: AtomicBool,
}

impl SpinLock {
    const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
        }
    }
    fn lock(&self) {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
    }
    fn unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }
}

struct ServerCell {
    lock: SpinLock,
    value: UnsafeCell<Option<WindowServer>>,
}

// SAFETY: access is serialized by `lock`; the kernel accesses the server
// only from a single CPU with syscall/IRQ ordering and the UI only when no
// syscall is concurrently mutating it.
unsafe impl Sync for ServerCell {}

static SERVER: ServerCell = ServerCell {
    lock: SpinLock::new(),
    value: UnsafeCell::new(None),
};

struct LockGuard;
impl Drop for LockGuard {
    fn drop(&mut self) {
        SERVER.lock.unlock();
    }
}

/// Run `f` with the singleton `WindowServer`, initializing it lazily.
///
/// Do not call host pump hooks while holding this lock: `GetMessageW`
/// releases it around each wait iteration in `api.rs`.
pub fn with<R>(f: impl FnOnce(&mut WindowServer) -> R) -> R {
    SERVER.lock.lock();
    let _guard = LockGuard;
    // SAFETY: the spin lock is held; single mutable access is serialized.
    let slot = unsafe { &mut *SERVER.value.get() };
    if slot.is_none() {
        *slot = Some(WindowServer::new());
    }
    f(slot.as_mut().unwrap())
}

/// Replace the server with a fresh instance (tests and new process runs).
pub fn reset_for_test() {
    with(|s| s.clear_for_new_process());
}
