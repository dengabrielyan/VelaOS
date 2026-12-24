// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS desktop compositor.
//!
//! [`paint_scene`] paints the complete scene clipped to one dirty rectangle:
//! the Tide landscape, rounded windows and shadows, a dark translucent
//! taskbar, the Start menu and the mouse cursor. All
//! drawing uses cached RAM pixels and integer alpha blending; only damaged
//! rectangles are ever copied to GOP VRAM.

mod tide;
use core::fmt::{self, Write as _};

use rustos_console::surface::Surface;
use rustos_console::text::Color;
use rustos_console::Rect;
use rustos_type::{draw_text_clipped, measure_text, Face, Rgb};

use crate::apps::FileManager;
use crate::geom::{shadow_outer, Point};
use crate::icons::{self, Icon};
use crate::layout;
use crate::menu::MenuItem;
use crate::theme;
use crate::ui::Ui;
use crate::wm::{Window, WindowKind};

const SANS_12: &Face = &rustos_type::SANS_12;
const SANS_14: &Face = &rustos_type::SANS_14;
const SANS_SEMIBOLD_12: &Face = &rustos_type::SANS_SEMIBOLD_12;
const SANS_SEMIBOLD_14: &Face = &rustos_type::SANS_SEMIBOLD_14;
const SANS_SEMIBOLD_16: &Face = &rustos_type::SANS_SEMIBOLD_16;
const SANS_SEMIBOLD_20: &Face = &rustos_type::SANS_SEMIBOLD_20;
const MONO_13: &Face = &rustos_type::MONO_13;
const SANS12_LH: i32 = SANS_12.line_height as i32;
const SANS14_LH: i32 = SANS_14.line_height as i32;

const WHITE: Color = Color::new(0xff, 0xff, 0xff);
#[allow(dead_code)]
const HAIRLINE: Color = Color::from_hex(0xcfdcf0);

mod cursor;
use cursor::paint_cursor;

#[inline]
fn alpha_mul(a: u8, b: u8) -> u8 {
    ((a as u16 * b as u16 + 127) / 255) as u8
}

#[inline]
fn rgb(color: Color) -> Rgb {
    Rgb::new(color.r, color.g, color.b)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Hover,
    Pressed,
}

/// A clipped integer raster context over a RAM surface.
pub struct Painter<'s, 'a> {
    surface: &'s mut Surface<'a>,
    clip: Rect,
    round: Option<(Rect, usize)>,
    hover: Option<Rect>,
    pressed: Option<Rect>,
    palette: theme::Palette,
}

impl<'s, 'a> Painter<'s, 'a> {
    /// Wrap a surface with the default theme palette, clipping every operation
    /// to `clip`.
    pub fn new(surface: &'s mut Surface<'a>, clip: Rect) -> Self {
        Self::with_theme(surface, clip, crate::system::ThemeMode::Dark)
    }

    /// Wrap a surface with the palette for `mode`, clipping every operation to
    /// `clip`.
    pub fn with_theme(
        surface: &'s mut Surface<'a>,
        clip: Rect,
        mode: crate::system::ThemeMode,
    ) -> Self {
        let bounds = Rect::new(0, 0, surface.width(), surface.height());
        Self {
            surface,
            clip: clip.intersect(&bounds),
            round: None,
            hover: None,
            pressed: None,
            palette: theme::palette(mode),
        }
    }

    /// Active semantic colour and stroke palette.
    pub const fn palette(&self) -> theme::Palette {
        self.palette
    }

    fn state(&self, rect: Rect) -> State {
        if self.pressed == Some(rect) {
            State::Pressed
        } else if self.hover == Some(rect) {
            State::Hover
        } else {
            State::Idle
        }
    }

    /// Resolve a widget's unified [`crate::controls::ControlState`].
    pub fn control_state(
        &self,
        rect: Rect,
        enabled: bool,
        focused: bool,
    ) -> crate::controls::ControlState {
        crate::controls::ControlState::resolve(
            enabled,
            focused,
            self.hover == Some(rect),
            self.pressed == Some(rect),
        )
    }

    /// Draw a theme-weighted border (`1px` standard, `2px` in High Contrast).
    pub fn border_rect(&mut self, rect: Rect, radius: usize, color: Color, alpha: u8) {
        let width = self.palette.border_w.max(1);
        for step in 0..width {
            let r = crate::geom::inset(rect, step);
            if r.is_empty() {
                break;
            }
            self.stroke_round_rect(r, radius.saturating_sub(step), color, alpha);
        }
    }

    /// Draw a multi-pixel keyboard focus frame using the active theme's
    /// focus-ring colour and thickness tokens.
    pub fn focus_ring(&mut self, rect: Rect, radius: usize) {
        let color = self.palette.focus_ring;
        let width = self.palette.focus_ring_w.max(1);
        for step in 0..width {
            let r = crate::geom::inset(rect, step);
            if r.is_empty() {
                break;
            }
            self.stroke_round_rect(r, radius.saturating_sub(step), color, 255);
        }
    }

    /// Paint a control background, border and optional focus frame from the
    /// active theme palette, returning the resolved foreground style.
    pub fn control_surface(
        &mut self,
        state: crate::controls::ControlState,
        bounds: Rect,
        radius: usize,
        selected: bool,
        emphasis: theme::ControlEmphasis,
    ) -> theme::ControlStyle {
        let style = self.palette.control_style(state, selected, emphasis);
        if bounds.is_empty() {
            return style;
        }
        if let Some(bg) = style.bg {
            self.fill_round_rect(bounds, radius, bg, style.alpha);
        }
        if style.focus_ring.is_some() {
            self.focus_ring(bounds, radius);
        } else if let Some(edge) = style.border {
            self.border_rect(bounds, radius, edge, style.alpha);
        }
        style
    }

    /// Keep selection and pointer feedback independent: a selected row is
    /// still visibly responsive to hover, press and cancellation.
    fn light_control(&mut self, state: State, bounds: Rect, radius: usize, selected: bool) {
        let mapped = match state {
            State::Idle => crate::controls::ControlState::Idle,
            State::Hover => crate::controls::ControlState::Hover,
            State::Pressed => crate::controls::ControlState::Pressed,
        };
        let _ = self.control_surface(
            mapped,
            bounds,
            radius,
            selected,
            theme::ControlEmphasis::Subtle,
        );
    }

    /// The active clip rectangle.
    pub const fn clip(&self) -> Rect {
        self.clip
    }

    /// True when the rectangle shares any pixel with the active clip.
    #[inline]
    fn touches(&self, x: usize, y: usize, w: usize, h: usize) -> bool {
        !self.clip.is_empty()
            && w > 0
            && h > 0
            && x < self.clip.right()
            && y < self.clip.bottom()
            && x.saturating_add(w) > self.clip.x
            && y.saturating_add(h) > self.clip.y
    }

    // Most controls are entirely inside the window's straight edges.
    // Keep their span filling and outline paths independent of window size.
    fn needs_round_clip(&self, rect: Rect) -> bool {
        self.round.is_some_and(|(r, radius)| {
            rect.intersect(&r) != rect
                || ((rect.x < r.x + radius || rect.right() > r.right() - radius)
                    && (rect.y < r.y + radius || rect.bottom() > r.bottom() - radius))
        })
    }

    fn replace_clip(&mut self, clip: Rect) -> Rect {
        let old = self.clip;
        self.clip = clip.intersect(&self.clip);
        old
    }

    fn restore_clip(&mut self, old: Rect) {
        self.clip = old;
    }

    fn replace_round(&mut self, round: Option<(Rect, usize)>) -> Option<(Rect, usize)> {
        let old = self.round;
        self.round = round;
        old
    }

    /// Draw one pixel with alpha, respecting both the dirty clip and any
    /// rounded window clip.
    #[inline]
    fn raw_pixel_alpha(&mut self, x: usize, y: usize, color: Color, alpha: u8) {
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            self.surface.put_pixel(x, y, color);
        } else {
            self.surface.blend_pixel(x, y, color, alpha);
        }
    }

    #[inline]
    fn fill_span(&mut self, x: usize, y: usize, w: usize, color: Color, alpha: u8) {
        if w == 0 || alpha == 0 {
            return;
        }
        let span = Rect::new(x, y, w, 1);
        if alpha == 255 {
            self.surface.fill_rect(span, color);
        } else {
            self.surface.blend_rect(span, color, alpha);
        }
    }

    /// Draw one pixel with alpha, respecting both the dirty clip and any
    /// rounded window clip.
    pub fn pixel_alpha(&mut self, x: usize, y: usize, color: Color, alpha: u8) {
        if alpha == 0
            || x < self.clip.x
            || y < self.clip.y
            || x >= self.clip.right()
            || y >= self.clip.bottom()
        {
            return;
        }
        let mut a = alpha;
        if let Some((rect, radius)) = self.round {
            let cov = rrect_coverage(rect, radius, x, y);
            if cov == 0 {
                return;
            }
            a = alpha_mul(a, cov);
        }
        self.raw_pixel_alpha(x, y, color, a);
    }

    /// Draw one opaque pixel if it is inside the clip.
    pub fn pixel(&mut self, x: usize, y: usize, color: Color) {
        self.pixel_alpha(x, y, color, 255);
    }

    /// Fill a rectangle with uniform alpha, clipped.
    pub fn fill_rect_alpha(&mut self, rect: Rect, color: Color, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let rect = rect.intersect(&self.clip);
        if rect.is_empty() {
            return;
        }
        if let Some((rr, radius)) = self.round {
            let rect = rect.intersect(&rr);
            if rect.is_empty() {
                return;
            }
            let r = radius.min(rr.w.min(rr.h) / 2);
            if r == 0 {
                if alpha == 255 {
                    self.surface.fill_rect(rect, color);
                } else {
                    self.surface.blend_rect(rect, color, alpha);
                }
                return;
            }
            let l = rr.x + r;
            let rr_edge = rr.right() - r;
            for y in rect.y..rect.bottom() {
                if y >= rr.y + r && y < rr.bottom() - r {
                    self.fill_span(rect.x, y, rect.w, color, alpha);
                    continue;
                }
                // Left corner band.
                let le = rect.right().min(l);
                for x in rect.x..le {
                    let cov = rrect_coverage(rr, r, x, y);
                    if cov != 0 {
                        self.raw_pixel_alpha(x, y, color, alpha_mul(alpha, cov));
                    }
                }
                // Middle straight span.
                let ms = rect.x.max(l);
                let me = rect.right().min(rr_edge);
                if me > ms {
                    self.fill_span(ms, y, me - ms, color, alpha);
                }
                // Right corner band.
                let rs = rect.x.max(rr_edge);
                if rect.right() > rs {
                    for x in rs..rect.right() {
                        let cov = rrect_coverage(rr, r, x, y);
                        if cov != 0 {
                            self.raw_pixel_alpha(x, y, color, alpha_mul(alpha, cov));
                        }
                    }
                }
            }
            return;
        }
        if alpha == 255 {
            self.surface.fill_rect(rect, color);
        } else {
            self.surface.blend_rect(rect, color, alpha);
        }
    }

    /// Fill a rectangle, clipped.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.fill_rect_alpha(rect, color, 255);
    }

    /// One-pixel horizontal line.
    pub fn hline(&mut self, x: usize, y: usize, w: usize, color: Color) {
        self.fill_rect(Rect::new(x, y, w, 1), color);
    }

    /// One-pixel vertical line.
    pub fn vline(&mut self, x: usize, y: usize, h: usize, color: Color) {
        self.fill_rect(Rect::new(x, y, 1, h), color);
    }

    /// Vertical gradient inside a rectangle, clipped.
    pub fn gradient_v_alpha(&mut self, rect: Rect, top: Color, bottom: Color, alpha: u8) {
        let clipped = rect.intersect(&self.clip);
        if clipped.is_empty() || alpha == 0 {
            return;
        }
        let span = rect.h.saturating_sub(1).max(1) as u32;
        for y in clipped.y..clipped.bottom() {
            let t = ((y - rect.y) as u32 * 255) / span;
            let color = theme::lerp(top, bottom, t);
            self.fill_rect_alpha(Rect::new(clipped.x, y, clipped.w, 1), color, alpha);
        }
    }

    /// Opaque vertical gradient inside a rectangle.
    pub fn gradient_v(&mut self, rect: Rect, top: Color, bottom: Color) {
        self.gradient_v_alpha(rect, top, bottom, 255);
    }

    /// Fill an anti-aliased rounded rectangle.
    pub fn fill_round_rect(&mut self, rect: Rect, radius: usize, color: Color, alpha: u8) {
        if rect.is_empty() || alpha == 0 {
            return;
        }
        let clipped = rect.intersect(&self.clip);
        if clipped.is_empty() {
            return;
        }
        let radius = radius.min(rect.w.min(rect.h) / 2);
        if self.needs_round_clip(clipped) {
            for y in clipped.y..clipped.bottom() {
                for x in clipped.x..clipped.right() {
                    let cov = rrect_coverage(rect, radius, x, y);
                    if cov != 0 {
                        self.pixel_alpha(x, y, color, alpha_mul(alpha, cov));
                    }
                }
            }
            return;
        }
        if radius == 0 {
            if alpha == 255 {
                self.surface.fill_rect(clipped, color);
            } else {
                self.surface.blend_rect(clipped, color, alpha);
            }
            return;
        }
        let l = rect.x + radius;
        let r_edge = rect.right() - radius;
        for y in clipped.y..clipped.bottom() {
            if y >= rect.y + radius && y < rect.bottom() - radius {
                self.fill_span(clipped.x, y, clipped.w, color, alpha);
                continue;
            }
            let le = clipped.right().min(l);
            for x in clipped.x..le {
                let cov = rrect_coverage(rect, radius, x, y);
                if cov != 0 {
                    self.raw_pixel_alpha(x, y, color, alpha_mul(alpha, cov));
                }
            }
            let ms = clipped.x.max(l);
            let me = clipped.right().min(r_edge);
            if me > ms {
                self.fill_span(ms, y, me - ms, color, alpha);
            }
            let rs = clipped.x.max(r_edge);
            if clipped.right() > rs {
                for x in rs..clipped.right() {
                    let cov = rrect_coverage(rect, radius, x, y);
                    if cov != 0 {
                        self.raw_pixel_alpha(x, y, color, alpha_mul(alpha, cov));
                    }
                }
            }
        }
    }

    /// Fill an anti-aliased rounded rectangle with a vertical gradient.
    pub fn fill_round_rect_gradient(
        &mut self,
        rect: Rect,
        radius: usize,
        top: Color,
        bottom: Color,
        alpha: u8,
    ) {
        if rect.is_empty() || alpha == 0 {
            return;
        }
        let clipped = rect.intersect(&self.clip);
        if clipped.is_empty() {
            return;
        }
        let radius = radius.min(rect.w.min(rect.h) / 2);
        let span = rect.h.saturating_sub(1).max(1) as u32;
        for y in clipped.y..clipped.bottom() {
            let t = ((y - rect.y) as u32 * 255) / span;
            let color = theme::lerp(top, bottom, t);
            for x in clipped.x..clipped.right() {
                let cov = rrect_coverage(rect, radius, x, y);
                if cov != 0 {
                    self.pixel_alpha(x, y, color, alpha_mul(alpha, cov));
                }
            }
        }
    }

    /// Draw a 1-pixel anti-aliased rounded outline inside `rect`.
    pub fn stroke_round_rect(&mut self, rect: Rect, radius: usize, color: Color, alpha: u8) {
        if rect.is_empty() || alpha == 0 {
            return;
        }
        let clipped = rect.intersect(&self.clip);
        if clipped.is_empty() {
            return;
        }
        let radius = radius.min(rect.w.min(rect.h) / 2);
        if self.needs_round_clip(clipped) {
            let inner = if rect.w > 2 && rect.h > 2 {
                Some(Rect::new(rect.x + 1, rect.y + 1, rect.w - 2, rect.h - 2))
            } else {
                None
            };
            let ir = radius.saturating_sub(1);
            for y in clipped.y..clipped.bottom() {
                for x in clipped.x..clipped.right() {
                    let outer = rrect_coverage(rect, radius, x, y);
                    if outer == 0 {
                        continue;
                    }
                    let inside = inner.map(|r| rrect_coverage(r, ir, x, y)).unwrap_or(0);
                    if outer > inside {
                        self.pixel_alpha(x, y, color, alpha_mul(alpha, outer - inside));
                    }
                }
            }
            return;
        }
        let inner = if rect.w > 2 && rect.h > 2 {
            Some(Rect::new(rect.x + 1, rect.y + 1, rect.w - 2, rect.h - 2))
        } else {
            None
        };
        let inner_radius = radius.saturating_sub(1);
        if radius == 0 {
            // Straight single-pixel edges.
            let y_top = rect.y;
            let y_bot = rect.bottom().saturating_sub(1);
            if y_top >= clipped.y && y_top < clipped.bottom() {
                self.fill_span(clipped.x, y_top, clipped.w, color, alpha);
            }
            if rect.h > 1 && y_bot >= clipped.y && y_bot < clipped.bottom() {
                self.fill_span(clipped.x, y_bot, clipped.w, color, alpha);
            }
            if rect.w > 1 && rect.h > 2 {
                let y0 = clipped.y.max(rect.y + 1);
                let y1 = clipped.bottom().min(rect.bottom() - 1);
                for y in y0..y1 {
                    if rect.x >= clipped.x && rect.x < clipped.right() {
                        self.raw_pixel_alpha(rect.x, y, color, alpha);
                    }
                    let rx = rect.right() - 1;
                    if rx >= clipped.x && rx < clipped.right() {
                        self.raw_pixel_alpha(rx, y, color, alpha);
                    }
                }
            }
            return;
        }
        // Straight top/bottom edge segments.
        let x0 = clipped.x.max(rect.x + radius);
        let x1 = clipped.right().min(rect.right() - radius);
        if x1 > x0 {
            if rect.y >= clipped.y && rect.y < clipped.bottom() {
                self.fill_span(x0, rect.y, x1 - x0, color, alpha);
            }
            let yb = rect.bottom().saturating_sub(1);
            if yb >= clipped.y && yb < clipped.bottom() {
                self.fill_span(x0, yb, x1 - x0, color, alpha);
            }
        }
        // Straight left/right edge segments.
        let y0 = clipped.y.max(rect.y + radius);
        let y1 = clipped.bottom().min(rect.bottom() - radius);
        if y1 > y0 {
            if rect.x >= clipped.x && rect.x < clipped.right() {
                for y in y0..y1 {
                    self.raw_pixel_alpha(rect.x, y, color, alpha);
                }
            }
            let xr = rect.right().saturating_sub(1);
            if xr >= clipped.x && xr < clipped.right() {
                for y in y0..y1 {
                    self.raw_pixel_alpha(xr, y, color, alpha);
                }
            }
        }
        // Four corner squares.
        let corners = [
            Rect::new(rect.x, rect.y, radius, radius),
            Rect::new(rect.right() - radius, rect.y, radius, radius),
            Rect::new(rect.x, rect.bottom() - radius, radius, radius),
            Rect::new(
                rect.right() - radius,
                rect.bottom() - radius,
                radius,
                radius,
            ),
        ];
        for corner in corners {
            let sq = corner.intersect(&clipped);
            if sq.is_empty() {
                continue;
            }
            for y in sq.y..sq.bottom() {
                for x in sq.x..sq.right() {
                    let outer = rrect_coverage(rect, radius, x, y);
                    if outer == 0 {
                        continue;
                    }
                    let inside = inner
                        .map(|r| rrect_coverage(r, inner_radius, x, y))
                        .unwrap_or(0);
                    if outer > inside {
                        self.raw_pixel_alpha(x, y, color, alpha_mul(alpha, outer - inside));
                    }
                }
            }
        }
    }

    /// Soft pastel radial blob (elliptical Gaussian-like falloff).
    pub fn soft_ellipse(
        &mut self,
        cx: i32,
        cy: i32,
        rx: i32,
        ry: i32,
        color: Color,
        max_alpha: u8,
    ) {
        if rx <= 0 || ry <= 0 || max_alpha == 0 {
            return;
        }
        let clip = self.clip;
        if clip.is_empty() {
            return;
        }
        let x0 = (cx - rx).max(clip.x as i32);
        let x1 = (cx + rx).min(clip.right() as i32);
        let y0 = (cy - ry).max(clip.y as i32);
        let y1 = (cy + ry).min(clip.bottom() as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let rx2 = (rx as i64) * (rx as i64);
        let ry2 = (ry as i64) * (ry as i64);
        let inv_x = ((256u64) << 20) / (rx2 as u64);
        let inv_y = ((256u64) << 20) / (ry2 as u64);
        for y in y0..y1 {
            let dy = (y - cy) as i64;
            let ypart = (((dy * dy) as u64 * inv_y) >> 20) as i64;
            if ypart >= 256 {
                continue;
            }
            for x in x0..x1 {
                let dx = (x - cx) as i64;
                let d2 = ((((dx * dx) as u64 * inv_x) >> 20) as i64) + ypart;
                if d2 < 256 {
                    let f = 256 - d2;
                    let a = ((f * f * max_alpha as i64) >> 16) as u8;
                    if a != 0 {
                        self.pixel_alpha(x as usize, y as usize, color, a);
                    }
                }
            }
        }
    }

    /// Soft rotated elliptical petal/ribbon (integer projection; no FPU).
    /// `(dir_x, dir_y)` is the unit direction scaled by 256.
    pub fn soft_petal(
        &mut self,
        cx: i32,
        cy: i32,
        length: i32,
        width: i32,
        dir_x: i32,
        dir_y: i32,
        color: Color,
        max_alpha: u8,
    ) {
        if length <= 0 || width <= 0 || max_alpha == 0 {
            return;
        }
        let clip = self.clip;
        if clip.is_empty() {
            return;
        }
        let ex = (dir_x.abs() * length + dir_y.abs() * width) / 256 + 1;
        let ey = (dir_y.abs() * length + dir_x.abs() * width) / 256 + 1;
        let x0 = (cx - ex).max(clip.x as i32);
        let x1 = (cx + ex).min(clip.right() as i32);
        let y0 = (cy - ey).max(clip.y as i32);
        let y1 = (cy + ey).min(clip.bottom() as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let inv_l = ((256u64) << 20) / ((length as u64) * (length as u64));
        let inv_w = ((256u64) << 20) / ((width as u64) * (width as u64));
        for y in y0..y1 {
            let dy = y - cy;
            for x in x0..x1 {
                let dx = x - cx;
                let u = ((dx * dir_x + dy * dir_y) >> 8) as i64;
                let v = ((dy * dir_x - dx * dir_y) >> 8) as i64;
                let d2 =
                    ((((u * u) as u64 * inv_l) >> 20) + (((v * v) as u64 * inv_w) >> 20)) as i64;
                if d2 < 256 {
                    let f = 256 - d2;
                    let a = ((f * f * max_alpha as i64) >> 16) as u8;
                    if a != 0 {
                        self.pixel_alpha(x as usize, y as usize, color, a);
                    }
                }
            }
        }
    }

    /// Paint a soft, downward-offset shadow along the rounded contour.
    /// Skip the opaque card interior, but keep the band just below its
    /// bottom edge. The shifted silhouette alone would leave a bright gap.
    pub fn fill_soft_shadow(
        &mut self,
        rect: Rect,
        spread: usize,
        offset_y: usize,
        color: Color,
        max_alpha: u8,
    ) {
        if rect.is_empty() || max_alpha == 0 || spread == 0 {
            return;
        }
        let extent = spread + offset_y;
        let outer = Rect::new(
            rect.x.saturating_sub(extent),
            rect.y.saturating_sub(extent),
            rect.w + extent * 2,
            rect.h + extent * 2,
        )
        .intersect(&self.clip);
        if outer.is_empty() {
            return;
        }
        let radius = theme::WINDOW_RADIUS.min(rect.w.min(rect.h) / 2);
        let x1 = rect.x + radius;
        let x2 = rect.right() - radius;
        let y1 = rect.y + radius;
        let y2 = rect.bottom() - radius;
        let limit = (radius + spread).pow(2);
        let inner = radius.pow(2);
        for y in outer.y..outer.bottom() {
            let dy = (y1 + offset_y)
                .saturating_sub(y)
                .max((y + 1).saturating_sub(y2 + offset_y));
            let dy2 = dy * dy;
            if dy2 >= limit {
                continue;
            }
            let strength = |d2: usize| {
                let falloff = (limit - d2.clamp(inner, limit)) * 255 / (limit - inner);
                (max_alpha as usize * falloff * falloff / (255 * 255)) as u8
            };
            for x in outer.x..outer.right().min(x1) {
                self.raw_pixel_alpha(x, y, color, strength((x1 - x).pow(2) + dy2));
            }
            if y < rect.y || y >= rect.bottom() {
                let start = x1.max(outer.x);
                let width = x2.min(outer.right()).saturating_sub(start);
                self.fill_span(start, y, width, color, strength(dy2));
            }
            for x in outer.x.max(x2)..outer.right() {
                self.raw_pixel_alpha(x, y, color, strength((x + 1 - x2).pow(2) + dy2));
            }
        }
    }

    /// Draw one line of text with the embedded IBM Plex face.
    pub fn text(
        &mut self,
        face: &Face,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
        alpha: u8,
    ) -> i32 {
        let r = self.clip;
        draw_text_clipped(
            self,
            face,
            x,
            y,
            text,
            rgb(color),
            alpha,
            (r.x as i32, r.y as i32, r.w as i32, r.h as i32),
        )
    }

    /// Measured width of `text` in pixels.
    pub fn text_width(face: &Face, text: &str) -> i32 {
        measure_text(face, text)
    }

    /// Draw centered text on one line.
    pub fn text_centered(
        &mut self,
        face: &Face,
        cx: i32,
        y: i32,
        text: &str,
        color: Color,
        alpha: u8,
    ) {
        let x = cx - measure_text(face, text) / 2;
        self.text(face, x, y, text, color, alpha);
    }

    /// Draw right-aligned text on one line.
    pub fn text_right(
        &mut self,
        face: &Face,
        right: i32,
        y: i32,
        text: &str,
        color: Color,
        alpha: u8,
    ) {
        let x = right - measure_text(face, text);
        self.text(face, x, y, text, color, alpha);
    }

    /// Draw one tinted icon scaled to `size` pixels.
    pub fn icon(&mut self, icon: Icon, x: i32, y: i32, size: usize, color: Color, alpha: u8) {
        if size == 0
            || alpha == 0
            || x as i64 >= self.clip.right() as i64
            || y as i64 >= self.clip.bottom() as i64
            || (x as i64).saturating_add(size as i64) <= self.clip.x as i64
            || (y as i64).saturating_add(size as i64) <= self.clip.y as i64
        {
            return;
        }
        icons::draw_icon_sized(icon, x, y, size, |px, py, coverage| {
            if px >= 0 && py >= 0 && coverage != 0 {
                self.pixel_alpha(px as usize, py as usize, color, alpha_mul(coverage, alpha));
            }
        });
    }

    /// Draw one 24-pixel icon centered in `rect`.
    fn icon_centered(&mut self, icon: Icon, rect: Rect, size: usize, color: Color, alpha: u8) {
        if rect.is_empty() || rect.w < size || rect.h < size {
            return;
        }
        let x = rect.x + (rect.w - size) / 2;
        let y = rect.y + (rect.h - size) / 2;
        self.icon(icon, x as i32, y as i32, size, color, alpha);
    }
}

impl rustos_type::Canvas for Painter<'_, '_> {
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

/// Coverage (0..=255) of a pixel inside a rounded rectangle.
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

/// 8x8 subpixel coverage. Interior and exterior samples are rejected with
/// two distance checks, so only the one-pixel contour needs supersampling.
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

/// Paint the complete scene inside `clip`.
pub fn paint_scene(surface: &mut Surface, clip: Rect, ui: &Ui) {
    let mut p = Painter::with_theme(surface, clip, ui.system.prefs.theme);
    p.hover = ui.hover_rect();
    p.pressed = ui.pressed_rect();
    // A window fully covering the clip makes lower layers invisible. Stay
    // clear of rounded corners where background pixels must still contribute.
    let base = ui
        .wm
        .iter_top_down()
        .find(|w| {
            let opaque = if w.restore_rect.is_some() {
                w.rect
            } else {
                crate::geom::inset(w.rect, theme::WINDOW_RADIUS)
            };
            opaque.intersect(&p.clip()) == p.clip()
        })
        .map(|w| w.id);
    if base.is_none() {
        paint_desktop_wallpaper(&mut p, ui);
        crate::desktop::paint(p.surface, clip, ui);
    }
    for window in ui
        .wm
        .iter()
        .skip_while(|w| base.is_some_and(|id| w.id != id))
    {
        paint_window(&mut p, ui, window);
    }
    paint_panel(&mut p, ui);
    if ui.menu.open {
        paint_menu(&mut p, ui);
    }
    if ui.tray_popover && !ui.menu.open {
        paint_tray_popover(&mut p, ui);
    }
    tide::overlay(&mut p, ui);
    paint_cursor(&mut p, ui.cursor);
}

// ---------------------------------------------------------------------------
// Wallpaper
// ---------------------------------------------------------------------------

fn paint_wallpaper(p: &mut Painter) {
    let clip = p.clip();
    crate::wallpaper::draw_clip(p.surface, clip);
}

fn paint_desktop_wallpaper(p: &mut Painter, ui: &Ui) {
    let clip = p.clip();
    if ui.system.prefs.theme.is_high_contrast() {
        p.fill_rect(clip, p.palette().desktop_fallback);
    } else {
        crate::wallpaper::draw_style(p.surface, clip, ui.system.prefs.wallpaper);
    }
}

// ---------------------------------------------------------------------------
// Taskbar
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn paint_panel_legacy(p: &mut Painter, ui: &Ui) {
    let panel = layout::panel_rect(ui.screen.w, ui.screen.h);
    if !panel.intersects(&p.clip()) {
        return;
    }
    let start = layout::start_button(ui.work);
    let start_hit = layout::start_hit_rect(ui.work);
    let y = panel.y as i32 + (theme::PANEL_H as i32 - SANS14_LH) / 2;
    let clock = layout::clock_rect(ui.work);
    let brand = crate::workspace::brand(ui.work);
    let mut right = layout::launcher_pill(ui.work).right();
    for i in 0..ui.wm.len() {
        right = right.max(layout::task_button_rect(ui.work, i, ui.wm.len()).right());
    }
    let dock = Rect::new(
        start.x.saturating_sub(5),
        panel.y + 2,
        right.saturating_sub(start.x) + 10,
        44,
    );
    for r in [dock, brand, clock] {
        if r.is_empty() {
            continue;
        }
        let r2 = if r == dock {
            r
        } else {
            Rect::new(r.x.saturating_sub(6), r.y, r.w + 12, r.h)
        };
        p.fill_round_rect(r2, 15, theme::PANEL_BG, 221);
        p.stroke_round_rect(r2, 15, WHITE, 63);
        if r != dock {
            match p.state(r) {
                State::Hover => p.fill_round_rect(r, 12, WHITE, 44),
                State::Pressed => p.fill_round_rect(r, 12, theme::ACCENT, 160),
                _ => {}
            }
        }
    }
    if !brand.is_empty() {
        tide::mark(p, Rect::new(brand.x + 7, brand.y + 6, 26, 26));
        p.text(
            SANS_SEMIBOLD_16,
            brand.x as i32 + 38,
            y - 2,
            "RustOS",
            WHITE,
            255,
        );
    }
    p.fill_round_rect_gradient(start, 10, theme::START_TOP, theme::START_BOTTOM, 255);
    match p.state(start_hit) {
        State::Pressed => {
            p.fill_round_rect(start, 10, theme::SHADOW, 105);
            p.stroke_round_rect(start, 10, WHITE, 210);
        }
        State::Hover => {
            p.fill_round_rect(start, 10, WHITE, 62);
            p.stroke_round_rect(start, 10, WHITE, 245);
        }
        State::Idle if ui.menu.open => p.stroke_round_rect(start, 10, WHITE, 210),
        _ => {}
    }
    tide::mark(p, Rect::new(start.x + 5, start.y + 4, 26, 26));
    let pill = layout::launcher_pill(ui.work);
    let (fill, alpha, edge) = match p.state(pill) {
        State::Pressed => (theme::ACCENT_STRONG, 184, 190),
        State::Hover => (WHITE, 66, 134),
        State::Idle if ui.menu.open => (WHITE, 43, 90),
        _ => (WHITE, 26, 45),
    };
    p.fill_round_rect(pill, 10, fill, alpha);
    p.stroke_round_rect(pill, 10, WHITE, edge);
    p.icon(
        Icon::Search,
        pill.x as i32 + 12,
        pill.y as i32 + 7,
        18,
        theme::PANEL_TEXT,
        255,
    );
    p.text(
        SANS_14,
        pill.x as i32 + 37,
        y,
        "Search",
        theme::PANEL_TEXT,
        255,
    );
    p.text_right(
        SANS_12,
        pill.right() as i32 - 11,
        y + 1,
        "Ctrl+Esc",
        theme::PANEL_TEXT,
        184,
    );
    for (index, window) in ui.wm.tasks().enumerate() {
        let rect = layout::task_button_rect(ui.work, index, ui.wm.len());
        if rect.is_empty() {
            break;
        }
        let active = ui.wm.focused() == Some(window.id);
        let state = p.state(rect);
        match state {
            State::Pressed => {
                p.fill_round_rect(rect, 9, theme::ACCENT_STRONG, 190);
                p.stroke_round_rect(rect, 9, WHITE, 190);
            }
            State::Hover => {
                p.fill_round_rect(rect, 9, WHITE, if active { 88 } else { 64 });
                p.stroke_round_rect(rect, 9, WHITE, 130);
            }
            State::Idle if active => p.fill_round_rect(rect, 9, WHITE, 48),
            _ => {}
        }
        let (icon, tint) = match window.kind {
            WindowKind::Editor => (Icon::FileText, 0xbaf6ec),
            WindowKind::Tasks => (Icon::Cpu, 0x6bdcd8),
            WindowKind::Terminal => (Icon::Terminal, 0x79ead0),
            WindowKind::Files => (Icon::Files, 0xffcf83),
            WindowKind::About => (Icon::About, 0xbaaaff),
            WindowKind::Viewer => (Icon::FileText, 0xaddcff),
            WindowKind::Browser => (Icon::AppWindow, 0x8ed0ff),
            WindowKind::Exchange => (Icon::Downloads, 0x8de2d4),
            WindowKind::Settings => (Icon::Settings, 0xa9c2ff),
            WindowKind::Devices => (Icon::Cpu, 0xd3b9ff),
            WindowKind::Properties => (Icon::Display, 0xffc58f),
            WindowKind::WinApp => (Icon::AppWindow, 0x8ed0ff),
        };
        p.icon_centered(
            icon,
            rect,
            22,
            Color::from_hex(tint),
            if window.minimized && state == State::Idle {
                155
            } else {
                255
            },
        );
        if active {
            p.fill_round_rect(
                Rect::new(rect.x + 10, rect.bottom() - 3, rect.w - 20, 3),
                1,
                WHITE,
                230,
            );
        }
    }
    let clock = layout::clock_rect(ui.work);
    let mut time = Buf::new();
    let _ = write!(
        time,
        "{:02}:{:02}",
        ui.wall.hour.min(23),
        ui.wall.minute.min(59)
    );
    if clock.x >= pill.right() + 4 {
        p.icon(
            Icon::Cpu,
            clock.x as i32,
            clock.y as i32 + 10,
            18,
            theme::PANEL_TEXT,
            245,
        );
        p.text_right(
            SANS_SEMIBOLD_16,
            clock.right() as i32,
            y - 2,
            time.as_str(),
            WHITE,
            255,
        );
    }
}

/// Keep the insertion end of an ASCII query visible inside the input.
fn search_field(p: &mut Painter, rect: Rect, query: &str, hint: &str, active: bool) {
    if rect.is_empty() {
        return;
    }
    let pal = p.palette();
    let radius = theme::radius::MD;
    let (fill, line) = match p.state(rect) {
        State::Pressed => (pal.control_hover_selected_bg, pal.accent_strong),
        State::Hover => (pal.header_bg, pal.accent_strong),
        State::Idle if active => (pal.input_bg, pal.focus_ring),
        State::Idle => (pal.input_bg, pal.control_border),
    };
    p.fill_round_rect(rect, radius, fill, 255);
    if active {
        p.focus_ring(rect, radius);
    } else {
        p.border_rect(rect, radius, line, 255);
    }
    let y = rect.y as i32 + (rect.h as i32 - SANS14_LH) / 2;
    p.icon(
        Icon::Search,
        rect.x as i32 + 9,
        y + 1,
        17,
        if active { pal.accent_strong } else { pal.dim_text },
        255,
    );
    let input = Rect::new(rect.x + 31, rect.y, rect.w.saturating_sub(39), rect.h);
    let old = p.replace_clip(input);
    let left = input.x as i32;
    let x = left.min(input.right() as i32 - 2 - measure_text(SANS_14, query));
    if query.is_empty() {
        p.text(SANS_14, left + 2, y, hint, pal.dim_text, 255);
    }
    let end = p.text(SANS_14, x, y, query, pal.text, 255);
    if active {
        p.fill_rect(
            Rect::new(end.max(0) as usize, (y + 2).max(0) as usize, 2, 16),
            pal.focus_ring,
        );
    }
    p.restore_clip(old);
}

// ---------------------------------------------------------------------------
// Start menu
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn paint_menu_legacy(p: &mut Painter, ui: &Ui) {
    let count = ui.menu.len();
    let menu = layout::menu_rect(ui.work, count);
    if !shadow_outer(menu).intersects(&p.clip()) {
        return;
    }
    p.fill_soft_shadow(menu, 12, 4, theme::SHADOW, 64);
    if !menu.intersects(&p.clip()) {
        return;
    }
    p.fill_round_rect(menu, 14, theme::MENU_BG, 255);
    p.stroke_round_rect(menu, 14, HAIRLINE, 190);

    let old_menu_clip = p.replace_clip(menu);
    let search = layout::menu_search_rect(ui.work, count);
    search_field(
        p,
        search,
        ui.menu.query(),
        "Search apps and this folder",
        true,
    );

    // Section labels.
    let label_y = menu.y as i32 + 59;
    p.text(
        SANS_SEMIBOLD_12,
        menu.x as i32 + 22,
        label_y,
        "Applications",
        theme::TEXT,
        255,
    );
    for (index, kind) in WindowKind::QUICK_APPS.iter().enumerate() {
        let rect = layout::quick_app_rect(ui.work, index);
        if rect.is_empty() {
            break;
        }
        let state = p.state(rect);
        p.light_control(state, rect, 6, false);
        let tile = Rect::new(rect.x + 3, rect.y + 3, 18, 18).intersect(&rect);
        if !tile.is_empty() {
            crate::desktop::symbol(p, *kind, tile, if state == State::Idle { 225 } else { 255 });
        }
    }

    // Pinned app tiles.
    for (index, item) in MenuItem::ALL.iter().enumerate() {
        let cell = layout::menu_item_rect(ui.work, index, count);
        if cell.is_empty() {
            break;
        }
        let selected = index == ui.menu.selected;
        let enabled = ui.menu.matches_app(*item);
        let state = p.state(cell);
        if enabled {
            p.light_control(state, cell, 10, selected);
            if selected && state == State::Idle {
                p.stroke_round_rect(cell, 10, theme::CONTROL_EDGE, 255);
            }
        }
        let tile_y = cell.y + if state == State::Pressed { 5 } else { 3 };
        let tile_x = cell.x + cell.w.saturating_sub(34) / 2;
        let tile = Rect::new(tile_x, tile_y, 34.min(cell.w), 34);
        let label = match item {
            MenuItem::Files => "Files",
            MenuItem::Terminal => "Terminal",
            MenuItem::About => "About",
            MenuItem::Shutdown => "Shut down",
        };
        let alpha = if enabled { 255 } else { 85 };
        if let Some(kind) = item.window() {
            crate::desktop::symbol(p, kind, tile, alpha);
        } else {
            p.fill_round_rect(tile, 17, Color::from_hex(0xfce3de), alpha);
            p.icon_centered(Icon::Power, tile, 22, Color::from_hex(0xba4038), alpha);
        }
        let label_y = cell.y as i32 + 37;
        p.text_centered(
            SANS_SEMIBOLD_14,
            (cell.x + cell.w / 2) as i32,
            label_y,
            label,
            theme::TEXT,
            if enabled { 255 } else { 105 },
        );
    }

    let rec_label_y = menu.y as i32 + 153;
    p.text(
        SANS_SEMIBOLD_12,
        menu.x as i32 + 22,
        rec_label_y,
        "Current folder",
        theme::TEXT,
        255,
    );
    let old = p.replace_clip(Rect::new(
        menu.x + 124,
        menu.y + 152,
        menu.w.saturating_sub(146),
        20,
    ));
    p.text_right(
        SANS_12,
        menu.right() as i32 - 22,
        rec_label_y,
        ui.files.cwd(),
        theme::DIM_TEXT,
        255,
    );
    p.restore_clip(old);
    let results = ui.menu.search_results(&ui.files);
    let mut shown = 0usize;
    for result in results.items.iter().take(results.len).flatten() {
        let row = layout::menu_rec_row_rect(ui.work, shown, count);
        if row.is_empty() {
            break;
        }
        let selected = ui.menu.selected == count + shown;
        p.light_control(p.state(row), row, 7, selected);
        if selected {
            p.fill_round_rect(
                Rect::new(row.x + 1, row.y + 5, 3, row.h.saturating_sub(10)),
                1,
                theme::ACCENT,
                255,
            );
        }
        let mut meta = Buf::new();
        let row_y = row.y as i32 + (layout::MENU_REC_ROW_H as i32 - SANS12_LH) / 2;
        match result {
            crate::menu::StartResult::App(kind) => {
                let (icon, tint) = match kind {
                    WindowKind::Browser => (Icon::AppWindow, Color::from_hex(0x2f67d8)),
                    WindowKind::Exchange => (Icon::Downloads, Color::from_hex(0x2d7f78)),
                    WindowKind::Settings => (Icon::Settings, Color::from_hex(0x3e6aa8)),
                    WindowKind::Devices => (Icon::Cpu, Color::from_hex(0x7b5bc7)),
                    _ => (Icon::Display, Color::from_hex(0xaa6035)),
                };
                p.icon(
                    icon,
                    row.x as i32 + 7,
                    row.y as i32 + (layout::MENU_REC_ROW_H as i32 - 16) / 2,
                    16,
                    tint,
                    255,
                );
                let label = Rect::new(row.x + 30, row.y, row.w.saturating_sub(30 + 88), row.h);
                paint_filename(p, SANS_14, label, kind.title(), theme::TEXT);
                let _ = write!(meta, "App");
            }
            crate::menu::StartResult::File(raw_index) => {
                let Some(entry) = ui.files.all_entries().nth(*raw_index) else {
                    continue;
                };
                let icon = if entry.dir {
                    Icon::Files
                } else {
                    Icon::FileText
                };
                let icon_color = if entry.dir {
                    theme::FM_DIR
                } else {
                    theme::FM_FILE
                };
                p.icon(
                    icon,
                    row.x as i32 + 7,
                    row.y as i32 + (layout::MENU_REC_ROW_H as i32 - 16) / 2,
                    16,
                    icon_color,
                    255,
                );
                let label = Rect::new(row.x + 30, row.y, row.w.saturating_sub(30 + 88), row.h);
                paint_filename(p, SANS_14, label, entry.name(), theme::TEXT);
                if entry.dir {
                    let _ = write!(meta, "Folder");
                } else {
                    format_size(&mut meta, entry.size);
                }
            }
        }
        p.text_right(
            SANS_12,
            row.right() as i32 - 9,
            row_y,
            meta.as_str(),
            theme::DIM_TEXT,
            255,
        );
        shown += 1;
    }
    if shown == 0 {
        let row = layout::menu_rec_row_rect(ui.work, 0, count);
        if !row.is_empty() {
            p.text(
                SANS_12,
                row.x as i32 + 8,
                row.y as i32 + (layout::MENU_REC_ROW_H as i32 - SANS12_LH) / 2,
                if ui.menu.query().is_empty() {
                    "No files in this folder"
                } else {
                    "No matching apps or files"
                },
                theme::DIM_TEXT,
                255,
            );
        }
    }

    // Footer.
    let footer = layout::menu_footer_rect(ui.work, count);
    if !footer.is_empty() {
        p.fill_rect_alpha(
            Rect::new(footer.x, footer.y.saturating_sub(6), footer.w, 1),
            HAIRLINE,
            170,
        );
        let y = footer.y as i32 + 10;
        p.light_control(
            p.state(footer),
            footer,
            9,
            ui.menu.task_match() && ui.menu.selected == count + shown,
        );
        p.icon(Icon::Cpu, footer.x as i32 + 8, y, 18, theme::ACCENT, 255);
        p.text(
            SANS_SEMIBOLD_14,
            footer.x as i32 + 35,
            y - 1,
            "Task Manager",
            theme::TEXT,
            255,
        );
        p.text_right(
            SANS_12,
            footer.right() as i32 - 10,
            y,
            "Ctrl+Shift+Esc",
            theme::DIM_TEXT,
            255,
        );
    }
    p.restore_clip(old_menu_clip);
}

// ---------------------------------------------------------------------------
// Flat desktop shell (KDE-like dark panel and fullscreen launcher)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ShellPalette {
    panel_bg: Color,
    panel_text: Color,
    panel_line: Color,
    hover: Color,
    active: Color,
    pressed: Color,
    accent: Color,
    popover_bg: Color,
    dim: Color,
    menu_bg: Color,
    menu_text: Color,
    menu_hover: Color,
    menu_border: Color,
    search_bg: Color,
    search_text: Color,
}

fn shell_palette(ui: &Ui) -> ShellPalette {
    let pal = theme::palette(ui.system.prefs.theme);
    ShellPalette {
        panel_bg: pal.panel_bg,
        panel_text: pal.panel_text,
        panel_line: pal.panel_line,
        hover: pal.panel_hover,
        active: pal.panel_active,
        pressed: pal.panel_pressed,
        accent: pal.panel_accent,
        popover_bg: pal.popover_bg,
        dim: pal.panel_dim,
        menu_bg: pal.menu_bg,
        menu_text: pal.menu_text,
        menu_hover: pal.menu_hover,
        menu_border: pal.menu_border,
        search_bg: pal.search_bg,
        search_text: pal.search_text,
    }
}

fn app_icon(kind: WindowKind) -> (Icon, Color) {
    match kind {
        WindowKind::Terminal => (Icon::Terminal, Color::from_hex(0x8ad8e8)),
        WindowKind::Files => (Icon::Files, Color::from_hex(0xffcf83)),
        WindowKind::About => (Icon::About, Color::from_hex(0xbaaaff)),
        WindowKind::Viewer => (Icon::FileText, Color::from_hex(0xaddcff)),
        WindowKind::Editor => (Icon::FileText, Color::from_hex(0xbaf6ec)),
        WindowKind::Tasks => (Icon::Cpu, Color::from_hex(0x6bdcd8)),
        WindowKind::Browser => (Icon::AppWindow, Color::from_hex(0x7fc0ff)),
        WindowKind::Exchange => (Icon::Downloads, Color::from_hex(0x8de2d4)),
        WindowKind::Settings => (Icon::Settings, Color::from_hex(0xa9c2ff)),
        WindowKind::Devices => (Icon::Cpu, Color::from_hex(0xd3b9ff)),
        WindowKind::Properties => (Icon::Display, Color::from_hex(0xffc58f)),
        WindowKind::WinApp => (Icon::AppWindow, Color::from_hex(0x9ecbff)),
    }
}

fn paint_network_tray(p: &mut Painter, rect: Rect, ui: &Ui, pal: ShellPalette) {
    use crate::system::NetworkKind;
    let net = &ui.system.network;
    let (bars, color) = match net.kind {
        NetworkKind::Unavailable | NetworkKind::NoInterface => (0usize, pal.dim),
        NetworkKind::LinkDown => (1usize, pal.dim),
        NetworkKind::Ethernet
        | NetworkKind::Wifi
        | NetworkKind::EthernetViaWifiHost
        | NetworkKind::Other => {
            let bars = if net.ipv4.is_some() { 3 } else { 2 };
            (bars, pal.accent)
        }
    };
    let base = rect.y + 30;
    for index in 0..3usize {
        let height = 5 + index * 5;
        let x = rect.x + 9 + index * 6;
        let c = if index < bars { color } else { pal.dim };
        p.fill_rect(Rect::new(x, base - height, 4, height), c);
    }
}

fn paint_sound_tray(p: &mut Painter, rect: Rect, ui: &Ui, pal: ShellPalette) {
    let audio = &ui.system.audio;
    let available = audio.initialized && audio.available && audio.output_count > 0;
    let color = if available && !audio.muted {
        pal.accent
    } else {
        pal.dim
    };
    p.icon(Icon::Volume, rect.x as i32 + 9, rect.y as i32 + 10, 18, color, 255);
    if !available || audio.muted {
        p.hline(rect.x + 10, rect.y + 20, 16, pal.dim);
        // diagonal slash for muted/unavailable, built from stepped pixels
        for i in 0..14usize {
            p.fill_rect(Rect::new(rect.x + 10 + i, rect.y + 27 - i, 2, 2), pal.dim);
        }
    }
}

fn paint_panel(p: &mut Painter, ui: &Ui) {
    let panel = layout::panel_rect(ui.screen.w, ui.screen.h);
    if panel.is_empty() || !panel.intersects(&p.clip()) {
        return;
    }
    let pal = shell_palette(ui);
    let full = p.palette();
    let light = ui.system.prefs.theme == crate::system::ThemeMode::Light;
    let hc = full.high_contrast;
    p.fill_rect_alpha(panel, pal.panel_bg, if hc { 255 } else { 245 });
    p.fill_rect(
        Rect::new(panel.x, panel.y, panel.w, full.border_w),
        pal.panel_line,
    );

    let start = layout::start_button(ui.work);
    let start_state = p.state(start);
    let start_bg = if light {
        match start_state {
            State::Pressed => Color::from_hex(0x0c4566),
            State::Hover => Color::from_hex(0x115b84),
            _ => pal.accent,
        }
    } else {
        match start_state {
            State::Pressed => pal.pressed,
            State::Hover => pal.hover,
            State::Idle if ui.menu.open => pal.active,
            _ => pal.panel_bg,
        }
    };
    p.fill_rect(start, start_bg);
    if hc && (ui.menu.open || start_state != State::Idle) {
        p.focus_ring(start, 0);
    } else if ui.menu.open || start_state != State::Idle {
        p.fill_rect(
            Rect::new(start.x + 6, start.bottom().saturating_sub(2), start.w.saturating_sub(12), 2),
            pal.accent,
        );
    }
    let mark_color = if hc && start_state == State::Pressed {
        full.control_pressed_fg
    } else {
        WHITE
    };
    tide::mark_colored(p, Rect::new(start.x + 12, start.y + 11, 24, 24), mark_color);

    // Pinned applications immediately right of Start.
    for (index, kind) in layout::PINNED_APPS.iter().enumerate() {
        let rect = layout::pinned_app_rect(ui.work, index);
        if rect.is_empty() {
            break;
        }
        let state = p.state(rect);
        let exists = ui.wm.find_kind(*kind).is_some();
        match state {
            State::Pressed => p.fill_rect(rect, pal.pressed),
            State::Hover => p.fill_rect(rect, pal.hover),
            State::Idle if exists => p.fill_rect(rect, pal.active),
            _ => {}
        }
        if hc && (state != State::Idle || exists) {
            p.border_rect(
                rect,
                0,
                if state == State::Pressed || exists {
                    pal.accent
                } else {
                    pal.panel_line
                },
                255,
            );
        }
        let (icon, base_tint) = app_icon(*kind);
        let tint = if hc && state == State::Pressed {
            full.control_pressed_fg
        } else {
            base_tint
        };
        p.icon_centered(icon, rect, 24, tint, 255);
        if exists {
            p.fill_rect(
                Rect::new(rect.x + 8, rect.bottom().saturating_sub(2), rect.w.saturating_sub(16), 2),
                pal.accent,
            );
        }
    }

    // Real open windows: icon + title, active/minimized state, flat hover.
    let count = ui.wm.len();
    for (index, window) in ui.wm.tasks().enumerate() {
        let rect = layout::task_button_rect(ui.work, index, count);
        if rect.is_empty() {
            break;
        }
        let focused = ui.wm.focused() == Some(window.id);
        let state = p.state(rect);
        match state {
            State::Pressed => p.fill_rect(rect, pal.pressed),
            State::Hover => p.fill_rect(rect, pal.hover),
            State::Idle if focused => p.fill_rect(rect, pal.active),
            _ => {}
        }
        if hc {
            p.border_rect(
                rect,
                0,
                if focused || state == State::Pressed {
                    pal.accent
                } else {
                    pal.panel_line
                },
                255,
            );
        }
        let alpha = if window.minimized && state == State::Idle && !hc {
            155
        } else {
            255
        };
        let (icon, base_tint) = app_icon(window.kind);
        let fg = if hc && state == State::Pressed {
            full.control_pressed_fg
        } else if window.minimized && hc {
            pal.dim
        } else {
            pal.panel_text
        };
        let tint = if hc && state == State::Pressed {
            full.control_pressed_fg
        } else {
            base_tint
        };
        if rect.w < 100 {
            let size = if rect.w >= 36 {
                20
            } else if rect.w >= 26 {
                18
            } else {
                16
            };
            p.icon_centered(icon, rect, size, tint, alpha);
        } else {
            p.icon(icon, rect.x as i32 + 8, rect.y as i32 + 10, 20, tint, alpha);
            let title_rect = Rect::new(
                rect.x + 32,
                rect.y,
                rect.w.saturating_sub(38),
                rect.h,
            );
            let old = p.replace_clip(title_rect);
            let ty = rect.y as i32 + (rect.h as i32 - SANS12_LH) / 2;
            p.text(
                SANS_SEMIBOLD_12,
                title_rect.x as i32,
                ty,
                window.kind.name(),
                fg,
                alpha,
            );
            p.restore_clip(old);
        }
        if focused {
            let inset = if rect.w >= 40 { 8 } else { rect.w / 4 };
            p.fill_rect(
                Rect::new(
                    rect.x + inset,
                    rect.bottom().saturating_sub(2),
                    rect.w.saturating_sub(inset.saturating_mul(2)),
                    2,
                ),
                pal.accent,
            );
        }
    }

    let net_rect = layout::tray_network_rect(ui.work);
    let snd_rect = layout::tray_sound_rect(ui.work);
    for rect in [net_rect, snd_rect] {
        if rect.is_empty() {
            continue;
        }
        let state = p.state(rect);
        match state {
            State::Pressed => p.fill_rect(rect, pal.pressed),
            State::Hover => p.fill_rect(rect, pal.hover),
            State::Idle if ui.tray_popover => p.fill_rect(rect, pal.active),
            _ => {}
        }
        if hc && (state != State::Idle || ui.tray_popover) {
            p.border_rect(rect, 0, pal.accent, 255);
        }
    }
    paint_network_tray(p, net_rect, ui, pal);
    paint_sound_tray(p, snd_rect, ui, pal);

    let clock = layout::clock_rect(ui.work);
    if clock.is_empty() {
        return;
    }
    let clock_state = p.state(clock);
    match clock_state {
        State::Pressed => p.fill_rect(clock, pal.pressed),
        State::Hover => p.fill_rect(clock, pal.hover),
        State::Idle if ui.tray_popover => p.fill_rect(clock, pal.active),
        _ => {}
    }
    if hc && (clock_state != State::Idle || ui.tray_popover) {
        p.border_rect(clock, 0, pal.accent, 255);
    }
    let mut time = Buf::new();
    let _ = write!(
        time,
        "{:02}:{:02}",
        ui.wall.hour.min(23),
        ui.wall.minute.min(59)
    );
    let mut date_buf = [0u8; 10];
    let date = ui.wall.format_date(&mut date_buf);
    let time_fg = if hc && clock_state == State::Pressed {
        full.control_pressed_fg
    } else {
        pal.panel_text
    };
    let date_fg = if hc && clock_state == State::Pressed {
        full.control_pressed_fg
    } else {
        pal.dim
    };
    p.text(
        SANS_SEMIBOLD_14,
        clock.x as i32 + 8,
        clock.y as i32 + 4,
        time.as_str(),
        time_fg,
        255,
    );
    p.text(
        SANS_12,
        clock.x as i32 + 8,
        clock.y as i32 + 23,
        date,
        date_fg,
        255,
    );
}

fn paint_popover_pair(
    p: &mut Painter,
    x: usize,
    y: i32,
    w: usize,
    label: &str,
    value: &str,
    pal: ShellPalette,
) {
    p.text(SANS_12, x as i32, y, label, pal.dim, 255);
    let value_x = x + 82;
    if w > 90 {
        let old = p.replace_clip(Rect::new(value_x, y.max(0) as usize, w.saturating_sub(82), 20));
        p.text(SANS_12, value_x as i32, y, value, pal.menu_text, 255);
        p.restore_clip(old);
    }
}

fn paint_tray_popover(p: &mut Painter, ui: &Ui) {
    let r = layout::tray_popover_rect(ui.work);
    if r.is_empty() || !r.intersects(&p.clip()) {
        return;
    }
    let pal = shell_palette(ui);
    let full = p.palette();
    let pad = theme::spacing::WINDOW_PAD_X;
    let old = p.replace_clip(r);
    p.fill_rect_alpha(r, pal.popover_bg, if full.high_contrast { 255 } else { 252 });
    p.border_rect(r, 0, pal.menu_border, 255);
    let x = r.x + pad;
    let w = r.w.saturating_sub(pad * 2);
    p.text(SANS_SEMIBOLD_14, x as i32, r.y as i32 + 12, "System tray", pal.menu_text, 255);
    p.hline(x, r.y + 34, w, pal.panel_line);
    let mut y = r.y as i32 + 44;
    let net = &ui.system.network;
    let net_text = match net.kind {
        crate::system::NetworkKind::Unavailable => "Unavailable",
        crate::system::NetworkKind::NoInterface => "No interface",
        crate::system::NetworkKind::LinkDown => "No link",
        _ if net.ipv4.is_some() => "Connected",
        _ => "Link up",
    };
    paint_popover_pair(p, x, y, w, "Network", net_text, pal);
    y += 22;
    let mut line = Buf::new();
    if !net.interface.is_empty() {
        let _ = write!(line, "{}  ", net.interface.as_str());
    }
    match net.ipv4 {
        Some(ip) => { let _ = write!(line, "{}", ip); }
        None => { let _ = line.write_str("No IPv4 address"); }
    }
    paint_popover_pair(p, x, y, w, "Interface", line.as_str(), pal);
    y += 22;
    let audio = &ui.system.audio;
    let mut snd = Buf::new();
    if audio.initialized && audio.available && audio.output_count > 0 {
        let vol = crate::system::format_volume(audio.volume, audio.muted);
        let _ = snd.write_str(vol.as_str());
        if let Some(output) = audio.selected_output() {
            let _ = write!(snd, " · {}", output.name.as_str());
        }
    } else if !audio.initialized {
        let _ = snd.write_str("Audio unavailable");
    } else {
        let _ = snd.write_str("No audio output");
    }
    paint_popover_pair(p, x, y, w, "Sound", snd.as_str(), pal);
    y += 22;
    let mut subsystems = Buf::new();
    if matches!(
        net.kind,
        crate::system::NetworkKind::Ethernet
            | crate::system::NetworkKind::Wifi
            | crate::system::NetworkKind::EthernetViaWifiHost
            | crate::system::NetworkKind::Other
    ) {
        let _ = subsystems.write_str("Network");
    }
    if audio.initialized && audio.available && audio.output_count > 0 {
        if !subsystems.as_str().is_empty() { let _ = subsystems.write_str(", "); }
        let _ = subsystems.write_str("Audio");
    }
    if ui.system.capture.initialized && (ui.system.capture.microphone_active || ui.system.capture.camera_active) {
        if !subsystems.as_str().is_empty() { let _ = subsystems.write_str(", "); }
        let _ = subsystems.write_str("Capture");
    }
    if subsystems.as_str().is_empty() {
        let _ = subsystems.write_str("None reported active");
    }
    paint_popover_pair(p, x, y, w, "Active", subsystems.as_str(), pal);
    y += 22;
    let mut date_buf = [0u8; 10];
    let date = ui.wall.format_date(&mut date_buf);
    let mut time = Buf::new();
    let _ = write!(
        time,
        "{:02}:{:02} · {}",
        ui.wall.hour.min(23),
        ui.wall.minute.min(59),
        date
    );
    paint_popover_pair(p, x, y, w, "Clock", time.as_str(), pal);
    y += 28;
    p.hline(x, y as usize, w, pal.panel_line);
    let mut theme_line = Buf::new();
    let _ = write!(
        theme_line,
        "{} theme · {} wallpaper · {} x {}",
        ui.system.prefs.theme.label(),
        ui.system.prefs.wallpaper.label(),
        ui.screen.w,
        ui.screen.h
    );
    let old2 = p.replace_clip(Rect::new(x, (y + 8) as usize, w, 20));
    p.text(SANS_12, x as i32, y + 8, theme_line.as_str(), pal.dim, 255);
    p.restore_clip(old2);
    let settings = layout::tray_settings_rect(ui.work);
    if !settings.is_empty() {
        let state = p.state(settings);
        let (bg, edge, fg) = match state {
            State::Pressed => (
                pal.pressed,
                pal.accent,
                if full.high_contrast {
                    full.control_pressed_fg
                } else {
                    pal.menu_text
                },
            ),
            State::Hover => (pal.hover, pal.accent, pal.menu_text),
            State::Idle => (pal.active, pal.menu_border, pal.menu_text),
        };
        p.fill_rect(settings, bg);
        p.border_rect(settings, 0, edge, 255);
        p.icon(
            Icon::Settings,
            settings.x as i32 + 10,
            settings.y as i32 + 6,
            16,
            if full.high_contrast && state == State::Pressed {
                full.control_pressed_fg
            } else {
                pal.accent
            },
            255,
        );
        p.text(
            SANS_SEMIBOLD_12,
            settings.x as i32 + 34,
            settings.y as i32 + 7,
            "Open Settings",
            fg,
            255,
        );
    }
    p.restore_clip(old);
}

fn paint_launcher_search(p: &mut Painter, rect: Rect, query: &str, pal: ShellPalette) {
    if rect.is_empty() {
        return;
    }
    p.fill_rect_alpha(rect, pal.search_bg, 255);
    p.focus_ring(rect, 0);
    p.icon(Icon::Search, rect.x as i32 + 12, rect.y as i32 + 12, 18, pal.search_text, 255);
    let input = Rect::new(rect.x + 40, rect.y, rect.w.saturating_sub(52), rect.h);
    let old = p.replace_clip(input);
    let x = input.x as i32 + 2;
    let y = rect.y as i32 + (rect.h as i32 - SANS14_LH) / 2;
    if query.is_empty() {
        p.text(SANS_14, x, y, "Search...", pal.search_text, 255);
    }
    let pen = p.text(SANS_14, x, y, query, pal.menu_text, 255);
    p.fill_rect(
        Rect::new(pen.max(0) as usize, (y + 3).max(0) as usize, 2, 16),
        pal.accent,
    );
    p.restore_clip(old);
}

fn paint_menu(p: &mut Painter, ui: &Ui) {
    let menu = layout::menu_rect(ui.work, ui.menu.len());
    if menu.is_empty() || !menu.intersects(&p.clip()) {
        return;
    }
    let pal = shell_palette(ui);
    let old_menu = p.replace_clip(menu);
    // Full-screen launcher is opaque: blending 2M wallpaper pixels on every
    // open costs a visible frame pause on the software compositor.
    p.fill_rect(menu, pal.menu_bg);
    let search = layout::menu_search_rect(ui.work, ui.menu.len());
    paint_launcher_search(p, search, ui.menu.query(), pal);
    let (left, center, right) = layout::launcher_columns(ui.work);
    if left.is_empty() || center.is_empty() || right.is_empty() {
        p.restore_clip(old_menu);
        return;
    }
    let full = p.palette();
    let hc = full.high_contrast;
    let heading_y = left.y.saturating_sub(26) as i32;
    p.text(SANS_SEMIBOLD_14, left.x as i32, heading_y, "Favorites", pal.menu_text, 255);
    p.hline(left.x, left.y.saturating_sub(6), left.w, pal.panel_line);
    for (index, kind) in layout::FAVORITES.iter().enumerate() {
        let rect = layout::launcher_favorites_rect(ui.work, index);
        if rect.is_empty() {
            continue;
        }
        let state = p.state(rect);
        let selected = ui.menu.selected == index;
        match state {
            State::Pressed => p.fill_rect(rect, pal.pressed),
            State::Hover => p.fill_rect(rect, pal.hover),
            State::Idle if selected => p.fill_rect(rect, pal.active),
            _ => {}
        }
        if selected {
            p.focus_ring(rect, 0);
        } else if hc && state != State::Idle {
            p.border_rect(rect, 0, pal.accent, 255);
        }
        let (icon, base_tint) = app_icon(*kind);
        let pressed_hc = hc && state == State::Pressed;
        let tint = if pressed_hc { full.control_pressed_fg } else { base_tint };
        let fg = if pressed_hc { full.control_pressed_fg } else { pal.menu_text };
        let size = 38usize.min(rect.w.saturating_sub(8));
        let ix = rect.x + rect.w.saturating_sub(size) / 2;
        let iy = rect.y + 10;
        p.icon(icon, ix as i32, iy as i32, size, tint, 255);
        let label_y = (iy + size + 7) as i32;
        let label_rect = Rect::new(rect.x + 4, label_y.max(0) as usize, rect.w.saturating_sub(8), 20);
        let old = p.replace_clip(label_rect);
        p.text_centered(SANS_SEMIBOLD_12, (rect.x + rect.w / 2) as i32, label_y, kind.name(), fg, 255);
        p.restore_clip(old);
    }

    let apps = ui.menu.visible_apps();
    let apps_heading = if ui.menu.query().is_empty() { "Applications" } else { "Search results" };
    p.text(SANS_SEMIBOLD_14, center.x as i32, heading_y, apps_heading, pal.menu_text, 255);
    p.hline(center.x, center.y.saturating_sub(6), center.w, pal.panel_line);
    if ui.menu.query().is_empty() {
        for index in 0..apps.len {
            let Some(kind) = apps.get(index) else { continue; };
            let rect = layout::launcher_app_rect(ui.work, index);
            if rect.is_empty() { continue; }
            let state = p.state(rect);
            let selected = ui.menu.selected == layout::FAVORITES.len() + index;
            match state {
                State::Pressed => p.fill_rect(rect, pal.pressed),
                State::Hover => p.fill_rect(rect, pal.hover),
                State::Idle if selected => p.fill_rect(rect, pal.active),
                _ => {}
            }
            if selected {
                p.focus_ring(rect, 0);
            } else if hc && state != State::Idle {
                p.border_rect(rect, 0, pal.accent, 255);
            }
            let (icon, base_tint) = app_icon(kind);
            let pressed_hc = hc && state == State::Pressed;
            let tint = if pressed_hc { full.control_pressed_fg } else { base_tint };
            let fg = if pressed_hc { full.control_pressed_fg } else { pal.menu_text };
            let size = 46usize.min(rect.w.saturating_sub(12));
            let ix = rect.x + rect.w.saturating_sub(size) / 2;
            let iy = rect.y + if rect.h > 100 { 14 } else { 8 };
            p.icon(icon, ix as i32, iy as i32, size, tint, 255);
            let label_y = (iy + size + 8) as i32;
            let label_rect = Rect::new(rect.x + 4, label_y.max(0) as usize, rect.w.saturating_sub(8), 22);
            let old = p.replace_clip(label_rect);
            p.text_centered(SANS_SEMIBOLD_12, (rect.x + rect.w / 2) as i32, label_y, kind.name(), fg, 255);
            p.restore_clip(old);
        }
        if apps.len == 0 {
            let y = center.y as i32 + 32;
            p.text(SANS_14, center.x as i32 + 8, y, "No applications in this section", pal.dim, 255);
        }
    } else {
        let results = ui.menu.search_results(&ui.files);
        let result_offset = ui.menu.result_offset();
        for i in 0..results.len {
            let row = layout::menu_rec_row_rect(ui.work, i, ui.menu.len());
            if row.is_empty() { continue; }
            let state = p.state(row);
            let selected = ui.menu.selected == result_offset + i;
            match state {
                State::Pressed => p.fill_rect(row, pal.pressed),
                State::Hover => p.fill_rect(row, pal.hover),
                State::Idle if selected => p.fill_rect(row, pal.active),
                _ => {}
            }
            if selected {
                p.focus_ring(row, 0);
            } else if hc && state != State::Idle {
                p.border_rect(row, 0, pal.accent, 255);
            }
            let pressed_hc = hc && state == State::Pressed;
            let fg = if pressed_hc { full.control_pressed_fg } else { pal.menu_text };
            let dim = if pressed_hc { full.control_pressed_fg } else { pal.dim };
            let mut meta = Buf::new();
            let row_y = row.y as i32 + (row.h as i32 - SANS12_LH) / 2;
            let (icon, tint, title) = match results.get(i) {
                Some(crate::menu::StartResult::App(kind)) => {
                    let (icon, tint) = app_icon(kind);
                    let _ = meta.write_str("Application");
                    (icon, if pressed_hc { fg } else { tint }, kind.title())
                }
                Some(crate::menu::StartResult::File(raw)) => {
                    let Some(entry) = ui.files.all_entries().nth(raw) else { continue; };
                    let (icon, tint) = if entry.dir {
                        (Icon::Files, Color::from_hex(0xffcf83))
                    } else {
                        (Icon::FileText, Color::from_hex(0x9cc7e8))
                    };
                    if entry.dir { let _ = meta.write_str("Folder"); } else { let _ = meta.write_str("File"); }
                    (icon, if pressed_hc { fg } else { tint }, entry.name())
                }
                None => continue,
            };
            p.icon(icon, row.x as i32 + 8, row.y as i32 + (row.h as i32 - 18) / 2, 18, tint, 255);
            let label = Rect::new(row.x + 34, row.y, row.w.saturating_sub(34 + 90), row.h);
            paint_filename(p, SANS_14, label, title, fg);
            p.text_right(SANS_12, row.right() as i32 - 10, row_y, meta.as_str(), dim, 255);
        }
        if results.len == 0 {
            p.text(SANS_14, center.x as i32 + 8, center.y as i32 + 32, "No matching apps or files", pal.dim, 255);
        }
    }

    p.text(SANS_SEMIBOLD_14, right.x as i32, heading_y, "Categories", pal.menu_text, 255);
    p.hline(right.x, right.y.saturating_sub(6), right.w, pal.panel_line);
    let category_offset = ui.menu.category_offset(&ui.files);
    for (index, category) in crate::menu::LauncherCategory::ALL.iter().enumerate() {
        let rect = layout::launcher_category_rect(ui.work, index);
        if rect.is_empty() { continue; }
        let state = p.state(rect);
        let active = ui.menu.category() == *category;
        let selected = ui.menu.selected == category_offset + index;
        match state {
            State::Pressed => p.fill_rect(rect, pal.pressed),
            State::Hover => p.fill_rect(rect, pal.hover),
            State::Idle if active || selected => p.fill_rect(rect, pal.active),
            _ => {}
        }
        if selected {
            p.focus_ring(rect, 0);
        } else if active {
            p.border_rect(rect, 0, pal.accent, 255);
        }
        let old = p.replace_clip(rect);
        let y = rect.y as i32 + (rect.h as i32 - SANS12_LH) / 2;
        let fg = if hc && state == State::Pressed {
            full.control_pressed_fg
        } else if active {
            pal.menu_text
        } else {
            pal.dim
        };
        p.text(SANS_14, rect.x as i32 + 10, y, category.label(), fg, 255);
        p.restore_clip(old);
    }

    let footer_y = layout::launcher_columns(ui.work).0.y.saturating_sub(6);
    let footer_line = ui.work.bottom().saturating_sub(68);
    p.hline(left.x, footer_line, ui.work.w.saturating_sub(left.x * 2), pal.panel_line);
    let footer_offset = ui.menu.footer_offset(&ui.files);
    for (index, label) in layout::LAUNCHER_FOOTER.iter().enumerate() {
        let rect = layout::launcher_footer_rect(ui.work, index);
        if rect.is_empty() { continue; }
        let state = p.state(rect);
        let selected = ui.menu.selected == footer_offset + index;
        match state {
            State::Pressed => p.fill_rect(rect, pal.pressed),
            State::Hover => p.fill_rect(rect, pal.hover),
            State::Idle if selected => p.fill_rect(rect, pal.active),
            _ => {}
        }
        if selected {
            p.focus_ring(rect, 0);
        } else if hc {
            p.border_rect(rect, 0, pal.panel_line, 255);
        }
        let fg = if hc && state == State::Pressed {
            full.control_pressed_fg
        } else {
            pal.menu_text
        };
        let icon = match index { 0 => Icon::Cpu, 1 => Icon::ArrowUp, _ => Icon::Power };
        p.icon(icon, rect.x as i32 + 10, rect.y as i32 + 10, 20, fg, 255);
        p.text(SANS_SEMIBOLD_12, rect.x as i32 + 38, rect.y as i32 + 12, *label, fg, 255);
    }
    let _ = footer_y;
    p.restore_clip(old_menu);
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

fn paint_window(p: &mut Painter, ui: &Ui, window: &Window) {
    let r = window.rect;
    if r.is_empty() || !shadow_outer(r).intersects(&p.clip()) {
        return;
    }
    let pal = p.palette();
    let focused = ui.wm.focused() == Some(window.id);
    let dark = window.kind == WindowKind::Terminal;
    let radius = if window.restore_rect.is_some() {
        0
    } else {
        theme::WINDOW_RADIUS
    };
    if !pal.high_contrast {
        p.fill_soft_shadow(r, 12, 4, theme::SHADOW, if focused { 72 } else { 52 });
    }
    if !r.intersects(&p.clip()) {
        return;
    }

    if dark {
        p.fill_round_rect(r, radius, pal.term_bg, 255);
    } else {
        p.fill_round_rect(r, radius, pal.window_bg, 255);
    }

    let saved_round = p.replace_round(Some((r, radius)));

    // Titlebar surface.
    let title = window.title_rect();
    if dark {
        p.fill_rect(
            Rect::new(r.x, r.y, r.w, theme::BORDER_W + theme::TITLE_H),
            if focused {
                pal.term_title_active
            } else {
                pal.term_title_inactive
            },
        );
        p.fill_rect(Rect::new(r.x, title.bottom(), r.w, pal.border_w), pal.term_line);
    } else if focused {
        p.gradient_v_alpha(
            Rect::new(r.x, r.y, r.w, theme::BORDER_W + theme::TITLE_H),
            pal.title_active_top,
            pal.title_active_bottom,
            255,
        );
        p.fill_rect_alpha(
            Rect::new(title.x, title.bottom(), title.w, pal.border_w),
            pal.line,
            if pal.high_contrast { 255 } else { 190 },
        );
    } else {
        p.gradient_v_alpha(
            Rect::new(r.x, r.y, r.w, theme::BORDER_W + theme::TITLE_H),
            pal.title_inactive_top,
            pal.title_inactive_bottom,
            255,
        );
        p.fill_rect_alpha(
            Rect::new(title.x, title.bottom(), title.w, pal.border_w),
            pal.line,
            if pal.high_contrast { 255 } else { 150 },
        );
    }

    // Match application colours across pinned tiles, tasks and headers.
    let (icon, base_tint) = match window.kind {
        WindowKind::Editor => (Icon::FileText, theme::ACCENT),
        WindowKind::Tasks => (Icon::Cpu, theme::ACCENT),
        WindowKind::Terminal => (Icon::Terminal, pal.term_prompt),
        WindowKind::Files => (Icon::Files, theme::ACCENT_STRONG),
        WindowKind::About => (Icon::About, theme::TILE_VIOLET_B),
        WindowKind::Viewer => (Icon::FileText, theme::ACCENT_STRONG),
        WindowKind::Browser => (Icon::AppWindow, Color::from_hex(0x2f67d8)),
        WindowKind::Exchange => (Icon::Downloads, Color::from_hex(0x2d7f78)),
        WindowKind::Settings => (Icon::Settings, Color::from_hex(0x3e6aa8)),
        WindowKind::Devices => (Icon::Cpu, Color::from_hex(0x7b5bc7)),
        WindowKind::Properties => (Icon::Display, Color::from_hex(0xaa6035)),
        WindowKind::WinApp => (Icon::AppWindow, Color::from_hex(0x2f67d8)),
    };
    let tint = if pal.high_contrast {
        if focused { pal.focus_ring } else { pal.accent }
    } else {
        base_tint
    };
    p.icon(
        icon,
        title.x as i32 + 12,
        title.y as i32 + 7,
        20,
        tint,
        if focused || pal.high_contrast { 255 } else { 164 },
    );
    let text = if dark { pal.term_fg } else { pal.title_text };
    let old_title = p.replace_clip(Rect::new(
        title.x,
        title.y,
        window.minimize_rect().x.saturating_sub(title.x + 4),
        title.h,
    ));
    let winapp_info = if window.kind == WindowKind::WinApp {
        crate::winapps::active_info()
    } else {
        None
    };
    p.text(
        SANS_SEMIBOLD_14,
        title.x as i32 + 40,
        title.y as i32 + 7,
        if window.kind == WindowKind::Editor {
            ui.note
                .id
                .and_then(|id| ui.desk.home.entry(id))
                .map_or("Text editor", |e| e.name)
        } else if window.kind == WindowKind::Viewer {
            ui.viewed_file
                .as_ref()
                .map_or("File viewer", |file| file.name())
        } else if window.kind == WindowKind::WinApp {
            winapp_info
                .as_ref()
                .map_or("Win64 App", |info| info.title())
        } else {
            window.kind.title()
        },
        text,
        if focused || pal.high_contrast { 255 } else { 210 },
    );
    p.restore_clip(old_title);
    // Caption buttons.
    let cap_color = if dark { pal.term_caption } else { pal.caption_fg };
    let cap_alpha = if focused || pal.high_contrast { 255 } else { 177 };
    let maximize_icon = if window.restore_rect.is_some() {
        Icon::Restore
    } else {
        Icon::Maximize
    };
    for (button, icon) in [
        (window.minimize_rect(), Icon::Minimize),
        (window.maximize_rect(), maximize_icon),
        (window.close_rect(), Icon::Close),
    ] {
        if button.is_empty() {
            continue;
        }
        let state = p.state(button);
        let close = icon == Icon::Close;
        let (bg, fg) = match state {
            State::Idle => {
                p.icon_centered(icon, button, 18, cap_color, cap_alpha);
                continue;
            }
            State::Hover if close => (pal.danger, pal.on_danger),
            State::Pressed if close => (pal.danger_pressed, pal.on_danger),
            State::Hover if dark && !pal.high_contrast => (Color::from_hex(0x485b80), WHITE),
            State::Hover => (pal.control_hover_selected_bg, pal.selected_text),
            State::Pressed => (pal.accent_strong, pal.on_accent),
        };
        p.fill_round_rect(button, theme::radius::SM, bg, 255);
        p.icon_centered(icon, button, 18, fg, 255);
    }

    // App content.
    let client = window.client_rect();
    match window.kind {
        WindowKind::Editor => tide::editor(p, ui, client, focused),
        WindowKind::Tasks => tide::tasks(p, ui, client),
        WindowKind::Terminal => paint_terminal(p, ui, client, focused),
        WindowKind::Files => paint_files(p, ui, client),
        WindowKind::About => paint_about(p, ui, client),
        WindowKind::Settings => paint_settings(p, ui, client),
        WindowKind::Devices => paint_devices(p, ui, client),
        WindowKind::Properties => paint_properties(p, ui, client),
        WindowKind::Viewer => {
            // Leave room for the grip and the rounded lower corners.
            p.fill_rect(client, pal.window_client);
            let dirty = p.clip().intersect(&Rect::new(
                client.x,
                client.y,
                client.w,
                client.h.saturating_sub(theme::WINDOW_RADIUS),
            ));
            if !dirty.is_empty() {
                let bounds = crate::layout::viewer_bounds(client);
                ui.viewer.paint(p.surface, bounds, dirty);
                let search = ui.viewer.search_rect(bounds);
                match p.state(search) {
                    State::Pressed => p.fill_round_rect(search, theme::radius::MD, pal.accent, 48),
                    State::Hover => p.border_rect(search, theme::radius::MD, pal.accent_strong, 255),
                    State::Idle => {}
                }
            }
        }
        WindowKind::Browser => {
            p.fill_rect(client, pal.window_client);
            let dirty = p.clip().intersect(&Rect::new(
                client.x,
                client.y,
                client.w,
                client.h.saturating_sub(theme::WINDOW_RADIUS),
            ));
            if !dirty.is_empty() {
                ui.browser.paint(p.surface, client, dirty);
            }
        }
        WindowKind::Exchange => {
            p.fill_rect(client, pal.window_client);
            let dirty = p.clip().intersect(&Rect::new(
                client.x,
                client.y,
                client.w,
                client.h.saturating_sub(theme::WINDOW_RADIUS),
            ));
            if !dirty.is_empty() {
                ui.exchange.paint(p.surface, client, dirty);
            }
        }
        WindowKind::WinApp => {
            p.fill_rect(client, pal.window_client);
            let dirty = p.clip().intersect(&Rect::new(
                client.x,
                client.y,
                client.w,
                client.h.saturating_sub(theme::WINDOW_RADIUS),
            ));
            if !dirty.is_empty() {
                crate::winapps::paint(p, client);
            }
        }
    }

    if window.restore_rect.is_none() {
        let grip = window.resize_grip_rect();
        if grip.w >= 10 && grip.h >= 10 {
            let hot = p.state(grip) != State::Idle;
            let grip_color = if hot {
                pal.on_accent
            } else if dark {
                pal.term_dim
            } else {
                pal.dim_text
            };
            if hot {
                p.fill_round_rect(grip, theme::radius::SM, pal.accent_strong, 255);
            }
            for (i, j) in [(1, 0), (0, 1), (2, 0), (1, 1), (0, 2)] {
                p.fill_round_rect(
                    Rect::new(grip.right() - 3 - i * 3, grip.bottom() - 3 - j * 3, 2, 2),
                    1,
                    grip_color,
                    if hot || pal.high_contrast { 255 } else { 135 },
                );
            }
        }
    }

    p.replace_round(saved_round);

    let border = match (focused, dark) {
        (true, true) => pal.term_border_active,
        (true, false) => pal.border_active,
        (false, true) => pal.term_border_inactive,
        (false, false) => pal.border_inactive,
    };
    let border_alpha = if pal.high_contrast {
        255
    } else if focused {
        230
    } else {
        180
    };
    p.border_rect(r, radius, border, border_alpha);
}

fn paint_terminal(p: &mut Painter, ui: &Ui, client: Rect, focused: bool) {
    if client.is_empty() || !client.intersects(&p.clip()) {
        return;
    }
    let pal = p.palette();
    p.fill_rect(client, pal.term_bg);
    let grid = layout::terminal_grid(client);
    let area = grid.area;
    let advance = grid.advance;
    let height = grid.height;
    let cols = grid.columns;
    if area.h < height || cols == 0 {
        return;
    }
    let terminal = &ui.terminal;
    let view = terminal.viewport(cols, grid.rows);
    let browsing = view.rows_below() != 0;
    if view.total > view.visible && view.visible > 0 {
        let length = view.visible * height;
        let thumb = (view.visible * length / view.total).max(12).min(length);
        let offset = (length - thumb) * view.first / (view.total - view.visible);
        let left = client.right() - 9;
        p.fill_round_rect(Rect::new(left, area.y, 4, length), theme::radius::XS, pal.term_dim, 38);
        let color = if browsing {
            pal.term_prompt
        } else {
            pal.term_dim
        };
        p.fill_round_rect(
            Rect::new(left, area.y + offset, 4, thumb),
            theme::radius::XS,
            color,
            if pal.high_contrast { 255 } else { 210 },
        );
    }
    let old = p.replace_clip(area);
    let x = area.x as i32;
    let mut skipped = view.first;
    let mut row = 0;
    for index in 0..terminal.line_count() {
        if row == view.visible {
            break;
        }
        let Some(line) = terminal.line(index) else {
            break;
        };
        let parts = line.columns().div_ceil(cols).max(1);
        if skipped >= parts {
            skipped -= parts;
            continue;
        }
        let text = line.as_str();
        let color = if text.contains("failed") || text.starts_with("unknown command") {
            pal.term_err
        } else if text.starts_with("PE-KERNEL:") || text.starts_with("Hello from") {
            pal.term_ok
        } else if text.starts_with("[pe-kernel]")
            || text.starts_with("RustOS")
            || text.starts_with("type 'help'")
        {
            pal.term_dim
        } else {
            pal.term_fg
        };
        // The output grid counts Unicode glyphs, not UTF-8 bytes.
        for part in (skipped..parts).take(view.visible - row) {
            let y = (area.y + row * height) as i32;
            row += 1;
            if !p.touches(area.x, y as usize, area.w, height) {
                continue;
            }
            let piece = line.segment(part * cols, cols);
            if let Some(rest) = piece.strip_prefix("rustos> ").filter(|_| part == 0) {
                let pen = p.text(MONO_13, x, y, "rustos> ", pal.term_prompt, 255);
                p.text(MONO_13, pen, y, rest, pal.term_fg, 255);
            } else {
                p.text(MONO_13, x, y, piece, color, 255);
            }
        }
        skipped = 0;
    }
    let y = area.y + view.visible * height;
    if browsing {
        let mut counter = Buf::new();
        let _ = write!(
            counter,
            "Rows {}–{} of {}",
            view.first + 1,
            view.first + view.visible,
            view.total
        );
        p.text(
            SANS_SEMIBOLD_12,
            x,
            y as i32,
            counter.as_str(),
            pal.term_prompt,
            255,
        );
        if area.w >= 300 {
            p.text_right(
                SANS_12,
                area.right() as i32,
                y as i32,
                "Type to return to input",
                pal.term_dim,
                255,
            );
        }
        p.restore_clip(old);
        return;
    }
    let pen = p.text(MONO_13, x, y as i32, "rustos> ", pal.term_prompt, 255) as usize;
    let Some((input_rect, offset)) = layout::terminal_input(client, terminal) else {
        p.restore_clip(old);
        return;
    };
    match p.state(input_rect) {
        State::Pressed => p.fill_rect_alpha(input_rect, pal.term_prompt, 58),
        State::Hover => p.fill_rect_alpha(input_rect, pal.term_prompt, 24),
        State::Idle => {}
    }
    let cursor = terminal.cursor();
    let input = &terminal.input().as_str()[offset..];
    p.text(MONO_13, pen as i32, y as i32, input, pal.term_fg, 255);
    let caret = pen + (cursor - offset) * advance;
    if focused {
        p.fill_rect(Rect::new(caret, y + 2, 2, 15), pal.term_cursor);
    } else {
        p.hline(caret, y + 16, advance - 1, pal.term_dim);
    }
    p.restore_clip(old);
}

fn paint_files(p: &mut Painter, ui: &Ui, client: Rect) {
    if client.is_empty() || !client.intersects(&p.clip()) {
        return;
    }
    let pal = p.palette();
    let pad_x = theme::spacing::WINDOW_PAD_X;
    p.fill_rect(client, pal.window_client);

    // Toolbar row.
    let toolbar = Rect::new(
        client.x,
        client.y,
        client.w,
        layout::FM_TOOLBAR_H.min(client.h),
    );
    p.fill_rect(toolbar, pal.header_bg);
    if toolbar.h > 0 {
        p.fill_rect_alpha(
            Rect::new(toolbar.x, toolbar.bottom().saturating_sub(1), toolbar.w, 1),
            pal.line,
            if pal.high_contrast { 255 } else { 200 },
        );
    }
    for (rect, icon) in [
        (layout::file_home_rect(client), Icon::Home),
        (layout::file_up_rect(client), Icon::ArrowUp),
    ] {
        let state = p.control_state(rect, true, false);
        let style = p.control_surface(
            state,
            rect,
            theme::radius::CONTROL,
            false,
            theme::ControlEmphasis::Subtle,
        );
        let fg = if state == crate::controls::ControlState::Idle {
            pal.dim_text
        } else {
            style.fg
        };
        p.icon_centered(icon, rect, 18, fg, 255);
    }
    let search = layout::file_search_rect(client);
    let crumb = crate::workspace::path_rect(client, ui.desk.folder.is_some());
    if ui.desk.folder.is_some() {
        let r = crate::workspace::new_button(client);
        let state = p.control_state(r, true, false);
        let style = p.control_surface(
            state,
            r,
            theme::radius::CONTROL,
            false,
            theme::ControlEmphasis::Primary,
        );
        p.text_centered(
            SANS_SEMIBOLD_12,
            (r.x + r.w / 2) as i32,
            r.y as i32 + 5,
            "+ New folder",
            style.fg,
            style.alpha,
        );
    }
    if !crumb.is_empty() {
        p.fill_round_rect(crumb, theme::radius::MD, pal.input_bg, 255);
        let state = p.control_state(crumb, true, false);
        if state != crate::controls::ControlState::Idle {
            p.control_surface(
                state,
                crumb,
                theme::radius::MD,
                false,
                theme::ControlEmphasis::Subtle,
            );
        }
        p.border_rect(
            crumb,
            theme::radius::MD,
            if state == crate::controls::ControlState::Idle {
                pal.border_inactive
            } else {
                pal.focus_ring
            },
            255,
        );
        paint_breadcrumb(p, crumb, ui.files.cwd());
    }
    let active =
        ui.files.searching() && ui.wm.focused_window().map(|w| w.kind) == Some(WindowKind::Files);
    search_field(p, search, ui.files.query(), "Search", active);

    // Sidebar below the toolbar.
    let body_y = client.y.saturating_add(layout::FM_TOOLBAR_H);
    let body_h = client.h.saturating_sub(layout::FM_TOOLBAR_H);
    let sidebar_w = layout::FM_SIDEBAR_W.min(client.w);
    let sidebar = Rect::new(client.x, body_y, sidebar_w, body_h);
    if !sidebar.is_empty() {
        p.fill_rect(sidebar, pal.sidebar_bg);
        if sidebar.right() < client.right() {
            p.fill_rect(
                Rect::new(sidebar.right().saturating_sub(1), sidebar.y, 1, sidebar.h),
                pal.line,
            );
        }
        paint_sidebar(p, client, ui.files.cwd());
    }

    // Main file list column (starts below the full-width toolbar).
    let list = layout::file_list_rect(client);
    if list.is_empty() || body_h == 0 {
        return;
    }
    let list_area = Rect::new(list.x, body_y, list.w, body_h);
    p.fill_rect(list_area, pal.window_client);
    let head_h = layout::FM_HEADER_H.saturating_sub(layout::FM_TOOLBAR_H);
    let head = Rect::new(list.x, body_y, list.w, head_h);
    let show_type = list.w >= 400;
    let size_x = list
        .right()
        .saturating_sub(if show_type { 162 } else { 80 });
    let type_x = list.right().saturating_sub(70);
    let head_y = head.y as i32 + (head_h as i32 - SANS12_LH) / 2;
    let head_color = pal.dim_text;
    p.text(
        SANS_SEMIBOLD_12,
        list.x as i32 + 14,
        head_y,
        "NAME",
        head_color,
        255,
    );
    p.text(
        SANS_SEMIBOLD_12,
        size_x as i32,
        head_y,
        "SIZE",
        head_color,
        255,
    );
    if show_type {
        p.text(
            SANS_SEMIBOLD_12,
            type_x as i32,
            head_y,
            "TYPE",
            head_color,
            255,
        );
    }
    p.fill_rect_alpha(
        Rect::new(list.x, head.bottom().saturating_sub(1), list.w, 1),
        pal.line,
        if pal.high_contrast { 255 } else { 190 },
    );

    let rows = FileManager::rows_for_height(client.h, layout::FM_HEADER_H, theme::ROW_H);
    let mut any = false;
    for visible in 0..rows {
        let row = layout::file_row_rect(client, visible);
        if row.is_empty() || row.bottom() > client.bottom() {
            break;
        }
        let index = ui.files.top() + visible;
        let Some(entry) = ui.files.entry(index) else {
            break;
        };
        any = true;
        if !row.intersects(&p.clip()) {
            continue;
        }
        let selected = index == ui.files.selected_index();
        let state = p.control_state(row, true, false);
        let style = p.control_surface(
            state,
            crate::geom::inset(row, 2),
            theme::radius::SM,
            selected,
            theme::ControlEmphasis::Subtle,
        );
        let text_color = if state == crate::controls::ControlState::Pressed {
            style.fg
        } else if selected {
            pal.selected_text
        } else {
            pal.text
        };
        let meta_color = if state == crate::controls::ControlState::Pressed {
            style.fg
        } else if selected {
            pal.selected_text
        } else {
            pal.dim_text
        };
        if selected {
            p.fill_round_rect(
                Rect::new(row.x + 2, row.y + 5, 3, row.h.saturating_sub(10)),
                1,
                if state == crate::controls::ControlState::Pressed && pal.high_contrast {
                    style.fg
                } else {
                    pal.accent
                },
                255,
            );
        } else if row.bottom() < list.bottom() {
            p.fill_rect_alpha(
                Rect::new(
                    row.x + 10,
                    row.bottom().saturating_sub(1),
                    row.w.saturating_sub(20),
                    1,
                ),
                pal.line,
                if pal.high_contrast { 180 } else { 90 },
            );
        }

        let iy = row.y as i32 + (theme::ROW_H as i32 - 16) / 2;
        if entry.dir {
            // Filled warm-yellow folder, matching the Lumen file manager.
            let fx = row.x as i32 + 12;
            let fy = iy;
            p.fill_round_rect(
                Rect::new(fx as usize + 1, fy as usize, 7, 4),
                1,
                Color::from_hex(0xffdc82),
                255,
            );
            p.fill_round_rect_gradient(
                Rect::new(fx as usize, fy as usize + 3, 16, 12),
                2,
                Color::from_hex(0xffd26b),
                Color::from_hex(0xf2ad36),
                255,
            );
            p.fill_rect_alpha(
                Rect::new(fx as usize + 2, fy as usize + 4, 12, 1),
                Color::from_hex(0xfff0c4),
                180,
            );
        } else {
            p.icon(
                Icon::FileText,
                row.x as i32 + 12,
                iy,
                16,
                if pal.high_contrast {
                    text_color
                } else {
                    theme::FM_FILE
                },
                255,
            );
        }

        let face = if selected { SANS_SEMIBOLD_14 } else { SANS_14 };
        let text_y = row.y as i32 + (theme::ROW_H as i32 - SANS14_LH) / 2;
        let name_limit = size_x.saturating_sub(row.x).saturating_sub(46);
        let label = Rect::new(row.x + 36, row.y, name_limit, row.h);
        paint_filename(p, face, label, entry.name(), text_color);

        let mut size_buf = Buf::new();
        if entry.dir {
            let _ = write!(size_buf, "—");
        } else {
            format_size(&mut size_buf, entry.size);
        }
        p.text(
            SANS_14,
            size_x as i32,
            text_y,
            size_buf.as_str(),
            meta_color,
            255,
        );
        if show_type {
            p.text(
                SANS_14,
                type_x as i32,
                text_y,
                if entry.dir {
                    "Folder"
                } else if entry
                    .name()
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
                {
                    "Win64"
                } else {
                    "File"
                },
                meta_color,
                255,
            );
        }
    }
    if any && ui.files.len().saturating_sub(ui.files.top()) < rows && list.w >= 270 {
        let hint = if ui.files.selected().is_some_and(|file| {
            !file.dir
                && file
                    .name()
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        }) {
            "Double-click or press Enter to run"
        } else {
            "Double-click or press Enter to open"
        };
        p.text(
            SANS_12,
            list.x as i32 + pad_x as i32,
            client.bottom() as i32 - 23,
            hint,
            pal.dim_text,
            255,
        );
    }
    if !any {
        let y = list.y as i32 + layout::FM_HEADER_H as i32 + 30;
        p.text_centered(
            SANS_12,
            (list.x + list.w / 2) as i32,
            y,
            if ui.files.query().is_empty() {
                "Empty folder"
            } else {
                "No matching files"
            },
            pal.dim_text,
            255,
        );
    }
}

/// Preserve useful file extensions when the name column is narrow.
fn paint_filename(p: &mut Painter, face: &Face, rect: Rect, name: &str, color: Color) {
    if !rect.intersects(&p.clip()) {
        return;
    }
    let old = p.replace_clip(rect);
    let x = rect.x as i32;
    let y = rect.y as i32 + (rect.h as i32 - face.line_height as i32) / 2;
    if measure_text(face, name) <= rect.w as i32 {
        p.text(face, x, y, name, color, 255);
    } else {
        let suffix = name
            .rfind('.')
            .map(|i| &name[i..])
            .filter(|s| measure_text(face, s) < rect.w as i32 / 2)
            .unwrap_or("");
        let room = rect.w as i32 - measure_text(face, "…") - measure_text(face, suffix);
        let mut width = 0;
        let mut end = 0;
        for ch in name.chars() {
            width += face.glyph(ch).map_or(9, |glyph| glyph.advance as i32);
            if width > room {
                break;
            }
            end += ch.len_utf8();
        }
        let pen = p.text(face, x, y, &name[..end], color, 255);
        let pen = p.text(face, pen, y, "…", color, 255);
        p.text(face, pen, y, suffix, color, 255);
    }
    p.restore_clip(old);
}

fn paint_breadcrumb(p: &mut Painter, pill: Rect, path: &str) {
    let pal = p.palette();
    let old_clip = p.replace_clip(Rect::new(
        pill.x + 10,
        pill.y,
        pill.w.saturating_sub(20),
        pill.h,
    ));
    let y = pill.y as i32 + (pill.h as i32 - SANS14_LH) / 2;
    let name = path
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Home");
    let parent = path.trim_end_matches(name).trim_end_matches('/');
    let mut x = pill.x as i32 + 10;
    let prefix = if parent.is_empty() {
        "Home"
    } else {
        parent.trim_start_matches('/')
    };
    if path != "/"
        && !path.is_empty()
        && measure_text(SANS_14, prefix) + measure_text(SANS_SEMIBOLD_14, name) + 40 < pill.w as i32
    {
        x = p.text(SANS_14, x, y, prefix, pal.dim_text, 255) + 4;
        p.icon(Icon::ChevronRight, x, y + 3, 13, pal.dim_text, 255);
        x += 16;
    }
    p.text(SANS_SEMIBOLD_14, x, y, name, pal.text, 255);
    p.restore_clip(old_clip);
}

fn paint_sidebar(p: &mut Painter, client: Rect, cwd: &str) {
    let pal = p.palette();
    let y = client.y + layout::FM_TOOLBAR_H + 10;
    if y + SANS12_LH as usize > client.bottom() {
        return;
    }
    if client.h >= 200 {
        p.text(
            SANS_SEMIBOLD_12,
            client.x as i32 + theme::spacing::WINDOW_PAD_X as i32,
            y as i32,
            "PLACES",
            pal.dim_text,
            255,
        );
    }
    for (i, (icon, label, path)) in [
        (Icon::Home, "Boot", "/"),
        (Icon::Desktop, "EFI", "/EFI"),
        (Icon::Files, "RustOS", "/EFI/RustOS"),
        (Icon::Desktop, "Desktop", "Desktop"),
    ]
    .into_iter()
    .enumerate()
    {
        let row = layout::file_place_rect(client, i);
        if row.is_empty() {
            continue;
        }
        let active =
            cwd.eq_ignore_ascii_case(path) || (path == "Desktop" && cwd.starts_with("Desktop/"));
        let state = p.control_state(row, true, false);
        let style = p.control_surface(
            state,
            row,
            theme::radius::CONTROL,
            active,
            theme::ControlEmphasis::Subtle,
        );
        let pressed = state == crate::controls::ControlState::Pressed;
        let icon_color = if pressed {
            style.fg
        } else if active {
            pal.accent_strong
        } else {
            pal.dim_text
        };
        let label_color = if pressed {
            style.fg
        } else if active {
            pal.selected_text
        } else {
            pal.text
        };
        p.icon(
            icon,
            row.x as i32 + 8,
            row.y as i32 + 6,
            18,
            icon_color,
            255,
        );
        let face = if active { SANS_SEMIBOLD_14 } else { SANS_14 };
        p.text(
            face,
            row.x as i32 + 34,
            row.y as i32 + 5,
            label,
            label_color,
            255,
        );
    }
}

fn paint_scrollbar(p: &mut Painter, track: Rect, first: usize, visible: usize, total: usize) {
    if track.h < 12 || total <= visible || visible == 0 {
        return;
    }
    let pal = p.palette();
    let length = (track.h * visible / total).max(14).min(track.h);
    let max_first = total.saturating_sub(visible);
    let offset = (track.h - length) * first.min(max_first) / max_first.max(1);
    p.fill_round_rect(
        track,
        theme::radius::XS,
        pal.dim_text,
        if pal.high_contrast { 90 } else { 35 },
    );
    p.fill_round_rect(
        Rect::new(track.x, track.y + offset, track.w, length),
        theme::radius::XS,
        pal.accent,
        if pal.high_contrast { 255 } else { 170 },
    );
}

fn paint_settings(p: &mut Painter, ui: &Ui, client: Rect) {
    if client.is_empty() || !client.intersects(&p.clip()) {
        return;
    }
    let pal = p.palette();
    let pad_x = theme::spacing::WINDOW_PAD_X;
    p.fill_rect(client, pal.window_client);
    let sys = &ui.system;
    p.text(
        SANS_SEMIBOLD_16,
        client.x as i32 + pad_x as i32,
        client.y as i32 + 9,
        "System Settings",
        pal.text,
        255,
    );
    p.text(
        SANS_12,
        client.x as i32 + pad_x as i32,
        client.y as i32 + 28,
        "Real device state · preferences saved to .rustos-settings",
        pal.dim_text,
        255,
    );
    p.hline(
        client.x + pad_x,
        client.y + 42,
        client.w.saturating_sub(pad_x * 2),
        pal.line,
    );

    let content = crate::system::settings_content(client);
    let old = p.replace_clip(content);
    let visible = crate::system::settings_visible_rows(client);
    for slot in 0..visible {
        let row = sys.settings_scroll + slot;
        if row >= crate::system::SETTINGS_ROWS {
            break;
        }
        let rect = crate::system::settings_row_rect(client, row, sys.settings_scroll);
        if rect.is_empty() {
            continue;
        }
        if matches!(row, 0 | 5 | 9 | 15) {
            p.text(
                SANS_SEMIBOLD_12,
                rect.x as i32 + 2,
                rect.y as i32 + 8,
                match row {
                    0 => "NETWORK",
                    5 => "SOUND",
                    9 => "MICROPHONE & CAMERA",
                    _ => "DISPLAY & WORKSPACE",
                },
                pal.accent,
                255,
            );
            p.hline(
                rect.x + 2,
                rect.y + rect.h.saturating_sub(5),
                rect.w.saturating_sub(4),
                pal.line,
            );
            continue;
        }

        let interactive = matches!(row, 6 | 7 | 8 | 10 | 11 | 12 | 13 | 16 | 17 | 18);
        let enabled = match row {
            6..=8 => sys.audio.available && sys.audio.output_count > 0,
            10 => {
                sys.capture.initialized
                    && sys.capture.microphone_available
                    && sys.capture.microphone_count > 0
            }
            11 => sys.capture.initialized && sys.capture.microphone_available,
            12 => {
                sys.capture.initialized
                    && sys.capture.camera_available
                    && sys.capture.camera_count > 0
            }
            13 => sys.capture.initialized && sys.capture.camera_available,
            16..=18 => true,
            _ => true,
        };
        let focused = interactive && sys.settings_focus == row;
        if focused {
            p.control_surface(
                crate::controls::ControlState::Focused,
                rect,
                theme::radius::CONTROL,
                false,
                theme::ControlEmphasis::Subtle,
            );
        } else if interactive && enabled {
            let row_state = p.control_state(rect, true, false);
            if row_state != crate::controls::ControlState::Idle {
                p.control_surface(
                    row_state,
                    rect,
                    theme::radius::CONTROL,
                    false,
                    theme::ControlEmphasis::Subtle,
                );
            }
        }

        let label = match row {
            1 => "Connection",
            2 => "IPv4 / netmask",
            3 => "Gateway",
            4 => "DNS",
            6 => "Audio output",
            7 => "Volume",
            8 => "Mute",
            10 => "Microphone",
            11 => "Microphone input",
            12 => "Camera",
            13 => "Camera preview",
            14 => "Capture status",
            16 => "Resolution",
            17 => "Theme",
            18 => "Wallpaper",
            19 => "Settings",
            _ => "",
        };
        let label_w = (rect.w * 33 / 100).clamp(102, 178);
        p.text(
            SANS_SEMIBOLD_12,
            rect.x as i32 + 9,
            rect.y as i32 + (rect.h as i32 - SANS12_LH) / 2,
            label,
            if !enabled {
                pal.control_disabled_fg
            } else {
                pal.text
            },
            255,
        );
        let value_x = rect.x + label_w;
        let controls_w = if matches!(row, 6 | 7 | 10 | 12 | 16 | 17 | 18) {
            74
        } else if matches!(row, 8 | 11 | 13) {
            94
        } else {
            8
        };
        let value_rect = Rect::new(
            value_x,
            rect.y,
            rect.right().saturating_sub(controls_w).saturating_sub(value_x),
            rect.h,
        );
        let value_color = if !enabled {
            pal.control_disabled_fg
        } else if interactive {
            pal.accent_strong
        } else {
            pal.text
        };
        match row {
            1 => {
                let text = crate::system::network_status_text(&sys.network);
                paint_filename(p, SANS_14, value_rect, text.as_str(), value_color);
            }
            2 => {
                let ip = crate::system::format_ip(sys.network.ipv4);
                let mask = crate::system::format_ip(sys.network.netmask);
                let mut text = Buf::new();
                let _ = write!(text, "{} / {}", ip.as_str(), mask.as_str());
                paint_filename(p, SANS_14, value_rect, text.as_str(), value_color);
            }
            3 => {
                let text = crate::system::format_ip(sys.network.gateway);
                paint_filename(p, SANS_14, value_rect, text.as_str(), value_color);
            }
            4 => {
                let a = crate::system::format_ip(sys.network.dns[0]);
                let b = crate::system::format_ip(sys.network.dns[1]);
                let mut text = Buf::new();
                let _ = write!(text, "{} · {}", a.as_str(), b.as_str());
                paint_filename(p, SANS_14, value_rect, text.as_str(), value_color);
            }
            6 => {
                let text = if !sys.audio.initialized {
                    crate::system::FixedStr::new("Audio service not connected")
                } else if !sys.audio.available || sys.audio.output_count == 0 {
                    crate::system::FixedStr::new("No audio output")
                } else {
                    crate::system::selected_audio_text(&sys.audio)
                };
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text.as_str(), value_color);
            }
            7 => {
                let text = if enabled {
                    crate::system::format_volume(sys.audio.volume, sys.audio.muted)
                } else {
                    crate::system::FixedStr::new("Unavailable")
                };
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text.as_str(), value_color);
            }
            8 => {
                let text = if enabled {
                    if sys.audio.muted { "ON" } else { "OFF" }
                } else {
                    "Unavailable"
                };
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text, value_color);
            }
            10 => {
                let text = crate::system::selected_capture_text(
                    sys.capture.initialized,
                    sys.capture.microphone_available,
                    sys.capture.selected_microphone(),
                    "microphone",
                );
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text.as_str(), value_color);
            }
            11 => {
                let text = if enabled {
                    if sys.capture.microphone_active {
                        "Recording"
                    } else {
                        "Off"
                    }
                } else {
                    "Unavailable"
                };
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text, value_color);
            }
            12 => {
                let text = crate::system::selected_capture_text(
                    sys.capture.initialized,
                    sys.capture.camera_available,
                    sys.capture.selected_camera(),
                    "camera",
                );
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text.as_str(), value_color);
            }
            13 => {
                let text = if enabled {
                    if sys.capture.camera_active {
                        "Previewing"
                    } else {
                        "Off"
                    }
                } else {
                    "Unavailable"
                };
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text, value_color);
            }
            14 => {
                let text = if !sys.capture.initialized {
                    "Capture service not connected"
                } else if sys.capture.detail.is_empty() {
                    "Availability reported by capture service"
                } else {
                    sys.capture.detail.as_str()
                };
                paint_filename(p, SANS_14, value_rect, text, value_color);
            }
            16 => {
                let mut text = Buf::new();
                let resolution = crate::system::format_resolution(sys.prefs.resolution);
                let _ = write!(
                    text,
                    "{} (current {} x {})",
                    resolution.as_str(),
                    ui.screen.w,
                    ui.screen.h
                );
                paint_filename(p, SANS_SEMIBOLD_12, value_rect, text.as_str(), value_color);
            }
            17 => {
                paint_filename(
                    p,
                    SANS_SEMIBOLD_12,
                    value_rect,
                    sys.prefs.theme.label(),
                    value_color,
                );
            }
            18 => {
                paint_filename(
                    p,
                    SANS_SEMIBOLD_12,
                    value_rect,
                    sys.prefs.wallpaper.label(),
                    value_color,
                );
            }
            19 => {
                let status = if sys.settings_status.is_empty() {
                    "Defaults"
                } else {
                    sys.settings_status.as_str()
                };
                paint_filename(p, SANS_14, value_rect, status, value_color);
            }
            _ => {}
        }

        if interactive {
            let left = Rect::new(rect.right().saturating_sub(68), rect.y + 4, 30, rect.h - 8);
            let right = Rect::new(rect.right().saturating_sub(34), rect.y + 4, 30, rect.h - 8);
            let button = |p: &mut Painter, r: Rect, label: &str, on: bool| {
                let state = p.control_state(r, on, false);
                let style = p.control_surface(
                    state,
                    r,
                    theme::radius::CONTROL,
                    false,
                    theme::ControlEmphasis::Secondary,
                );
                p.text_centered(
                    SANS_SEMIBOLD_12,
                    (r.x + r.w / 2) as i32,
                    r.y as i32 + 4,
                    label,
                    style.fg,
                    style.alpha,
                );
            };
            match row {
                6 | 10 | 12 | 16 | 17 | 18 => {
                    button(p, left, "<", enabled);
                    button(p, right, ">", enabled);
                }
                7 => {
                    button(p, left, "-", enabled);
                    button(p, right, "+", enabled);
                }
                8 | 11 | 13 => {
                    let toggle = Rect::new(
                        rect.right().saturating_sub(94),
                        rect.y + 4,
                        90,
                        rect.h - 8,
                    );
                    let on = enabled
                        && match row {
                            8 => sys.audio.muted,
                            11 => sys.capture.microphone_active,
                            _ => sys.capture.camera_active,
                        };
                    let state = p.control_state(toggle, enabled, false);
                    let emphasis = if on {
                        theme::ControlEmphasis::Primary
                    } else {
                        theme::ControlEmphasis::Secondary
                    };
                    let style = p.control_surface(
                        state,
                        toggle,
                        theme::radius::CONTROL,
                        false,
                        emphasis,
                    );
                    p.text_centered(
                        SANS_SEMIBOLD_12,
                        (toggle.x + toggle.w / 2) as i32,
                        toggle.y as i32 + 4,
                        match (row, on) {
                            (8, true) => "Muted",
                            (8, false) => "Live",
                            (11, true) => "Recording",
                            (11, false) => "Off",
                            (_, true) => "Previewing",
                            (_, false) => "Off",
                        },
                        style.fg,
                        style.alpha,
                    );
                }
                _ => {}
            }
        }
    }
    p.restore_clip(old);
    paint_scrollbar(
        p,
        Rect::new(
            client.right().saturating_sub(7),
            content.y,
            3,
            content.h,
        ),
        sys.settings_scroll,
        visible,
        crate::system::SETTINGS_ROWS,
    );
}

fn paint_devices(p: &mut Painter, ui: &Ui, client: Rect) {
    if client.is_empty() || !client.intersects(&p.clip()) {
        return;
    }
    let pal = p.palette();
    let pad_x = theme::spacing::WINDOW_PAD_X;
    p.fill_rect(client, pal.window_client);
    let sys = &ui.system;
    p.text(
        SANS_SEMIBOLD_16,
        client.x as i32 + pad_x as i32,
        client.y as i32 + 9,
        "Device Registry",
        pal.text,
        255,
    );
    let mut subtitle = Buf::new();
    if sys.devices.initialized {
        let _ = write!(
            subtitle,
            "{} device(s) reported by the kernel registry",
            sys.devices.count
        );
    } else {
        let _ = write!(subtitle, "Driver registry snapshot not connected");
    }
    p.text(
        SANS_12,
        client.x as i32 + pad_x as i32,
        client.y as i32 + 28,
        subtitle.as_str(),
        pal.dim_text,
        255,
    );
    p.hline(
        client.x + pad_x,
        client.y + 42,
        client.w.saturating_sub(pad_x * 2),
        pal.line,
    );
    let content = crate::system::devices_content(client);
    let old = p.replace_clip(content);
    let visible = (content.h / crate::system::DEVICE_ROW_H).max(1);
    if !sys.devices.initialized {
        p.text_centered(
            SANS_SEMIBOLD_14,
            (content.x + content.w / 2) as i32,
            content.y as i32 + 28,
            "Device registry unavailable",
            pal.text,
            255,
        );
        p.text_centered(
            SANS_12,
            (content.x + content.w / 2) as i32,
            content.y as i32 + 50,
            "No real device snapshot has been supplied",
            pal.dim_text,
            255,
        );
        p.restore_clip(old);
        return;
    }
    if sys.devices.count == 0 {
        p.text_centered(
            SANS_SEMIBOLD_14,
            (content.x + content.w / 2) as i32,
            content.y as i32 + 28,
            "No devices reported",
            pal.text,
            255,
        );
        p.restore_clip(old);
        return;
    }
    for slot in 0..visible {
        let index = sys.devices_scroll + slot;
        let Some(entry) = sys.devices.entry(index) else {
            break;
        };
        let rect = crate::system::device_row_rect(client, slot);
        if rect.is_empty() {
            break;
        }
        let selected = index == sys.devices_selected;
        let state = p.control_state(rect, true, false);
        let style = p.control_surface(
            state,
            rect,
            theme::radius::CONTROL,
            selected,
            theme::ControlEmphasis::Subtle,
        );
        let pressed = state == crate::controls::ControlState::Pressed;
        if selected {
            p.fill_round_rect(
                Rect::new(rect.x + 1, rect.y + 6, 3, rect.h.saturating_sub(12)),
                1,
                if pressed && pal.high_contrast {
                    style.fg
                } else {
                    pal.accent
                },
                255,
            );
        }
        let clip = Rect::new(rect.x + 9, rect.y, rect.w.saturating_sub(16), rect.h);
        let row_old = p.replace_clip(clip);
        let color = if pressed {
            style.fg
        } else if selected {
            pal.selected_text
        } else {
            pal.text
        };
        let detail_color = if pressed {
            style.fg
        } else if selected {
            pal.selected_text
        } else {
            pal.dim_text
        };
        p.text(
            SANS_SEMIBOLD_14,
            rect.x as i32 + 10,
            rect.y as i32 + 4,
            entry.name.as_str(),
            color,
            255,
        );
        let mut detail = Buf::new();
        let _ = write!(detail, "{} · {}", entry.bus.as_str(), entry.class.label());
        if entry.has_ids {
            let _ = write!(detail, " · {:04x}:{:04x}", entry.vendor_id, entry.device_id);
        }
        let driver = if entry.driver.is_empty() {
            "no driver"
        } else {
            entry.driver.as_str()
        };
        let state_text = if entry.state.is_empty() {
            "unknown"
        } else {
            entry.state.as_str()
        };
        let _ = write!(detail, " · {} · {}", driver, state_text);
        p.text(
            SANS_12,
            rect.x as i32 + 10,
            rect.y as i32 + 22,
            detail.as_str(),
            detail_color,
            255,
        );
        p.restore_clip(row_old);
    }
    p.restore_clip(old);
    paint_scrollbar(
        p,
        Rect::new(client.right().saturating_sub(7), content.y, 3, content.h),
        sys.devices_scroll,
        visible,
        sys.devices.count as usize,
    );
}

fn paint_properties(p: &mut Painter, ui: &Ui, client: Rect) {
    if client.is_empty() || !client.intersects(&p.clip()) {
        return;
    }
    let pal = p.palette();
    let pad_x = theme::spacing::WINDOW_PAD_X;
    p.fill_rect(client, pal.window_client);
    let sys = &ui.system;
    p.text(
        SANS_SEMIBOLD_16,
        client.x as i32 + pad_x as i32,
        client.y as i32 + 9,
        "System Properties",
        pal.text,
        255,
    );
    p.text(
        SANS_12,
        client.x as i32 + pad_x as i32,
        client.y as i32 + 28,
        "Live hardware, OS, network, audio and capture state",
        pal.dim_text,
        255,
    );
    p.hline(
        client.x + pad_x,
        client.y + 42,
        client.w.saturating_sub(pad_x * 2),
        pal.line,
    );
    let content = crate::system::properties_content(client);
    let old = p.replace_clip(content);
    let visible = (content.h / crate::system::PROPERTY_ROW_H).max(1);
    for slot in 0..visible {
        let index = sys.properties_scroll + slot;
        if index >= crate::system::PROPERTY_ROWS {
            break;
        }
        let rect = crate::system::property_row_rect(client, slot);
        if rect.is_empty() {
            continue;
        }
        let row = crate::system::property_row(ui, index);
        if row.heading {
            p.text(
                SANS_SEMIBOLD_12,
                rect.x as i32 + 2,
                rect.y as i32 + 6,
                row.label.as_str(),
                pal.accent,
                255,
            );
            p.hline(
                rect.x + 2,
                rect.y + rect.h.saturating_sub(5),
                rect.w.saturating_sub(4),
                pal.line,
            );
        } else {
            let label_w = (rect.w * 30 / 100).clamp(112, 184);
            p.text(
                SANS_12,
                rect.x as i32 + 3,
                rect.y as i32 + 3,
                row.label.as_str(),
                pal.dim_text,
                255,
            );
            let value_rect = Rect::new(
                rect.x + label_w,
                rect.y,
                rect.right().saturating_sub(label_w + 4),
                rect.h,
            );
            paint_filename(p, SANS_14, value_rect, row.value.as_str(), pal.text);
        }
    }
    p.restore_clip(old);
    paint_scrollbar(
        p,
        Rect::new(client.right().saturating_sub(7), content.y, 3, content.h),
        sys.properties_scroll,
        visible,
        crate::system::PROPERTY_ROWS,
    );
    let footer = crate::system::properties_footer(client);
    p.hline(
        client.x + pad_x,
        client.y + client.h.saturating_sub(theme::spacing::WINDOW_FOOTER_H),
        client.w.saturating_sub(pad_x * 2),
        pal.line,
    );
    for (rect, label) in [
        (footer[0], "Settings"),
        (footer[1], "Devices"),
        (footer[2], "About"),
    ] {
        if rect.is_empty() {
            continue;
        }
        let state = p.control_state(rect, true, false);
        let style = p.control_surface(
            state,
            rect,
            theme::radius::CONTROL,
            false,
            theme::ControlEmphasis::Secondary,
        );
        p.text_centered(
            SANS_SEMIBOLD_12,
            (rect.x + rect.w / 2) as i32,
            rect.y as i32 + 6,
            label,
            style.fg,
            style.alpha,
        );
    }
}

fn paint_about(p: &mut Painter, ui: &Ui, client: Rect) {
    if client.is_empty() || !client.intersects(&p.clip()) {
        return;
    }
    let pal = p.palette();
    let pad_x = theme::spacing::WINDOW_PAD_X;
    p.fill_rect(client, pal.window_client);

    let logo = Rect::new(client.x + pad_x, client.y + 12, 42, 42);
    if pal.high_contrast {
        p.fill_round_rect(logo, theme::radius::CARD, pal.accent_strong, 255);
        p.border_rect(logo, theme::radius::CARD, pal.border_active, 255);
        tide::mark_colored(p, crate::geom::inset(logo, 5), pal.on_accent);
    } else {
        p.fill_round_rect_gradient(
            logo,
            theme::radius::CARD,
            theme::START_TOP,
            theme::START_BOTTOM,
            255,
        );
        tide::mark(p, crate::geom::inset(logo, 5));
    }
    let tx = (client.x + pad_x + 54) as i32;
    p.text(
        SANS_SEMIBOLD_20,
        tx,
        client.y as i32 + 8,
        "RustOS Desktop",
        pal.text,
        255,
    );
    let mut version = Buf::new();
    let _ = write!(version, "Tide   ·   {}   ·   kernel-v3", theme::VERSION);
    p.text(
        SANS_14,
        tx,
        client.y as i32 + 34,
        version.as_str(),
        pal.dim_text,
        255,
    );
    p.hline(
        client.x + pad_x,
        client.y + 66,
        client.w.saturating_sub(pad_x * 2),
        pal.line,
    );
    let about = ui.about;
    let mut resolution = Buf::new();
    let _ = write!(resolution, "{} × {}", ui.screen.w, ui.screen.h);
    let mut mouse = Buf::new();
    if ui.mouse_available {
        let _ = write!(mouse, "{}, {}", about.mouse_x, about.mouse_y);
    } else {
        let _ = write!(mouse, "Offline");
    }
    let mut time = Buf::new();
    let _ = write!(
        time,
        "{:02}:{:02}:{:02}",
        about.hour, about.minute, about.second
    );
    let fields = [
        ("Display", resolution),
        ("Uptime", Buf::from_uptime(about.uptime_ms)),
        ("Clock", time),
        ("Pointer", mouse),
        ("Timer ticks", Buf::from_u64(about.ticks)),
        (
            "Input",
            Buf::from_str(if ui.mouse_available {
                "Keys + mouse"
            } else {
                "Keyboard"
            }),
        ),
    ];
    for (index, (label, value)) in fields.iter().enumerate() {
        let rect = layout::about_value_rect(client, index);
        if rect.is_empty() {
            continue;
        }
        p.text(
            SANS_12,
            rect.x as i32,
            rect.y as i32 - 18,
            label,
            pal.dim_text,
            255,
        );
        let old = p.replace_clip(rect);
        let face = if rect.w > 124 {
            SANS_SEMIBOLD_16
        } else {
            SANS_SEMIBOLD_14
        };
        p.text(
            face,
            rect.x as i32,
            rect.y as i32,
            value.as_str(),
            pal.text,
            255,
        );
        p.restore_clip(old);
    }
}

// ---------------------------------------------------------------------------
// Splash
// ---------------------------------------------------------------------------

/// Paint the boot splash inside `clip`. `progress` is 0..=1000.
pub fn paint_splash(surface: &mut Surface, clip: Rect, screen: (usize, usize), progress: u32) {
    let (w, h) = screen;
    let mut p = Painter::new(surface, clip);
    if p.clip().is_empty() {
        return;
    }
    paint_wallpaper(&mut p);
    p.fill_rect_alpha(p.clip(), theme::SHADOW, 165);

    let cx = w as i32 / 2;
    let logo_size = 76.min(w / 2).min(h / 3);
    let logo = Rect::new(
        (w - logo_size) / 2,
        (h / 2).saturating_sub(96),
        logo_size,
        logo_size,
    );
    p.fill_round_rect_gradient(logo, 20, theme::START_TOP, theme::START_BOTTOM, 255);
    tide::mark(&mut p, crate::geom::inset(logo, 9));
    let title_y = logo.bottom() as i32 + 14;
    p.text_centered(SANS_SEMIBOLD_20, cx, title_y, "RustOS", WHITE, 255);
    let bar = splash_progress_rect(screen);
    p.fill_round_rect(bar, 2, WHITE, 66);
    let filled = bar.w * progress.min(1000) as usize / 1000;
    p.fill_round_rect(Rect::new(bar.x, bar.y, filled, bar.h), 2, WHITE, 255);
}

/// The part of the splash that changes while the progress bar advances.
pub fn splash_progress_rect(screen: (usize, usize)) -> Rect {
    let (w, h) = screen;
    let width = 218.min(w.saturating_sub(32));
    Rect::new((w - width) / 2, h / 2 + 50, width, 4)
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

fn format_size(buf: &mut Buf, size: u64) {
    if size < 1024 {
        let _ = write!(buf, "{} B", size);
    } else if size < 1024 * 1024 {
        if size < 10 * 1024 {
            let tenths = (size * 10 + 512) / 1024;
            let _ = write!(buf, "{}.{} KB", tenths / 10, tenths % 10);
        } else {
            let _ = write!(buf, "{} KB", (size + 512) / 1024);
        }
    } else {
        let tenths = (size * 10 + 512 * 1024) / (1024 * 1024);
        let _ = write!(buf, "{}.{} MB", tenths / 10, tenths % 10);
    }
}

/// Small stack formatter used for numbers in the UI.
#[derive(Clone, Copy)]
struct Buf {
    bytes: [u8; 64],
    len: usize,
}

impl Buf {
    const fn new() -> Self {
        Self {
            bytes: [0; 64],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }

    fn from_str(text: &str) -> Self {
        let mut buf = Self::new();
        let _ = buf.write_str(text);
        buf
    }

    fn from_u64(value: u64) -> Self {
        let mut buf = Self::new();
        let _ = write!(buf, "{}", value);
        buf
    }

    fn from_uptime(ms: u64) -> Self {
        let mut buf = Self::new();
        let mut uptime = [0u8; 12];
        let text = crate::clock::format_uptime(ms, &mut uptime);
        let _ = buf.write_str(text);
        buf
    }
}

impl fmt::Write for Buf {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if self.len == self.bytes.len() {
                return Err(fmt::Error);
            }
            self.bytes[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustos_console::gop::PixelLayout;

    fn surface(memory: &mut [u8], w: usize, h: usize) -> Surface<'_> {
        // SAFETY: memory is exactly w*h*4 bytes in the callers below.
        unsafe { Surface::new(memory, w, h, w * 4, PixelLayout::Bgrx32) }
    }

    #[test]
    fn painter_clips_everything() {
        let mut memory = [0u8; 32 * 32 * 4];
        let mut s = surface(&mut memory, 32, 32);
        let mut p = Painter::new(&mut s, Rect::new(8, 8, 8, 8));
        p.fill_rect(Rect::new(0, 0, 32, 32), Color::new(0xff, 0, 0));
        p.pixel(0, 0, Color::new(0, 0xff, 0));
        p.pixel(8, 8, Color::new(0, 0, 0xff));
        assert_eq!(s.read_word(0, 0), 0);
        assert_eq!(s.read_word(7, 8), 0);
        assert_eq!(s.read_word(8, 8), 0x0000_00ff);
        assert_eq!(s.read_word(15, 15), 0x00ff_0000);
        assert_eq!(s.read_word(16, 15), 0);
    }

    #[test]
    fn alpha_blend_and_rounded_corners() {
        let mut memory = [0u8; 32 * 32 * 4];
        let mut s = surface(&mut memory, 32, 32);
        let mut p = Painter::new(&mut s, Rect::new(0, 0, 32, 32));
        p.fill_rect(Rect::new(0, 0, 32, 32), WHITE);
        p.fill_round_rect(Rect::new(4, 4, 24, 24), 8, Color::new(0, 0, 0), 128);
        let edge = s.read_color(4, 4).unwrap();
        let center = s.read_color(16, 16).unwrap();
        // Corner pixel is outside the rounded shape, centre is halved.
        assert_eq!(edge.r, 255);
        assert!(center.r > 120 && center.r < 135);
    }

    #[test]
    fn text_and_icons_draw_ink() {
        let mut memory = [0u8; 96 * 40 * 4];
        let mut s = surface(&mut memory, 96, 40);
        let mut p = Painter::new(&mut s, Rect::new(0, 0, 96, 40));
        p.fill_rect(Rect::new(0, 0, 96, 40), WHITE);
        assert!(Painter::text_width(SANS_14, "RustOS") > 30);
        p.text(SANS_14, 4, 4, "RustOS", Color::new(0, 0, 0), 255);
        p.icon(Icon::Files, 68, 4, 20, Color::new(0, 0, 0), 255);
        let lit = (0..96)
            .flat_map(|x| (0..40).map(move |y| (x, y)))
            .filter(|&(x, y)| s.read_color(x, y).unwrap().r < 250)
            .count();
        assert!(lit > 50, "only {} lit pixels", lit);
    }

    #[test]
    fn shadow_fades_continuously_below_the_window() {
        let mut memory = [0; 64 * 64 * 4];
        let mut s = surface(&mut memory, 64, 64);
        s.fill(WHITE);
        let mut p = Painter::new(&mut s, Rect::new(0, 0, 64, 64));
        p.fill_soft_shadow(Rect::new(14, 14, 36, 30), 12, 4, theme::SHADOW, 72);
        let mut previous = s.read_color(32, 44).unwrap().r;
        assert!(previous < 255);
        for y in 45..61 {
            let current = s.read_color(32, y).unwrap().r;
            assert!(current >= previous);
            previous = current;
        }
        assert_eq!(previous, 255);
    }

    #[test]
    fn long_terminal_input_keeps_the_caret_visible_in_the_client() {
        let mut ui = Ui::new(800, 600);
        ui.terminal.clear();
        ui.terminal.push(&"z".repeat(80));
        ui.terminal.set_input(&"x".repeat(128));
        let client = Rect::new(6, 8, 418, 204);
        let mut memory = std::vec![0;460*220*4];
        let mut s = surface(&mut memory, 460, 220);
        for cursor in [128, 0, 72] {
            ui.terminal.set_cursor(cursor);
            let mut p = Painter::new(&mut s, Rect::new(0, 0, 460, 220));
            paint_terminal(&mut p, &ui, client, true);
            let y = client.y + 9 + 2 * (MONO_13.line_height as usize + 1) + 2;
            assert!((client.x + 14..client.right() - 14)
                .any(|x| s.read_color(x, y) == Some(theme::TERM_CURSOR)));
            for y in client.y..client.bottom() {
                for x in client.right()..460 {
                    assert_eq!(s.read_word(x, y), 0);
                }
            }
        }
    }

    #[test]
    fn splash_paints_non_trivial_pixels() {
        let mut memory = [0u8; 320 * 200 * 4];
        let mut s = surface(&mut memory, 320, 200);
        paint_splash(&mut s, Rect::new(0, 0, 320, 200), (320, 200), 500);
        let mut colors = [0u32; 16];
        let mut n = 0;
        for y in (0..200).step_by(7) {
            for x in (0..320).step_by(7) {
                let word = s.read_word(x, y);
                if !colors[..n].contains(&word) {
                    if n < colors.len() {
                        colors[n] = word;
                        n += 1;
                    }
                }
            }
        }
        assert!(n > 3, "splash used only {} colours", n);
    }

    #[test]
    fn scene_paints_every_damage_rect_identically_to_full_redraw() {
        let ui = Ui::new(200, 140);
        let mut full_mem = [0u8; 200 * 140 * 4];
        let mut part_mem = [0u8; 200 * 140 * 4];
        let mut full = surface(&mut full_mem, 200, 140);
        let mut part = surface(&mut part_mem, 200, 140);
        paint_scene(&mut full, Rect::new(0, 0, 200, 140), &ui);
        for clip in [Rect::new(0, 0, 90, 70), Rect::new(60, 50, 140, 90)] {
            paint_scene(&mut part, clip, &ui);
            for y in clip.y..clip.bottom() {
                for x in clip.x..clip.right() {
                    assert_eq!(
                        full.read_word(x, y),
                        part.read_word(x, y),
                        "pixel {},{} differs in clip {:?}",
                        x,
                        y,
                        clip
                    );
                }
            }
        }
    }

    #[test]
    fn dirty_clips_match_full_redraw_through_drag_close_and_menu() {
        use crate::input::{Buttons, MousePacket};
        use crate::wm::WindowKind;

        const W: usize = 640;
        const H: usize = 480;

        let mut applied_mem = std::vec![0u8; W * H * 4];
        let mut expected_mem = std::vec![0u8; W * H * 4];
        // SAFETY: both buffers are exactly W*H*4 bytes.
        let mut applied = surface(&mut applied_mem, W, H);
        let mut expected = surface(&mut expected_mem, W, H);
        let full = Rect::new(0, 0, W, H);

        let mut ui = Ui::new(W, H);
        paint_scene(&mut applied, full, &ui);
        while ui.take_damage().is_some() {}

        let left = Buttons {
            left: true,
            ..Buttons::default()
        };
        let none = Buttons::default();
        let packet = |dx: i32, dy: i32, buttons: Buttons| MousePacket {
            dx,
            dy,
            wheel: 0,
            buttons,
            overflow: false,
        };
        let flush = |ui: &mut Ui, applied: &mut Surface, expected: &mut Surface| {
            while let Some(clip) = ui.take_damage() {
                paint_scene(applied, clip, ui);
            }
            paint_scene(expected, full, ui);
            for y in 0..H {
                for x in 0..W {
                    assert_eq!(
                        applied.read_word(x, y),
                        expected.read_word(x, y),
                        "stale pixel at {},{}",
                        x,
                        y
                    );
                }
            }
        };

        // Move the mouse around the desktop and click into a window.
        let about = *ui.wm.find_kind(WindowKind::About).unwrap();
        let grab = Point::new(
            (about.rect.x + about.rect.w / 2) as i32,
            (about.rect.y + 10) as i32,
        );
        let (dx, dy) = (grab.x - ui.cursor.x, grab.y - ui.cursor.y);
        ui.handle_mouse(packet(dx, dy, none));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(0, 0, left));
        flush(&mut ui, &mut applied, &mut expected);
        for _ in 0..6 {
            ui.handle_mouse(packet(-17, -9, left));
            flush(&mut ui, &mut applied, &mut expected);
        }
        ui.handle_mouse(packet(0, 0, none));
        flush(&mut ui, &mut applied, &mut expected);

        // Close the focused window via its close button.
        let w = *ui.wm.focused_window().unwrap();
        let close = w.close_rect();
        let target = Point::new(
            (close.x + close.w / 2) as i32,
            (close.y + close.h / 2) as i32,
        );
        let (dx, dy) = (target.x - ui.cursor.x, target.y - ui.cursor.y);
        ui.handle_mouse(packet(dx, dy, none));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(0, 0, left));
        ui.handle_mouse(packet(0, 0, none));
        flush(&mut ui, &mut applied, &mut expected);

        // Open and close the Start menu.
        let start = layout::start_button(ui.work);
        let target = Point::new(
            (start.x + start.w / 2) as i32,
            (start.y + start.h / 2) as i32,
        );
        let (dx, dy) = (target.x - ui.cursor.x, target.y - ui.cursor.y);
        ui.handle_mouse(packet(dx, dy, none));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(0, 0, left));
        ui.handle_mouse(packet(0, 0, none));
        flush(&mut ui, &mut applied, &mut expected);
        assert!(ui.menu.open);
        // Fullscreen launcher covers the whole work area; click Start again
        // in the panel to close it.
        ui.handle_mouse(packet(0, 0, left));
        ui.handle_mouse(packet(0, 0, none));
        flush(&mut ui, &mut applied, &mut expected);
        assert!(!ui.menu.open);

        // Maximize the focused window and restore it.
        let focused = *ui.wm.focused_window().unwrap();
        let max = focused.maximize_rect();
        let target = Point::new((max.x + max.w / 2) as i32, (max.y + max.h / 2) as i32);
        let (dx, dy) = (target.x - ui.cursor.x, target.y - ui.cursor.y);
        ui.handle_mouse(packet(dx, dy, none));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(0, 0, left));
        ui.handle_mouse(packet(0, 0, none));
        flush(&mut ui, &mut applied, &mut expected);
        assert_eq!(ui.wm.focused_window().unwrap().rect, ui.work);
        let restored = *ui.wm.focused_window().unwrap();
        let max = restored.maximize_rect();
        let target = Point::new((max.x + max.w / 2) as i32, (max.y + max.h / 2) as i32);
        let (dx, dy) = (target.x - ui.cursor.x, target.y - ui.cursor.y);
        ui.handle_mouse(packet(dx, dy, none));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(0, 0, left));
        ui.handle_mouse(packet(0, 0, none));
        flush(&mut ui, &mut applied, &mut expected);
        assert!(ui.wm.focused_window().unwrap().restore_rect.is_none());

        // Resize via the bottom-right grip.
        let w = *ui.wm.focused_window().unwrap();
        let grip = w.resize_grip_rect();
        let target = Point::new((grip.x + 5) as i32, (grip.y + 5) as i32);
        let (dx, dy) = (target.x - ui.cursor.x, target.y - ui.cursor.y);
        ui.handle_mouse(packet(dx, dy, none));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(0, 0, left));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(40, 30, left));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_mouse(packet(0, 0, none));
        flush(&mut ui, &mut applied, &mut expected);

        // The popup only masks controls directly beneath it.
        let w = *ui.wm.focused_window().unwrap();
        let button = w.close_rect();
        ui.handle_mouse(packet(
            button.x as i32 + 5 - ui.cursor.x,
            button.y as i32 + 5 - ui.cursor.y,
            none,
        ));
        assert_eq!(ui.hover_rect(), Some(button));
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_key(crate::Key::Start, false, false);
        let menu = layout::menu_rect(ui.work, ui.menu.len());
        assert_eq!(
            ui.hover_rect() == Some(button),
            !crate::geom::contains(menu, ui.cursor)
        );
        flush(&mut ui, &mut applied, &mut expected);
        ui.handle_key(crate::Key::Escape, false, false);
        assert_eq!(ui.hover_rect(), Some(button));
        flush(&mut ui, &mut applied, &mut expected);

        ui.handle_key(crate::Key::Char(13), false, true);
        flush(&mut ui, &mut applied, &mut expected);
        ui.open_window(w.kind);
        flush(&mut ui, &mut applied, &mut expected);

        // About updates only the values whose contents changed.
        ui.open_window(WindowKind::About);
        flush(&mut ui, &mut applied, &mut expected);
        for time in [100, 110, 200] {
            ui.tick(
                time,
                time * 10,
                crate::clock::WallTime::new(11, 59, (time / 100) as u8),
            );
            flush(&mut ui, &mut applied, &mut expected);
        }
    }

    #[test]
    fn start_bottom_hover_and_click_paint_identically_full_and_incremental() {
        use crate::input::{Buttons, MousePacket};

        for (width, height) in [(800, 600), (1280, 800), (1920, 1080)] {
            let mut idle_mem = std::vec![0u8; width * height * 4];
            let mut applied_mem = std::vec![0u8; width * height * 4];
            let mut expected_mem = std::vec![0u8; width * height * 4];
            let mut idle = surface(&mut idle_mem, width, height);
            let mut applied = surface(&mut applied_mem, width, height);
            let mut expected = surface(&mut expected_mem, width, height);
            let full = Rect::new(0, 0, width, height);
            let mut ui = Ui::new(width, height);
            while ui.take_damage().is_some() {}
            paint_scene(&mut idle, full, &ui);
            paint_scene(&mut applied, full, &ui);

            let visual = layout::start_button(ui.work);
            let hit = layout::start_hit_rect(ui.work);
            let point = Point::new(
                (visual.x + visual.w / 2) as i32,
                height as i32 - 1,
            );
            let dx = point.x - ui.cursor.x;
            let dy = point.y - ui.cursor.y;
            ui.handle_mouse(MousePacket {
                dx,
                dy,
                ..MousePacket::default()
            });
            let flush = |ui: &mut Ui, applied: &mut Surface, expected: &mut Surface| {
                while let Some(clip) = ui.take_damage() {
                    paint_scene(applied, clip, ui);
                }
                paint_scene(expected, full, ui);
                for y in 0..height {
                    for x in 0..width {
                        assert_eq!(
                            applied.read_word(x, y),
                            expected.read_word(x, y),
                            "stale pixel at {x},{y} at {width}x{height}"
                        );
                    }
                }
            };
            flush(&mut ui, &mut applied, &mut expected);
            assert_eq!(ui.hover_rect(), Some(hit));
            // Hovering at the bottom edge changes the painted button face,
            // nothing outside the button and cursor, and leaves the panel
            // strip below the visual button untouched.
            let mut changed_face = 0usize;
            for y in visual.y..visual.bottom() {
                for x in visual.x..visual.right() {
                    if idle.read_word(x, y) != expected.read_word(x, y) {
                        changed_face += 1;
                    }
                }
            }
            assert!(
                changed_face >= 200,
                "{width}x{height}: hover changed {changed_face} face pixels"
            );
            let cursor = crate::geom::cursor_rect(point);
            let old_cursor = crate::geom::cursor_rect(Point::new(
                width as i32 / 2,
                height as i32 / 2,
            ));
            for y in 0..height {
                for x in 0..width {
                    let in_face = x >= visual.x
                        && x < visual.right()
                        && y >= visual.y
                        && y < visual.bottom();
                    let in_cursor = x >= cursor.x
                        && x < cursor.right()
                        && y >= cursor.y
                        && y < cursor.bottom();
                    let in_old_cursor = x >= old_cursor.x
                        && x < old_cursor.right()
                        && y >= old_cursor.y
                        && y < old_cursor.bottom();
                    if !in_face && !in_cursor && !in_old_cursor {
                        assert_eq!(
                            idle.read_word(x, y),
                            expected.read_word(x, y),
                            "bottom-edge hover changed unrelated pixel {x},{y}"
                        );
                    }
                }
            }

            let left = Buttons {
                left: true,
                ..Buttons::default()
            };
            ui.handle_mouse(MousePacket {
                buttons: left,
                ..MousePacket::default()
            });
            flush(&mut ui, &mut applied, &mut expected);
            ui.handle_mouse(MousePacket::default());
            flush(&mut ui, &mut applied, &mut expected);
            assert!(ui.menu.open);
        }
    }

    #[test]
    fn high_contrast_scene_matches_full_redraw_at_standard_resolutions() {
        use crate::system::ThemeMode;

        for (width, height) in layout::STANDARD_RESOLUTIONS {
            let mut ui = Ui::new(width, height);
            ui.system.prefs.theme = ThemeMode::HighContrast;
            ui.open_window(WindowKind::Settings);
            while ui.take_damage().is_some() {}

            let mut full_mem = std::vec![0u8; width * height * 4];
            let mut part_mem = std::vec![0u8; width * height * 4];
            let mut full = surface(&mut full_mem, width, height);
            let mut part = surface(&mut part_mem, width, height);
            let screen = Rect::new(0, 0, width, height);
            paint_scene(&mut full, screen, &ui);

            let clips = [
                Rect::new(0, 0, width / 2, height / 2),
                Rect::new(width / 3, height / 3, width / 2, height / 2),
                Rect::new(0, height.saturating_sub(64), width, 64),
            ];
            for clip in clips {
                paint_scene(&mut part, clip, &ui);
                for y in clip.y..clip.bottom() {
                    for x in clip.x..clip.right() {
                        assert_eq!(
                            full.read_word(x, y),
                            part.read_word(x, y),
                            "HC pixel {x},{y} differs in clip {clip:?} at {width}x{height}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn control_surface_renders_distinct_pixels_for_each_state() {
        use crate::controls::ControlState;
        use crate::system::ThemeMode;

        let rect = Rect::new(6, 6, 84, 32);
        for mode in ThemeMode::ALL {
            let pal = theme::palette(mode);
            let render = |state: ControlState| {
                let mut mem = [0u8; 96 * 44 * 4];
                let mut s = surface(&mut mem, 96, 44);
                s.fill(pal.window_client);
                let mut p = Painter::with_theme(&mut s, Rect::new(0, 0, 96, 44), mode);
                let _ = p.control_surface(
                    state,
                    rect,
                    theme::radius::CONTROL,
                    false,
                    theme::ControlEmphasis::Secondary,
                );
                mem
            };
            let idle = render(ControlState::Idle);
            let hover = render(ControlState::Hover);
            let pressed = render(ControlState::Pressed);
            let focused = render(ControlState::Focused);
            let disabled = render(ControlState::Disabled);

            assert_ne!(idle, hover, "{mode:?}: idle and hover pixels matched");
            assert_ne!(hover, pressed, "{mode:?}: hover and pressed pixels matched");
            assert_ne!(idle, focused, "{mode:?}: idle and focused pixels matched");
            assert_ne!(idle, disabled, "{mode:?}: idle and disabled pixels matched");
        }
    }
}
