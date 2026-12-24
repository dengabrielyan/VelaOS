//! GDI object management, DC state and display-list emission.

use crate::abi::*;
use crate::server::*;

pub const fn colorref_to_rgb(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

pub const fn rgb_to_colorref(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

#[inline]
fn to_i16(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn size_u16(v: i32) -> u16 {
    v.clamp(0, u16::MAX as i32) as u16
}

fn push_u16_units(out: &mut [u16], units: &[u16]) -> usize {
    let n = units.len().min(out.len());
    out[..n].copy_from_slice(&units[..n]);
    n
}

impl WindowServer {
    // --- GDI handles -------------------------------------------------------
    pub fn stock_handle(id: u32) -> u64 {
        STOCK_HANDLE_BASE + id as u64
    }

    pub fn sys_brush_handle(index: u32) -> u64 {
        SYS_BRUSH_BASE + index as u64
    }

    pub fn gdi_alloc(&mut self, obj: GdiObj) -> u64 {
        for (i, slot) in self.gdi.iter_mut().enumerate() {
            if matches!(*slot, GdiObj::None) {
                *slot = obj;
                return GDI_HANDLE_BASE + i as u64;
            }
        }
        0
    }

    pub fn gdi_lookup(&self, handle: u64) -> Option<GdiObj> {
        if handle & 0xFFFF_0000 == GDI_HANDLE_BASE {
            let idx = (handle & 0xFFFF) as usize;
            if idx < MAX_GDI_OBJS {
                let obj = self.gdi[idx];
                if !matches!(obj, GdiObj::None) {
                    return Some(obj);
                }
            }
        }
        None
    }

    pub fn gdi_delete(&mut self, handle: u64) -> bool {
        if handle & 0xFFFF_0000 == GDI_HANDLE_BASE {
            let idx = (handle & 0xFFFF) as usize;
            if idx < MAX_GDI_OBJS && !matches!(self.gdi[idx], GdiObj::None) {
                self.gdi[idx] = GdiObj::None;
                return true;
            }
        }
        false
    }

    pub fn gdi_get_stock(&mut self, id: u32) -> u64 {
        if id <= STOCK_MAX {
            Self::stock_handle(id)
        } else {
            0
        }
    }

    /// Resolve a brush handle to an RGB color; `None` for NULL_BRUSH/invalid.
    pub fn brush_rgb(&self, handle: u64) -> Option<u32> {
        if handle & 0xFFFF_0000 == SYS_BRUSH_BASE {
            return Some(Self::system_color_rgb((handle & 0xFFFF) as u32));
        }
        if handle & 0xFFFF_0000 == STOCK_HANDLE_BASE {
            let id = (handle & 0xFFFF) as u32;
            return match id {
                WHITE_BRUSH => Some(0x00FF_FFFF),
                LTGRAY_BRUSH => Some(0x00C0_C0C0),
                GRAY_BRUSH => Some(0x0080_8080),
                DKGRAY_BRUSH => Some(0x0040_4040),
                BLACK_BRUSH => Some(0x0000_0000),
                NULL_BRUSH => None,
                _ => None,
            };
        }
        match self.gdi_lookup(handle)? {
            GdiObj::Brush { color } => Some(colorref_to_rgb(color)),
            _ => None,
        }
    }

    /// Resolve a pen handle to `(rgb, width_px)`; `None` for NULL_PEN.
    pub fn pen_info(&self, handle: u64) -> Option<(u32, i32)> {
        if handle & 0xFFFF_0000 == STOCK_HANDLE_BASE {
            let id = (handle & 0xFFFF) as u32;
            return match id {
                WHITE_PEN => Some((0x00FF_FFFF, 1)),
                BLACK_PEN => Some((0x0000_0000, 1)),
                NULL_PEN => None,
                _ => None,
            };
        }
        match self.gdi_lookup(handle)? {
            GdiObj::Pen { color, width, style } => {
                if style == PS_NULL {
                    None
                } else {
                    Some((colorref_to_rgb(color), width.max(1).min(16)))
                }
            }
            _ => None,
        }
    }

    pub fn font_info_handle(&self, handle: u64) -> (u8, bool) {
        if handle & 0xFFFF_0000 == STOCK_HANDLE_BASE {
            let id = (handle & 0xFFFF) as u32;
            return match id {
                SYSTEM_FIXED_FONT | ANSI_FIXED_FONT | OEM_FIXED_FONT => (13, false),
                _ => (14, false),
            };
        }
        if let Some(GdiObj::Font {
            height, weight, ..
        }) = self.gdi_lookup(handle)
        {
            let px = height.abs().clamp(8, 48) as u8;
            return (px, weight >= 600);
        }
        (14, false)
    }

    pub fn dc_font_info(&self, hdc: u64) -> (u8, bool) {
        if let Some(slot) = self.slot_of_hdc(hdc) {
            let font = self.windows[slot].dc.font;
            self.font_info_handle(font)
        } else {
            (14, false)
        }
    }

    pub fn dc_slot_mut(&mut self, hdc: u64) -> Option<&mut DcState> {
        let slot = self.slot_of_hdc(hdc)?;
        Some(&mut self.windows[slot].dc)
    }

    pub fn gdi_select(&mut self, hdc: u64, obj: u64) -> u64 {
        // Classify object.
        let mut kind: u8 = 0; // 1 brush, 2 pen, 3 font
        if obj & 0xFFFF_0000 == SYS_BRUSH_BASE {
            kind = 1;
        } else if obj & 0xFFFF_0000 == STOCK_HANDLE_BASE {
            let id = (obj & 0xFFFF) as u32;
            kind = match id {
                0..=5 => 1, // brushes incl. NULL_BRUSH
                6..=8 => 2, // pens incl. NULL_PEN
                _ => 3,     // fonts
            };
        } else if let Some(o) = self.gdi_lookup(obj) {
            kind = match o {
                GdiObj::Brush { .. } => 1,
                GdiObj::Pen { .. } => 2,
                GdiObj::Font { .. } => 3,
                GdiObj::None => 0,
            };
        }
        if kind == 0 {
            return 0;
        }
        let Some(dc) = self.dc_slot_mut(hdc) else {
            return 0;
        };
        match kind {
            1 => {
                let old = dc.brush;
                dc.brush = obj;
                old
            }
            2 => {
                let old = dc.pen;
                dc.pen = obj;
                old
            }
            _ => {
                let old = dc.font;
                dc.font = obj;
                old
            }
        }
    }

    // --- display list ------------------------------------------------------
    pub fn clear_display(&mut self, owner: u64) -> usize {
        let owner32 = owner as u32;
        let mut write = 0usize;
        let before = self.display_len;
        for read in 0..before {
            let cmd = self.display[read];
            if cmd.owner() != owner32 {
                if write != read {
                    self.display[write] = cmd;
                }
                write += 1;
            }
        }
        self.display_len = write;
        before - write
    }

    fn push_cmd(&mut self, cmd: DisplayCmd) {
        if self.display_len < MAX_DISPLAY_CMDS {
            self.display[self.display_len] = cmd;
            self.display_len += 1;
        }
    }

    fn emit_fill_rgb(&mut self, owner: u64, x: i32, y: i32, w: i32, h: i32, color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.push_cmd(DisplayCmd::Fill {
            hwnd: owner as u32,
            x: to_i16(x),
            y: to_i16(y),
            w: size_u16(w),
            h: size_u16(h),
            color,
        });
    }

    fn emit_line_rgb(
        &mut self,
        owner: u64,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        color: u32,
        width: i32,
    ) {
        self.push_cmd(DisplayCmd::Line {
            hwnd: owner as u32,
            x1: to_i16(x1),
            y1: to_i16(y1),
            x2: to_i16(x2),
            y2: to_i16(y2),
            color,
            width: width.clamp(1, 16) as u8,
        });
    }

    fn emit_frame_rgb(&mut self, owner: u64, x: i32, y: i32, w: i32, h: i32, rgb: u32, t: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let t = t.clamp(1, 16).min(w).min(h);
        self.emit_fill_rgb(owner, x, y, w, t, rgb);
        self.emit_fill_rgb(owner, x, y + h - t, w, t, rgb);
        self.emit_fill_rgb(owner, x, y + t, t, h - t * 2, rgb);
        self.emit_fill_rgb(owner, x + w - t, y + t, t, h - t * 2, rgb);
    }

    fn emit_text_chunks(
        &mut self,
        owner: u64,
        x: i32,
        y: i32,
        units: &[u16],
        rgb: u32,
        font_px: u8,
        bold: bool,
    ) {
        let max_chunk = TEXT_INLINE - 1;
        let mut off = 0usize;
        while off < units.len() {
            let n = (units.len() - off).min(max_chunk);
            let mut buf = [0u16; TEXT_INLINE];
            buf[..n].copy_from_slice(&units[off..off + n]);
            let advance = n as i32 * (Self::char_width(font_px) + if bold { 1 } else { 0 });
            self.push_cmd(DisplayCmd::Text {
                hwnd: owner as u32,
                x: to_i16(x + (off as i32 * (Self::char_width(font_px) + if bold { 1 } else { 0 }))),
                y: to_i16(y),
                color: rgb,
                bg: 0,
                bg_ok: false,
                font_px,
                bold,
                count: n as u8,
                units: buf,
            });
            let _ = advance;
            off += n;
        }
    }

    pub fn emit_text_line(
        &mut self,
        owner: u64,
        x: i32,
        y: i32,
        units: &[u16],
        text_rgb: u32,
        bg: Option<u32>,
        font_px: u8,
        bold: bool,
    ) {
        if let Some(bg_rgb) = bg {
            let cw = Self::char_width(font_px) + if bold { 1 } else { 0 };
            let w = (units.len() as i32 * cw).max(1);
            self.emit_fill_rgb(owner, x, y, w, Self::line_height(font_px), bg_rgb);
        }
        if !units.is_empty() {
            self.emit_text_chunks(owner, x, y, units, text_rgb, font_px, bold);
        }
    }

    // --- painting ----------------------------------------------------------
    pub fn begin_paint(&mut self, hwnd: u64) -> Option<u64> {
        let slot = self.slot_of_hwnd(hwnd)?;
        if self.windows[slot].destroyed {
            return None;
        }
        self.clear_display(hwnd);
        self.windows[slot].paint_active = true;
        self.windows[slot].invalid = false;
        self.windows[slot].paint_queued = false;
        Some(Self::hdc_for_slot(slot))
    }

    pub fn end_paint(&mut self, hwnd: u64) -> bool {
        let Some(slot) = self.slot_of_hwnd(hwnd) else {
            return false;
        };
        if self.windows[slot].destroyed {
            return false;
        }
        self.windows[slot].paint_active = false;
        self.touch_frame();
        true
    }

    pub fn get_dc(&mut self, hwnd: u64) -> u64 {
        let Some(slot) = self.slot_of_hwnd(hwnd) else {
            return 0;
        };
        if self.windows[slot].destroyed {
            return 0;
        }
        Self::hdc_for_slot(slot)
    }

    // --- GDI drawing -------------------------------------------------------
    pub fn gdi_fill_rect_brush(&mut self, hdc: u64, rect: Rect, brush: u64) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        let color = self.brush_rgb(brush);
        let hwnd = self.windows[slot].hwnd;
        let (w, h) = (self.windows[slot].w, self.windows[slot].h);
        let l = rect.left.max(0).min(w);
        let t = rect.top.max(0).min(h);
        let r = rect.right.max(0).min(w);
        let b = rect.bottom.max(0).min(h);
        if let Some(c) = color {
            self.emit_fill_rgb(hwnd, l, t, r - l, b - t, c);
        }
        self.touch_frame();
        true
    }

    pub fn gdi_frame_rect(&mut self, hdc: u64, rect: Rect, brush: u64) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        let Some(c) = self.brush_rgb(brush) else {
            return true;
        };
        let hwnd = self.windows[slot].hwnd;
        self.emit_frame_rgb(hwnd, rect.left, rect.top, rect.width(), rect.height(), c, 1);
        self.touch_frame();
        true
    }

    pub fn gdi_rectangle(&mut self, hdc: u64, left: i32, top: i32, right: i32, bottom: i32) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        let hwnd = self.windows[slot].hwnd;
        let brush = self.windows[slot].dc.brush;
        let pen = self.windows[slot].dc.pen;
        let fill = self.brush_rgb(brush);
        let stroke = self.pen_info(pen);
        let w = right - left;
        let h = bottom - top;
        if let Some(c) = fill {
            self.emit_fill_rgb(hwnd, left, top, w, h, c);
        }
        if let Some((c, pw)) = stroke {
            self.emit_frame_rgb(hwnd, left, top, w, h, c, pw);
        }
        self.touch_frame();
        true
    }

    pub fn gdi_ellipse(&mut self, hdc: u64, left: i32, top: i32, right: i32, bottom: i32) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        let hwnd = self.windows[slot].hwnd;
        let brush = self.windows[slot].dc.brush;
        let pen = self.windows[slot].dc.pen;
        let fill = self.brush_rgb(brush);
        let stroke = self.pen_info(pen);
        if fill.is_none() && stroke.is_none() {
            return true;
        }
        self.push_cmd(DisplayCmd::Ellipse {
            hwnd: hwnd as u32,
            x: to_i16(left),
            y: to_i16(top),
            w: size_u16(right - left),
            h: size_u16(bottom - top),
            fill: fill.unwrap_or(0),
            fill_ok: fill.is_some(),
            outline: stroke.map(|s| s.0).unwrap_or(0),
            outline_ok: stroke.is_some(),
            width: stroke.map(|s| s.1).unwrap_or(1).clamp(1, 16) as u8,
        });
        self.touch_frame();
        true
    }

    pub fn gdi_round_rect(
        &mut self,
        hdc: u64,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        ew: i32,
        eh: i32,
    ) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        let hwnd = self.windows[slot].hwnd;
        let brush = self.windows[slot].dc.brush;
        let pen = self.windows[slot].dc.pen;
        let fill = self.brush_rgb(brush);
        let stroke = self.pen_info(pen);
        if fill.is_none() && stroke.is_none() {
            return true;
        }
        let w = (right - left).max(0);
        let h = (bottom - top).max(0);
        let rx = (ew.abs() / 2).clamp(0, w / 2) as u16;
        let ry = (eh.abs() / 2).clamp(0, h / 2) as u16;
        self.push_cmd(DisplayCmd::RoundRect {
            hwnd: hwnd as u32,
            x: to_i16(left),
            y: to_i16(top),
            w: size_u16(w),
            h: size_u16(h),
            rx,
            ry,
            fill: fill.unwrap_or(0),
            fill_ok: fill.is_some(),
            outline: stroke.map(|s| s.0).unwrap_or(0),
            outline_ok: stroke.is_some(),
            width: stroke.map(|s| s.1).unwrap_or(1).clamp(1, 16) as u8,
        });
        self.touch_frame();
        true
    }

    pub fn gdi_set_cur(&mut self, hdc: u64, x: i32, y: i32) -> Option<(i32, i32)> {
        let dc = self.dc_slot_mut(hdc)?;
        let old = (dc.cur_x, dc.cur_y);
        dc.cur_x = x;
        dc.cur_y = y;
        Some(old)
    }

    pub fn gdi_line_to(&mut self, hdc: u64, x: i32, y: i32) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        let hwnd = self.windows[slot].hwnd;
        let pen = self.windows[slot].dc.pen;
        let (cx, cy) = (self.windows[slot].dc.cur_x, self.windows[slot].dc.cur_y);
        if let Some((rgb, pw)) = self.pen_info(pen) {
            self.emit_line_rgb(hwnd, cx, cy, x, y, rgb, pw);
        }
        if let Some(s) = self.window_mut(hwnd) {
            s.dc.cur_x = x;
            s.dc.cur_y = y;
        }
        self.touch_frame();
        true
    }

    pub fn gdi_set_pixel(&mut self, hdc: u64, x: i32, y: i32, colorref: u32) -> u32 {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return CLR_INVALID;
        };
        let hwnd = self.windows[slot].hwnd;
        self.emit_fill_rgb(hwnd, x, y, 1, 1, colorref_to_rgb(colorref));
        self.touch_frame();
        colorref
    }

    pub fn gdi_get_pixel(&self, hdc: u64, x: i32, y: i32) -> u32 {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return CLR_INVALID;
        };
        let w = &self.windows[slot];
        if x < 0 || y < 0 || x >= w.w || y >= w.h {
            return CLR_INVALID;
        }
        let hwnd = w.hwnd as u32;
        // Scan the display list backwards for an opaque fill covering the
        // pixel. This is sufficient for solid backgrounds/simple widgets.
        for i in (0..self.display_len).rev() {
            if let DisplayCmd::Fill { hwnd: h, x: fx, y: fy, w: fw, h: fh, color } = self.display[i] {
                if h == hwnd
                    && x >= fx as i32
                    && y >= fy as i32
                    && x < fx as i32 + fw as i32
                    && y < fy as i32 + fh as i32
                {
                    return rgb_to_colorref(color);
                }
            }
        }
        rgb_to_colorref(w.bg_rgb)
    }

    pub fn gdi_polyline(&mut self, hdc: u64, pts: &[(i32, i32)]) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        if pts.len() < 2 {
            return true;
        }
        let hwnd = self.windows[slot].hwnd;
        let pen = self.windows[slot].dc.pen;
        let Some((rgb, pw)) = self.pen_info(pen) else {
            return true;
        };
        for i in 1..pts.len() {
            let (a, b) = (pts[i - 1], pts[i]);
            self.emit_line_rgb(hwnd, a.0, a.1, b.0, b.1, rgb, pw);
        }
        self.touch_frame();
        true
    }

    pub fn gdi_polygon(&mut self, hdc: u64, pts: &[(i32, i32)]) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        if pts.len() < 2 {
            return true;
        }
        let hwnd = self.windows[slot].hwnd;
        let brush = self.windows[slot].dc.brush;
        let pen = self.windows[slot].dc.pen;
        let fill = self.brush_rgb(brush);
        let stroke = self.pen_info(pen);
        if let Some(rgb) = fill {
            let mut min_y = i32::MAX;
            let mut max_y = i32::MIN;
            for &(_, y) in pts {
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
            let w_win = self.windows[slot].w;
            let h_win = self.windows[slot].h;
            min_y = min_y.max(0);
            max_y = max_y.min(h_win - 1);
            let mut y = min_y;
            let mut xs = [0i32; MAX_POLY_POINTS];
            while y <= max_y {
                let mut count = 0usize;
                for i in 0..pts.len() {
                    let (x1, y1) = pts[i];
                    let (x2, y2) = pts[(i + 1) % pts.len()];
                    let crosses = (y1 <= y && y2 > y) || (y2 <= y && y1 > y);
                    if crosses && count < MAX_POLY_POINTS {
                        let dy = (y2 - y1) as i64;
                        if dy != 0 {
                            let num = (x2 - x1) as i64 * (y - y1) as i64;
                            let x = x1 + (num / dy) as i32;
                            xs[count] = x;
                            count += 1;
                        }
                    }
                }
                // Insertion sort.
                for a in 1..count {
                    let v = xs[a];
                    let mut b = a;
                    while b > 0 && xs[b - 1] > v {
                        xs[b] = xs[b - 1];
                        b -= 1;
                    }
                    xs[b] = v;
                }
                let mut i = 0;
                while i + 1 < count {
                    let mut xa = xs[i].clamp(0, w_win);
                    let mut xb = xs[i + 1].clamp(0, w_win);
                    if xb < xa {
                        core::mem::swap(&mut xa, &mut xb);
                    }
                    if xb > xa {
                        self.emit_fill_rgb(hwnd, xa, y, xb - xa, 1, rgb);
                    }
                    i += 2;
                }
                y += 1;
            }
        }
        if let Some((rgb, pw)) = stroke {
            for i in 0..pts.len() {
                let a = pts[i];
                let b = pts[(i + 1) % pts.len()];
                self.emit_line_rgb(hwnd, a.0, a.1, b.0, b.1, rgb, pw);
            }
        }
        self.touch_frame();
        true
    }

    pub fn gdi_pat_blt(&mut self, hdc: u64, x: i32, y: i32, w: i32, h: i32, rop: u32) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        if rop != 0x00F0_0021 {
            return false; // only PATCOPY is supported
        }
        let hwnd = self.windows[slot].hwnd;
        let brush = self.windows[slot].dc.brush;
        if let Some(rgb) = self.brush_rgb(brush) {
            self.emit_fill_rgb(hwnd, x, y, w, h, rgb);
            self.touch_frame();
            true
        } else {
            true
        }
    }

    pub fn gdi_text_out(&mut self, hdc: u64, x: i32, y: i32, units: &[u16]) -> bool {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return false;
        };
        let hwnd = self.windows[slot].hwnd;
        let dc = self.windows[slot].dc;
        let (px, bold) = self.font_info_handle(dc.font);
        let text_rgb = colorref_to_rgb(dc.text_color);
        let bg = if dc.bk_mode == TRANSPARENT {
            None
        } else {
            Some(colorref_to_rgb(dc.bk_color))
        };
        self.emit_text_line(hwnd, x, y, units, text_rgb, bg, px, bold);
        self.touch_frame();
        true
    }

    /// Emit `DrawTextW`/`DrawTextA` on the current DC; returns the text height.
    /// If `calc_only` is true nothing is drawn. The caller handles writing
    /// the updated RECT for DT_CALCRECT.
    pub fn gdi_draw_text(
        &mut self,
        hdc: u64,
        units: &[u16],
        rect: Rect,
        flags: u32,
        calc_only: bool,
    ) -> (i32, Rect) {
        let Some(slot) = self.slot_of_hdc(hdc) else {
            return (0, rect);
        };
        let hwnd = self.windows[slot].hwnd;
        let dc = self.windows[slot].dc;
        let (px, bold) = self.font_info_handle(dc.font);
        let cw = Self::char_width(px) + if bold { 1 } else { 0 };
        let lh = Self::line_height(px);
        let text_rgb = colorref_to_rgb(dc.text_color);
        let bg = if dc.bk_mode == TRANSPARENT {
            None
        } else {
            Some(colorref_to_rgb(dc.bk_color))
        };
        let single = flags & DT_SINGLELINE != 0;
        let wrap = !single && flags & DT_WORDBREAK != 0;
        let max_w = rect.width().max(1);

        // Build logical lines (split on CR/LF and optionally word-wrap).
        let mut lines: [[u16; 128]; 16] = [[0u16; 128]; 16];
        let mut lens = [0usize; 16];
        let mut nlines = 0usize;
        let mut widest = 0i32;
        let mut cur = [0u16; 128];
        let mut cur_len = 0usize;
        let push_line = |lines: &mut [[u16; 128]; 16],
                         lens: &mut [usize; 16],
                         nlines: &mut usize,
                         widest: &mut i32,
                         cur: &mut [u16; 128],
                         cur_len: &mut usize| {
            if *nlines < 16 {
                let n = (*cur_len).min(128);
                lines[*nlines][..n].copy_from_slice(&cur[..n]);
                lens[*nlines] = n;
                *widest = (*widest).max(n as i32 * cw);
                *nlines += 1;
            }
            *cur_len = 0;
        };
        let mut i = 0usize;
        while i < units.len() {
            let u = units[i];
            i += 1;
            if u == b'\r' as u16 {
                if i < units.len() && units[i] == b'\n' as u16 {
                    i += 1;
                }
                push_line(&mut lines, &mut lens, &mut nlines, &mut widest, &mut cur, &mut cur_len);
                continue;
            }
            if u == b'\n' as u16 {
                push_line(&mut lines, &mut lens, &mut nlines, &mut widest, &mut cur, &mut cur_len);
                continue;
            }
            if wrap && cur_len < 126 && (cur_len as i32 + 1) * cw > max_w {
                // Try to break at the last space in the current line.
                let mut break_at = cur_len;
                for k in (0..cur_len).rev() {
                    if cur[k] == b' ' as u16 {
                        break_at = k;
                        break;
                    }
                }
                if break_at == 0 || break_at == cur_len {
                    break_at = cur_len;
                } else {
                    // Keep trailing word by rotating it into the next line.
                    let tail_len = cur_len - break_at - 1;
                    let mut tail = [0u16; 128];
                    tail[..tail_len].copy_from_slice(&cur[break_at + 1..cur_len]);
                    cur_len = break_at;
                    push_line(&mut lines, &mut lens, &mut nlines, &mut widest, &mut cur, &mut cur_len);
                    cur[..tail_len].copy_from_slice(&tail[..tail_len]);
                    cur_len = tail_len;
                }
            }
            if cur_len < 127 {
                if wrap && cur_len + 1 > (max_w / cw.max(1)) as usize && cur_len == 0 {
                    // Extremely narrow rect: avoid infinite; drop into line.
                }
                cur[cur_len] = u;
                cur_len += 1;
            }
        }
        if cur_len > 0 || nlines == 0 {
            push_line(&mut lines, &mut lens, &mut nlines, &mut widest, &mut cur, &mut cur_len);
        }
        let text_h = (nlines as i32 * lh).max(1);
        let text_w = widest.max(1);
        let mut out_rect = rect;
        if flags & DT_CALCRECT != 0 {
            let bw = if single { text_w } else { text_w.min(max_w).max(1) };
            out_rect.right = out_rect.left + bw;
            out_rect.bottom = out_rect.top + text_h;
            return (text_h, out_rect);
        }
        if calc_only {
            return (text_h, out_rect);
        }
        let top_off = if flags & DT_VCENTER != 0 && single {
            ((rect.height() - lh) / 2).max(0)
        } else if flags & DT_BOTTOM != 0 && single {
            (rect.height() - lh).max(0)
        } else {
            0
        };
        for (li, &n) in lens.iter().enumerate().take(nlines) {
            let line_w = n as i32 * cw;
            let x = if flags & DT_CENTER != 0 {
                rect.left + (rect.width() - line_w) / 2
            } else if flags & DT_RIGHT != 0 {
                rect.right - line_w
            } else {
                rect.left
            };
            let y = rect.top + top_off + li as i32 * lh;
            if n > 0 {
                self.emit_text_line(hwnd, x, y, &lines[li][..n], text_rgb, bg, px, bold);
            }
        }
        self.touch_frame();
        (text_h, out_rect)
    }
}
