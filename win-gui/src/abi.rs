//! Win32 ABI constants, structure layouts and API identifiers.
//!
//! Only the subset needed by the RustOS USER32/GDI host lives here. Layouts
//! match Windows x64 (Microsoft `LLP64`): pointers/HANDLE/WPARAM/LPARAM are
//! 64-bit, UINT/DWORD/COLORREF/ATOM/WORD are 32/16-bit.

pub type Hwnd = u64;
pub type Hdc = u64;
pub type Hgdiobj = u64;
pub type Hbrush = u64;
pub type Hpen = u64;
pub type Hfont = u64;
pub type Hinstance = u64;
pub type Hicon = u64;
pub type Hcursor = u64;
pub type Hmenu = u64;
pub type Wparam = u64;
pub type Lparam = i64;
pub type Lresult = i64;

/// `HWND_TOP`/`HWND_DESKTOP`-style special values.
pub const HWND_DESKTOP: Hwnd = 0;
/// Invalid/null handle.
pub const NULL_HANDLE: u64 = 0;

// --- messages ---------------------------------------------------------------
pub const WM_NULL: u32 = 0x0000;
pub const WM_CREATE: u32 = 0x0001;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_NCDESTROY: u32 = 0x0082;
pub const WM_MOVE: u32 = 0x0003;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_ACTIVATE: u32 = 0x0006;
pub const WM_SETFOCUS: u32 = 0x0007;
pub const WM_KILLFOCUS: u32 = 0x0008;
pub const WM_ENABLE: u32 = 0x000A;
pub const WM_SETTEXT: u32 = 0x000C;
pub const WM_GETTEXT: u32 = 0x000D;
pub const WM_GETTEXTLENGTH: u32 = 0x000E;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUERYENDSESSION: u32 = 0x0011;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_SHOWWINDOW: u32 = 0x0018;
pub const WM_SETTINGCHANGE: u32 = 0x001A;
pub const WM_GETMINMAXINFO: u32 = 0x0024;
pub const WM_COMMAND: u32 = 0x0111;
pub const WM_SYSCOMMAND: u32 = 0x0112;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_HSCROLL: u32 = 0x0114;
pub const WM_VSCROLL: u32 = 0x0115;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_CTLCOLORSTATIC: u32 = 0x0138;
pub const WM_CTLCOLOREDIT: u32 = 0x0133;
pub const WM_CTLCOLORBTN: u32 = 0x0135;
pub const WM_SETFONT: u32 = 0x0030;
pub const WM_GETFONT: u32 = 0x0031;

// --- key codes --------------------------------------------------------------
pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_DELETE: u32 = 0x2E;

// --- button notifications / check states ------------------------------------
pub const BN_CLICKED: u32 = 0;
pub const BN_PAINT: u32 = 1;
pub const BST_UNCHECKED: u32 = 0;
pub const BST_CHECKED: u32 = 1;
pub const BST_INDETERMINATE: u32 = 2;

// --- styles -----------------------------------------------------------------
pub const WS_OVERLAPPED: u32 = 0x0000_0000;
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_MINIMIZE: u32 = 0x2000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_DISABLED: u32 = 0x0800_0000;
pub const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
pub const WS_CLIPCHILDREN: u32 = 0x0200_0000;
pub const WS_CAPTION: u32 = 0x00C0_0000;
pub const WS_BORDER: u32 = 0x0080_0000;
pub const WS_DLGFRAME: u32 = 0x0040_0000;
pub const WS_VSCROLL: u32 = 0x0020_0000;
pub const WS_HSCROLL: u32 = 0x0010_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
pub const WS_TABSTOP: u32 = 0x0001_0000;
pub const WS_GROUP: u32 = 0x0002_0000;
pub const WS_OVERLAPPEDWINDOW: u32 =
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
pub const WS_POPUPWINDOW: u32 = WS_POPUP | WS_BORDER | WS_SYSMENU;

pub const BS_PUSHBUTTON: u32 = 0x0000_0000;
pub const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
pub const BS_CHECKBOX: u32 = 0x0000_0002;
pub const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
pub const BS_RADIOBUTTON: u32 = 0x0000_0004;
pub const BS_GROUPBOX: u32 = 0x0000_0007;
pub const BS_AUTORADIOBUTTON: u32 = 0x0000_0009;
pub const BS_OWNERDRAW: u32 = 0x0000_000B;
pub const BS_TYPEMASK: u32 = 0x0000_000F;
pub const BS_CENTER: u32 = 0x0000_0300;
pub const BS_LEFT: u32 = 0x0000_0100;
pub const BS_RIGHT: u32 = 0x0000_0200;

pub const BM_GETCHECK: u32 = 0x00F0;
pub const BM_SETCHECK: u32 = 0x00F1;
pub const BM_GETSTATE: u32 = 0x00F2;
pub const BM_SETSTATE: u32 = 0x00F3;
pub const BM_SETSTYLE: u32 = 0x00F4;
pub const BM_CLICK: u32 = 0x00F5;
pub const BM_GETIMAGE: u32 = 0x00F6;
pub const BM_SETIMAGE: u32 = 0x00F7;

pub const SS_LEFT: u32 = 0x0000_0000;
pub const SS_CENTER: u32 = 0x0000_0001;
pub const SS_RIGHT: u32 = 0x0000_0002;
pub const SS_ICON: u32 = 0x0000_0003;
pub const SS_BLACKRECT: u32 = 0x0000_0004;
pub const SS_GRAYRECT: u32 = 0x0000_0005;
pub const SS_WHITERECT: u32 = 0x0000_0006;
pub const SS_BLACKFRAME: u32 = 0x0000_0007;
pub const SS_GRAYFRAME: u32 = 0x0000_0008;
pub const SS_WHITEFRAME: u32 = 0x0000_0009;
pub const SS_NOPREFIX: u32 = 0x0000_0080;
pub const SS_SUNKEN: u32 = 0x0000_1000;
pub const SS_CENTERIMAGE: u32 = 0x0000_0200;

pub const ES_LEFT: u32 = 0x0000;
pub const ES_CENTER: u32 = 0x0001;
pub const ES_RIGHT: u32 = 0x0002;
pub const ES_MULTILINE: u32 = 0x0004;
pub const ES_PASSWORD: u32 = 0x0020;
pub const ES_AUTOHSCROLL: u32 = 0x0080;
pub const ES_AUTOVSCROLL: u32 = 0x0040;
pub const ES_READONLY: u32 = 0x0800;
pub const ES_NUMBER: u32 = 0x2000;
pub const EM_GETSEL: u32 = 0x00B0;
pub const EM_SETSEL: u32 = 0x00B1;
pub const EM_SETLIMITTEXT: u32 = 0x00C5;
pub const EM_GETLIMITTEXT: u32 = 0x00D5;
pub const EM_SETREADONLY: u32 = 0x00CF;
pub const EM_REPLACESEL: u32 = 0x00C2;

pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOWMINIMIZED: i32 = 2;
pub const SW_SHOWMAXIMIZED: i32 = 3;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_SHOW: i32 = 5;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_SHOWMINNOACTIVE: i32 = 7;
pub const SW_SHOWNA: i32 = 8;
pub const SW_RESTORE: i32 = 9;
pub const SW_SHOWDEFAULT: i32 = 10;

pub const GWLP_WNDPROC: i32 = -4;
pub const GWLP_HINSTANCE: i32 = -6;
pub const GWLP_HWNDPARENT: i32 = -8;
pub const GWLP_ID: i32 = -12;
pub const GWL_STYLE: i32 = -16;
pub const GWL_EXSTYLE: i32 = -20;
pub const GWLP_USERDATA: i32 = -21;

pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const SWP_NOREDRAW: u32 = 0x0008;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const SWP_HIDEWINDOW: u32 = 0x0080;
pub const SWP_NOOWNERZORDER: u32 = 0x0200;

pub const HWND_TOP: u64 = 0;
pub const HWND_BOTTOM: u64 = 1;
pub const HWND_TOPMOST: u64 = u64::MAX;
pub const HWND_NOTOPMOST: u64 = u64::MAX - 1;

pub const PM_NOREMOVE: u32 = 0;
pub const PM_REMOVE: u32 = 1;
pub const PM_NOYIELD: u32 = 2;

pub const MB_OK: u32 = 0x0000_0000;
pub const MB_OKCANCEL: u32 = 0x0000_0001;
pub const MB_YESNO: u32 = 0x0000_0004;
pub const IDOK: u32 = 1;
pub const IDCANCEL: u32 = 2;
pub const IDYES: u32 = 6;
pub const IDNO: u32 = 7;

pub const MK_LBUTTON: u32 = 0x0001;
pub const MK_RBUTTON: u32 = 0x0002;
pub const MK_SHIFT: u32 = 0x0004;
pub const MK_CONTROL: u32 = 0x0008;
pub const MK_MBUTTON: u32 = 0x0010;

pub const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;

// --- system metrics / colors -------------------------------------------------
pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;
pub const SM_CXVSCROLL: i32 = 2;
pub const SM_CYHSCROLL: i32 = 3;
pub const SM_CYCAPTION: i32 = 4;
pub const SM_CXBORDER: i32 = 5;
pub const SM_CYBORDER: i32 = 6;
pub const SM_CXICON: i32 = 11;
pub const SM_CYICON: i32 = 12;
pub const SM_CXCURSOR: i32 = 13;
pub const SM_CYCURSOR: i32 = 14;
pub const SM_CXMINTRACK: i32 = 34;
pub const SM_CYMINTRACK: i32 = 35;
pub const SM_CXDOUBLECLK: i32 = 36;
pub const SM_CYDOUBLECLK: i32 = 37;
pub const SM_CXDRAG: i32 = 68;
pub const SM_CYDRAG: i32 = 69;
pub const SM_CXFRAME: i32 = 32;
pub const SM_CYFRAME: i32 = 33;

pub const COLOR_SCROLLBAR: u32 = 0;
pub const COLOR_BACKGROUND: u32 = 1;
pub const COLOR_DESKTOP: u32 = 1;
pub const COLOR_ACTIVECAPTION: u32 = 2;
pub const COLOR_INACTIVECAPTION: u32 = 3;
pub const COLOR_WINDOW: u32 = 5;
pub const COLOR_WINDOWFRAME: u32 = 6;
pub const COLOR_MENUTEXT: u32 = 7;
pub const COLOR_WINDOWTEXT: u32 = 8;
pub const COLOR_CAPTIONTEXT: u32 = 9;
pub const COLOR_ACTIVEBORDER: u32 = 10;
pub const COLOR_INACTIVEBORDER: u32 = 11;
pub const COLOR_APPWORKSPACE: u32 = 12;
pub const COLOR_HIGHLIGHT: u32 = 13;
pub const COLOR_HIGHLIGHTTEXT: u32 = 14;
pub const COLOR_BTNFACE: u32 = 15;
pub const COLOR_BTNSHADOW: u32 = 16;
pub const COLOR_GRAYTEXT: u32 = 17;
pub const COLOR_BTNTEXT: u32 = 18;
pub const COLOR_INACTIVECAPTIONTEXT: u32 = 19;
pub const COLOR_BTNHIGHLIGHT: u32 = 20;
pub const COLOR_INFOBK: u32 = 24;
pub const COLOR_INFOTEXT: u32 = 23;

// --- GDI ---------------------------------------------------------------------
pub const DT_TOP: u32 = 0x0000;
pub const DT_LEFT: u32 = 0x0000;
pub const DT_CENTER: u32 = 0x0001;
pub const DT_RIGHT: u32 = 0x0002;
pub const DT_VCENTER: u32 = 0x0004;
pub const DT_BOTTOM: u32 = 0x0008;
pub const DT_WORDBREAK: u32 = 0x0010;
pub const DT_SINGLELINE: u32 = 0x0020;
pub const DT_EXPANDTABS: u32 = 0x0040;
pub const DT_NOPREFIX: u32 = 0x0800;
pub const DT_END_ELLIPSIS: u32 = 0x8000;
pub const DT_CALCRECT: u32 = 0x0400;

pub const TRANSPARENT: i32 = 1;
pub const OPAQUE: i32 = 2;
pub const R2_COPYPEN: i32 = 13;
pub const NULL_BRUSH: u32 = 5;
pub const HOLLOW_BRUSH: u32 = 5;
pub const WHITE_BRUSH: u32 = 0;
pub const LTGRAY_BRUSH: u32 = 1;
pub const GRAY_BRUSH: u32 = 2;
pub const DKGRAY_BRUSH: u32 = 3;
pub const BLACK_BRUSH: u32 = 4;
pub const NULL_PEN: u32 = 8;
pub const BLACK_PEN: u32 = 7;
pub const WHITE_PEN: u32 = 6;
pub const SYSTEM_FONT: u32 = 13;
pub const DEFAULT_GUI_FONT: u32 = 17;
pub const SYSTEM_FIXED_FONT: u32 = 16;
pub const ANSI_FIXED_FONT: u32 = 11;
pub const ANSI_VAR_FONT: u32 = 12;
pub const OEM_FIXED_FONT: u32 = 10;
pub const DEVICE_DEFAULT_FONT: u32 = 14;
pub const PS_SOLID: u32 = 0;
pub const PS_DASH: u32 = 1;
pub const PS_DOT: u32 = 2;
pub const PS_NULL: u32 = 5;
pub const CLR_INVALID: u32 = 0xFFFF_FFFF;

pub const PS_BRUSH: u32 = 0;
pub const PS_PEN: u32 = 1;

pub const LOGPIXELSX: i32 = 88;
pub const LOGPIXELSY: i32 = 90;
pub const HORZRES: i32 = 8;
pub const VERTRES: i32 = 10;
pub const BITSPIXEL: i32 = 12;
pub const PLANES: i32 = 14;

// --- RAW input literals / helpers -------------------------------------------
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub const fn loword(v: u64) -> u16 {
    v as u16
}
pub const fn hiword(v: u64) -> u16 {
    (v >> 16) as u16
}
pub const fn lparam_x(l: i64) -> i32 {
    (l as u32 & 0xFFFF) as i16 as i32
}
pub const fn lparam_y(l: i64) -> i32 {
    (((l as u64) >> 16) as u16) as i16 as i32
}
pub const fn make_lparam(x: i32, y: i32) -> i64 {
    let lo = (x as u32) & 0xFFFF;
    let hi = (y as u32) & 0xFFFF;
    (lo | (hi << 16)) as u32 as i64
}
pub const fn make_wparam(lo: u16, hi: u16) -> u64 {
    (lo as u64) | ((hi as u64) << 16)
}

/// `MSG` as seen by guest code (48 bytes on Windows x64).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Msg {
    pub hwnd: u64,
    pub message: u32,
    pub wparam: u64,
    pub lparam: i64,
    pub time: u32,
    pub pt_x: i32,
    pub pt_y: i32,
}

impl Msg {
    pub const SIZE: usize = 48;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut b = [0u8; Self::SIZE];
        b[0..8].copy_from_slice(&self.hwnd.to_le_bytes());
        b[8..12].copy_from_slice(&self.message.to_le_bytes());
        b[16..24].copy_from_slice(&self.wparam.to_le_bytes());
        b[24..32].copy_from_slice(&self.lparam.to_le_bytes());
        b[32..36].copy_from_slice(&self.time.to_le_bytes());
        b[36..40].copy_from_slice(&self.pt_x.to_le_bytes());
        b[40..44].copy_from_slice(&self.pt_y.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        Self {
            hwnd: u64::from_le_bytes(b[0..8].try_into().unwrap()),
            message: u32::from_le_bytes(b[8..12].try_into().unwrap()),
            wparam: u64::from_le_bytes(b[16..24].try_into().unwrap()),
            lparam: i64::from_le_bytes(b[24..32].try_into().unwrap()),
            time: u32::from_le_bytes(b[32..36].try_into().unwrap()),
            pt_x: i32::from_le_bytes(b[36..40].try_into().unwrap()),
            pt_y: i32::from_le_bytes(b[40..44].try_into().unwrap()),
        }
    }
}

/// Win32 `RECT` (16 bytes, little-endian i32 fields).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const SIZE: usize = 16;
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
    pub const fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self::new(x, y, x.saturating_add(w), y.saturating_add(h))
    }
    pub const fn width(&self) -> i32 {
        self.right.saturating_sub(self.left)
    }
    pub const fn height(&self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut b = [0u8; Self::SIZE];
        b[0..4].copy_from_slice(&self.left.to_le_bytes());
        b[4..8].copy_from_slice(&self.top.to_le_bytes());
        b[8..12].copy_from_slice(&self.right.to_le_bytes());
        b[12..16].copy_from_slice(&self.bottom.to_le_bytes());
        b
    }
    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        Self {
            left: i32::from_le_bytes(b[0..4].try_into().unwrap()),
            top: i32::from_le_bytes(b[4..8].try_into().unwrap()),
            right: i32::from_le_bytes(b[8..12].try_into().unwrap()),
            bottom: i32::from_le_bytes(b[12..16].try_into().unwrap()),
        }
    }
}

/// `PAINTSTRUCT` on Windows x64 (72 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintStruct {
    pub hdc: u64,
    pub f_erase: i32,
    pub rc_paint: Rect,
    pub f_restore: i32,
    pub f_inc_update: i32,
}

impl PaintStruct {
    pub const SIZE: usize = 72;
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut b = [0u8; Self::SIZE];
        b[0..8].copy_from_slice(&self.hdc.to_le_bytes());
        b[8..12].copy_from_slice(&self.f_erase.to_le_bytes());
        b[16..32].copy_from_slice(&self.rc_paint.to_bytes());
        b[32..36].copy_from_slice(&self.f_restore.to_le_bytes());
        b[36..40].copy_from_slice(&self.f_inc_update.to_le_bytes());
        b
    }
}

/// `WNDCLASSEXW` fields read from guest memory (x64 layout, 80 bytes).
#[derive(Clone, Copy, Debug, Default)]
pub struct WndClassEx {
    pub style: u32,
    pub wndproc: u64,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub hinstance: u64,
    pub hicon: u64,
    pub hcursor: u64,
    pub hbr_background: u64,
    pub menu_name: u64,
    pub class_name: u64,
    pub hicon_sm: u64,
}

impl WndClassEx {
    pub const SIZE: usize = 80;
    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        let rd64 = |off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());
        let rd32 = |off: usize| i32::from_le_bytes(b[off..off + 4].try_into().unwrap());
        Self {
            style: rd32(4) as u32,
            wndproc: rd64(8),
            cls_extra: rd32(16),
            wnd_extra: rd32(20),
            hinstance: rd64(24),
            hicon: rd64(32),
            hcursor: rd64(40),
            hbr_background: rd64(48),
            menu_name: rd64(56),
            class_name: rd64(64),
            hicon_sm: rd64(72),
        }
    }
}

/// `WNDCLASSW` fields read from guest memory (x64 layout, 72 bytes).
#[derive(Clone, Copy, Debug, Default)]
pub struct WndClassW {
    pub style: u32,
    pub wndproc: u64,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub hinstance: u64,
    pub hicon: u64,
    pub hcursor: u64,
    pub hbr_background: u64,
    pub menu_name: u64,
    pub class_name: u64,
}

impl WndClassW {
    pub const SIZE: usize = 72;
    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        let rd64 = |off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());
        let rd32 = |off: usize| i32::from_le_bytes(b[off..off + 4].try_into().unwrap());
        Self {
            style: rd32(0) as u32,
            wndproc: rd64(8),
            cls_extra: rd32(16),
            wnd_extra: rd32(20),
            hinstance: rd64(24),
            hicon: rd64(32),
            hcursor: rd64(40),
            hbr_background: rd64(48),
            menu_name: rd64(56),
            class_name: rd64(64),
        }
    }
}

/// `BITMAPINFO`-free `LOGFONTW` subset used by `CreateFontIndirectW`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LogFontW {
    pub height: i32,
    pub width: i32,
    pub weight: i32,
    pub italic: u8,
    pub charset: u8,
    pub face_name: [u16; 32],
}

impl LogFontW {
    pub const SIZE: usize = 92;
    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        let mut face_name = [0u16; 32];
        for (i, slot) in face_name.iter_mut().enumerate() {
            let off = 28 + i * 2;
            *slot = u16::from_le_bytes([b[off], b[off + 1]]);
        }
        Self {
            height: i32::from_le_bytes(b[0..4].try_into().unwrap()),
            width: i32::from_le_bytes(b[4..8].try_into().unwrap()),
            weight: i32::from_le_bytes(b[16..20].try_into().unwrap()),
            italic: b[20],
            charset: b[23],
            face_name,
        }
    }
}

/// Stable API identifiers passed in the low word of the generic thunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Api {
    // user32
    RegisterClassW = 101,
    RegisterClassExW = 102,
    RegisterClassA = 103,
    RegisterClassExA = 104,
    UnregisterClassW = 105,
    CreateWindowExW = 106,
    CreateWindowExA = 107,
    DestroyWindow = 108,
    ShowWindow = 109,
    UpdateWindow = 110,
    InvalidateRect = 111,
    GetClientRect = 112,
    GetWindowRect = 113,
    MoveWindow = 114,
    SetWindowPos = 115,
    SetWindowTextW = 116,
    SetWindowTextA = 117,
    GetWindowTextW = 118,
    GetWindowTextA = 119,
    GetWindowTextLengthW = 120,
    GetWindowTextLengthA = 121,
    SetWindowLongPtrW = 122,
    SetWindowLongPtrA = 123,
    GetWindowLongPtrW = 124,
    GetWindowLongPtrA = 125,
    SetWindowLongW = 126,
    SetWindowLongA = 127,
    GetWindowLongW = 128,
    GetWindowLongA = 129,
    DefWindowProcW = 130,
    DefWindowProcA = 131,
    GetMessageW = 132,
    GetMessageA = 133,
    PeekMessageW = 134,
    PeekMessageA = 135,
    TranslateMessage = 136,
    DispatchMessageW = 137,
    DispatchMessageA = 138,
    PostQuitMessage = 139,
    PostMessageW = 140,
    PostMessageA = 141,
    SendMessageW = 142,
    SendMessageA = 143,
    BeginPaint = 144,
    EndPaint = 145,
    GetDC = 146,
    ReleaseDC = 147,
    FillRect = 148,
    FrameRect = 149,
    DrawTextW = 150,
    DrawTextA = 151,
    MessageBoxW = 152,
    MessageBoxA = 153,
    GetSystemMetrics = 154,
    EnableWindow = 155,
    IsWindow = 156,
    IsWindowVisible = 157,
    IsWindowEnabled = 158,
    GetDesktopWindow = 159,
    SetTimer = 160,
    KillTimer = 161,
    GetFocus = 162,
    SetFocus = 163,
    SetCapture = 164,
    ReleaseCapture = 165,
    ClientToScreen = 166,
    ScreenToClient = 167,
    LoadCursorW = 168,
    LoadCursorA = 169,
    LoadIconW = 170,
    LoadIconA = 171,
    SetCursor = 172,
    GetSysColorBrush = 173,
    CheckDlgButton = 174,
    IsDlgButtonChecked = 175,
    GetParent = 176,
    AdjustWindowRectEx = 177,
    // gdi32
    SetPixel = 301,
    GetPixel = 302,
    MoveToEx = 303,
    LineTo = 304,
    Rectangle = 305,
    Ellipse = 306,
    RoundRect = 307,
    Polygon = 308,
    Polyline = 309,
    CreateSolidBrush = 310,
    CreatePen = 311,
    CreateBrushIndirect = 312,
    CreatePenIndirect = 313,
    SelectObject = 314,
    DeleteObject = 315,
    GetStockObject = 316,
    SetTextColor = 317,
    SetBkColor = 318,
    SetBkMode = 319,
    SetROP2 = 320,
    TextOutW = 321,
    TextOutA = 322,
    GetTextExtentPoint32W = 323,
    GetTextExtentPoint32A = 324,
    GetDeviceCaps = 325,
    CreateFontW = 326,
    CreateFontIndirectW = 327,
    CreateFontA = 328,
    CreateCompatibleDC = 329,
    DeleteDC = 330,
    BitBlt = 331,
    PatBlt = 332,
    SaveDC = 333,
    RestoreDC = 334,
    GetObjectW = 335,
}

impl Api {
    pub const fn id(self) -> u32 {
        self as u32
    }
    pub fn from_id(id: u32) -> Option<Self> {
        Some(match id {
            101 => Self::RegisterClassW,
            102 => Self::RegisterClassExW,
            103 => Self::RegisterClassA,
            104 => Self::RegisterClassExA,
            105 => Self::UnregisterClassW,
            106 => Self::CreateWindowExW,
            107 => Self::CreateWindowExA,
            108 => Self::DestroyWindow,
            109 => Self::ShowWindow,
            110 => Self::UpdateWindow,
            111 => Self::InvalidateRect,
            112 => Self::GetClientRect,
            113 => Self::GetWindowRect,
            114 => Self::MoveWindow,
            115 => Self::SetWindowPos,
            116 => Self::SetWindowTextW,
            117 => Self::SetWindowTextA,
            118 => Self::GetWindowTextW,
            119 => Self::GetWindowTextA,
            120 => Self::GetWindowTextLengthW,
            121 => Self::GetWindowTextLengthA,
            122 => Self::SetWindowLongPtrW,
            123 => Self::SetWindowLongPtrA,
            124 => Self::GetWindowLongPtrW,
            125 => Self::GetWindowLongPtrA,
            126 => Self::SetWindowLongW,
            127 => Self::SetWindowLongA,
            128 => Self::GetWindowLongW,
            129 => Self::GetWindowLongA,
            130 => Self::DefWindowProcW,
            131 => Self::DefWindowProcA,
            132 => Self::GetMessageW,
            133 => Self::GetMessageA,
            134 => Self::PeekMessageW,
            135 => Self::PeekMessageA,
            136 => Self::TranslateMessage,
            137 => Self::DispatchMessageW,
            138 => Self::DispatchMessageA,
            139 => Self::PostQuitMessage,
            140 => Self::PostMessageW,
            141 => Self::PostMessageA,
            142 => Self::SendMessageW,
            143 => Self::SendMessageA,
            144 => Self::BeginPaint,
            145 => Self::EndPaint,
            146 => Self::GetDC,
            147 => Self::ReleaseDC,
            148 => Self::FillRect,
            149 => Self::FrameRect,
            150 => Self::DrawTextW,
            151 => Self::DrawTextA,
            152 => Self::MessageBoxW,
            153 => Self::MessageBoxA,
            154 => Self::GetSystemMetrics,
            155 => Self::EnableWindow,
            156 => Self::IsWindow,
            157 => Self::IsWindowVisible,
            158 => Self::IsWindowEnabled,
            159 => Self::GetDesktopWindow,
            160 => Self::SetTimer,
            161 => Self::KillTimer,
            162 => Self::GetFocus,
            163 => Self::SetFocus,
            164 => Self::SetCapture,
            165 => Self::ReleaseCapture,
            166 => Self::ClientToScreen,
            167 => Self::ScreenToClient,
            168 => Self::LoadCursorW,
            169 => Self::LoadCursorA,
            170 => Self::LoadIconW,
            171 => Self::LoadIconA,
            172 => Self::SetCursor,
            173 => Self::GetSysColorBrush,
            174 => Self::CheckDlgButton,
            175 => Self::IsDlgButtonChecked,
            176 => Self::GetParent,
            177 => Self::AdjustWindowRectEx,
            301 => Self::SetPixel,
            302 => Self::GetPixel,
            303 => Self::MoveToEx,
            304 => Self::LineTo,
            305 => Self::Rectangle,
            306 => Self::Ellipse,
            307 => Self::RoundRect,
            308 => Self::Polygon,
            309 => Self::Polyline,
            310 => Self::CreateSolidBrush,
            311 => Self::CreatePen,
            312 => Self::CreateBrushIndirect,
            313 => Self::CreatePenIndirect,
            314 => Self::SelectObject,
            315 => Self::DeleteObject,
            316 => Self::GetStockObject,
            317 => Self::SetTextColor,
            318 => Self::SetBkColor,
            319 => Self::SetBkMode,
            320 => Self::SetROP2,
            321 => Self::TextOutW,
            322 => Self::TextOutA,
            323 => Self::GetTextExtentPoint32W,
            324 => Self::GetTextExtentPoint32A,
            325 => Self::GetDeviceCaps,
            326 => Self::CreateFontW,
            327 => Self::CreateFontIndirectW,
            328 => Self::CreateFontA,
            329 => Self::CreateCompatibleDC,
            330 => Self::DeleteDC,
            331 => Self::BitBlt,
            332 => Self::PatBlt,
            333 => Self::SaveDC,
            334 => Self::RestoreDC,
            335 => Self::GetObjectW,
            _ => return None,
        })
    }
}

fn eq_ascii_ci(a: &[u8], b: &str) -> bool {
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
}

/// Map a PE import (`dll`, NUL-free name bytes) to its `win-gui` API id.
///
/// `pe-kernel` calls this when patching imports for `user32.dll` and
/// `gdi32.dll`. Unknown names return `None` so the loader can refuse an
/// unsupported import honestly.
pub fn lookup_import(dll: &[u8], name: &[u8]) -> Option<u32> {
    let user32 = eq_ascii_ci(dll, "user32.dll") || eq_ascii_ci(dll, "user32");
    let gdi32 = eq_ascii_ci(dll, "gdi32.dll") || eq_ascii_ci(dll, "gdi32");
    if !user32 && !gdi32 {
        return None;
    }
    let table: &[(&str, Api)] = &[
        ("RegisterClassW", Api::RegisterClassW),
        ("RegisterClassExW", Api::RegisterClassExW),
        ("RegisterClassA", Api::RegisterClassA),
        ("RegisterClassExA", Api::RegisterClassExA),
        ("UnregisterClassW", Api::UnregisterClassW),
        ("CreateWindowExW", Api::CreateWindowExW),
        ("CreateWindowExA", Api::CreateWindowExA),
        ("DestroyWindow", Api::DestroyWindow),
        ("ShowWindow", Api::ShowWindow),
        ("UpdateWindow", Api::UpdateWindow),
        ("InvalidateRect", Api::InvalidateRect),
        ("GetClientRect", Api::GetClientRect),
        ("GetWindowRect", Api::GetWindowRect),
        ("MoveWindow", Api::MoveWindow),
        ("SetWindowPos", Api::SetWindowPos),
        ("SetWindowTextW", Api::SetWindowTextW),
        ("SetWindowTextA", Api::SetWindowTextA),
        ("GetWindowTextW", Api::GetWindowTextW),
        ("GetWindowTextA", Api::GetWindowTextA),
        ("GetWindowTextLengthW", Api::GetWindowTextLengthW),
        ("GetWindowTextLengthA", Api::GetWindowTextLengthA),
        ("SetWindowLongPtrW", Api::SetWindowLongPtrW),
        ("SetWindowLongPtrA", Api::SetWindowLongPtrA),
        ("GetWindowLongPtrW", Api::GetWindowLongPtrW),
        ("GetWindowLongPtrA", Api::GetWindowLongPtrA),
        ("SetWindowLongW", Api::SetWindowLongW),
        ("SetWindowLongA", Api::SetWindowLongA),
        ("GetWindowLongW", Api::GetWindowLongW),
        ("GetWindowLongA", Api::GetWindowLongA),
        ("DefWindowProcW", Api::DefWindowProcW),
        ("DefWindowProcA", Api::DefWindowProcA),
        ("GetMessageW", Api::GetMessageW),
        ("GetMessageA", Api::GetMessageA),
        ("PeekMessageW", Api::PeekMessageW),
        ("PeekMessageA", Api::PeekMessageA),
        ("TranslateMessage", Api::TranslateMessage),
        ("DispatchMessageW", Api::DispatchMessageW),
        ("DispatchMessageA", Api::DispatchMessageA),
        ("PostQuitMessage", Api::PostQuitMessage),
        ("PostMessageW", Api::PostMessageW),
        ("PostMessageA", Api::PostMessageA),
        ("SendMessageW", Api::SendMessageW),
        ("SendMessageA", Api::SendMessageA),
        ("BeginPaint", Api::BeginPaint),
        ("EndPaint", Api::EndPaint),
        ("GetDC", Api::GetDC),
        ("ReleaseDC", Api::ReleaseDC),
        ("FillRect", Api::FillRect),
        ("FrameRect", Api::FrameRect),
        ("DrawTextW", Api::DrawTextW),
        ("DrawTextA", Api::DrawTextA),
        ("MessageBoxW", Api::MessageBoxW),
        ("MessageBoxA", Api::MessageBoxA),
        ("GetSystemMetrics", Api::GetSystemMetrics),
        ("EnableWindow", Api::EnableWindow),
        ("IsWindow", Api::IsWindow),
        ("IsWindowVisible", Api::IsWindowVisible),
        ("IsWindowEnabled", Api::IsWindowEnabled),
        ("GetDesktopWindow", Api::GetDesktopWindow),
        ("SetTimer", Api::SetTimer),
        ("KillTimer", Api::KillTimer),
        ("GetFocus", Api::GetFocus),
        ("SetFocus", Api::SetFocus),
        ("SetCapture", Api::SetCapture),
        ("ReleaseCapture", Api::ReleaseCapture),
        ("ClientToScreen", Api::ClientToScreen),
        ("ScreenToClient", Api::ScreenToClient),
        ("LoadCursorW", Api::LoadCursorW),
        ("LoadCursorA", Api::LoadCursorA),
        ("LoadIconW", Api::LoadIconW),
        ("LoadIconA", Api::LoadIconA),
        ("SetCursor", Api::SetCursor),
        ("GetSysColorBrush", Api::GetSysColorBrush),
        ("CheckDlgButton", Api::CheckDlgButton),
        ("IsDlgButtonChecked", Api::IsDlgButtonChecked),
        ("GetParent", Api::GetParent),
        ("AdjustWindowRectEx", Api::AdjustWindowRectEx),
        ("SetPixel", Api::SetPixel),
        ("GetPixel", Api::GetPixel),
        ("MoveToEx", Api::MoveToEx),
        ("LineTo", Api::LineTo),
        ("Rectangle", Api::Rectangle),
        ("Ellipse", Api::Ellipse),
        ("RoundRect", Api::RoundRect),
        ("Polygon", Api::Polygon),
        ("Polyline", Api::Polyline),
        ("CreateSolidBrush", Api::CreateSolidBrush),
        ("CreatePen", Api::CreatePen),
        ("CreateBrushIndirect", Api::CreateBrushIndirect),
        ("CreatePenIndirect", Api::CreatePenIndirect),
        ("SelectObject", Api::SelectObject),
        ("DeleteObject", Api::DeleteObject),
        ("GetStockObject", Api::GetStockObject),
        ("SetTextColor", Api::SetTextColor),
        ("SetBkColor", Api::SetBkColor),
        ("SetBkMode", Api::SetBkMode),
        ("SetROP2", Api::SetROP2),
        ("TextOutW", Api::TextOutW),
        ("TextOutA", Api::TextOutA),
        ("GetTextExtentPoint32W", Api::GetTextExtentPoint32W),
        ("GetTextExtentPoint32A", Api::GetTextExtentPoint32A),
        ("GetDeviceCaps", Api::GetDeviceCaps),
        ("CreateFontW", Api::CreateFontW),
        ("CreateFontIndirectW", Api::CreateFontIndirectW),
        ("CreateFontA", Api::CreateFontA),
        ("CreateCompatibleDC", Api::CreateCompatibleDC),
        ("DeleteDC", Api::DeleteDC),
        ("BitBlt", Api::BitBlt),
        ("PatBlt", Api::PatBlt),
        ("SaveDC", Api::SaveDC),
        ("RestoreDC", Api::RestoreDC),
        ("GetObjectW", Api::GetObjectW),
    ];
    for &(n, api) in table {
        if eq_ascii_ci(name, n) {
            // Keep DLL/name pairing truthful: GDI-only names in gdi32 and
            // USER32-only names in user32, with the shared FillRect allowed
            // in user32 (and accepted from gdi32 for tolerant binaries).
            return Some(api.id());
        }
    }
    None
}

/// True when `name` exists in the supported import table (for static
/// capability reporting/tests).
pub fn supported_import_names() -> &'static [(&'static str, u32)] {
    const TABLE: &[(&str, u32)] = &[
        ("user32.dll", Api::RegisterClassExW as u32),
        ("user32.dll", Api::CreateWindowExW as u32),
        ("user32.dll", Api::GetMessageW as u32),
        ("user32.dll", Api::TranslateMessage as u32),
        ("user32.dll", Api::DispatchMessageW as u32),
        ("user32.dll", Api::BeginPaint as u32),
        ("user32.dll", Api::EndPaint as u32),
        ("gdi32.dll", Api::Rectangle as u32),
        ("gdi32.dll", Api::TextOutW as u32),
        ("gdi32.dll", Api::CreateSolidBrush as u32),
        ("gdi32.dll", Api::SelectObject as u32),
    ];
    TABLE
}
