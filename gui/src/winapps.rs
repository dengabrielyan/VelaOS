// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Hosted Win64 window adapter for the RustOS GUI.
//!
//! `rustos-win-gui` owns the Win32 USER32/GDI state machine and its display
//! list. This module is the thin shell-ui seam: it exposes the bounded
//! information needed to show a hosted window in the RustOS window manager,
//! paints its client through [`Painter`], and forwards pointer/keyboard/close
//! events to the Win32 server. It never allocates and never calls guest code;
//! guest window procedures are invoked by the `DispatchMessageW` thunk while
//! the PE is running its own message loop.

use core::str;

use rustos_console::text::Color;
use rustos_console::Rect;
use rustos_type::{
    draw_text_clipped, Rgb, SANS_12, SANS_14, SANS_SEMIBOLD_14, SANS_SEMIBOLD_16,
};
use rustos_win_gui::abi;
use rustos_win_gui::api;
use rustos_win_gui::render::{self, PixelSink};
use rustos_win_gui::server::{self, MAX_TITLE};

use crate::geom::Point;
use crate::input::{Buttons, Key};
use crate::paint::Painter;

/// Maximum UTF-8 bytes kept for a hosted window title (80 UTF-16 code units
/// can expand to at most 240 bytes for BMP code points).
pub const MAX_TITLE_UTF8: usize = 240;

/// Bounded snapshot of the active hosted top-level window.
#[derive(Clone, Copy)]
pub struct WinAppInfo {
    /// Guest `HWND`.
    pub hwnd: u64,
    /// Guest client width in pixels.
    pub width: i32,
    /// Guest client height in pixels.
    pub height: i32,
    title: [u8; MAX_TITLE_UTF8],
    title_len: u16,
}

impl WinAppInfo {
    const EMPTY: Self = Self {
        hwnd: 0,
        width: 0,
        height: 0,
        title: [0; MAX_TITLE_UTF8],
        title_len: 0,
    };

    /// Window title as UTF-8, or `"Win64 App"` when empty/invalid.
    pub fn title(&self) -> &str {
        let bytes = &self.title[..self.title_len as usize];
        str::from_utf8(bytes)
            .ok()
            .filter(|text| !text.is_empty())
            .unwrap_or("Win64 App")
    }
}

/// `true` while at least one visible top-level Win32 window exists.
pub fn has_window() -> bool {
    server::with(|s| s.active_top_level().is_some())
}

/// Snapshot of the active visible top-level Win32 window.
pub fn active_info() -> Option<WinAppInfo> {
    server::with(|s| {
        let hwnd = s.active_top_level()?;
        let (width, height) = {
            let window = s.window(hwnd)?;
            (window.w, window.h)
        };
        let units = s.get_window_text(hwnd).unwrap_or(&[]);
        let units_len = units.len().min(MAX_TITLE);
        let mut info = WinAppInfo {
            hwnd,
            width,
            height,
            ..WinAppInfo::EMPTY
        };
        let mut out = 0usize;
        for decoded in core::char::decode_utf16(units[..units_len].iter().copied()) {
            let ch = decoded.unwrap_or('\u{FFFD}');
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if out + bytes.len() > info.title.len() {
                break;
            }
            info.title[out..out + bytes.len()].copy_from_slice(bytes);
            out += bytes.len();
        }
        info.title_len = out as u16;
        Some(info)
    })
}

/// Current frame generation of the Win32 server (used to detect repaint).
pub fn frame_generation() -> u32 {
    server::with(|s| s.frame_generation)
}

/// Tell the Win32 server the virtual screen size returned by
/// `GetSystemMetrics(SM_CXSCREEN/SM_CYSCREEN)` and `GetDeviceCaps`.
pub fn set_screen_size(width: usize, height: usize) {
    if width > 0 && height > 0 {
        api::set_screen_size(width as i32, height as i32);
    }
}

/// Pump pending Win32 timers. `now_ms` is monotonic uptime in milliseconds.
/// Returns `true` when at least one `WM_TIMER` was queued.
pub fn poll_timers(now_ms: u64) -> bool {
    if now_ms == 0 {
        return false;
    }
    server::with(|s| s.pump_timers(now_ms))
}

// --- painting ---------------------------------------------------------------

struct PainterSink<'p, 's, 'a> {
    painter: &'p mut Painter<'s, 'a>,
    origin_x: i32,
    origin_y: i32,
    width: i32,
    height: i32,
}

impl PainterSink<'_, '_, '_> {
    fn to_color(rgb: u32) -> Color {
        Color::new(
            (rgb & 0xFF) as u8,
            ((rgb >> 8) & 0xFF) as u8,
            ((rgb >> 16) & 0xFF) as u8,
        )
    }

    fn clip_local(&self) -> (i32, i32, i32, i32) {
        let clip = self.painter.clip();
        let left = (clip.x as i32 - self.origin_x).max(0);
        let top = (clip.y as i32 - self.origin_y).max(0);
        let right = (clip.right() as i32 - self.origin_x).min(self.width);
        let bottom = (clip.bottom() as i32 - self.origin_y).min(self.height);
        (left, top, right, bottom)
    }
}

impl PixelSink for PainterSink<'_, '_, '_> {
    fn width(&self) -> i32 {
        self.width
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let (clip_l, clip_t, clip_r, clip_b) = self.clip_local();
        let left = x.max(0).max(clip_l);
        let top = y.max(0).max(clip_t);
        let right = x.saturating_add(w).min(self.width).min(clip_r);
        let bottom = y.saturating_add(h).min(self.height).min(clip_b);
        if left >= right || top >= bottom {
            return;
        }
        let rect = Rect::new(
            (self.origin_x + left) as usize,
            (self.origin_y + top) as usize,
            (right - left) as usize,
            (bottom - top) as usize,
        );
        self.painter.fill_rect(rect, Self::to_color(rgb));
    }

    fn draw_text(&mut self, x: i32, y: i32, text: &[u16], rgb: u32, font_px: u8, bold: bool) {
        if text.is_empty() {
            return;
        }
        let (clip_l, clip_t, clip_r, clip_b) = self.clip_local();
        if clip_l >= clip_r || clip_t >= clip_b {
            return;
        }
        let mut utf8 = [0u8; 256];
        let mut len = 0usize;
        for decoded in core::char::decode_utf16(text.iter().copied()) {
            let ch = decoded.unwrap_or('\u{FFFD}');
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            if len + bytes.len() > utf8.len() {
                break;
            }
            utf8[len..len + bytes.len()].copy_from_slice(bytes);
            len += bytes.len();
        }
        let Ok(string) = str::from_utf8(&utf8[..len]) else {
            return;
        };
        let face = if bold {
            if font_px >= 16 {
                &SANS_SEMIBOLD_16
            } else {
                &SANS_SEMIBOLD_14
            }
        } else if font_px <= 12 {
            &SANS_12
        } else {
            &SANS_14
        };
        let abs_x = self.origin_x + x;
        let abs_y = self.origin_y + y;
        let clip = (
            self.origin_x + clip_l,
            self.origin_y + clip_t,
            clip_r - clip_l,
            clip_b - clip_t,
        );
        let color = Rgb::new(
            (rgb & 0xFF) as u8,
            ((rgb >> 8) & 0xFF) as u8,
            ((rgb >> 16) & 0xFF) as u8,
        );
        draw_text_clipped(
            self.painter,
            face,
            abs_x,
            abs_y,
            string,
            color,
            255,
            clip,
        );
    }
}

/// Paint the active hosted Win64 window into `client`. Returns `false` when
/// there is no visible hosted window.
pub fn paint(painter: &mut Painter, client: Rect) -> bool {
    if client.is_empty() {
        return false;
    }
    let Some(info) = active_info() else {
        return false;
    };
    painter.fill_rect(client, Color::from_hex(0x1b2330));
    let mut sink = PainterSink {
        painter,
        origin_x: client.x as i32,
        origin_y: client.y as i32,
        width: info.width,
        height: info.height,
    };
    server::with(|server| render::render_window(server, info.hwnd, &mut sink));
    true
}

// --- input ------------------------------------------------------------------

fn mouse_flags(buttons: &Buttons, shift: bool, ctrl: bool) -> u32 {
    let mut flags = 0u32;
    if buttons.left {
        flags |= abi::MK_LBUTTON;
    }
    if buttons.right {
        flags |= abi::MK_RBUTTON;
    }
    if buttons.middle {
        flags |= abi::MK_MBUTTON;
    }
    if shift {
        flags |= abi::MK_SHIFT;
    }
    if ctrl {
        flags |= abi::MK_CONTROL;
    }
    flags
}

fn local_point(client: Rect, point: Point) -> Option<(i32, i32)> {
    let x = point.x - client.x as i32;
    let y = point.y - client.y as i32;
    if x < 0 || y < 0 || x >= client.w as i32 || y >= client.h as i32 {
        None
    } else {
        Some((x, y))
    }
}

/// Forward pointer movement inside the hosted client. Returns `true` when
/// the Win32 visual state changed (for example a child control hover).
pub fn mouse_move(client: Rect, point: Point, buttons: &Buttons, shift: bool, ctrl: bool) -> bool {
    let Some((x, y)) = local_point(client, point) else {
        return false;
    };
    let flags = mouse_flags(buttons, shift, ctrl);
    server::with(|server| {
        let Some(hwnd) = server.active_top_level() else {
            return false;
        };
        let before = server.frame_generation;
        server.mouse_move(hwnd, x, y, flags);
        server.frame_generation != before
    })
}

/// Forward one mouse button transition (`0` left, `1` right, `2` middle).
pub fn mouse_button(
    client: Rect,
    point: Point,
    button: u8,
    down: bool,
    buttons: &Buttons,
    shift: bool,
    ctrl: bool,
) -> bool {
    let Some((x, y)) = local_point(client, point) else {
        return false;
    };
    let flags = mouse_flags(buttons, shift, ctrl);
    server::with(|server| {
        let Some(hwnd) = server.active_top_level() else {
            return false;
        };
        let before = server.frame_generation;
        server.mouse_button(hwnd, x, y, button, down, flags);
        server.frame_generation != before
    })
}

/// Forward a wheel notch while the pointer is inside the hosted client.
pub fn mouse_wheel(
    client: Rect,
    point: Point,
    wheel: i8,
    buttons: &Buttons,
    shift: bool,
    ctrl: bool,
) -> bool {
    if wheel == 0 {
        return false;
    }
    let Some((x, y)) = local_point(client, point) else {
        return false;
    };
    let flags = mouse_flags(buttons, shift, ctrl);
    let delta = (wheel as i16) * 120;
    server::with(|server| {
        let Some(hwnd) = server.active_top_level() else {
            return false;
        };
        let before = server.frame_generation;
        server.mouse_wheel(hwnd, x, y, delta, flags);
        server.frame_generation != before
    })
}

fn map_key(key: Key) -> Option<(u32, u16)> {
    Some(match key {
        Key::Char(byte) => {
            let ch = byte as u16;
            let vk = if byte.is_ascii_lowercase() {
                byte.to_ascii_uppercase() as u32
            } else {
                byte as u32
            };
            (vk, ch)
        }
        Key::Enter => (0x0D, 0x0D),
        Key::Escape => (0x1B, 0x1B),
        Key::Tab => (0x09, 0x09),
        Key::Backspace => (0x08, 0x08),
        Key::PageUp => (0x21, 0),
        Key::PageDown => (0x22, 0),
        Key::End => (0x23, 0),
        Key::Home => (0x24, 0),
        Key::Left => (0x25, 0),
        Key::Up => (0x26, 0),
        Key::Right => (0x27, 0),
        Key::Down => (0x28, 0),
        Key::Delete => (0x2E, 0),
        Key::Start => return None,
    })
}

/// Forward one decoded RustOS key press to the hosted window. Both key-down
/// and key-up messages are queued; `TranslateMessage` in the guest produces
/// `WM_CHAR` for printable keys.
pub fn key(key: Key, shift: bool, ctrl: bool) -> bool {
    let Some((vk, ch)) = map_key(key) else {
        return false;
    };
    server::with(|server| {
        let Some(hwnd) = server.active_top_level() else {
            return false;
        };
        let before = server.generation;
        server.key_event(hwnd, vk, true, ch, shift, ctrl);
        server.key_event(hwnd, vk, false, ch, shift, ctrl);
        server.generation != before
    })
}

/// Request graceful close of the active hosted window by posting `WM_CLOSE`.
pub fn request_close() -> bool {
    server::with(|server| {
        let Some(hwnd) = server.active_top_level() else {
            return false;
        };
        server.request_close(hwnd)
    })
}

/// Install the host pump called when the guest `GetMessageW` queue is empty
/// (or `None` to disable blocking waits). Passed through to `win-gui`.
pub fn set_wait_hook(hook: Option<fn() -> bool>) {
    api::set_wait_hook(hook);
}
