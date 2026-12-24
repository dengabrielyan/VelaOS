//! Deterministic renderer for the win-gui display list.
//!
//! The same code paints into a host `PixelSink` in unit tests and into the
//! RustOS `Painter` (via `gui/src/winapps.rs`) in the real desktop. Colors are
//! `0x00RRGGBB`; coordinates are relative to the top-level client area.

use crate::abi::{make_lparam, *};
use crate::server::*;

/// Destination for rendered pixels/text. Implementations clip to their own
/// window rectangle and surface clip.
pub trait PixelSink {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32);
    fn put_pixel(&mut self, x: i32, y: i32, rgb: u32) {
        self.fill_rect(x, y, 1, 1, rgb);
    }
    fn draw_text(&mut self, x: i32, y: i32, text: &[u16], rgb: u32, font_px: u8, bold: bool);
}

/// Render a visible window (background, its display commands, built-in
/// children and guest child commands) into `sink`.
pub fn render_window(server: &WindowServer, hwnd: u64, sink: &mut dyn PixelSink) {
    let Some(slot) = server.slot_of_hwnd(hwnd) else {
        return;
    };
    let w = server.windows[slot];
    if w.destroyed || !w.visible {
        return;
    }
    let owner = hwnd as u32;
    sink.fill_rect(0, 0, w.w, w.h, w.bg_rgb);

    // Replay the window's own display list.
    for i in 0..server.display_len {
        let cmd = server.display[i];
        if cmd.owner() == owner {
            replay(cmd, 0, 0, w.w, w.h, sink);
        }
    }

    // Built-in/host-managed children and guest children.
    for i in 0..MAX_WINDOWS {
        let child = server.windows[i];
        if !child.used || child.destroyed || !child.visible || child.parent != hwnd {
            continue;
        }
        match child.role {
            WindowRole::Child(kind) => draw_control(kind, &child, sink),
            WindowRole::GuestChild => {
                // Guest child paints are not round-tripped in MVP; render any
                // commands recorded on it at its offset.
                let cowner = child.hwnd as u32;
                for j in 0..server.display_len {
                    let cmd = server.display[j];
                    if cmd.owner() == cowner {
                        replay(cmd, child.x, child.y, child.w, child.h, sink);
                    }
                }
            }
            WindowRole::TopLevel => {}
        }
    }

    // Simple modal message box overlay if active.
    if let Some(modal) = server.modal_kind {
        draw_modal(&modal, w.w, w.h, sink);
    }
}

fn ellipse_inside(w: i32, h: i32, x: i32, y: i32) -> bool {
    if w <= 0 || h <= 0 || x < 0 || y < 0 || x >= w || y >= h {
        return false;
    }
    let nx = (2 * x + 1 - w) as i64;
    let ny = (2 * y + 1 - h) as i64;
    let ww = w as i64;
    let hh = h as i64;
    nx * nx * hh * hh + ny * ny * ww * ww <= ww * ww * hh * hh
}

fn ellipse_span(w: i32, h: i32, y: i32) -> Option<(i32, i32)> {
    if w <= 0 || h <= 0 || y < 0 || y >= h {
        return None;
    }
    let cx = (w - 1) / 2;
    if !ellipse_inside(w, h, cx, y) {
        // Even widths have the inside interval around w/2; scan outward from
        // the other center column.
        let cx2 = w / 2;
        if !ellipse_inside(w, h, cx2, y) {
            return None;
        }
        let mut l = cx2;
        while l > 0 && ellipse_inside(w, h, l - 1, y) {
            l -= 1;
        }
        let mut r = cx2;
        while r + 1 < w && ellipse_inside(w, h, r + 1, y) {
            r += 1;
        }
        return Some((l, r));
    }
    let mut l = cx;
    while l > 0 && ellipse_inside(w, h, l - 1, y) {
        l -= 1;
    }
    let mut r = cx;
    while r + 1 < w && ellipse_inside(w, h, r + 1, y) {
        r += 1;
    }
    Some((l, r))
}

fn draw_ellipse(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    fill: Option<u32>,
    outline: Option<(u32, i32)>,
    sink: &mut dyn PixelSink,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    if let Some(color) = fill {
        for yy in 0..h {
            if let Some((a, b)) = ellipse_span(w, h, yy) {
                sink.fill_rect(x + a, y + yy, b - a + 1, 1, color);
            }
        }
    }
    if let Some((color, pw)) = outline {
        let t = pw.clamp(1, w.min(h) / 2 + 1);
        for yy in 0..h {
            let Some((oa, ob)) = ellipse_span(w, h, yy) else {
                continue;
            };
            let inner = if yy >= t && yy < h - t && w > 2 * t {
                ellipse_span(w - 2 * t, h - 2 * t, yy - t).map(|(a, b)| (a + t, b + t))
            } else {
                None
            };
            match inner {
                Some((ia, ib)) => {
                    if ia > oa {
                        sink.fill_rect(x + oa, y + yy, ia - oa, 1, color);
                    }
                    if ib < ob {
                        sink.fill_rect(x + ib + 1, y + yy, ob - ib, 1, color);
                    }
                }
                None => sink.fill_rect(x + oa, y + yy, ob - oa + 1, 1, color),
            }
        }
    }
}

fn line(sink: &mut dyn PixelSink, x0: i32, y0: i32, x1: i32, y1: i32, color: u32, width: i32) {
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx - dy;
    let mut x = x0;
    let mut y = y0;
    let w = width.clamp(1, 16);
    let off = (w - 1) / 2;
    let steps = dx.max(dy).saturating_add(1).min(8192);
    for _ in 0..steps {
        sink.fill_rect(x - off, y - off, w, w, color);
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 > -dy {
            err -= dy;
            x += sx;
        }
        if e2 < dx {
            err += dx;
            y += sy;
        }
    }
}

fn replay(cmd: DisplayCmd, ox: i32, oy: i32, clip_w: i32, clip_h: i32, sink: &mut dyn PixelSink) {
    match cmd {
        DisplayCmd::Fill { x, y, w, h, color, .. } => {
            let (x, y, w, h) = (ox + x as i32, oy + y as i32, w as i32, h as i32);
            clip_fill(sink, x, y, w, h, clip_w, clip_h, color);
        }
        DisplayCmd::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width,
            ..
        } => {
            // Sink clips; offsets are applied here.
            if in_bounds(x1 as i32 + ox, y1 as i32 + oy, clip_w, clip_h)
                || in_bounds(x2 as i32 + ox, y2 as i32 + oy, clip_w, clip_h)
                || in_bounds((x1 as i32 + x2 as i32) / 2 + ox, (y1 as i32 + y2 as i32) / 2 + oy, clip_w, clip_h)
            {
                line(
                    sink,
                    ox + x1 as i32,
                    oy + y1 as i32,
                    ox + x2 as i32,
                    oy + y2 as i32,
                    color,
                    width as i32,
                );
            }
        }
        DisplayCmd::Ellipse {
            x,
            y,
            w,
            h,
            fill,
            fill_ok,
            outline,
            outline_ok,
            width,
            ..
        } => {
            draw_ellipse(
                ox + x as i32,
                oy + y as i32,
                w as i32,
                h as i32,
                if fill_ok { Some(fill) } else { None },
                if outline_ok {
                    Some((outline, width as i32))
                } else {
                    None
                },
                sink,
            );
        }
        DisplayCmd::RoundRect {
            x,
            y,
            w,
            h,
            rx,
            ry,
            fill,
            fill_ok,
            outline,
            outline_ok,
            width,
            ..
        } => {
            draw_round_rect(
                ox + x as i32,
                oy + y as i32,
                w as i32,
                h as i32,
                rx as i32,
                ry as i32,
                if fill_ok { Some(fill) } else { None },
                if outline_ok {
                    Some((outline, width as i32))
                } else {
                    None
                },
                sink,
            );
        }
        DisplayCmd::Text {
            x,
            y,
            color,
            font_px,
            bold,
            count,
            units,
            ..
        } => {
            let n = (count as usize).min(units.len());
            sink.draw_text(
                ox + x as i32,
                oy + y as i32,
                &units[..n],
                color,
                font_px,
                bold,
            );
        }
    }
}

fn in_bounds(x: i32, y: i32, w: i32, h: i32) -> bool {
    x >= 0 && y >= 0 && x < w && y < h
}

fn clip_fill(sink: &mut dyn PixelSink, x: i32, y: i32, w: i32, h: i32, cw: i32, ch: i32, color: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(cw);
    let y1 = (y + h).min(ch);
    if x1 > x0 && y1 > y0 {
        sink.fill_rect(x0, y0, x1 - x0, y1 - y0, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_round_rect(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    rx: i32,
    ry: i32,
    fill: Option<u32>,
    outline: Option<(u32, i32)>,
    sink: &mut dyn PixelSink,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let rx = rx.clamp(0, w / 2);
    let ry = ry.clamp(0, h / 2);
    if rx == 0 || ry == 0 {
        if let Some(c) = fill {
            sink.fill_rect(x, y, w, h, c);
        }
        if let Some((c, t)) = outline {
            let t = t.clamp(1, w.min(h));
            sink.fill_rect(x, y, w, t, c);
            sink.fill_rect(x, y + h - t, w, t, c);
            sink.fill_rect(x, y + t, t, h - 2 * t, c);
            sink.fill_rect(x + w - t, y + t, t, h - 2 * t, c);
        }
        return;
    }
    if let Some(c) = fill {
        sink.fill_rect(x + rx, y, w - 2 * rx, h, c);
        sink.fill_rect(x, y + ry, w, h - 2 * ry, c);
        draw_ellipse(x, y, 2 * rx, 2 * ry, Some(c), None, sink);
        draw_ellipse(x + w - 2 * rx, y, 2 * rx, 2 * ry, Some(c), None, sink);
        draw_ellipse(x, y + h - 2 * ry, 2 * rx, 2 * ry, Some(c), None, sink);
        draw_ellipse(
            x + w - 2 * rx,
            y + h - 2 * ry,
            2 * rx,
            2 * ry,
            Some(c),
            None,
            sink,
        );
    }
    if let Some((c, t)) = outline {
        let t = t.clamp(1, w.min(h) / 2 + 1);
        // Straight edges.
        sink.fill_rect(x + rx, y, w - 2 * rx, t, c);
        sink.fill_rect(x + rx, y + h - t, w - 2 * rx, t, c);
        sink.fill_rect(x, y + ry, t, h - 2 * ry, c);
        sink.fill_rect(x + w - t, y + ry, t, h - 2 * ry, c);
        // Corner arcs.
        draw_ellipse(x, y, 2 * rx, 2 * ry, None, Some((c, t)), sink);
        draw_ellipse(x + w - 2 * rx, y, 2 * rx, 2 * ry, None, Some((c, t)), sink);
        draw_ellipse(x, y + h - 2 * ry, 2 * rx, 2 * ry, None, Some((c, t)), sink);
        draw_ellipse(
            x + w - 2 * rx,
            y + h - 2 * ry,
            2 * rx,
            2 * ry,
            None,
            Some((c, t)),
            sink,
        );
    }
}

fn draw_control(kind: ChildKind, w: &Window, sink: &mut dyn PixelSink) {
    let (x, y, cw, ch) = (w.x, w.y, w.w, w.h);
    let style = w.style;
    let text = &w.title[..w.title_len as usize];
    let text_color = if w.enabled { 0x0000_0000 } else { 0x0080_8080 };
    match kind {
        ChildKind::Button => {
            let ty = style & BS_TYPEMASK;
            if ty == BS_OWNERDRAW {
                let c = if w.pressed { 0x00D0_D0D0 } else { 0x00E8_E8E8 };
                sink.fill_rect(x, y, cw, ch, c);
                return;
            }
            if ty == BS_GROUPBOX {
                let c = 0x0078_7878;
                // Top border broken by caption.
                let tw = text.len() as i32 * WindowServer::char_width(14);
                sink.fill_rect(x, y + 8, cw, 1, c);
                if text.len() > 0 {
                    sink.fill_rect(x + 8, y + 2, tw + 4, 12, 0x00F0_F0F0);
                    sink.draw_text(x + 10, y, text, text_color, 14, false);
                }
                sink.fill_rect(x, y + 8, 1, ch - 8, c);
                sink.fill_rect(x + cw - 1, y + 8, 1, ch - 8, c);
                sink.fill_rect(x, y + ch - 1, cw, 1, c);
                return;
            }
            let bg = if !w.enabled {
                0x00E8_E8E8
            } else if w.pressed {
                0x00C8_DCE8
            } else if w.hot {
                0x00E0_EFF8
            } else {
                0x00F0_F0F0
            };
            let border = if w.hot && w.enabled { 0x0008_6070 } else { 0x0070_7070 };
            if matches!(ty, BS_CHECKBOX | BS_AUTOCHECKBOX | BS_RADIOBUTTON | BS_AUTORADIOBUTTON) {
                // Parent background around the control.
                sink.fill_rect(x, y, cw, ch, 0x00F0_F0F0);
                let box_size = 14.min(ch - 4).max(8);
                let bx = x + 6;
                let by = y + (ch - box_size) / 2;
                let checked = w.check_state == BST_CHECKED;
                if matches!(ty, BS_RADIOBUTTON | BS_AUTORADIOBUTTON) {
                    draw_ellipse(bx, by, box_size, box_size, Some(0x00FF_FFFF), Some((0x0040_4040, 1)), sink);
                    if checked {
                        let d = (box_size / 2).max(2);
                        draw_ellipse(bx + (box_size - d) / 2, by + (box_size - d) / 2, d, d, Some(0x0000_0000), None, sink);
                    }
                } else {
                    sink.fill_rect(bx, by, box_size, box_size, 0x00FF_FFFF);
                    sink.fill_rect(bx, by, box_size, 1, 0x0040_4040);
                    sink.fill_rect(bx, by + box_size - 1, box_size, 1, 0x0040_4040);
                    sink.fill_rect(bx, by, 1, box_size, 0x0040_4040);
                    sink.fill_rect(bx + box_size - 1, by, 1, box_size, 0x0040_4040);
                    if checked {
                        // Simple tick.
                        for i in 0..4 {
                            sink.fill_rect(bx + 3 + i, by + 7 + i, 2, 2, 0x0000_0000);
                        }
                        for i in 0..4 {
                            sink.fill_rect(bx + 6 + i, by + 10 - i, 2, 2, 0x0000_0000);
                        }
                    }
                }
                let tx = bx + box_size + 6;
                let lh = WindowServer::line_height(14);
                let ty2 = y + (ch - lh) / 2;
                let avail = (x + cw - tx).max(0);
                let max_chars = (avail / WindowServer::char_width(14)).max(0) as usize;
                let n = text.len().min(max_chars);
                if n > 0 {
                    sink.draw_text(tx, ty2, &text[..n], text_color, 14, false);
                }
                return;
            }
            sink.fill_rect(x, y, cw, ch, bg);
            sink.fill_rect(x, y, cw, 1, border);
            sink.fill_rect(x, y + ch - 1, cw, 1, border);
            sink.fill_rect(x, y, 1, ch, border);
            sink.fill_rect(x + cw - 1, y, 1, ch, border);
            let cw_char = WindowServer::char_width(14);
            let tw = text.len() as i32 * cw_char;
            let lh = WindowServer::line_height(14);
            let tx = x + ((cw - tw) / 2).max(2);
            let ty2 = y + ((ch - lh) / 2).max(1);
            if !text.is_empty() {
                sink.draw_text(tx, ty2, text, text_color, 14, ty == BS_DEFPUSHBUTTON);
            }
            if ty == BS_DEFPUSHBUTTON {
                // Inset focus frame.
                sink.fill_rect(x + 2, y + 2, cw - 4, 1, 0x0008_6070);
                sink.fill_rect(x + 2, y + ch - 3, cw - 4, 1, 0x0008_6070);
            }
        }
        ChildKind::Static => {
            let sunken = style & SS_SUNKEN != 0;
            if sunken {
                sink.fill_rect(x, y, cw, ch, w.bg_rgb);
                sink.fill_rect(x, y, cw, 1, 0x0080_8080);
                sink.fill_rect(x, y, 1, ch, 0x0080_8080);
            }
            if matches!(style & 0xF, SS_BLACKRECT | SS_GRAYRECT | SS_WHITERECT) {
                let color = match style & 0xF {
                    SS_BLACKRECT => 0x0000_0000,
                    SS_GRAYRECT => 0x0080_8080,
                    _ => 0x00FF_FFFF,
                };
                sink.fill_rect(x, y, cw, ch, color);
                return;
            }
            let ty = style & SS_CENTERIMAGE;
            let _ = ty;
            let cw_char = WindowServer::char_width(14);
            let tw = text.len() as i32 * cw_char;
            let lh = WindowServer::line_height(14);
            let align = style & 0x3;
            let tx = if align == SS_CENTER {
                x + (cw - tw) / 2
            } else if align == SS_RIGHT {
                x + cw - tw - 4
            } else {
                x + 4
            };
            let ty2 = y + (ch - lh) / 2;
            if !text.is_empty() {
                let max_chars = ((cw - 8).max(0) / cw_char) as usize;
                sink.draw_text(tx, ty2, &text[..text.len().min(max_chars)], text_color, 14, false);
            }
        }
        ChildKind::Edit => {
            let bg = if w.enabled && style & ES_READONLY == 0 {
                0x00FF_FFFF
            } else {
                0x00F0_F0F0
            };
            sink.fill_rect(x, y, cw, ch, bg);
            // Sunken border.
            sink.fill_rect(x, y, cw, 1, 0x0080_8080);
            sink.fill_rect(x, y, 1, ch, 0x0080_8080);
            sink.fill_rect(x + cw - 1, y, 1, ch, 0x00FF_FFFF);
            sink.fill_rect(x, y + ch - 1, cw, 1, 0x00FF_FFFF);
            let cw_char = WindowServer::char_width(14);
            let lh = WindowServer::line_height(14);
            let max_chars = ((cw - 8).max(0) / cw_char) as usize;
            let n = text.len().min(max_chars);
            if n > 0 {
                if style & ES_PASSWORD != 0 {
                    let mut mask = [b'*' as u16; 128];
                    mask[..n].fill(b'*' as u16);
                    sink.draw_text(x + 4, y + (ch - lh) / 2, &mask[..n], text_color, 14, false);
                } else {
                    sink.draw_text(x + 4, y + (ch - lh) / 2, &text[..n], text_color, 14, false);
                }
            }
        }
    }
}

fn draw_modal(modal: &MessageBoxState, w: i32, h: i32, sink: &mut dyn PixelSink) {
    let bw = 360.min(w - 16).max(160);
    let bh = 150.min(h - 16).max(96);
    let bx = (w - bw) / 2;
    let by = (h - bh) / 2;
    // Shadow + window.
    sink.fill_rect(bx - 2, by - 2, bw + 4, bh + 4, 0x0040_4040);
    sink.fill_rect(bx, by, bw, bh, 0x00F6_F9FC);
    sink.fill_rect(bx, by, bw, 30, 0x0010_636B);
    sink.draw_text(bx + 10, by + 6, &modal.caption[..modal.caption_len as usize], 0x00FF_FFFF, 14, true);
    // Text lines (word-wrap at 52 chars).
    let text = &modal.text[..modal.text_len as usize];
    let mut off = 0usize;
    let mut line = 0usize;
    while off < text.len() && line < 4 {
        let n = (text.len() - off).min(48);
        sink.draw_text(bx + 14, by + 42 + (line as i32) * 18, &text[off..off + n], 0x0000_0000, 14, false);
        off += n;
        line += 1;
    }
    // OK button.
    let ok = modal_ok_rect(w, h);
    let (ox, oy, ow, oh) = (ok.left, ok.top, ok.width(), ok.height());
    sink.fill_rect(ox, oy, ow, oh, 0x00F0_F0F0);
    sink.fill_rect(ox, oy, ow, 1, 0x0070_7070);
    sink.fill_rect(ox, oy + oh - 1, ow, 1, 0x0070_7070);
    sink.fill_rect(ox, oy, 1, oh, 0x0070_7070);
    sink.fill_rect(ox + ow - 1, oy, 1, oh, 0x0070_7070);
    sink.draw_text(ox + 18, oy + 6, &[b'O' as u16, b'K' as u16], 0x0000_0000, 14, false);
}

/// RECT-like geometry for the modal OK button (shared by API hit-testing).
pub fn modal_ok_rect(w: i32, h: i32) -> Rect {
    let bw = 360.min(w - 16).max(160);
    let bh = 150.min(h - 16).max(96);
    let bx = (w - bw) / 2;
    let by = (h - bh) / 2;
    Rect::from_xywh(bx + bw - 100, by + bh - 40, 82, 28)
}

/// Convenience: message-style lParam for WM_COMMAND (not GDI).
pub fn command_wparam(id: u32, code: u32) -> u64 {
    make_lparam(id as i32, code as i32) as u64
}
