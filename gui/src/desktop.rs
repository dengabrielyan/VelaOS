//! Custom app silhouettes, shared by the launcher and desktop.
use crate::{icons::Icon, layout, paint::Painter, theme, workspace, Ui, WindowKind};
use rustos_console::{surface::Surface, text::Color, Rect};
use rustos_type::SANS_SEMIBOLD_14;
const WHITE: Color = Color::from_hex(0xffffff);
pub(crate) fn symbol(p: &mut Painter, kind: WindowKind, r: Rect, alpha: u8) {
    let u = |a: usize| (a * r.w + 21) / 42;
    let b = |x, y, w, h| Rect::new(r.x + u(x), r.y + u(y), u(w), u(h));
    let c = Color::from_hex;
    match kind {
        WindowKind::Files => {
            p.fill_round_rect(b(0, 4, 20, 15), u(4), c(0xffcf79), alpha);
            p.fill_round_rect(b(0, 9, 42, 29), u(5), c(0xed8e30), alpha);
            p.fill_round_rect(b(3, 12, 36, 20), u(2), c(0xfff4d5), alpha);
            p.fill_round_rect_gradient(b(0, 16, 42, 23), u(5), c(0xffdb85), c(0xf3a856), alpha);
            p.stroke_round_rect(b(0, 16, 42, 23), u(5), WHITE, alpha / 2);
        }
        WindowKind::Terminal => {
            p.fill_round_rect_gradient(b(0, 3, 42, 36), u(7), c(0x405972), c(0x102337), alpha);
            p.stroke_round_rect(b(0, 3, 42, 36), u(7), c(0xbad6ed), alpha);
            p.icon(
                Icon::ChevronRight,
                (r.x + u(3)) as i32,
                (r.y + u(10)) as i32,
                u(22),
                WHITE,
                alpha,
            );
            p.fill_round_rect(b(20, 27, 12, 3), 1, c(0x6bdcd8), alpha);
        }
        WindowKind::Editor => {
            p.fill_round_rect(b(5, 1, 32, 40), u(5), WHITE, alpha);
            for i in 0..4 {
                p.fill_round_rect(
                    b(11, 10 + i * 6, if i == 3 { 12 } else { 20 }, 2),
                    1,
                    theme::ACCENT,
                    alpha,
                );
            }
        }
        WindowKind::Tasks => {
            p.fill_round_rect_gradient(b(1, 2, 40, 38), u(10), c(0xecffff), c(0xa6ebe6), alpha);
            for (i, h) in [12, 23, 17, 25].into_iter().enumerate() {
                p.fill_round_rect(
                    b(8 + i * 7, 33 - h, 5, h),
                    u(2),
                    if i == 3 { c(0x269bbe) } else { theme::ACCENT },
                    alpha,
                );
            }
        }
        WindowKind::Browser => {
            p.fill_round_rect_gradient(r, r.w / 3, c(0x8ed8ff), c(0x2f67d8), alpha);
            p.stroke_round_rect(r, r.w / 3, WHITE, alpha / 2);
            p.icon(Icon::Search, (r.x + u(9)) as i32, (r.y + u(9)) as i32, u(24), WHITE, alpha);
        }
        WindowKind::Exchange => {
            p.fill_round_rect(r, u(6), c(0x2d7f78), alpha);
            p.icon(Icon::Downloads, (r.x + u(8)) as i32, (r.y + u(8)) as i32, u(26), WHITE, alpha);
        }
        WindowKind::Settings => {
            p.fill_round_rect(r, u(6), c(0x3e6aa8), alpha);
            p.icon(Icon::Settings, (r.x + u(8)) as i32, (r.y + u(8)) as i32, u(26), WHITE, alpha);
        }
        WindowKind::Devices => {
            p.fill_round_rect(r, u(6), c(0x7b5bc7), alpha);
            p.icon(Icon::Cpu, (r.x + u(8)) as i32, (r.y + u(8)) as i32, u(26), WHITE, alpha);
        }
        WindowKind::Properties => {
            p.fill_round_rect(r, u(6), c(0xaa6035), alpha);
            p.icon(Icon::Display, (r.x + u(8)) as i32, (r.y + u(8)) as i32, u(26), WHITE, alpha);
        }
        _ => {
            p.fill_round_rect_gradient(r, r.w / 2, c(0x8ecdfb), c(0x456fce), alpha);
            p.stroke_round_rect(r, r.w / 2, WHITE, alpha / 2);
            p.fill_round_rect(b(19, 8, 5, 5), u(2), WHITE, alpha);
            p.fill_round_rect(b(19, 17, 5, 16), u(2), WHITE, alpha);
        }
    }
}
pub fn paint(surface: &mut Surface, clip: Rect, ui: &Ui) {
    let hover = ui.hover_rect();
    let pressed = ui.pressed_rect();
    let mode = ui.system.prefs.theme;
    let mut draw = |kind: WindowKind, cell: Rect, label: &str| {
        if cell.is_empty() || !cell.intersects(&clip) {
            return;
        }
        let mut p = Painter::with_theme(surface, cell.intersect(&clip), mode);
        let pal = p.palette();
        let down = pressed == Some(cell);
        if down || hover == Some(cell) {
            if pal.high_contrast {
                p.fill_round_rect(
                    cell,
                    theme::radius::CARD,
                    if down {
                        pal.control_pressed_bg
                    } else {
                        pal.panel_hover
                    },
                    255,
                );
                p.border_rect(
                    cell,
                    theme::radius::CARD,
                    if down {
                        pal.border_active
                    } else {
                        pal.focus_ring
                    },
                    255,
                );
            } else {
                p.fill_round_rect(
                    cell,
                    theme::radius::CARD,
                    if down { theme::PANEL_BG } else { WHITE },
                    if down { 155 } else { 48 },
                );
                p.stroke_round_rect(cell, theme::radius::CARD, WHITE, 120);
            }
        }
        let cx = cell.x + cell.w / 2;
        let y = cell.y + 8 + if down { 2 } else { 0 };
        let tile = Rect::new(cx - 21, y, 42, 42);
        if !pal.high_contrast {
            p.fill_soft_shadow(tile, 6, 3, theme::SHADOW, 100);
        }
        symbol(&mut p, kind, tile, 255);
        let face = &SANS_SEMIBOLD_14;
        let mut caption = crate::apps::Line::new();
        if Painter::text_width(face, label) > 80 {
            use core::fmt::Write;
            for ch in label.chars() {
                if Painter::text_width(face, caption.as_str()) + 18 > 69 {
                    break;
                }
                let _ = caption.write_char(ch);
            }
            let _ = caption.write_str("…");
        }
        let text = if caption.is_empty() {
            label
        } else {
            caption.as_str()
        };
        let ty = (y + 45) as i32;
        if pal.high_contrast {
            let fg = if down {
                pal.control_pressed_fg
            } else {
                pal.panel_text
            };
            p.text_centered(face, cx as i32, ty, text, fg, 255);
        } else {
            for (dx, dy, a) in [
                (0, 2, 175),
                (-1, 0, 115),
                (1, 0, 115),
                (0, -1, 120),
                (0, 1, 200),
            ] {
                p.text_centered(face, cx as i32 + dx, ty + dy, text, theme::SHADOW, a);
            }
            p.text_centered(face, cx as i32, ty, text, WHITE, 255);
        }
    };
    for kind in WindowKind::DESKTOP {
        draw(kind, layout::shortcut_rect(ui.work, kind), kind.name());
    }
    for (i, e) in ui
        .desk
        .home
        .children(workspace::ROOT)
        .filter(|e| !crate::system::is_internal_home_entry(e.name))
        .enumerate()
    {
        draw(
            if e.dir {
                WindowKind::Files
            } else {
                WindowKind::Editor
            },
            workspace::item_rect(ui.work, i),
            e.name,
        );
    }
}
