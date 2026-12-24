//! Lumen renderer for the browser widget. Painting is clipped to
//! `bounds ∩ dirty ∩ surface`.

use core::fmt::{self, Write as _};

use rustos_console::surface::Surface;
use rustos_console::text::Color;
use rustos_console::Rect;
use rustos_type::{draw_text_clipped, measure_text, Canvas, Face, Rgb};

const MONO_13: &Face = &rustos_type::MONO_13;
const MONO_SEMIBOLD_13: &Face = &rustos_type::MONO_SEMIBOLD_13;
const SANS_12: &Face = &rustos_type::SANS_12;
const SANS_14: &Face = &rustos_type::SANS_14;
const SANS_SEMIBOLD_12: &Face = &rustos_type::SANS_SEMIBOLD_12;
const SANS_SEMIBOLD_14: &Face = &rustos_type::SANS_SEMIBOLD_14;
const SANS_SEMIBOLD_16: &Face = &rustos_type::SANS_SEMIBOLD_16;
const SANS_SEMIBOLD_20: &Face = &rustos_type::SANS_SEMIBOLD_20;

use crate::geometry::{self, Geometry, ADVANCE, LINE_H};
use crate::html::STYLE_HR;
use crate::layout;
use crate::{Browser, DownloadState, LoadState};

const BG: Color = Color::from_hex(0xfcfdff);
const TOOLBAR_BG: Color = Color::from_hex(0xf4f8ff);
const LINE: Color = Color::from_hex(0xd7e2f3);
const HAIRLINE: Color = Color::from_hex(0xcfdcf0);
const TEXT: Color = Color::from_hex(0x1a2438);
const DIM: Color = Color::from_hex(0x596880);
const ACCENT: Color = Color::from_hex(0x4f7df5);
const ACCENT_STRONG: Color = Color::from_hex(0x3568ec);
const ACCENT_LIGHT: Color = Color::from_hex(0xe4edff);
const LINK: Color = Color::from_hex(0x1c4bc4);
const WHITE: Color = Color::from_hex(0xffffff);
const BUTTON_BG: Color = Color::from_hex(0xffffff);
const BUTTON_DISABLED: Color = Color::from_hex(0xeef3fb);
const DISABLED_TEXT: Color = Color::from_hex(0xa9b6cb);
const STATUS_BG: Color = Color::from_hex(0xf5f8ff);
const ERROR: Color = Color::from_hex(0xb3261e);
const SUCCESS: Color = Color::from_hex(0x1f8a5b);
const PANEL_BG: Color = Color::from_hex(0xffffff);
const ROW_BG: Color = Color::from_hex(0xf5f8ff);
const TRACK: Color = Color::from_hex(0xd7e2f3);

#[inline]
fn rgb(color: Color) -> Rgb {
    Rgb::new(color.r, color.g, color.b)
}

#[inline]
fn alpha_mul(a: u8, b: u8) -> u8 {
    ((a as u16 * b as u16 + 127) / 255) as u8
}

struct Painter<'s, 'a> {
    surface: &'s mut Surface<'a>,
    clip: Rect,
}

impl<'s, 'a> Painter<'s, 'a> {
    fn new(surface: &'s mut Surface<'a>, bounds: Rect, dirty: Rect) -> Self {
        let surface_rect = Rect::new(0, 0, surface.width(), surface.height());
        let clip = bounds.intersect(&dirty).intersect(&surface_rect);
        Self { surface, clip }
    }

    fn with_clip<R>(&mut self, clip: Rect, f: impl FnOnce(&mut Self) -> R) -> R {
        let old = self.clip;
        self.clip = old.intersect(&clip);
        let result = f(self);
        self.clip = old;
        result
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        if self.clip.is_empty() {
            return;
        }
        self.surface.fill_rect(rect.intersect(&self.clip), color);
    }

    fn fill_rect_alpha(&mut self, rect: Rect, color: Color, alpha: u8) {
        if alpha == 0 || self.clip.is_empty() {
            return;
        }
        let rect = rect.intersect(&self.clip);
        if rect.is_empty() {
            return;
        }
        if alpha == 255 {
            self.surface.fill_rect(rect, color);
        } else {
            self.surface.blend_rect(rect, color, alpha);
        }
    }

    fn hline(&mut self, x: usize, y: usize, w: usize, color: Color, alpha: u8) {
        self.fill_rect_alpha(Rect::new(x, y, w, 1), color, alpha);
    }

    fn pixel_alpha(&mut self, x: usize, y: usize, color: Color, alpha: u8) {
        if alpha == 0
            || x < self.clip.x
            || y < self.clip.y
            || x >= self.clip.right()
            || y >= self.clip.bottom()
            || x >= self.surface.width()
            || y >= self.surface.height()
        {
            return;
        }
        if alpha == 255 {
            self.surface.put_pixel(x, y, color);
        } else {
            self.surface.blend_pixel(x, y, color, alpha);
        }
    }

    fn fill_round_rect(&mut self, rect: Rect, radius: usize, color: Color, alpha: u8) {
        if rect.is_empty() || alpha == 0 || self.clip.is_empty() {
            return;
        }
        let clipped = rect.intersect(&self.clip);
        if clipped.is_empty() {
            return;
        }
        let radius = radius.min(rect.w.min(rect.h) / 2);
        if radius == 0 {
            self.fill_rect_alpha(rect, color, alpha);
            return;
        }
        for y in clipped.y..clipped.bottom() {
            for x in clipped.x..clipped.right() {
                let coverage = rrect_coverage(rect, radius, x, y);
                if coverage != 0 {
                    self.pixel_alpha(x, y, color, alpha_mul(alpha, coverage));
                }
            }
        }
    }

    fn text(&mut self, face: &Face, x: i32, y: i32, text: &str, color: Color, alpha: u8) -> i32 {
        let clip = (
            self.clip.x as i32,
            self.clip.y as i32,
            self.clip.w as i32,
            self.clip.h as i32,
        );
        draw_text_clipped(self, face, x, y, text, rgb(color), alpha, clip)
    }

    fn text_centered(
        &mut self,
        face: &Face,
        cx: i32,
        y: i32,
        text: &str,
        color: Color,
        alpha: u8,
        clip: Rect,
    ) {
        let x = cx - measure_text(face, text) / 2;
        self.with_clip(clip, |p| {
            p.text(face, x, y, text, color, alpha);
        });
    }
}

impl Canvas for Painter<'_, '_> {
    fn width(&self) -> i32 {
        self.surface.width() as i32
    }

    fn height(&self) -> i32 {
        self.surface.height() as i32
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8) {
        if x >= 0 && y >= 0 {
            self.pixel_alpha(
                x as usize,
                y as usize,
                Color::new(color.r, color.g, color.b),
                alpha,
            );
        }
    }
}

fn rrect_coverage(rect: Rect, radius: usize, x: usize, y: usize) -> u8 {
    if rect.is_empty() || x < rect.x || y < rect.y || x >= rect.right() || y >= rect.bottom() {
        return 0;
    }
    let radius = radius.min(rect.w.min(rect.h) / 2);
    if radius == 0 {
        return 255;
    }
    let left = x < rect.x + radius;
    let right = x >= rect.right() - radius;
    let top = y < rect.y + radius;
    let bottom = y >= rect.bottom() - radius;
    if !((left || right) && (top || bottom)) {
        return 255;
    }
    let cx = if left { rect.x + radius } else { rect.right() - radius };
    let cy = if top { rect.y + radius } else { rect.bottom() - radius };
    corner_coverage(x, y, cx, cy, radius)
}

fn corner_coverage(x: usize, y: usize, cx: usize, cy: usize, radius: usize) -> u8 {
    let dx = x.abs_diff(cx) - usize::from(x < cx);
    let dy = y.abs_diff(cy) - usize::from(y < cy);
    let rr = radius * radius;
    if dx * dx + dy * dy >= rr {
        return 0;
    }
    if (dx + 1).pow(2) + (dy + 1).pow(2) <= rr {
        return 255;
    }
    let mut hits = 0;
    for sy in 0..8 {
        let y2 = (dy * 16 + sy * 2 + 1).pow(2);
        for sx in 0..8 {
            hits += usize::from((dx * 16 + sx * 2 + 1).pow(2) + y2 <= rr * 256);
        }
    }
    ((hits * 255 + 32) / 64) as u8
}

struct Buf {
    bytes: [u8; 128],
    len: usize,
}

impl Buf {
    const fn new() -> Self {
        Self {
            bytes: [0; 128],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl fmt::Write for Buf {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for &byte in text.as_bytes() {
            if self.len == self.bytes.len() {
                return Err(fmt::Error);
            }
            self.bytes[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}

pub(crate) fn paint(browser: &Browser, surface: &mut Surface<'_>, bounds: Rect, dirty: Rect) {
    if bounds.is_empty() || dirty.is_empty() {
        return;
    }
    let mut p = Painter::new(surface, bounds, dirty);
    if p.clip.is_empty() {
        return;
    }
    let g = geometry::geometry(bounds);
    let visible = p.clip;
    p.fill_rect(bounds, BG);

    if !g.toolbar.is_empty() && visible.intersects(&g.toolbar) {
        p.with_clip(g.toolbar, |p| paint_toolbar(p, browser, g));
    }
    if !g.content.is_empty() && visible.intersects(&g.content) {
        p.with_clip(g.content, |p| paint_content(p, browser, g));
    }
    if !g.footer.is_empty() && visible.intersects(&g.footer) {
        p.with_clip(g.footer, |p| paint_footer(p, browser, g));
    }
}

fn paint_button(p: &mut Painter<'_, '_>, rect: Rect, label: &str, enabled: bool, active: bool) {
    if rect.is_empty() {
        return;
    }
    let bg = if active {
        ACCENT_LIGHT
    } else if enabled {
        BUTTON_BG
    } else {
        BUTTON_DISABLED
    };
    p.fill_round_rect(rect, 7, if active { ACCENT } else { HAIRLINE }, 255);
    if rect.w > 2 && rect.h > 2 {
        p.fill_round_rect(
            Rect::new(rect.x + 1, rect.y + 1, rect.w - 2, rect.h - 2),
            6,
            bg,
            255,
        );
    }
    let ty = rect.y as i32 + (rect.h as i32 - SANS_12.line_height as i32) / 2;
    let color = if active {
        ACCENT_STRONG
    } else if enabled {
        TEXT
    } else {
        DISABLED_TEXT
    };
    p.text_centered(SANS_12, rect.x as i32 + rect.w as i32 / 2, ty, label, color, 255, rect);
}

fn paint_toolbar(p: &mut Painter<'_, '_>, browser: &Browser, g: Geometry) {
    let tb = g.toolbar;
    p.fill_rect(tb, TOOLBAR_BG);
    p.hline(tb.x, tb.bottom().saturating_sub(1), tb.w, LINE, 220);

    paint_button(p, g.back, "<", browser.can_back(), false);
    paint_button(p, g.forward, ">", browser.can_forward(), false);
    let reload_label = if browser.is_loading() { "Stop" } else { "Reload" };
    let reload_label = if g.reload.w < 40 { "R" } else { reload_label };
    paint_button(
        p,
        g.reload,
        reload_label,
        browser.is_loading() || !browser.current_url().is_empty(),
        browser.is_loading(),
    );
    paint_button(
        p,
        g.go,
        "Go",
        !browser.address().is_empty(),
        false,
    );
    paint_button(
        p,
        g.download_btn,
        "Get",
        !browser.current_url().is_empty(),
        false,
    );
    paint_button(
        p,
        g.downloads_btn,
        "List",
        browser.downloads().len() > 0 || browser.downloads_open(),
        browser.downloads_open(),
    );

    let address = g.address;
    if address.is_empty() {
        return;
    }
    let focused = browser.is_editing_address();
    p.fill_round_rect(address, 7, if focused { ACCENT } else { HAIRLINE }, 255);
    if address.w > 2 && address.h > 2 {
        p.fill_round_rect(
            Rect::new(address.x + 1, address.y + 1, address.w - 2, address.h - 2),
            6,
            WHITE,
            255,
        );
    }
    let ty = address.y as i32 + (address.h as i32 - SANS_14.line_height as i32) / 2;
    let inner = Rect::new(address.x + 7, address.y, address.w.saturating_sub(14), address.h);
    if inner.w == 0 {
        return;
    }
    p.with_clip(inner, |p| {
        let text = browser.address();
        if focused {
            let cursor = browser.address_cursor().min(text.len());
            let cursor = if text.is_char_boundary(cursor) {
                cursor
            } else {
                text.len()
            };
            let prefix = &text[..cursor];
            let full_w = measure_text(SANS_14, text);
            let cursor_w = measure_text(SANS_14, prefix);
            let x = inner.x as i32;
            let shift = (cursor_w - (inner.w as i32 - 8)).max(0);
            if browser.address_select_all() && !text.is_empty() {
                let sw = full_w.max(0) as usize;
                p.fill_rect(
                    Rect::new(x as usize + 1, address.y + 4, sw.min(inner.w), address.h.saturating_sub(8)),
                    ACCENT_LIGHT,
                );
            }
            p.text(SANS_14, x - shift, ty, text, TEXT, 255);
            let caret_x = x - shift + cursor_w;
            if caret_x >= inner.x as i32 && caret_x < inner.right() as i32 {
                p.fill_rect(
                    Rect::new(caret_x as usize, address.y + 5, 1, address.h.saturating_sub(10)),
                    ACCENT,
                );
            }
        } else if text.is_empty() {
            p.text(
                SANS_14,
                inner.x as i32,
                ty,
                "Enter address (Ctrl+L)",
                DIM,
                255,
            );
        } else {
            let tw = measure_text(SANS_14, text);
            let x = (inner.x as i32).min(inner.right() as i32 - 2 - tw);
            p.text(SANS_14, x, ty, text, TEXT, 255);
        }
    });
}

pub(crate) struct PageMetrics {
    pub top_row: usize,
    pub total_rows: usize,
    pub visible_rows: usize,
    pub top_byte: usize,
}

pub(crate) fn page_metrics(browser: &Browser, g: Geometry) -> PageMetrics {
    let text = browser.page_text();
    let cols = g.cols;
    let total_rows = browser.cached_total_rows(cols);
    let max_top = total_rows.saturating_sub(g.visible_rows);
    let top_row = browser.scroll_top_row().min(max_top);
    let top_byte = if browser.layout_valid_for(cols) && top_row == browser.scroll_top_row() {
        browser.cached_top_byte(cols)
    } else {
        layout::row_start_byte(text, cols, top_row)
    };
    PageMetrics {
        top_row,
        total_rows,
        visible_rows: g.visible_rows.min(total_rows),
        top_byte,
    }
}

fn paint_content(p: &mut Painter<'_, '_>, browser: &Browser, g: Geometry) {
    p.fill_rect(g.content, BG);
    let state = browser.state();
    let has_text = !browser.page_text().is_empty();

    if state == LoadState::Failed {
        paint_error_page(p, browser, g);
    } else if state == LoadState::Idle {
        paint_message_page(
            p,
            g,
            "RustOS Browser",
            "Click the address bar or press Ctrl+L",
            "Type a URL (example.com or https://...) and press Enter",
        );
    } else if !has_text && state == LoadState::Connecting {
        paint_message_page(p, g, "Connecting...", browser.current_url(), "Press Stop to cancel");
    } else if !has_text && state == LoadState::Receiving {
        paint_message_page(p, g, "Loading...", browser.current_url(), "Press Stop to cancel");
    } else if !has_text && state == LoadState::Cancelled {
        paint_message_page(
            p,
            g,
            "Loading cancelled",
            browser.current_url(),
            "Press Reload or Enter to try again",
        );
    } else if !has_text && state == LoadState::Ready {
        paint_message_page(
            p,
            g,
            "No readable text",
            browser.current_url(),
            "The response contained no HTML/text body",
        );
    } else {
        paint_page_text(p, browser, g);
    }

    if browser.downloads_open() && !browser.downloads().is_empty() {
        paint_downloads_panel(p, browser, g);
    }
}

fn paint_message_page(
    p: &mut Painter<'_, '_>,
    g: Geometry,
    title: &str,
    detail: &str,
    hint: &str,
) {
    let clip = g.page;
    if clip.is_empty() {
        return;
    }
    let cx = clip.x as i32 + clip.w as i32 / 2;
    let top = clip.y as i32 + (clip.h as i32 / 2).saturating_sub(48).max(8);
    let title_y = top;
    let detail_y = title_y + SANS_SEMIBOLD_16.line_height as i32 + 10;
    let hint_y = detail_y + SANS_14.line_height as i32 + 8;
    p.text_centered(SANS_SEMIBOLD_16, cx, title_y, title, TEXT, 255, clip);
    p.text_centered(SANS_14, cx, detail_y, detail, DIM, 255, clip);
    p.text_centered(SANS_14, cx, hint_y, hint, DIM, 200, clip);
}

fn paint_error_page(p: &mut Painter<'_, '_>, browser: &Browser, g: Geometry) {
    let clip = g.page;
    if clip.is_empty() {
        return;
    }
    let mut title = Buf::new();
    match browser.error_kind() {
        Some(kind @ crate::BrowserErrorKind::HttpStatus(_)) => {
            let _ = write!(title, "{}", kind.label());
            if let crate::BrowserErrorKind::HttpStatus(code) = kind {
                let _ = write!(title, " {}", code);
            }
        }
        Some(kind) => {
            let _ = write!(title, "{}", kind.label());
        }
        None => {
            let _ = write!(title, "Request failed");
        }
    }
    let inner = Rect::new(
        clip.x.saturating_add(4),
        clip.y,
        clip.w.saturating_sub(8),
        clip.h,
    );
    if inner.is_empty() {
        return;
    }
    let cx = inner.x as i32 + inner.w as i32 / 2;
    let top = inner.y as i32 + (inner.h as i32 / 3).saturating_sub(32).max(6);
    p.text_centered(SANS_SEMIBOLD_16, cx, top, title.as_str(), ERROR, 255, inner);
    let detail = browser.error_detail();
    if !detail.is_empty() {
        p.text_centered(
            SANS_14,
            cx,
            top + SANS_SEMIBOLD_16.line_height as i32 + 10,
            detail,
            DIM,
            255,
            inner,
        );
    }
    let url = browser.current_url();
    if !url.is_empty() {
        p.text_centered(
            SANS_12,
            cx,
            top + SANS_SEMIBOLD_16.line_height as i32 + 34,
            url,
            DIM,
            220,
            inner,
        );
    }
    let retry = geometry::retry_button(g);
    paint_button(p, retry, "Retry", true, false);
}

fn paint_page_text(p: &mut Painter<'_, '_>, browser: &Browser, g: Geometry) {
    let text = browser.page_text();
    let doc = browser.document();
    let metrics = page_metrics(browser, g);
    let cols = g.cols;
    let x0 = g.page.x as i32;
    // A tiny dirty rectangle (caret, cursor blink, one text row) only needs
    // the visual rows it intersects. The top byte comes from the layout cache;
    // skipping the first few rows does not rescan the whole page.
    let text_dirty = p.clip.x < g.page.right()
        && p.clip.right() > g.page.x
        && p.clip.y < g.page.bottom()
        && p.clip.bottom() > g.page.y;
    let first_row = if !text_dirty {
        0
    } else if p.clip.y > g.page.y {
        ((p.clip.y - g.page.y) / LINE_H).min(metrics.visible_rows)
    } else {
        0
    };
    let last_row = if !text_dirty {
        0
    } else {
        let bottom = p.clip.bottom().min(g.page.bottom());
        if bottom <= g.page.y {
            0
        } else {
            ((bottom - g.page.y + LINE_H - 1) / LINE_H).min(metrics.visible_rows)
        }
    };
    let mut start = metrics.top_byte;
    let mut visible = 0usize;
    while visible < first_row && start < text.len() {
        let Some(row) = layout::next_row(text, cols, start) else {
            break;
        };
        if row.next <= start {
            break;
        }
        start = row.next;
        visible += 1;
    }
    while visible < last_row && start < text.len() {
        let Some(row) = layout::next_row(text, cols, start) else {
            break;
        };
        let line_top = g.page.y + visible * LINE_H;
        if row.end > row.start {
            let mut heading_level = 0u8;
            let mut is_rule = false;
            for style in doc.styles() {
                let ss = style.start as usize;
                let se = style.end as usize;
                if ss < row.end && se > row.start {
                    if style.flags & STYLE_HR != 0 {
                        is_rule = true;
                    } else {
                        let level = style.flags & 0x0f;
                        if level > heading_level && level <= 6 {
                            heading_level = level;
                        }
                    }
                }
            }
            if is_rule {
                let y = line_top + LINE_H / 2;
                p.hline(
                    g.page.x.saturating_add(8),
                    y,
                    g.page.w.saturating_sub(16),
                    DIM,
                    190,
                );
            } else {
                let face: &Face = match heading_level {
                    1 => SANS_SEMIBOLD_20,
                    2 => SANS_SEMIBOLD_16,
                    3 => SANS_SEMIBOLD_14,
                    4..=6 => MONO_SEMIBOLD_13,
                    _ => MONO_13,
                };
                let ty = line_top as i32
                    + (LINE_H.saturating_sub(face.line_height as usize) / 2) as i32;
                // Collect link/style boundaries within this visual row.
                // Every link (MAX_LINKS=48) and style span (MAX_STYLE_SPANS=96)
                // may contribute two boundaries to one visual row. Keeping a
                // full-capacity table prevents later links in dense rows from
                // losing their color and underline.
                let mut bounds = [0usize; 320];
                let mut count = 2usize;
                bounds[0] = row.start;
                bounds[1] = row.end;
                let mut add = |value: usize| {
                    if count < bounds.len() && value > row.start && value < row.end {
                        let mut i = 0;
                        while i < count && bounds[i] != value {
                            i += 1;
                        }
                        if i == count {
                            bounds[count] = value;
                            count += 1;
                        }
                    }
                };
                for link in doc.links() {
                    let ls = link.text_start as usize;
                    let le = link.text_end as usize;
                    if ls < row.end && le > row.start {
                        add(ls.max(row.start));
                        add(le.min(row.end));
                    }
                }
                for style in doc.styles() {
                    let ss = style.start as usize;
                    let se = style.end as usize;
                    if ss < row.end && se > row.start {
                        add(ss.max(row.start));
                        add(se.min(row.end));
                    }
                }
                bounds[..count].sort_unstable();
                for pair in bounds[..count].windows(2) {
                    let a = pair[0];
                    let b = pair[1];
                    if a >= b {
                        continue;
                    }
                    let Some(segment) = text.get(a..b) else {
                        continue;
                    };
                    let x = if heading_level > 0 {
                        x0 + measure_text(face, text.get(row.start..a).unwrap_or(""))
                    } else {
                        let prefix_chars = text[row.start..a].chars().count();
                        x0 + (prefix_chars as i32) * ADVANCE
                    };
                    let link = doc.links().iter().find(|link| {
                        a >= link.text_start as usize && a < link.text_end as usize
                    });
                    let color = if link.is_some() { LINK } else { TEXT };
                    let advance = p.text(face, x, ty, segment, color, 255);
                    if link.is_some() && advance > x {
                        p.hline(
                            x.max(0) as usize,
                            (ty + face.line_height as i32 + 1).max(0) as usize,
                            (advance - x) as usize,
                            LINK,
                            210,
                        );
                    }
                }
            }
        }
        if row.next <= start {
            break;
        }
        start = row.next;
        visible += 1;
    }
    // Scrollbar.
    if !g.scrollbar.is_empty()
        && p.clip.intersects(&g.scrollbar)
        && metrics.total_rows > g.visible_rows
        && g.visible_rows > 0
    {
        p.fill_round_rect(g.scrollbar, 3, TRACK, 170);
        let track_h = g.scrollbar.h;
        let thumb_h = (track_h * g.visible_rows / metrics.total_rows)
            .max(18.min(track_h))
            .min(track_h);
        let max_top = metrics.total_rows.saturating_sub(g.visible_rows);
        let offset = if max_top == 0 {
            0
        } else {
            (track_h - thumb_h) * metrics.top_row / max_top
        };
        p.fill_round_rect(
            Rect::new(g.scrollbar.x, g.scrollbar.y + offset, g.scrollbar.w, thumb_h),
            3,
            ACCENT,
            220,
        );
    }
}

fn paint_downloads_panel(p: &mut Painter<'_, '_>, browser: &Browser, g: Geometry) {
    let downloads = browser.downloads();
    let panel = geometry::downloads_panel(g, downloads.len());
    if panel.is_empty() {
        return;
    }
    if !p.clip.intersects(&panel) {
        return;
    }
    p.fill_round_rect(panel, 10, LINE, 180);
    if panel.w > 2 && panel.h > 2 {
        p.fill_round_rect(
            Rect::new(panel.x + 1, panel.y + 1, panel.w - 2, panel.h - 2),
            9,
            PANEL_BG,
            255,
        );
    }
    let mut header = Buf::new();
    let _ = write!(header, "Downloads ({})", downloads.len());
    p.with_clip(
        Rect::new(panel.x + 10, panel.y, panel.w.saturating_sub(20), 28),
        |p| {
            p.text(
                SANS_SEMIBOLD_12,
                panel.x as i32 + 10,
                panel.y as i32 + 8,
                header.as_str(),
                TEXT,
                255,
            );
        },
    );
    for (index, info) in downloads.iter().enumerate() {
        let row = geometry::downloads_row(panel, index);
        if row.y >= panel.bottom() {
            break;
        }
        p.fill_round_rect(row, 6, ROW_BG, 255);
        let action = geometry::downloads_action_button(row);
        let text_clip = Rect::new(
            row.x + 8,
            row.y,
            row.w.saturating_sub(action.w.saturating_add(16)),
            row.h,
        );
        p.with_clip(text_clip, |p| {
            p.text(
                SANS_14,
                row.x as i32 + 8,
                row.y as i32 + 3,
                info.name.as_str(),
                TEXT,
                255,
            );
            let mut status = Buf::new();
            let color = match info.state {
                DownloadState::Active => {
                    if let Some(total) = info.total.filter(|&t| t > 0) {
                        let percent = (info.received.saturating_mul(100) / total).min(100);
                        let _ = write!(status, "Downloading... {}%", percent);
                    } else {
                        let _ = write!(status, "Downloading... {} bytes", info.received);
                    }
                    ACCENT_STRONG
                }
                DownloadState::Saved => {
                    if info.saved_path.is_empty() {
                        let _ = write!(status, "Saved to Downloads");
                    } else {
                        let _ = write!(status, "Saved: {}", info.saved_path.as_str());
                    }
                    SUCCESS
                }
                DownloadState::Cancelled => {
                    let _ = write!(status, "Cancelled");
                    DIM
                }
                DownloadState::Failed => {
                    if info.error.is_empty() {
                        let _ = write!(status, "Failed");
                    } else {
                        let _ = write!(status, "Failed: {}", info.error.as_str());
                    }
                    ERROR
                }
            };
            p.text(
                SANS_12,
                row.x as i32 + 8,
                row.y as i32 + 21,
                status.as_str(),
                color,
                255,
            );
        });
        match info.state {
            DownloadState::Active => paint_button(p, action, "Stop", true, false),
            DownloadState::Saved => paint_button(p, action, "Open", true, false),
            DownloadState::Cancelled | DownloadState::Failed => {
                paint_button(p, action, "-", false, false);
            }
        }
        if info.state == DownloadState::Active && info.total.is_some_and(|t| t > 0) {
            let total = info.total.unwrap_or(1).max(1);
            let fraction = (info.received.min(total) * row.w as u64 / total) as usize;
            p.fill_rect(
                Rect::new(row.x, row.bottom().saturating_sub(2), fraction, 2),
                ACCENT,
            );
        }
    }
}

fn paint_footer(p: &mut Painter<'_, '_>, browser: &Browser, g: Geometry) {
    let f = g.footer;
    p.fill_rect(f, STATUS_BG);
    p.hline(f.x, f.y, f.w, LINE, 180);
    if f.h < 12 || f.w < 8 {
        return;
    }
    let ty = f.y as i32 + (f.h as i32 - SANS_12.line_height as i32) / 2;
    let status = browser.status_line();
    let inner = Rect::new(f.x + 8, f.y, f.w.saturating_sub(16), f.h);
    if inner.is_empty() {
        return;
    }
    p.with_clip(inner, |p| {
        p.text(
            SANS_12,
            inner.x as i32,
            ty,
            status.as_str(),
            if browser.state() == LoadState::Failed {
                ERROR
            } else {
                DIM
            },
            255,
        );
        let metrics = page_metrics(browser, g);
        if metrics.total_rows > 0 && g.footer.w >= 300 {
            let mut right = Buf::new();
            let _ = write!(
                right,
                "Rows {}-{} of {}",
                metrics.top_row + 1,
                metrics.top_row + metrics.visible_rows,
                metrics.total_rows
            );
            let rw = measure_text(SANS_12, right.as_str());
            p.text(
                SANS_12,
                inner.right() as i32 - rw,
                ty,
                right.as_str(),
                DIM,
                220,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustos_console::gop::PixelLayout;

    #[test]
    fn paint_smoke_all_states_clips_outside_bounds() {
        let bounds = Rect::new(10, 8, 520, 340);
        let w = 560;
        let h = 380;
        let sentinel = Color::from_hex(0x223344);
        let mut memory = vec![0u8; w * h * 4];
        let mut surface = unsafe {
            Surface::new(&mut memory, w, h, w * 4, PixelLayout::Bgrx32)
        };
        let browser = Browser::new();
        surface.fill(sentinel);
        browser.paint(&mut surface, bounds, bounds);
        for y in 0..h {
            for x in 0..w {
                let inside = x >= bounds.x
                    && x < bounds.right()
                    && y >= bounds.y
                    && y < bounds.bottom();
                if !inside {
                    assert_eq!(surface.read_color(x, y).unwrap(), sentinel);
                }
            }
        }
        assert!(surface.read_color(bounds.x + 5, bounds.y + 5).is_some());
    }
}
