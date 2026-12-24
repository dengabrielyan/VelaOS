//! Light Lumen renderer for [`crate::Viewer`].
//!
//! Palette and typography mirror the light half of `gui/src/theme.rs` and
//! `gui/src/paint.rs` (File Manager, search pills and rounded controls).
//! Painting is strictly clipped to `bounds ∩ dirty ∩ surface`.

use core::fmt::{self, Write as _};

use rustos_console::surface::Surface;
use rustos_console::text::Color;
use rustos_console::Rect;
use rustos_type::{draw_text_clipped, Canvas, Face, Rgb};

use crate::layout::{
    binary_bytes_per_row, measure_px, rgb, Metrics, LINE_HEIGHT, MONO, MONO_ADVANCE, SANS_12,
    SANS_14, SANS12_LINE_HEIGHT, SANS14_LINE_HEIGHT, SANS_SEMIBOLD_12, SANS_SEMIBOLD_14,
    SANS_SEMIBOLD_16,
};
use crate::{LimitReason, Viewer, ViewerMode, MAX_FILE_BYTES};

// Lumen light palette copied from gui/src/theme.rs and gui/src/paint.rs.
const WINDOW_CLIENT: Color = Color::from_hex(0xfcfdff);
const FM_HEADER_BG: Color = Color::from_hex(0xf4f8ff);
const FM_SIDEBAR_BG: Color = Color::from_hex(0xf5f8ff);
const FM_LINE: Color = Color::from_hex(0xd7e2f3);
const TEXT: Color = Color::from_hex(0x1a2438);
const DIM_TEXT: Color = Color::from_hex(0x596880);
const ACCENT: Color = Color::from_hex(0x4f7df5);
const ACCENT_STRONG: Color = Color::from_hex(0x3568ec);
const ACCENT_LIGHT: Color = Color::from_hex(0xe4edff);
const FM_FILE: Color = Color::from_hex(0x55729a);
const FM_SELECTED_TEXT: Color = Color::from_hex(0x1c4bc4);
const HAIRLINE: Color = Color::from_hex(0xcfdcf0);
const WHITE: Color = Color::from_hex(0xffffff);
const SEARCH_TEXT: Color = Color::from_hex(0x5c6d87);
const SEARCH_ICON: Color = Color::from_hex(0x4d6a9d);
const SEARCH_CARET: Color = ACCENT;
const MATCH_BG: Color = Color::from_hex(0xffefb0);
const MATCH_ACTIVE_BG: Color = Color::from_hex(0xffd166);

const MAX_ICON_SIZE: usize = 16;

#[inline]
fn alpha_mul(a: u8, b: u8) -> u8 {
    ((a as u16 * b as u16 + 127) / 255) as u8
}

#[inline]
fn face_width(face: &Face, text: &str) -> i32 {
    rustos_type::measure_text(face, text)
}

/// Clipped raster context over a [`Surface`]. Every primitive intersects the
/// caller's dirty clip first, so no paint path can leak outside it.
pub(crate) struct Painter<'s, 'a> {
    surface: &'s mut Surface<'a>,
    clip: Rect,
}

impl<'s, 'a> Painter<'s, 'a> {
    pub fn new(surface: &'s mut Surface<'a>, bounds: Rect, dirty: Rect) -> Self {
        let surface_rect = Rect::new(0, 0, surface.width(), surface.height());
        let clip = bounds.intersect(&dirty).intersect(&surface_rect);
        Self { surface, clip }
    }

    pub fn clip(&self) -> Rect {
        self.clip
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

    fn vline(&mut self, x: usize, y: usize, h: usize, color: Color, alpha: u8) {
        self.fill_rect_alpha(Rect::new(x, y, 1, h), color, alpha);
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

    fn stroke_round_rect(&mut self, rect: Rect, radius: usize, color: Color, alpha: u8) {
        if rect.is_empty() || alpha == 0 || self.clip.is_empty() {
            return;
        }
        let clipped = rect.intersect(&self.clip);
        if clipped.is_empty() {
            return;
        }
        let radius = radius.min(rect.w.min(rect.h) / 2);
        let inner = if rect.w > 2 && rect.h > 2 {
            Some(Rect::new(rect.x + 1, rect.y + 1, rect.w - 2, rect.h - 2))
        } else {
            None
        };
        let inner_radius = radius.saturating_sub(1);
        for y in clipped.y..clipped.bottom() {
            for x in clipped.x..clipped.right() {
                let outer = rrect_coverage(rect, radius, x, y);
                if outer == 0 {
                    continue;
                }
                let inside = inner
                    .map(|inner| rrect_coverage(inner, inner_radius, x, y))
                    .unwrap_or(0);
                if outer > inside {
                    self.pixel_alpha(x, y, color, alpha_mul(alpha, outer - inside));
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
        let x = cx - face_width(face, text) / 2;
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

#[inline]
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
    let cx = if left {
        rect.x + radius
    } else {
        rect.right() - radius
    };
    let cy = if top {
        rect.y + radius
    } else {
        rect.bottom() - radius
    };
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

#[derive(Clone, Copy)]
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

/// Paint the complete viewer through `dirty`, clipped to `bounds`.
pub(crate) fn paint(viewer: &Viewer, surface: &mut Surface<'_>, bounds: Rect, dirty: Rect) {
    if bounds.is_empty() || dirty.is_empty() {
        return;
    }
    let mut p = Painter::new(surface, bounds, dirty);
    let visible = p.clip();
    if visible.is_empty() {
        return;
    }
    let metrics = Metrics::new(bounds, viewer.mode(), viewer.line_count());
    let query_len = viewer.query().len();

    p.fill_rect(bounds, WINDOW_CLIENT);
    let toolbar = Rect::new(bounds.x, bounds.y, bounds.w, metrics.toolbar_h);
    if !toolbar.is_empty() && visible.intersects(&toolbar) {
        paint_toolbar(&mut p, viewer, bounds, metrics);
    }

    match viewer.mode() {
        ViewerMode::Empty => {
            let area = Rect::new(
                metrics.body.x,
                metrics.body.y,
                metrics.body.w,
                metrics.body.h.saturating_sub(metrics.footer_h),
            );
            if visible.intersects(&area) {
                paint_message(
                    &mut p,
                    metrics,
                    "Empty file",
                    "This file contains no bytes.",
                    None,
                );
            }
        }
        ViewerMode::Limit => {
            let area = Rect::new(
                metrics.body.x,
                metrics.body.y,
                metrics.body.w,
                metrics.body.h.saturating_sub(metrics.footer_h),
            );
            if visible.intersects(&area) {
                let mut detail = Buf::new();
                match viewer.limit_reason() {
                    Some(LimitReason::NormalizedTooLarge) => {
                        let _ = write!(
                            detail,
                            "{} source bytes expand past the {} byte preview limit.",
                            viewer.total_bytes(),
                            MAX_FILE_BYTES
                        );
                    }
                    _ => {
                        let _ = write!(
                            detail,
                            "{} bytes · preview limit {} bytes.",
                            viewer.total_bytes(),
                            MAX_FILE_BYTES
                        );
                    }
                }
                paint_message(
                    &mut p,
                    metrics,
                    "File is too large to preview",
                    detail.as_str(),
                    Some("Choose a file below the preview limit."),
                );
            }
        }
        ViewerMode::Text => {
            paint_text_body(&mut p, viewer, metrics);
            if !metrics.scrollbar.is_empty() && visible.intersects(&metrics.scrollbar) {
                paint_scrollbar(&mut p, viewer, metrics);
            }
        }
        ViewerMode::Binary => {
            paint_binary_body(&mut p, viewer, metrics, query_len);
            if !metrics.scrollbar.is_empty() && visible.intersects(&metrics.scrollbar) {
                paint_scrollbar(&mut p, viewer, metrics);
            }
        }
    }

    if metrics.footer_h > 0
        && !metrics.footer.is_empty()
        && visible.intersects(&metrics.footer)
    {
        paint_footer(&mut p, viewer, metrics);
    }
}

fn paint_toolbar(p: &mut Painter<'_, '_>, viewer: &Viewer, bounds: Rect, metrics: Metrics) {
    if metrics.toolbar_h == 0 {
        return;
    }
    let toolbar = Rect::new(bounds.x, bounds.y, bounds.w, metrics.toolbar_h);
    let visible = p.clip();
    if !visible.intersects(&toolbar) {
        return;
    }
    p.fill_rect(toolbar, FM_HEADER_BG);
    p.hline(
        toolbar.x,
        toolbar.bottom().saturating_sub(1),
        toolbar.w,
        FM_LINE,
        200,
    );

    let search = viewer.search_rect(bounds);
    let left_clip = Rect::new(
        toolbar.x,
        toolbar.y,
        if search.is_empty() {
            toolbar.w
        } else {
            search.x.saturating_sub(toolbar.x).saturating_sub(6)
        },
        toolbar.h,
    );
    if left_clip.w > 0 && toolbar.h >= 18 && visible.intersects(&left_clip) {
        let center_y = toolbar.y as i32 + (toolbar.h as i32 - SANS14_LINE_HEIGHT) / 2;
        p.with_clip(left_clip, |p| {
            let ix = toolbar.x.saturating_add(12);
            let iy = toolbar.y + (toolbar.h.saturating_sub(MAX_ICON_SIZE)) / 2;
            paint_document_icon(p, ix, iy, MAX_ICON_SIZE, FM_FILE);
            let tx = ix as i32 + MAX_ICON_SIZE as i32 + 7;
            let title_color = if matches!(viewer.mode(), ViewerMode::Text | ViewerMode::Binary) {
                TEXT
            } else {
                DIM_TEXT
            };
            let title = mode_title(viewer.mode());
            let end = p.text(SANS_SEMIBOLD_14, tx, center_y, title, title_color, 255);

            let badge = match viewer.mode() {
                ViewerMode::Text => Some("UTF-8"),
                ViewerMode::Binary => Some("HEX + ASCII"),
                _ => None,
            };
            if let Some(badge) = badge {
                let bw = face_width(SANS_SEMIBOLD_12, badge) + 14;
                let badge_rect = Rect::new(
                    end as usize + 9,
                    toolbar.y + (toolbar.h.saturating_sub(20)) / 2,
                    bw.max(0) as usize,
                    20,
                );
                if badge_rect.right() <= left_clip.right() {
                    p.fill_round_rect(badge_rect, 7, ACCENT_LIGHT, 255);
                    let by = badge_rect.y as i32
                        + (badge_rect.h as i32 - SANS12_LINE_HEIGHT) / 2;
                    p.text(
                        SANS_SEMIBOLD_12,
                        badge_rect.x as i32 + 7,
                        by,
                        badge,
                        ACCENT_STRONG,
                        255,
                    );
                }
            }
        });
    }

    if !search.is_empty() && visible.intersects(&search) {
        paint_search_field(p, viewer, search);
    }
}

fn mode_title(mode: ViewerMode) -> &'static str {
    match mode {
        ViewerMode::Empty => "Empty file",
        ViewerMode::Text => "Text file",
        ViewerMode::Binary => "Binary file",
        ViewerMode::Limit => "Preview limit",
    }
}

fn paint_document_icon(p: &mut Painter<'_, '_>, x: usize, y: usize, size: usize, color: Color) {
    let size = size.min(24);
    if size < 8 {
        return;
    }
    let icon = Rect::new(x + size / 8, y, size - size / 4, size);
    p.fill_round_rect(icon, 3, color, 255);
    let line_x = icon.x + size / 4;
    let line_w = icon.w.saturating_sub(size / 2);
    for i in 0..3 {
        let ly = icon.y + (size / 3) + i * (size / 8).max(2);
        if ly + 1 < icon.bottom() {
            p.hline(line_x, ly, line_w.saturating_sub(i * 2), WHITE, 220);
        }
    }
}

fn paint_search_icon(p: &mut Painter<'_, '_>, x: usize, y: usize, color: Color) {
    for py in 0..8usize {
        for px in 0..8usize {
            let d = px.abs_diff(3).pow(2) + py.abs_diff(3).pow(2);
            if (5..=13).contains(&d) && px <= 6 && py <= 6 {
                p.pixel_alpha(x + px, y + py, color, 255);
            }
        }
    }
    for i in 0..4 {
        p.pixel_alpha(x + 7 + i, y + 7 + i, color, 255);
        p.pixel_alpha(x + 8 + i, y + 7 + i, color, 255);
    }
}

fn paint_search_field(p: &mut Painter<'_, '_>, viewer: &Viewer, rect: Rect) {
    if rect.is_empty() {
        return;
    }
    let active = viewer.search_active()
        && matches!(viewer.mode(), ViewerMode::Text | ViewerMode::Binary);
    p.fill_round_rect(rect, 8, WHITE, 255);
    p.stroke_round_rect(
        rect,
        8,
        if active { ACCENT } else { HAIRLINE },
        255,
    );
    let iy = rect.y + rect.h.saturating_sub(11) / 2;
    paint_search_icon(
        p,
        rect.x.saturating_add(9),
        iy,
        if active { ACCENT } else { SEARCH_ICON },
    );

    let query = viewer.query();
    let ordinal = viewer.current_match_ordinal();
    let counter = if query.is_empty() {
        Buf::new()
    } else {
        let mut buf = Buf::new();
        if let Some(index) = ordinal {
            let _ = write!(buf, "{}/{}", index, viewer.match_count());
        } else {
            let _ = write!(buf, "0/{}", viewer.match_count());
        }
        buf
    };
    let counter_w = if counter.as_str().is_empty() {
        0
    } else {
        face_width(SANS_SEMIBOLD_12, counter.as_str()).max(0) as usize + 12
    };
    let input_right = rect
        .right()
        .saturating_sub(8)
        .saturating_sub(counter_w)
        .max(rect.x + 29);
    let input = Rect::new(
        rect.x.saturating_add(29),
        rect.y,
        input_right.saturating_sub(rect.x.saturating_add(29)),
        rect.h,
    );
    let ty = rect.y as i32 + (rect.h as i32 - SANS14_LINE_HEIGHT) / 2;
    p.with_clip(input, |p| {
        if query.is_empty() {
            p.text(
                SANS_14,
                input.x as i32 + 1,
                ty,
                "Find in file",
                SEARCH_TEXT,
                255,
            );
        } else {
            let qw = face_width(SANS_14, query);
            let x = (input.x as i32).min(input.right() as i32 - 2 - qw);
            let end = p.text(SANS_14, x, ty, query, TEXT, 255);
            if active {
                let caret_x = end.max(0) as usize;
                if caret_x >= input.x && caret_x < input.right() {
                    p.fill_rect(
                        Rect::new(caret_x, rect.y + 6, 1, 16),
                        SEARCH_CARET,
                    );
                }
            }
        }
    });

    if !counter.as_str().is_empty() {
        let cy = rect.y as i32 + (rect.h as i32 - SANS12_LINE_HEIGHT) / 2;
        let x = rect.right() as i32 - face_width(SANS_SEMIBOLD_12, counter.as_str()) - 9;
        p.text(
            SANS_SEMIBOLD_12,
            x,
            cy,
            counter.as_str(),
            if ordinal.is_some() {
                ACCENT_STRONG
            } else {
                DIM_TEXT
            },
            255,
        );
    }
}

fn paint_message(
    p: &mut Painter<'_, '_>,
    metrics: Metrics,
    title: &str,
    detail: &str,
    extra: Option<&str>,
) {
    let body = metrics.body;
    if body.is_empty() {
        return;
    }
    let cx = body.x as i32 + body.w as i32 / 2;
    let area_h = body.h.saturating_sub(metrics.footer_h);
    let title_h = SANS_SEMIBOLD_16.line_height as i32;
    let detail_h = SANS_14.line_height as i32;
    let total_h = 46 + 10 + 1 + 12 + title_h + 8 + detail_h + if extra.is_some() { 4 + detail_h } else { 0 };
    let top = body.y as i32 + (area_h as i32 - total_h as i32).max(0) / 2;
    let clip = Rect::new(body.x, body.y, body.w, area_h);
    if clip.is_empty() || !p.clip().intersects(&clip) {
        return;
    }

    if area_h >= 120 {
        let badge = Rect::new(
            (cx as usize).saturating_sub(24),
            top.max(body.y as i32) as usize,
            48,
            46,
        );
        p.with_clip(clip, |p| {
            p.fill_round_rect(badge, 13, ACCENT_LIGHT, 255);
            paint_document_icon(
                p,
                badge.x + 13,
                badge.y + 10,
                26,
                ACCENT_STRONG,
            );
        });
    }
    let title_y = top + if area_h >= 120 { 56 } else { 0 };
    let detail_y = title_y + title_h + 8;
    p.text_centered(
        SANS_SEMIBOLD_16,
        cx,
        title_y,
        title,
        TEXT,
        255,
        clip,
    );
    p.text_centered(SANS_14, cx, detail_y, detail, DIM_TEXT, 255, clip);
    if let Some(extra) = extra {
        p.text_centered(
            SANS_14,
            cx,
            detail_y + detail_h + 4,
            extra,
            SEARCH_TEXT,
            255,
            clip,
        );
    }
}

fn paint_text_body(p: &mut Painter<'_, '_>, viewer: &Viewer, metrics: Metrics) {
    let text = viewer.normalized_text();
    if text.is_empty()
        || metrics.content.is_empty()
        || metrics.visible_rows == 0
    {
        return;
    }
    let clip = p.clip();
    let content = metrics.content;
    if clip.bottom() <= content.y || clip.y >= content.bottom() {
        return;
    }
    if metrics.line_no_w > 0
        && clip.intersects(&Rect::new(
            metrics.line_divider_x,
            content.y,
            1,
            content.h,
        ))
    {
        p.vline(
            metrics.line_divider_x,
            content.y,
            content.h,
            FM_LINE,
            170,
        );
    }
    let width_px = content.w as i32;
    let viewport = viewer.viewport_rect_internal(metrics);
    let drawable_rows = viewport.visible_rows.min(metrics.visible_rows);
    if drawable_rows == 0 {
        return;
    }
    let rows_bottom = content
        .y
        .saturating_add(drawable_rows.saturating_mul(LINE_HEIGHT))
        .min(content.bottom());
    if clip.bottom() <= content.y || clip.y >= rows_bottom {
        return;
    }
    let first_visible = clip.y.saturating_sub(content.y) / LINE_HEIGHT;
    let clipped_bottom = clip.bottom().min(rows_bottom);
    let last_exclusive = clipped_bottom
        .saturating_sub(1)
        .saturating_sub(content.y)
        / LINE_HEIGHT
        + 1;
    let last_exclusive = last_exclusive.min(drawable_rows);
    if first_visible >= last_exclusive {
        return;
    }
    let query = viewer.query();
    let qlen = query.len();
    let current = viewer.current_match_offset();
    let line_numbers_right = metrics.line_divider_x.saturating_sub(5) as i32;
    let text_x = content.x as i32;
    let mut rows = viewer.row_walker_at(text, width_px, viewport.top_row + first_visible);
    let mut visible = first_visible;
    while visible < last_exclusive {
        let Some(row) = rows.next() else {
            break;
        };
        let line_top = content.y + visible * LINE_HEIGHT;
        let bg_y = line_top + 2;
        let bg_h = LINE_HEIGHT.saturating_sub(4);
        let ty = line_top as i32
            + ((LINE_HEIGHT.saturating_sub(MONO.line_height as usize)) / 2) as i32;

        if metrics.line_no_w > 0 && row.first_in_line {
            let mut num = Buf::new();
            let _ = write!(num, "{}", row.line_no + 1);
            let nw = measure_px(num.as_str());
            p.text(
                MONO,
                line_numbers_right - nw,
                ty,
                num.as_str(),
                DIM_TEXT,
                205,
            );
        }

        if qlen > 0 && viewer.match_count() > 0 {
            paint_text_highlights(
                p,
                viewer,
                row.seg_start,
                row.seg_end,
                text,
                text_x,
                bg_y,
                bg_h,
                false,
            );
            if current.is_some() {
                paint_text_highlights(
                    p,
                    viewer,
                    row.seg_start,
                    row.seg_end,
                    text,
                    text_x,
                    bg_y,
                    bg_h,
                    true,
                );
            }
        }
        if let Some(segment) = text.get(row.seg_start..row.seg_end) {
            p.text(MONO, text_x, ty, segment, TEXT, 255);
        }
        visible += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_text_highlights(
    p: &mut Painter<'_, '_>,
    viewer: &Viewer,
    seg_start: usize,
    seg_end: usize,
    text: &str,
    text_x: i32,
    bg_y: usize,
    bg_h: usize,
    active: bool,
) {
    let qlen = viewer.query().len();
    if qlen == 0 || seg_start >= seg_end {
        return;
    }
    let data_len = text.len();
    let current = viewer.current_match_offset();
    let scan_start = seg_start.saturating_sub(qlen.saturating_sub(1));
    let scan_end = seg_end.min(data_len.saturating_sub(qlen).saturating_add(1));
    for start in scan_start..scan_end {
        if start + qlen <= seg_start
            || start >= seg_end
            || !viewer.bytes_match_at(start)
        {
            continue;
        }
        if active != (current == Some(start)) {
            continue;
        }
        let a = start.max(seg_start);
        let b = (start + qlen).min(seg_end);
        let Some(prefix) = text.get(seg_start..a) else {
            continue;
        };
        let Some(span) = text.get(a..b) else {
            continue;
        };
        let x = text_x + measure_px(prefix);
        let w = measure_px(span);
        if x >= 0 && w > 0 {
            let rect = Rect::new(x as usize, bg_y, w as usize, bg_h);
            p.fill_round_rect(
                rect,
                3,
                if active { MATCH_ACTIVE_BG } else { MATCH_BG },
                255,
            );
        }
    }
}

fn paint_binary_body(
    p: &mut Painter<'_, '_>,
    viewer: &Viewer,
    metrics: Metrics,
    qlen: usize,
) {
    let data = viewer.raw_data();
    if data.is_empty() || metrics.content.is_empty() || metrics.visible_rows == 0 {
        return;
    }
    let clip = p.clip();
    let content = metrics.content;
    if clip.bottom() <= content.y || clip.y >= content.bottom() {
        return;
    }
    let width_px = content.w as i32;
    let bytes_per_row = binary_bytes_per_row(width_px);
    let advance = MONO_ADVANCE;
    let x0 = content.x as i32;
    let ascii_col = 10 + bytes_per_row * 3 + 1;
    let addr_sep_x = content.x.saturating_add((9 * advance) as usize);
    let ascii_sep_x = content
        .x
        .saturating_add((10 + bytes_per_row * 3) * advance as usize);
    if clip.x <= addr_sep_x && addr_sep_x < clip.right() {
        p.vline(addr_sep_x, content.y, content.h, FM_LINE, 170);
    }
    if clip.x <= ascii_sep_x && ascii_sep_x < clip.right() {
        p.vline(ascii_sep_x, content.y, content.h, FM_LINE, 120);
    }

    let viewport = viewer.viewport_rect_internal(metrics);
    let drawable_rows = viewport.visible_rows.min(metrics.visible_rows);
    if drawable_rows == 0 {
        return;
    }
    let rows_bottom = content
        .y
        .saturating_add(drawable_rows.saturating_mul(LINE_HEIGHT))
        .min(content.bottom());
    if clip.bottom() <= content.y || clip.y >= rows_bottom {
        return;
    }
    let first_visible = clip.y.saturating_sub(content.y) / LINE_HEIGHT;
    let clipped_bottom = clip.bottom().min(rows_bottom);
    let last_exclusive = clipped_bottom
        .saturating_sub(1)
        .saturating_sub(content.y)
        / LINE_HEIGHT
        + 1;
    let last_exclusive = last_exclusive.min(drawable_rows);
    if first_visible >= last_exclusive {
        return;
    }
    let current = viewer.current_match_offset();
    for visible in first_visible..last_exclusive {
        let row_index = viewport.top_row + visible;
        let row_start = row_index * bytes_per_row;
        if row_start >= data.len() {
            break;
        }
        let row_end = (row_start + bytes_per_row).min(data.len());
        let line_top = content.y + visible * LINE_HEIGHT;
        let bg_y = line_top + 2;
        let bg_h = LINE_HEIGHT.saturating_sub(4);
        let ty = line_top as i32
            + ((LINE_HEIGHT.saturating_sub(MONO.line_height as usize)) / 2) as i32;

        if qlen > 0 && viewer.match_count() > 0 {
            paint_binary_highlights(
                p,
                viewer,
                row_start,
                row_end,
                bytes_per_row,
                x0,
                advance,
                ascii_col,
                bg_y,
                bg_h,
                false,
            );
            if current.is_some() {
                paint_binary_highlights(
                    p,
                    viewer,
                    row_start,
                    row_end,
                    bytes_per_row,
                    x0,
                    advance,
                    ascii_col,
                    bg_y,
                    bg_h,
                    true,
                );
            }
        }

        let mut offset = Buf::new();
        let _ = write!(offset, "{:08X}", row_start);
        p.text(
            MONO,
            x0,
            ty,
            offset.as_str(),
            DIM_TEXT,
            255,
        );

        for column in 0..bytes_per_row {
            let index = row_start + column;
            if index >= row_end {
                break;
            }
            let byte = data[index];
            let hex = [
                hex_digit(byte >> 4),
                hex_digit(byte & 0x0f),
            ];
            let hex_text = core::str::from_utf8(&hex).unwrap_or("??");
            p.text(
                MONO,
                x0 + (10 + column * 3) as i32 * advance,
                ty,
                hex_text,
                TEXT,
                255,
            );
            let shown = if (0x20..=0x7e).contains(&byte) { byte } else { b'.' };
            let ascii = [shown];
            let ascii_text = core::str::from_utf8(&ascii).unwrap_or(".");
            p.text(
                MONO,
                x0 + (ascii_col + column) as i32 * advance,
                ty,
                ascii_text,
                FM_FILE,
                255,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_binary_highlights(
    p: &mut Painter<'_, '_>,
    viewer: &Viewer,
    row_start: usize,
    row_end: usize,
    bytes_per_row: usize,
    x0: i32,
    advance: i32,
    ascii_col: usize,
    bg_y: usize,
    bg_h: usize,
    active: bool,
) {
    let qlen = viewer.query().len();
    if qlen == 0 || row_start >= row_end {
        return;
    }
    let data_len = viewer.raw_data().len();
    let current = viewer.current_match_offset();
    let scan_start = row_start.saturating_sub(qlen.saturating_sub(1));
    let scan_end = row_end.min(data_len.saturating_sub(qlen).saturating_add(1));
    for start in scan_start..scan_end {
        if start + qlen <= row_start
            || start >= row_end
            || !viewer.bytes_match_at(start)
        {
            continue;
        }
        if active != (current == Some(start)) {
            continue;
        }
        let a = start.max(row_start);
        let b = (start + qlen).min(row_end);
        let color = if active { MATCH_ACTIVE_BG } else { MATCH_BG };
        for index in a..b {
            let column = index - row_start;
            if column >= bytes_per_row {
                break;
            }
            let hex_rect = Rect::new(
                (x0 + (10 + column * 3) as i32 * advance).max(0) as usize,
                bg_y,
                (advance as usize) * 2,
                bg_h,
            );
            let ascii_rect = Rect::new(
                (x0 + (ascii_col + column) as i32 * advance).max(0) as usize,
                bg_y,
                advance as usize,
                bg_h,
            );
            p.fill_round_rect(hex_rect, 2, color, 255);
            p.fill_round_rect(ascii_rect, 2, color, 255);
        }
    }
}

fn paint_scrollbar(p: &mut Painter<'_, '_>, viewer: &Viewer, metrics: Metrics) {
    if metrics.scrollbar.is_empty()
        || metrics.visible_rows == 0
        || !p.clip().intersects(&metrics.scrollbar)
    {
        return;
    }
    let viewport = viewer.viewport_rect_internal(metrics);
    let capacity = metrics.visible_rows.max(1);
    if viewport.total_rows <= capacity {
        return;
    }
    let track = metrics.scrollbar;
    p.fill_round_rect(track, 2, FM_LINE, 175);
    let thumb_h = (track.h * capacity / viewport.total_rows)
        .max(18.min(track.h))
        .min(track.h);
    let max_top = viewport.total_rows - capacity;
    let offset = if max_top == 0 {
        0
    } else {
        (track.h - thumb_h) * viewport.top_row / max_top
    };
    let active = viewer.search_active() && viewer.current_match_offset().is_some();
    p.fill_round_rect(
        Rect::new(track.x, track.y + offset, track.w, thumb_h),
        2,
        if active { ACCENT_STRONG } else { ACCENT },
        225,
    );
}

fn paint_footer(p: &mut Painter<'_, '_>, viewer: &Viewer, metrics: Metrics) {
    if metrics.footer_h == 0
        || metrics.footer.is_empty()
        || !p.clip().intersects(&metrics.footer)
    {
        return;
    }
    let footer = metrics.footer;
    p.fill_rect(footer, FM_SIDEBAR_BG);
    p.hline(footer.x, footer.y, footer.w, FM_LINE, 180);
    let ty = footer.y as i32 + (footer.h as i32 - SANS12_LINE_HEIGHT) / 2;

    let mut left = Buf::new();
    match viewer.mode() {
        ViewerMode::Text | ViewerMode::Binary => {
            if viewer.search_active() {
                let _ = write!(left, "Enter next · Shift+Enter previous · Esc clear");
            } else {
                let _ = write!(left, "PgUp/PgDn scroll · Ctrl+F find");
            }
        }
        ViewerMode::Empty => {
            let _ = write!(left, "0 bytes");
        }
        ViewerMode::Limit => {
            let _ = write!(left, "Preview unavailable above {} bytes", MAX_FILE_BYTES);
        }
    }

    let mut right = Buf::new();
    if matches!(viewer.mode(), ViewerMode::Text | ViewerMode::Binary) {
        let viewport = viewer.viewport_rect_internal(metrics);
        if viewport.total_rows > 0 && viewport.visible_rows > 0 {
            let _ = write!(
                right,
                "Rows {}–{} of {}",
                viewport.top_row + 1,
                viewport.top_row + viewport.visible_rows,
                viewport.total_rows
            );
        }
    }

    let inner = Rect::new(
        footer.x.saturating_add(12),
        footer.y,
        footer.w.saturating_sub(24),
        footer.h,
    );
    if inner.w == 0 {
        return;
    }
    let left_w = face_width(SANS_12, left.as_str()).max(0) as usize;
    let right_w = face_width(SANS_12, right.as_str()).max(0) as usize;
    p.with_clip(inner, |p| {
        if right.as_str().is_empty() || left_w + right_w + 14 <= inner.w {
            p.text(
                SANS_12,
                inner.x as i32,
                ty,
                left.as_str(),
                DIM_TEXT,
                255,
            );
            if !right.as_str().is_empty() {
                p.text(
                    SANS_12,
                    inner.right() as i32 - right_w as i32,
                    ty,
                    right.as_str(),
                    if viewer.search_active() && viewer.current_match_offset().is_some() {
                        FM_SELECTED_TEXT
                    } else {
                        DIM_TEXT
                    },
                    255,
                );
            }
        } else if right_w <= inner.w {
            p.text(
                SANS_12,
                inner.right() as i32 - right_w as i32,
                ty,
                right.as_str(),
                if viewer.search_active() && viewer.current_match_offset().is_some() {
                    FM_SELECTED_TEXT
                } else {
                    DIM_TEXT
                },
                255,
            );
        } else if left_w > 0 {
            p.text(
                SANS_12,
                inner.x as i32,
                ty,
                left.as_str(),
                DIM_TEXT,
                255,
            );
        }
    });
}

#[inline]
fn hex_digit(value: u8) -> u8 {
    match value & 0x0f {
        0..=9 => b'0' + (value & 0x0f),
        other => b'A' + (other - 10),
    }
}
