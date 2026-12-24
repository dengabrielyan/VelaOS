use super::*;
use crate::workspace::{self as ws, Action};

fn button(p: &mut Painter, r: Rect, label: &str, primary: bool, danger: bool, enabled: bool) {
    let base = if danger {
        Color::from_hex(0xb53d42)
    } else {
        theme::ACCENT
    };
    if primary && enabled {
        p.fill_round_rect(r, 8, base, 255);
        match p.state(r) {
            State::Pressed => p.fill_round_rect(r, 8, theme::SHADOW, 70),
            State::Hover => p.fill_round_rect(r, 8, WHITE, 38),
            _ => {}
        }
    } else {
        p.stroke_round_rect(r, 8, Color::from_hex(0xb2c6ce), 255);
        if enabled {
            p.light_control(p.state(r), r, 8, false);
        }
    }
    p.text_centered(
        SANS_SEMIBOLD_14,
        (r.x + r.w / 2) as i32,
        r.y as i32 + 6,
        label,
        if !enabled {
            theme::DIM_TEXT
        } else if primary {
            WHITE
        } else if danger {
            base
        } else {
            theme::TEXT
        },
        if enabled { 255 } else { 125 },
    );
}
pub(super) fn overlay(p: &mut Painter, ui: &Ui) {
    if let Some((r, label)) = ui.hint {
        p.fill_rect_alpha(r, theme::TRAY_POPOVER_BG, 248);
        p.hline(r.x, r.y, r.w, theme::PANEL_LINE);
        p.hline(r.x, r.bottom().saturating_sub(1), r.w, theme::PANEL_LINE);
        p.vline(r.x, r.y, r.h, theme::PANEL_LINE);
        p.vline(r.right().saturating_sub(1), r.y, r.h, theme::PANEL_LINE);
        p.text_centered(
            SANS_SEMIBOLD_12,
            (r.x + r.w / 2) as i32,
            r.y as i32 + 5,
            label,
            theme::TRAY_TEXT,
            255,
        );
    }
    if ui.desk.failed {
        let r = Rect::new(ui.work.right().saturating_sub(352), ui.work.y + 16, 332, 44);
        p.fill_round_rect(r, 10, theme::CLOSE_PRESSED, 255);
        p.icon(
            Icon::Warning,
            r.x as i32 + 12,
            r.y as i32 + 10,
            22,
            WHITE,
            255,
        );
        p.text(
            SANS_SEMIBOLD_14,
            r.x as i32 + 43,
            r.y as i32 + 12,
            "Disk error · changes in memory only",
            WHITE,
            255,
        );
    }
    if let Some(m) = ui.desk.popup {
        let r = m.rect;
        if !r.intersects(&p.clip()) {
            return;
        }
        p.fill_rect_alpha(r, theme::TRAY_POPOVER_BG, 252);
        p.hline(r.x, r.y, r.w, theme::PANEL_LINE);
        p.hline(r.x, r.bottom().saturating_sub(1), r.w, theme::PANEL_LINE);
        p.vline(r.x, r.y, r.h, theme::PANEL_LINE);
        p.vline(r.right().saturating_sub(1), r.y, r.h, theme::PANEL_LINE);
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
            match p.state(row) {
                State::Pressed => p.fill_rect(row, theme::PANEL_PRESSED),
                State::Hover => p.fill_rect(row, theme::PANEL_HOVER),
                _ => {}
            }
            if m.index == Some(i) {
                p.fill_rect(Rect::new(row.x, row.y, 3, row.h), theme::TRAY_BLUE);
            }
            let danger = matches!(a, Action::Close(_) | Action::Delete(_));
            let y = row.y as i32 + 7;
            p.icon(
                icon,
                row.x as i32 + 9,
                y,
                20,
                if danger {
                    theme::CLOSE_PRESSED
                } else {
                    theme::TRAY_BLUE
                },
                255,
            );
            p.text(
                SANS_14,
                row.x as i32 + 37,
                y,
                a.label(),
                if danger {
                    theme::CLOSE_PRESSED
                } else {
                    theme::TRAY_TEXT
                },
                255,
            );
            p.text_right(
                SANS_12,
                row.right() as i32 - 7,
                y + 1,
                hint,
                theme::TRAY_DIM,
                255,
            );
        }
    }
    if let Some(d) = ui.desk.dialog {
        let r = ws::dialog(ui.work);
        p.fill_rect_alpha(ui.screen_rect(), theme::SHADOW, 78);
        p.fill_soft_shadow(r, 12, 4, theme::SHADOW, 130);
        p.fill_round_rect(r, 16, theme::WINDOW_BG, 255);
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
            if del {
                theme::CLOSE_PRESSED
            } else {
                theme::ACCENT
            },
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
            theme::TEXT,
            255,
        );
        let input = Rect::new(r.x + 20, r.y + 60, r.w.saturating_sub(40), 38);
        if !del && !blocked {
            p.fill_round_rect(input, 8, WHITE, 255);
            p.stroke_round_rect(input, 8, theme::ACCENT, 245);
        }
        let old = p.replace_clip(crate::geom::inset(input, 6));
        let width = measure_text(SANS_16, d.value.as_str());
        let x0 = (x + 11).min(input.right() as i32 - 12 - width);
        if d.replace && !del && !blocked {
            p.fill_rect(
                Rect::new(x0.max(0) as usize, r.y + 68, width as usize, 22),
                theme::CONTROL_HOVER_SELECTED,
            );
        }
        p.text(SANS_16, x0, y + 67, d.value.as_str(), theme::TEXT, 255);
        if !del && !blocked && !d.replace {
            p.vline(
                (x0 + width + 1).max(0) as usize,
                r.y + 69,
                20,
                theme::ACCENT,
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
            if error {
                theme::CLOSE_PRESSED
            } else {
                theme::DIM_TEXT
            },
            255,
        );
        p.restore_clip(old);
        button(p, ws::button(r, false), "Cancel", d.cancel, false, true);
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
        );
    }
}

const SANS_16: &Face = &rustos_type::SANS_16;
pub(super) fn tasks(p: &mut Painter, ui: &Ui, c: Rect) {
    let m = &ui.desk.monitor;
    let w = c.w.saturating_sub(48) / 3;
    for (i, (title, percent)) in [
        ("CPU", m.cpu_percent()),
        ("Memory", m.memory_percent()),
        ("Kernel heap", m.heap_percent()),
    ]
    .into_iter()
    .enumerate()
    {
        let r = Rect::new(c.x + 16 + i * (w + 8), c.y + 14, w, 86);
        p.fill_round_rect(
            r,
            11,
            if i == 0 {
                theme::PANEL_BG
            } else {
                Color::from_hex(0xe3eef1)
            },
            255,
        );
        let ink = if i == 0 { WHITE } else { theme::TEXT };
        p.text(
            SANS_SEMIBOLD_12,
            r.x as i32 + 12,
            r.y as i32 + 8,
            title,
            ink,
            225,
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
        let accent = if i == 0 {
            theme::TERM_PROMPT
        } else {
            theme::ACCENT
        };
        let width = w.saturating_sub(24);
        let bottom = r.bottom() - 11;
        p.fill_round_rect(Rect::new(r.x + 12, bottom - 3, width, 3), 1, accent, 46);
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
    let x = c.x as i32 + 20;
    p.text(
        SANS_SEMIBOLD_14,
        x,
        c.y as i32 + 107,
        "Open applications",
        theme::TEXT,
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
        p.light_control(p.state(r), r, 8, selected == Some(w.id));
        let tile = Rect::new(r.x + 9, r.y + 6, 22, 22);
        if w.kind == WindowKind::Viewer {
            p.icon_centered(Icon::FileText, tile, 20, theme::ACCENT, 255);
        } else {
            crate::desktop::symbol(p, w.kind, tile, 255);
        }
        p.text(
            SANS_14,
            r.x as i32 + 41,
            r.y as i32 + 7,
            w.kind.title(),
            theme::TEXT,
            255,
        );
        p.text_right(
            SANS_12,
            r.right() as i32 - 13,
            r.y as i32 + 8,
            if w.minimized { "Minimized" } else { "Open" },
            theme::DIM_TEXT,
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
            p.fill_rect(track, theme::FM_LINE);
            p.fill_rect(
                Rect::new(track.x, track.y + offset, track.w, length),
                theme::ACCENT,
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
            c.right() as i32 - 22,
            c.y as i32 + 108,
            count.as_str(),
            theme::DIM_TEXT,
            255,
        );
    }
    if total == 0 {
        p.text(
            SANS_14,
            x,
            c.y as i32 + 140,
            "No other windows are open",
            theme::DIM_TEXT,
            255,
        );
    }
    let y = ws::task_row(c, total.min(visible_rows).max(1)).y + 9;
    let limit = c.bottom().saturating_sub(60);
    if y + 44 < limit {
        p.hline(c.x + 18, y - 5, c.w.saturating_sub(36), theme::FM_LINE);
        p.text(
            SANS_SEMIBOLD_14,
            x,
            y as i32 + 3,
            "Recent Windows programs",
            theme::TEXT,
            255,
        );
        if m.recent().next().is_none() {
            p.text(
                SANS_12,
                x,
                y as i32 + 26,
                "Launch an EXE from Files or Terminal to see its result.",
                theme::DIM_TEXT,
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
            p.text(SANS_14, x, top as i32, run.name(), theme::TEXT, 255);
            p.restore_clip(old);
            p.text_right(
                SANS_12,
                c.right() as i32 - 22,
                top as i32 + 1,
                details.as_str(),
                theme::DIM_TEXT,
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
        theme::DIM_TEXT,
        255,
    );
    button(
        p,
        ws::task_button(c, false),
        "Switch to",
        true,
        false,
        selected.is_some(),
    );
    button(
        p,
        ws::task_button(c, true),
        "Close window",
        false,
        true,
        selected.is_some(),
    );
}

pub(super) fn editor(p: &mut Painter, ui: &Ui, c: Rect, focused: bool) {
    use crate::notes::{controls, ADV, ROW};
    let note = &ui.note;
    let b = &note.buffer;
    let [undo, redo, save, area] = controls(c);
    p.fill_rect(c, theme::WINDOW_BG);
    button(p, undo, "Undo", false, false, b.can_undo());
    button(p, redo, "Redo", false, false, b.can_redo());
    button(p, save, "Save", true, false, true);
    p.fill_round_rect(area, 8, WHITE, 255);
    p.stroke_round_rect(area, 8, theme::FM_LINE, 255);
    let old = p.replace_clip(crate::geom::inset(area, 1));
    let (top, left) = note.origin(area);
    let (current, col) = b.cursor_line_column();
    let x = area.x + 8;
    let mut offset = 0;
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
                    theme::CONTROL_HOVER_SELECTED,
                );
            }
        }
        if let Some((skip, _)) = line.char_indices().nth(left) {
            p.text(
                MONO_13,
                x as i32,
                y as i32 + 2,
                &line[skip..],
                theme::TEXT,
                255,
            );
        }
        if focused && current == i {
            p.vline(coords(col), y + 3, 16, theme::ACCENT);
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
        c.x as i32 + 16,
        y,
        status,
        if note.message.is_empty() {
            theme::ACCENT_STRONG
        } else {
            theme::CLOSE_PRESSED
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
        c.right() as i32 - 18,
        y,
        info.as_str(),
        theme::DIM_TEXT,
        255,
    );
}

/// Two sails and a keel. The 32-unit path is sampled at output size so the
/// mark stays sharp on both the launch button and splash screen.
pub(super) fn mark(p: &mut Painter, r: Rect) {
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
            p.pixel_alpha(x, y, WHITE, (opacity / 16) as u8);
        }
    }
}
