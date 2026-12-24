use super::*;
use crate::controls::ControlState;
use crate::theme::ControlEmphasis;
use crate::workspace::{self as ws, Action};

fn button(
    p: &mut Painter,
    r: Rect,
    label: &str,
    primary: bool,
    danger: bool,
    enabled: bool,
    focused: bool,
) {
    let pal = p.palette();
    let state = p.control_state(r, enabled, focused);
    let emphasis = if primary {
        if danger {
            ControlEmphasis::Danger
        } else {
            ControlEmphasis::Primary
        }
    } else {
        ControlEmphasis::Secondary
    };
    let style = p.control_surface(state, r, theme::radius::MD, false, emphasis);
    let fg = if !primary && danger && enabled && state != ControlState::Pressed {
        pal.danger
    } else {
        style.fg
    };
    p.text_centered(
        SANS_SEMIBOLD_14,
        (r.x + r.w / 2) as i32,
        r.y as i32 + 6,
        label,
        fg,
        style.alpha,
    );
}

pub(super) fn overlay(p: &mut Painter, ui: &Ui) {
    let pal = p.palette();
    if let Some((r, label)) = ui.hint {
        p.fill_rect_alpha(
            r,
            pal.popover_bg,
            if pal.high_contrast { 255 } else { 248 },
        );
        p.border_rect(r, 0, pal.panel_line, 255);
        p.text_centered(
            SANS_SEMIBOLD_12,
            (r.x + r.w / 2) as i32,
            r.y as i32 + 5,
            label,
            pal.panel_text,
            255,
        );
    }
    if ui.desk.failed {
        let r = Rect::new(ui.work.right().saturating_sub(352), ui.work.y + 16, 332, 44);
        p.fill_round_rect(r, theme::radius::WINDOW, pal.danger, 255);
        if pal.high_contrast {
            p.border_rect(r, theme::radius::WINDOW, pal.border_active, 255);
        }
        p.icon(
            Icon::Warning,
            r.x as i32 + 12,
            r.y as i32 + 10,
            22,
            pal.on_danger,
            255,
        );
        p.text(
            SANS_SEMIBOLD_14,
            r.x as i32 + 43,
            r.y as i32 + 12,
            "Disk error · changes in memory only",
            pal.on_danger,
            255,
        );
    }
    if let Some(m) = ui.desk.popup {
        let r = m.rect;
        if !r.intersects(&p.clip()) {
            return;
        }
        p.fill_rect_alpha(
            r,
            pal.popover_bg,
            if pal.high_contrast { 255 } else { 252 },
        );
        p.border_rect(r, 0, pal.panel_line, 255);
        for i in 0..m.len {
            let row = m.row(i);
            let a = m.actions[i];
            let (icon, hint) = match a {
                Action::Tasks => (Icon::Cpu, ""),
                Action::Settings => (Icon::Settings, ""),
                Action::Properties => (Icon::Display, ""),
                Action::Restart => (Icon::ArrowUp, ""),
                Action::Shutdown => (Icon::Power, ""),
                Action::Copy(_) => (Icon::Documents, "Ctrl+C"),
                Action::Cut(_) => (Icon::ArrowForward, "Ctrl+X"),
                Action::Paste(_) => (Icon::Documents, "Ctrl+V"),
                Action::Note(_) => (Icon::FileText, ""),
                Action::New(_) => (Icon::Files, "Ctrl+Shift+N"),
                Action::Rename(_) => (Icon::FileText, ""),
                Action::Delete(_) => (Icon::Trash, ""),
                Action::Close(_) => (Icon::Close, ""),
                Action::About => (Icon::About, ""),
                Action::Open(0) => (Icon::Desktop, ""),
                _ => (Icon::AppWindow, ""),
            };
            let state = p.state(row);
            let pressed_hc = pal.high_contrast && state == State::Pressed;
            match state {
                State::Pressed => p.fill_rect(row, pal.panel_pressed),
                State::Hover => p.fill_rect(row, pal.panel_hover),
                _ => {}
            }
            if m.index == Some(i) {
                p.fill_rect(Rect::new(row.x, row.y, 3, row.h), pal.panel_accent);
                if pal.high_contrast {
                    p.focus_ring(row, 0);
                }
            }
            let danger = matches!(a, Action::Close(_) | Action::Delete(_));
            let y = row.y as i32 + 7;
            let icon_color = if pressed_hc {
                pal.control_pressed_fg
            } else if danger {
                pal.danger
            } else {
                pal.panel_accent
            };
            let label_color = if pressed_hc {
                pal.control_pressed_fg
            } else if danger {
                pal.danger
            } else {
                pal.panel_text
            };
            let hint_color = if pressed_hc {
                pal.control_pressed_fg
            } else {
                pal.panel_dim
            };
            p.icon(icon, row.x as i32 + 9, y, 20, icon_color, 255);
            p.text(SANS_14, row.x as i32 + 37, y, a.label(), label_color, 255);
            p.text_right(
                SANS_12,
                row.right() as i32 - 7,
                y + 1,
                hint,
                hint_color,
                255,
            );
        }
    }
    if let Some(d) = ui.desk.dialog {
        let r = ws::dialog(ui.work);
        p.fill_rect_alpha(
            ui.screen_rect(),
            theme::SHADOW,
            if pal.high_contrast { 150 } else { 78 },
        );
        if !pal.high_contrast {
            p.fill_soft_shadow(r, theme::radius::CARD, 4, theme::SHADOW, 130);
        }
        p.fill_round_rect(r, theme::radius::DIALOG, pal.window_bg, 255);
        if pal.high_contrast {
            p.border_rect(r, theme::radius::DIALOG, pal.border_active, 255);
        }
        let del = matches!(d.action, Action::Delete(_));
        let blocked = matches!(d.action, Action::Paste(_))
            && ui.desk.clipboard.item().is_some_and(|(_, cut)| cut);
        let x = r.x as i32 + 20;
        let y = r.y as i32;
        p.icon(
            if del { Icon::Trash } else { Icon::Files },
            x,
            y + 20,
            24,
            if del { pal.danger } else { pal.accent },
            255,
        );
        p.text(
            SANS_SEMIBOLD_20,
            x + 34,
            y + 18,
            if del {
                "Delete item?"
            } else {
                d.action.label()
            },
            pal.text,
            255,
        );
        let input = Rect::new(r.x + 20, r.y + 60, r.w.saturating_sub(40), 38);
        if !del && !blocked {
            p.fill_round_rect(input, theme::radius::MD, pal.input_bg, 255);
            p.focus_ring(input, theme::radius::MD);
        }
        let old = p.replace_clip(crate::geom::inset(input, 6));
        let width = measure_text(SANS_16, d.value.as_str());
        let x0 = (x + 11).min(input.right() as i32 - 12 - width);
        let selected_text = d.replace && !del && !blocked;
        if selected_text {
            p.fill_rect(
                Rect::new(x0.max(0) as usize, r.y + 68, width as usize, 22),
                pal.selected_bg,
            );
        }
        p.text(
            SANS_16,
            x0,
            y + 67,
            d.value.as_str(),
            if selected_text {
                pal.selected_text
            } else {
                pal.text
            },
            255,
        );
        if !del && !blocked && !d.replace {
            let caret_x = (x0 + width + 1).max(0) as usize;
            p.fill_rect(
                Rect::new(caret_x, r.y + 69, if pal.high_contrast { 2 } else { 1 }, 20),
                pal.accent,
            );
        }
        p.restore_clip(old);
        let error = !d.error.is_empty();
        let hint = if error {
            d.error.as_str()
        } else if del {
            "Only empty folders can be deleted."
        } else if ui.desk.persistent {
            "Saved on the RustOS data disk"
        } else {
            "Temporary storage · changes last until shutdown"
        };
        let old = p.replace_clip(r);
        p.text(
            SANS_12,
            x,
            y + 104,
            hint,
            if error { pal.danger } else { pal.dim_text },
            255,
        );
        p.restore_clip(old);
        button(
            p,
            ws::button(r, false),
            "Cancel",
            d.cancel,
            false,
            true,
            d.cancel,
        );
        button(
            p,
            ws::button(r, true),
            match d.action {
                Action::New(_) | Action::Note(_) => "Create",
                Action::Delete(_) => "Delete",
                Action::Paste(_) if blocked => "Retry",
                Action::Paste(_) => "Copy",
                _ => "Rename",
            },
            !d.cancel,
            del,
            true,
            !d.cancel,
        );
    }
}

const SANS_16: &Face = &rustos_type::SANS_16;
pub(super) fn tasks(p: &mut Painter, ui: &Ui, c: Rect) {
    let pal = p.palette();
    let pad_x = theme::spacing::WINDOW_PAD_X;
    let gap = theme::spacing::CONTROL_GAP;
    let m = &ui.desk.monitor;
    let w = c.w.saturating_sub(pad_x * 2 + gap * 2) / 3;
    for (i, (title, percent)) in [
        ("CPU", m.cpu_percent()),
        ("Memory", m.memory_percent()),
        ("Kernel heap", m.heap_percent()),
    ]
    .into_iter()
    .enumerate()
    {
        let r = Rect::new(c.x + pad_x + i * (w + gap), c.y + 14, w, 86);
        p.fill_round_rect(
            r,
            theme::radius::CARD,
            if i == 0 {
                pal.panel_bg
            } else {
                pal.surface_elevated
            },
            255,
        );
        if pal.high_contrast {
            p.border_rect(r, theme::radius::CARD, pal.border_inactive, 255);
        }
        let ink = if i == 0 { pal.panel_text } else { pal.text };
        p.text(
            SANS_SEMIBOLD_12,
            r.x as i32 + 12,
            r.y as i32 + 8,
            title,
            ink,
            if pal.high_contrast { 255 } else { 225 },
        );
        let mut value = Buf::new();
        let _ = write!(value, "{}%", percent);
        p.text(
            SANS_SEMIBOLD_20,
            r.x as i32 + 12,
            r.y as i32 + 25,
            value.as_str(),
            ink,
            255,
        );
        let accent = if i == 0 { pal.term_prompt } else { pal.accent };
        let width = w.saturating_sub(24);
        let bottom = r.bottom() - 11;
        p.fill_round_rect(
            Rect::new(r.x + 12, bottom - 3, width, 3),
            1,
            accent,
            if pal.high_contrast { 90 } else { 46 },
        );
        if i == 2 {
            p.fill_round_rect(
                Rect::new(r.x + 12, bottom - 3, width * percent as usize / 100, 3),
                1,
                accent,
                255,
            );
        } else {
            let mut history = [0u8; 60];
            let n = if i == 0 {
                m.cpu_history()
                    .zip(&mut history)
                    .map(|(v, h)| *h = v)
                    .count()
            } else {
                m.memory_history()
                    .zip(&mut history)
                    .map(|(v, h)| *h = v)
                    .count()
            };
            for (j, v) in history[..n].iter().enumerate() {
                let a = width * (60 - n + j) / 60;
                let b = width * (61 - n + j) / 60;
                let h = 3 + *v as usize * 17 / 100;
                p.fill_rect(Rect::new(r.x + 12 + a, bottom - h, b - a, h), accent);
            }
        }
    }
    let x = (c.x + pad_x) as i32;
    p.text(
        SANS_SEMIBOLD_14,
        x,
        c.y as i32 + 107,
        "Open applications",
        pal.text,
        255,
    );
    let selected = ui.task_selection();
    let total = ui
        .wm
        .tasks()
        .filter(|w| w.kind != WindowKind::Tasks)
        .count();
    let visible_rows = ws::tasks_list_rows(c).max(1);
    let max_scroll = total.saturating_sub(visible_rows);
    let scroll = ui.desk.tasks_scroll.min(max_scroll);
    let list_area = Rect::new(
        c.x,
        c.y.saturating_add(ws::TASK_LIST_TOP),
        c.w,
        visible_rows.saturating_mul(ws::TASK_ROW_STEP),
    );
    let old_list = p.replace_clip(list_area);
    for slot in 0..visible_rows {
        let Some(w) = ui
            .wm
            .tasks()
            .filter(|w| w.kind != WindowKind::Tasks)
            .nth(scroll + slot)
        else {
            break;
        };
        let r = ws::task_row(c, slot);
        let is_selected = selected == Some(w.id);
        let state = p.control_state(r, true, false);
        let style = p.control_surface(
            state,
            r,
            theme::radius::MD,
            is_selected,
            ControlEmphasis::Subtle,
        );
        let pressed = state == ControlState::Pressed;
        let tile = Rect::new(r.x + 9, r.y + 6, 22, 22);
        if w.kind == WindowKind::Viewer {
            p.icon_centered(
                Icon::FileText,
                tile,
                20,
                if pressed { style.fg } else { pal.accent },
                255,
            );
        } else {
            crate::desktop::symbol(p, w.kind, tile, 255);
        }
        let title_color = if pressed {
            style.fg
        } else if is_selected {
            pal.selected_text
        } else {
            pal.text
        };
        let status_color = if pressed {
            style.fg
        } else if is_selected {
            pal.selected_text
        } else {
            pal.dim_text
        };
        p.text(
            SANS_14,
            r.x as i32 + 41,
            r.y as i32 + 7,
            w.kind.title(),
            title_color,
            255,
        );
        p.text_right(
            SANS_12,
            r.right() as i32 - 13,
            r.y as i32 + 8,
            if w.minimized { "Minimized" } else { "Open" },
            status_color,
            255,
        );
    }
    p.restore_clip(old_list);
    if total > visible_rows {
        let track = Rect::new(
            c.right().saturating_sub(12),
            c.y.saturating_add(ws::TASK_LIST_TOP + 2),
            4,
            visible_rows
                .saturating_mul(ws::TASK_ROW_STEP)
                .saturating_sub(6),
        );
        if !track.is_empty() {
            let length = (track.h.saturating_mul(visible_rows) / total)
                .max(18)
                .min(track.h);
            let travel = track.h.saturating_sub(length);
            let offset = travel.saturating_mul(scroll) / max_scroll.max(1);
            p.fill_rect(track, pal.line);
            p.fill_rect(
                Rect::new(track.x, track.y + offset, track.w, length),
                pal.accent,
            );
        }
        let mut count = Buf::new();
        let _ = write!(
            count,
            "{}–{} of {}",
            scroll + 1,
            (scroll + visible_rows).min(total),
            total
        );
        p.text_right(
            SANS_12,
            (c.right() - pad_x) as i32,
            c.y as i32 + 108,
            count.as_str(),
            pal.dim_text,
            255,
        );
    }
    if total == 0 {
        p.text(
            SANS_14,
            x,
            c.y as i32 + 140,
            "No other windows are open",
            pal.dim_text,
            255,
        );
    }
    let y = ws::task_row(c, total.min(visible_rows).max(1)).y + 9;
    let limit = c.bottom().saturating_sub(60);
    if y + 44 < limit {
        p.hline(c.x + pad_x, y - 5, c.w.saturating_sub(pad_x * 2), pal.line);
        p.text(
            SANS_SEMIBOLD_14,
            x,
            y as i32 + 3,
            "Recent Windows programs",
            pal.text,
            255,
        );
        if m.recent().next().is_none() {
            p.text(
                SANS_12,
                x,
                y as i32 + 26,
                "Launch an EXE from Files or Terminal to see its result.",
                pal.dim_text,
                255,
            );
        }
        for (i, run) in m.recent().enumerate() {
            let top = y + 26 + 23 * i;
            if top + 18 > limit {
                break;
            }
            let mut details = Buf::new();
            if let Some(code) = run.code {
                let _ = write!(details, "Exit {}     {} ms", code, run.elapsed_ms);
            } else {
                let _ = write!(details, "Stopped     {} ms", run.elapsed_ms);
            }
            let old = p.replace_clip(Rect::new(c.x, top, c.w.saturating_sub(200), 20));
            p.text(SANS_14, x, top as i32, run.name(), pal.text, 255);
            p.restore_clip(old);
            p.text_right(
                SANS_12,
                (c.right() - pad_x) as i32,
                top as i32 + 1,
                details.as_str(),
                pal.dim_text,
                255,
            );
        }
    }
    let mut stats = Buf::new();
    let _ = write!(stats, "{} switches/s", m.context_switches_per_second());
    p.text(
        SANS_12,
        x,
        c.bottom() as i32 - 42,
        stats.as_str(),
        pal.dim_text,
        255,
    );
    button(
        p,
        ws::task_button(c, false),
        "Switch to",
        true,
        false,
        selected.is_some(),
        false,
    );
    button(
        p,
        ws::task_button(c, true),
        "Close window",
        false,
        true,
        selected.is_some(),
        false,
    );
}

pub(super) fn editor(p: &mut Painter, ui: &Ui, c: Rect, focused: bool) {
    use crate::notes::{controls, ADV, ROW};
    let pal = p.palette();
    let pad_x = theme::spacing::WINDOW_PAD_X;
    let note = &ui.note;
    let b = &note.buffer;
    let [undo, redo, save, area] = controls(c);
    p.fill_rect(c, pal.window_bg);
    button(p, undo, "Undo", false, false, b.can_undo(), false);
    button(p, redo, "Redo", false, false, b.can_redo(), false);
    button(p, save, "Save", true, false, true, false);
    p.fill_round_rect(area, theme::radius::MD, pal.input_bg, 255);
    if focused {
        p.focus_ring(area, theme::radius::MD);
    } else {
        p.border_rect(area, theme::radius::MD, pal.line, 255);
    }
    let old = p.replace_clip(crate::geom::inset(
        area,
        if focused {
            pal.focus_ring_w
        } else {
            pal.border_w
        },
    ));
    let (top, left) = note.origin(area);
    let (current, col) = b.cursor_line_column();
    let x = area.x + 8;
    let mut offset = 0;
    let selection_bg = if pal.high_contrast {
        pal.focus_fill
    } else {
        pal.control_hover_selected_bg
    };
    for (i, line) in b.text().split('\n').enumerate() {
        let start = offset;
        offset += line.len() + 1;
        if i < top {
            continue;
        }
        let y = area.y + (i - top) * ROW;
        if y + ROW > area.bottom() {
            break;
        }
        if !Rect::new(area.x, y, area.w, ROW).intersects(&p.clip()) {
            continue;
        }
        let coords = |n: usize| x + n.saturating_sub(left) * ADV;
        if let Some((a, z)) = b.selection() {
            if a < offset && z > start {
                let from = coords(
                    line[..a.saturating_sub(start).min(line.len())]
                        .chars()
                        .count(),
                );
                let to = coords(
                    line[..z.saturating_sub(start).min(line.len())]
                        .chars()
                        .count()
                        + usize::from(z >= offset),
                );
                p.fill_rect(
                    Rect::new(from, y, to.saturating_sub(from), ROW),
                    selection_bg,
                );
            }
        }
        if let Some((skip, _)) = line.char_indices().nth(left) {
            p.text(
                MONO_13,
                x as i32,
                y as i32 + 2,
                &line[skip..],
                pal.text,
                255,
            );
        }
        if focused && current == i {
            p.fill_rect(
                Rect::new(
                    coords(col),
                    y + 3,
                    if pal.high_contrast { 2 } else { 1 },
                    16,
                ),
                pal.accent,
            );
        }
    }
    p.restore_clip(old);
    let y = c.bottom() as i32 - 26;
    let status = if !note.message.is_empty() {
        note.message
    } else if ui.desk.failed {
        "Save failed"
    } else if !ui.desk.persistent {
        "Session only"
    } else if ui.desk.dirty {
        "Saving…"
    } else {
        "Saved"
    };
    p.text(
        SANS_12,
        (c.x + pad_x) as i32,
        y,
        status,
        if note.message.is_empty() {
            pal.accent_strong
        } else {
            pal.danger
        },
        255,
    );
    let mut info = Buf::new();
    let _ = write!(
        info,
        "Ln {}    Col {}    {} B",
        current + 1,
        col + 1,
        b.len()
    );
    p.text_right(
        SANS_12,
        (c.right() - pad_x) as i32,
        y,
        info.as_str(),
        pal.dim_text,
        255,
    );
}

/// Two sails and a keel. The 32-unit path is sampled at output size so the
/// mark stays sharp on both the launch button and splash screen.
pub(super) fn mark(p: &mut Painter, r: Rect) {
    mark_colored(p, r, WHITE);
}

/// Draw the Tide mark in an explicit foreground colour (used for light and
/// high-contrast panels).
pub(super) fn mark_colored(p: &mut Painter, r: Rect, color: Color) {
    let area = p.clip().intersect(&r);
    if area.is_empty() {
        return;
    }
    const PARTS: [[(i32, i32); 3]; 4] = [
        [(15, 3), (15, 21), (4, 21)],
        [(18, 8), (28, 21), (18, 21)],
        [(3, 23), (29, 23), (23, 28)],
        [(3, 23), (23, 28), (9, 28)],
    ];
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let mut opacity = 0u32;
            for j in 0..4 {
                for i in 0..4 {
                    let x = ((x - r.x) * 8 + 2 * i + 1) as i32 * 32;
                    let y = ((y - r.y) * 8 + 2 * j + 1) as i32 * 32;
                    let edge = |(ax, ay): (i32, i32), (bx, by): (i32, i32)| {
                        (bx - ax) * (y - 8 * ay * r.h as i32) * r.w as i32
                            - (by - ay) * (x - 8 * ax * r.w as i32) * r.h as i32
                    };
                    for (k, &[a, b, c]) in PARTS.iter().enumerate() {
                        if edge(a, b) >= 0 && edge(b, c) >= 0 && edge(c, a) >= 0 {
                            opacity += if k == 1 { 175 } else { 255 };
                            break;
                        }
                    }
                }
            }
            p.pixel_alpha(x, y, color, (opacity / 16) as u8);
        }
    }
}
