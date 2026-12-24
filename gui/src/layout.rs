//! Deterministic screen geometry for the flat KDE-style RustOS desktop:
//! left Start, pinned apps, labelled task buttons, right tray, fullscreen
//! launcher, File Manager columns and default window rectangles.
//!
//! Every function is resolution-aware, saturates on tiny screens and is unit
//! tested so host tests and QEMU drivers can predict exact click coordinates
//! from the same code the guest uses.

use rustos_console::Rect;

use crate::geom::{contains, Point};
use crate::theme;
use crate::wm::WindowKind;

/// Reference desktop resolutions used for layout and readability verification.
pub const STANDARD_RESOLUTIONS: [(usize, usize); 3] = [(800, 600), (1280, 800), (1920, 1080)];

/// Desktop work area: everything above the bottom taskbar.
pub fn work_area(width: usize, height: usize) -> Rect {
    Rect::new(0, 0, width, height.saturating_sub(theme::PANEL_H))
}

/// Canonical padded content area inside a window client rectangle.
///
/// All standard windows (Settings, Devices, Properties, About, Tasks, Editor)
/// share [`theme::spacing::WINDOW_PAD_X`] horizontally so margins match visually
/// across the desktop.
pub fn window_content_rect(client: Rect, header_h: usize, footer_h: usize) -> Rect {
    let pad = theme::spacing::WINDOW_PAD_X;
    Rect::new(
        client.x.saturating_add(pad),
        client.y.saturating_add(header_h),
        client.w.saturating_sub(pad.saturating_mul(2)),
        client.h.saturating_sub(header_h.saturating_add(footer_h)),
    )
}

/// A shortcut's full hit and damage bounds, including its caption. Hide
/// cells that cannot fit rather than drawing a partial target over the panel.
pub fn shortcut_rect(work: Rect, kind: WindowKind) -> Rect {
    let row = match kind {
        WindowKind::Terminal => 0,
        WindowKind::Files => 1,
        WindowKind::About => 2,
        WindowKind::Tasks => 3,
        WindowKind::Viewer
        | WindowKind::Editor
        | WindowKind::Browser
        | WindowKind::Exchange
        | WindowKind::Settings
        | WindowKind::Devices
        | WindowKind::Properties
        | WindowKind::WinApp => return Rect::default(),
    };
    let cell = Rect::new(
        work.x.saturating_add(12),
        work.y.saturating_add(12 + row * 88),
        84,
        80,
    );
    if cell.intersect(&work) == cell {
        cell
    } else {
        Rect::new(0, 0, 0, 0)
    }
}

pub fn viewer_bounds(client: Rect) -> Rect {
    Rect::new(
        client.x,
        client.y,
        client.w,
        client.h.saturating_sub(theme::WINDOW_RADIUS),
    )
}

/// The bottom taskbar.
pub fn panel_rect(width: usize, height: usize) -> Rect {
    Rect::new(
        0,
        height.saturating_sub(theme::PANEL_H),
        width,
        theme::PANEL_H.min(height),
    )
}

/// Applications pinned immediately after Start on the left of the panel.
pub const PINNED_APPS: [WindowKind; 4] = [
    WindowKind::Files,
    WindowKind::Browser,
    WindowKind::Terminal,
    WindowKind::Exchange,
];

/// Favorites column of the fullscreen launcher (Files, Terminal, Browser,
/// Exchange).
pub const FAVORITES: [WindowKind; 4] = [
    WindowKind::Files,
    WindowKind::Terminal,
    WindowKind::Browser,
    WindowKind::Exchange,
];

/// Applications grid: eight real launchers, never synthetic entries.
pub const LAUNCHER_APPS: [WindowKind; 8] = [
    WindowKind::Files,
    WindowKind::Terminal,
    WindowKind::Browser,
    WindowKind::Exchange,
    WindowKind::Settings,
    WindowKind::Devices,
    WindowKind::Properties,
    WindowKind::Tasks,
];

pub const LAUNCHER_CATEGORIES: [&str; 5] = [
    "All Applications",
    "Files",
    "Network",
    "System",
    "Power",
];

pub const LAUNCHER_FOOTER: [&str; 3] = ["Task Manager", "Restart", "Shut down"];

pub const PANEL_APP_SIZE: usize = 40;
pub const PANEL_APP_GAP: usize = 4;
pub const PANEL_TASK_GAP: usize = 4;
pub const TRAY_NETWORK_W: usize = 36;
pub const TRAY_SOUND_W: usize = 36;
pub const TRAY_CLOCK_W: usize = 104;

/// Start button: square 48×48 in the left bottom corner, touching the last
/// screen pixel. It is the visual, hit, hover and pressed rectangle.
pub fn start_button(work: Rect) -> Rect {
    Rect::new(
        work.x,
        work.bottom(),
        theme::START_W,
        theme::START_H,
    )
}

/// Clickable/hoverable bounds of Start. Because the panel is flush with the
/// bottom corner and Start is 48px tall, its rectangle reaches `height−1`
/// exactly, including the `(0, height−1)` corner pixel.
pub fn start_hit_rect(work: Rect) -> Rect {
    start_button(work)
}

/// Legacy API: the centred launcher pill was removed by the redesign.
/// Kept as an empty rectangle so old callers remain source-compatible.
pub fn launcher_pill(_work: Rect) -> Rect {
    Rect::default()
}

/// Clock and date block at the right edge of the panel (`HH:MM` above
/// `DD.MM.YYYY`).
pub fn clock_rect(work: Rect) -> Rect {
    Rect::new(
        work.right().saturating_sub(TRAY_CLOCK_W),
        work.bottom().saturating_add(1),
        TRAY_CLOCK_W,
        theme::PANEL_H.saturating_sub(1),
    )
}

/// Real sound tray button (volume/muted; click opens the tray popover).
pub fn tray_sound_rect(work: Rect) -> Rect {
    let clock = clock_rect(work);
    Rect::new(
        clock.x.saturating_sub(TRAY_SOUND_W + 4),
        work.bottom().saturating_add(4),
        TRAY_SOUND_W,
        PANEL_APP_SIZE,
    )
}

/// Real network tray button (connected / no-link / no-interface).
pub fn tray_network_rect(work: Rect) -> Rect {
    let sound = tray_sound_rect(work);
    Rect::new(
        sound.x.saturating_sub(TRAY_NETWORK_W + 4),
        work.bottom().saturating_add(4),
        TRAY_NETWORK_W,
        PANEL_APP_SIZE,
    )
}

/// Whole right-hand tray hit area (network, sound, clock).
pub fn tray_rect(work: Rect) -> Rect {
    let network = tray_network_rect(work);
    let clock = clock_rect(work);
    Rect::new(
        network.x,
        work.bottom(),
        clock.right().saturating_sub(network.x),
        theme::PANEL_H,
    )
}

/// Flat tray popover above the right end of the panel.
pub fn tray_popover_rect(work: Rect) -> Rect {
    let w = 304.min(work.w);
    let h = 252.min(work.h);
    Rect::new(
        work.right().saturating_sub(w),
        work.bottom().saturating_sub(h),
        w,
        h,
    )
}

/// Action button pinned to the bottom of the tray popover. It opens the
/// real Settings window; the rest of the popover is informational.
pub fn tray_settings_rect(work: Rect) -> Rect {
    let r = tray_popover_rect(work);
    let pad = theme::spacing::WINDOW_PAD_X;
    if r.w < pad * 2 || r.h < theme::spacing::WINDOW_FOOTER_H {
        return Rect::default();
    }
    Rect::new(
        r.x + pad,
        r.bottom().saturating_sub(38),
        r.w.saturating_sub(pad * 2),
        theme::spacing::PREFERRED_HIT_TARGET,
    )
}

/// One pinned application button after Start (40×40, flat rectangular).
pub fn pinned_app_rect(work: Rect, index: usize) -> Rect {
    if index >= PINNED_APPS.len() {
        return Rect::default();
    }
    let start = start_button(work);
    let x = start
        .right()
        .saturating_add(8)
        .saturating_add(index.saturating_mul(PANEL_APP_SIZE + PANEL_APP_GAP));
    let rect = Rect::new(
        x,
        work.bottom().saturating_add(4),
        PANEL_APP_SIZE,
        PANEL_APP_SIZE,
    );
    if rect.right() > tray_network_rect(work).x.saturating_sub(4) {
        Rect::default()
    } else {
        rect
    }
}

pub fn pinned_app_at(work: Rect, point: Point) -> Option<usize> {
    (0..PINNED_APPS.len()).find(|&i| contains(pinned_app_rect(work, i), point))
}

/// Damage region for taskbar contents that depend on the window list/focus.
/// Repainting the whole 48-px taskbar is cheap and covers centred task
/// buttons that shift when a window opens or closes.
pub fn panel_title_rect(work: Rect) -> Rect {
    Rect::new(work.x, work.bottom(), work.w, theme::PANEL_H)
}

/// Labelled button of an actually open window. Buttons start after the
/// pinned apps and stop before the right tray. Buttons widen up to 190 px
/// when space allows, shrink to compact icon-only buttons for many windows,
/// and only omit overflow beyond `MAX_WINDOWS` when even compact slots cannot
/// fit on an unusually narrow screen.
pub fn task_button_rect(work: Rect, index: usize, count: usize) -> Rect {
    if count == 0 {
        return Rect::new(0, 0, 0, 0);
    }
    let last_pinned = pinned_app_rect(work, PINNED_APPS.len() - 1);
    let x0 = if last_pinned.is_empty() {
        start_button(work).right().saturating_add(8)
    } else {
        last_pinned.right().saturating_add(10)
    };
    let limit = tray_network_rect(work).x.saturating_sub(8);
    if x0 >= limit {
        return Rect::default();
    }
    const PREFERRED_MIN_W: usize = 48;
    const COMPACT_MIN_W: usize = 20;
    const COMPACT_GAP: usize = 2;
    let available = limit.saturating_sub(x0);
    let preferred_fit =
        (available.saturating_add(PANEL_TASK_GAP)) / (PREFERRED_MIN_W + PANEL_TASK_GAP);
    let compact_fit =
        (available.saturating_add(COMPACT_GAP)) / (COMPACT_MIN_W + COMPACT_GAP);
    let (shown, gap, min_w) = if count <= preferred_fit {
        (count, PANEL_TASK_GAP, PREFERRED_MIN_W)
    } else {
        (count.min(compact_fit), COMPACT_GAP, COMPACT_MIN_W)
    };
    if shown == 0 || index >= shown {
        return Rect::default();
    }
    let width = (available.saturating_sub((shown - 1).saturating_mul(gap)) / shown)
        .min(if gap == PANEL_TASK_GAP { 190 } else { usize::MAX })
        .max(min_w);
    Rect::new(
        x0 + index.saturating_mul(width + gap),
        work.bottom().saturating_add(4),
        width,
        theme::TASK_H,
    )
}

/// Task button under a point, if any.
pub fn task_button_at(work: Rect, point: Point, count: usize) -> Option<usize> {
    (0..count).find(|&index| contains(task_button_rect(work, index, count), point))
}

/// Fullscreen launcher occupies the whole work area above the panel.
pub fn menu_rect(work: Rect, _item_count: usize) -> Rect {
    work
}

pub const MENU_PAD_X: usize = 32;
pub const MENU_SEARCH_Y: usize = 24;
pub const MENU_SEARCH_H: usize = 42;
pub const MENU_REC_ROW_H: usize = 44;

/// Centered 420×42 search field with a thin blue outline.
pub fn launcher_search_rect(work: Rect) -> Rect {
    let width = 420.min(work.w.saturating_sub(32));
    Rect::new(
        work.x + work.w.saturating_sub(width) / 2,
        work.y.saturating_add(MENU_SEARCH_Y),
        width,
        MENU_SEARCH_H.min(work.h),
    )
}

pub fn menu_search_rect(work: Rect, _item_count: usize) -> Rect {
    launcher_search_rect(work)
}

fn launcher_margin(work: Rect) -> usize {
    32.min(work.w / 8)
}

/// Content columns of the fullscreen launcher: Favorites, Applications,
/// Categories. All arithmetic saturates for tiny screens.
pub fn launcher_columns(work: Rect) -> (Rect, Rect, Rect) {
    let margin = launcher_margin(work);
    let search = launcher_search_rect(work);
    let top = search.bottom().saturating_add(24);
    let footer_h = 64;
    let bottom = work.bottom().saturating_sub(footer_h);
    let content_w = work.w.saturating_sub(margin * 2);
    if content_w < 320 || bottom <= top + 80 {
        return (Rect::default(), Rect::default(), Rect::default());
    }
    let left_w = (work.w * 20 / 100).clamp(168, 280);
    let right_w = (work.w * 16 / 100).clamp(144, 220);
    let gap = 24usize;
    let left = Rect::new(work.x + margin, top + 30, left_w, bottom.saturating_sub(top + 30));
    let right_x = work.right().saturating_sub(margin + right_w);
    let right = Rect::new(right_x, top + 30, right_w, bottom.saturating_sub(top + 30));
    let center_x = left.right().saturating_add(gap);
    let center_w = right_x.saturating_sub(gap).saturating_sub(center_x);
    let center = Rect::new(center_x, top + 30, center_w, bottom.saturating_sub(top + 30));
    (left, center, right)
}

pub fn launcher_favorites_rect(work: Rect, index: usize) -> Rect {
    if index >= FAVORITES.len() {
        return Rect::default();
    }
    let (left, _, _) = launcher_columns(work);
    if left.is_empty() {
        return Rect::default();
    }
    // Compact 2-column icon grid inside the Favorites area, matching the
    // KDE launcher reference while keeping only real RustOS applications.
    let cols = 2usize;
    let cell_w = left.w / cols;
    let cell_h = 96usize.min((left.h / 2).max(72));
    let col = index % cols;
    let row = index / cols;
    Rect::new(
        left.x + col * cell_w,
        left.y.saturating_add(row * cell_h),
        cell_w,
        cell_h.saturating_sub(8),
    )
}

pub fn launcher_app_rect(work: Rect, index: usize) -> Rect {
    if index >= LAUNCHER_APPS.len() {
        return Rect::default();
    }
    let (_, center, _) = launcher_columns(work);
    if center.is_empty() {
        return Rect::default();
    }
    let cols = 4usize;
    let cell_w = center.w / cols;
    let cell_h = 112usize.min((center.h / 2).max(84));
    if cell_w < 48 {
        return Rect::default();
    }
    let col = index % cols;
    let row = index / cols;
    let cell = Rect::new(
        center.x + col * cell_w,
        center.y.saturating_add(row * cell_h),
        cell_w,
        cell_h.saturating_sub(6),
    );
    if cell.bottom() > center.bottom() {
        Rect::default()
    } else {
        cell
    }
}

pub fn launcher_category_rect(work: Rect, index: usize) -> Rect {
    if index >= LAUNCHER_CATEGORIES.len() {
        return Rect::default();
    }
    let (_, _, right) = launcher_columns(work);
    if right.is_empty() {
        return Rect::default();
    }
    const ROW: usize = 46;
    Rect::new(right.x, right.y.saturating_add(index * ROW), right.w, 40)
}

pub fn launcher_footer_rect(work: Rect, index: usize) -> Rect {
    if index >= LAUNCHER_FOOTER.len() {
        return Rect::default();
    }
    let margin = launcher_margin(work);
    let gap = 10usize;
    let usable = work.w.saturating_sub(margin * 2 + gap * 2);
    let w = (usable / 3).min(220);
    if w < 80 {
        return Rect::default();
    }
    Rect::new(
        work.x + margin + index.saturating_mul(w + gap),
        work.bottom().saturating_sub(54),
        w,
        40,
    )
}

pub fn launcher_footer_at(work: Rect, point: Point) -> Option<usize> {
    (0..LAUNCHER_FOOTER.len()).find(|&i| contains(launcher_footer_rect(work, i), point))
}

pub fn launcher_favorites_at(work: Rect, point: Point) -> Option<usize> {
    (0..FAVORITES.len()).find(|&i| contains(launcher_favorites_rect(work, i), point))
}

pub fn launcher_app_at(work: Rect, point: Point) -> Option<usize> {
    (0..LAUNCHER_APPS.len()).find(|&i| contains(launcher_app_rect(work, i), point))
}

pub fn launcher_category_at(work: Rect, point: Point) -> Option<usize> {
    (0..LAUNCHER_CATEGORIES.len()).find(|&i| contains(launcher_category_rect(work, i), point))
}

/// Legacy geometry name used by older tests/tools: Favorites row.
pub fn menu_item_rect(work: Rect, index: usize, _item_count: usize) -> Rect {
    launcher_favorites_rect(work, index)
}

/// Search/file results are listed under the Applications heading.
pub fn menu_rec_row_rect(work: Rect, row: usize, _item_count: usize) -> Rect {
    let (_, center, _) = launcher_columns(work);
    if center.is_empty() {
        return Rect::default();
    }
    Rect::new(
        center.x,
        center.y.saturating_add(row.saturating_mul(MENU_REC_ROW_H)),
        center.w,
        MENU_REC_ROW_H.saturating_sub(4),
    )
}

pub fn menu_footer_rect(work: Rect, _item_count: usize) -> Rect {
    launcher_footer_rect(work, 0)
}

/// Legacy quick-launch API mapped onto the real Applications grid.
pub fn quick_app_rect(work: Rect, index: usize) -> Rect {
    if index >= WindowKind::QUICK_APPS.len() {
        return Rect::default();
    }
    let kind = WindowKind::QUICK_APPS[index];
    let Some(app_index) = LAUNCHER_APPS.iter().position(|&app| app == kind) else {
        return Rect::default();
    };
    launcher_app_rect(work, app_index)
}

pub fn quick_app_at(work: Rect, point: Point) -> Option<usize> {
    (0..WindowKind::QUICK_APPS.len()).find(|&index| contains(quick_app_rect(work, index), point))
}

/// Height of the File Manager toolbar + column header above its rows.
pub const FM_HEADER_H: usize = 60;
/// Height of the top navigation/breadcrumb strip inside the File Manager.
pub const FM_TOOLBAR_H: usize = 36;
/// Width of the File Manager navigation sidebar.
pub const FM_SIDEBAR_W: usize = 132;

/// Toolbar and sidebar hit boxes shared by the renderer and input dispatch.
pub fn file_home_rect(client: Rect) -> Rect {
    Rect::new(client.x + 8, client.y + 4, 28, 28).intersect(&client)
}

pub fn file_up_rect(client: Rect) -> Rect {
    Rect::new(client.x + 40, client.y + 4, 28, 28).intersect(&client)
}

pub fn file_path_rect(client: Rect) -> Rect {
    let search = file_search_rect(client);
    Rect::new(
        client.x + 76,
        client.y + 4,
        search.x.saturating_sub(client.x + 86),
        28,
    )
    .intersect(&client)
}

pub fn file_search_rect(client: Rect) -> Rect {
    let width = (client.w / 4).clamp(112, 210);
    Rect::new(
        client.right().saturating_sub(width + 10),
        client.y + 4,
        width,
        28,
    )
    .intersect(&client)
}

pub fn file_place_rect(client: Rect, index: usize) -> Rect {
    if index >= 4 {
        return Rect::new(0, 0, 0, 0);
    }
    let y = client.y + FM_TOOLBAR_H + if client.h < 200 { 19 } else { 36 } + index * 32;
    let rect = Rect::new(client.x + 7, y, FM_SIDEBAR_W - 14, 30);
    if rect.bottom() > client.bottom() {
        return Rect::new(0, 0, 0, 0);
    }
    rect.intersect(&client)
}

/// The file-list column to the right of the File Manager sidebar.
pub fn file_list_rect(client: Rect) -> Rect {
    Rect::new(
        client.x.saturating_add(FM_SIDEBAR_W),
        client.y,
        client.w.saturating_sub(FM_SIDEBAR_W),
        client.h,
    )
}

/// One file-manager row inside the list column.
pub fn file_row_rect(client: Rect, index: usize) -> Rect {
    let list = file_list_rect(client);
    Rect::new(
        list.x,
        list.y
            .saturating_add(FM_HEADER_H)
            .saturating_add(index.saturating_mul(theme::ROW_H)),
        list.w,
        theme::ROW_H,
    )
}

/// Row index under a point in the file-list column.
pub fn file_row_at(client: Rect, point: Point) -> Option<usize> {
    let list = file_list_rect(client);
    if list.is_empty()
        || point.x < list.x as i32
        || point.x >= list.right() as i32
        || point.y < list.y as i32
        || point.y >= list.bottom() as i32
    {
        return None;
    }
    let y = point.y as usize;
    let top = list.y.saturating_add(FM_HEADER_H);
    if y < top {
        return None;
    }
    let index = (y - top) / theme::ROW_H;
    let rows = crate::apps::FileManager::rows_for_height(client.h, FM_HEADER_H, theme::ROW_H);
    (index < rows).then_some(index)
}

/// Text grid shared by terminal scrolling and painting. Reserve the last
/// row for the input prompt or the history position.
pub struct TerminalGrid {
    pub area: Rect,
    pub advance: usize,
    pub height: usize,
    pub columns: usize,
    pub rows: usize,
}

pub fn terminal_grid(client: Rect) -> TerminalGrid {
    let area = Rect::new(
        client.x + 14,
        client.y + 9,
        client.w.saturating_sub(28),
        client.h.saturating_sub(18),
    );
    let advance = rustos_type::MONO_13.glyphs[0].advance as usize;
    let height = rustos_type::MONO_13.line_height as usize + 1;
    TerminalGrid {
        area,
        advance,
        height,
        columns: area.w / advance,
        rows: (area.h / height).saturating_sub(1),
    }
}

/// The live command line is clickable only while at the end of history.
pub fn terminal_input(client: Rect, terminal: &crate::apps::Terminal) -> Option<(Rect, usize)> {
    let grid = terminal_grid(client);
    let view = terminal.viewport(grid.columns, grid.rows);
    let prompt = 8 * grid.advance;
    if view.rows_below() != 0 || grid.area.h < grid.height || grid.area.w <= prompt {
        return None;
    }
    let rect = Rect::new(
        grid.area.x + prompt,
        grid.area.y + view.visible * grid.height,
        grid.area.w - prompt,
        grid.height,
    );
    let offset = (terminal.cursor() + 1).saturating_sub((rect.w / grid.advance).max(1));
    Some((rect, offset))
}

/// The six About fields form two rows of three. Cap the value width to
/// avoid refreshing an entire maximized client on each timer tick.
pub fn about_value_rect(client: Rect, index: usize) -> Rect {
    if index >= 6 {
        return Rect::default();
    }
    let pad = theme::spacing::WINDOW_PAD_X;
    let width = client.w.saturating_sub(pad * 2) / 3;
    let height = client.h.saturating_sub(74) / 2;
    let x = client.x + pad + (index % 3) * width;
    let y = client.y + 74 + (index / 3) * height + 18;
    Rect::new(x, y, width.min(195), height.saturating_sub(18).min(24)).intersect(&client)
}

/// Default position and size for a newly opened window.
///
/// Files and Terminal occupy the top-left and top-right corners like the
/// Lumen concept; About opens lower-centre. The result is always clamped
/// inside `work`.
pub fn default_window_rect(kind: WindowKind, work: Rect, cascade: usize) -> Rect {
    let step = (cascade % 4).saturating_mul(16);
    let (w, h, x, y) = match kind {
        WindowKind::Terminal => {
            let w = clamp(work.w * 45 / 100, 420, 900);
            let h = clamp(work.h * 37 / 100, 250, 520);
            (
                w,
                h,
                work.right()
                    .saturating_sub(w.saturating_add(36))
                    .saturating_add(step),
                work.y.saturating_add(56).saturating_add(step),
            )
        }
        WindowKind::Files => {
            let w = clamp(work.w * 45 / 100, 420, 900);
            let h = clamp(work.h * 36 / 100, 240, 520);
            (
                w,
                h,
                work.x
                    .saturating_add(if work.w >= 1500 { 112 } else { 36 })
                    .saturating_add(step),
                work.y.saturating_add(56).saturating_add(step),
            )
        }
        WindowKind::Tasks => {
            let w = clamp(work.w * 43 / 100, 480, 640);
            let h = clamp(work.h * 67 / 100, 454, 548);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
        WindowKind::Viewer | WindowKind::Editor => {
            let w = clamp(work.w * 54 / 100, 420, 760);
            let h = clamp(work.h * 56 / 100, 260, 580);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
        WindowKind::WinApp => {
            let w = clamp(work.w * 54 / 100, 420, 760);
            let h = clamp(work.h * 56 / 100, 260, 580);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
        WindowKind::About => {
            let w = clamp(work.w * 35 / 100, 340, 520);
            let h = 230usize;
            (
                w,
                h,
                work.x
                    .saturating_add(work.w.saturating_sub(w) / 2)
                    .saturating_add(step),
                work.y
                    .saturating_add(work.h * 52 / 100)
                    .saturating_add(step / 2),
            )
        }
        WindowKind::Browser => {
            let w = clamp(work.w * 62 / 100, 480, 980);
            let h = clamp(work.h * 68 / 100, 380, 660);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
        WindowKind::Exchange => {
            let w = clamp(work.w * 52 / 100, 440, 780);
            let h = clamp(work.h * 58 / 100, 320, 560);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
        WindowKind::Settings => {
            let w = clamp(work.w * 56 / 100, 460, 760);
            let h = clamp(work.h * 96 / 100, 360, 640);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
        WindowKind::Devices => {
            let w = clamp(work.w * 58 / 100, 460, 820);
            let h = clamp(work.h * 76 / 100, 330, 580);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
        WindowKind::Properties => {
            let w = clamp(work.w * 56 / 100, 460, 760);
            let h = clamp(work.h * 78 / 100, 360, 620);
            (
                w,
                h,
                work.x + work.w.saturating_sub(w) / 2,
                work.y + work.h.saturating_sub(h) / 2,
            )
        }
    };
    place(Rect::new(x, y, w, h), work)
}

/// Move/resize a rectangle so it fits inside `work` (origin wins when the
/// rectangle is larger than the work area).
pub fn place(rect: Rect, work: Rect) -> Rect {
    let w = rect.w.min(work.w);
    let h = rect.h.min(work.h);
    let x = rect.x.max(work.x).min(work.right().saturating_sub(w));
    let y = rect.y.max(work.y).min(work.bottom().saturating_sub(h));
    Rect::new(x, y, w, h)
}

fn clamp(value: usize, min: usize, max: usize) -> usize {
    if max < min {
        max
    } else {
        value.max(min).min(max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN_W: usize = 1280;
    const SCREEN_H: usize = 800;

    #[test]
    fn work_area_excludes_panel() {
        let work = work_area(SCREEN_W, SCREEN_H);
        assert_eq!(work, Rect::new(0, 0, 1280, 752));
        let panel = panel_rect(SCREEN_W, SCREEN_H);
        assert_eq!(panel, Rect::new(0, 752, 1280, 48));
        assert_eq!(work.bottom(), panel.y);
    }

    #[test]
    fn tiny_screens_do_not_underflow() {
        let work = work_area(40, 10);
        assert_eq!(work, Rect::new(0, 0, 40, 0));
        let panel = panel_rect(40, 10);
        assert_eq!(panel, Rect::new(0, 0, 40, 10));
        let menu = menu_rect(work, 4);
        assert_eq!(menu.y, 0);
        let item = menu_item_rect(work, 0, 4);
        assert!(item.w <= 40);
        assert!(file_row_at(Rect::new(0, 0, 10, 10), Point::new(1, 1)).is_none());
        assert_eq!(start_hit_rect(work).bottom(), 48);
    }

    #[test]
    fn start_hit_rect_reaches_bottom_and_keeps_visual_width() {
        for (width, height) in [(800, 600), (1280, 800), (1920, 1080)] {
            let work = work_area(width, height);
            let visual = start_button(work);
            let hit = start_hit_rect(work);
            assert_eq!((hit.x, hit.y, hit.w), (visual.x, visual.y, visual.w));
            assert!(hit.bottom() >= visual.bottom());
            assert_eq!(hit.bottom(), height);
            // Bottom edge, both side edges and the lower corners all hit.
            for x in [visual.x, visual.x + visual.w - 1] {
                assert!(contains(hit, Point::new(x as i32, height as i32 - 1)));
                assert!(contains(hit, Point::new(x as i32, hit.bottom() as i32 - 1)));
                assert!(contains(hit, Point::new(x as i32, visual.y as i32 + 1)));
            }
            assert!(contains(
                hit,
                Point::new(
                    (visual.x + visual.w / 2) as i32,
                    height as i32 - 1
                )
            ));
            // Width is not widened: just outside either side misses Start,
            // including at the very bottom edge.
            assert!(!contains(
                hit,
                Point::new(visual.x as i32 - 1, height as i32 - 1)
            ));
            assert!(!contains(
                hit,
                Point::new(visual.right() as i32, height as i32 - 1)
            ));
            assert!(!contains(
                hit,
                Point::new(
                    (visual.x + visual.w / 2) as i32,
                    visual.y as i32 - 1
                )
            ));
        }
    }

    #[test]
    fn default_windows_fit_the_work_area() {
        let work = work_area(SCREEN_W, SCREEN_H);
        for kind in WindowKind::ALL {
            for cascade in 0..8 {
                let r = default_window_rect(kind, work, cascade);
                assert!(r.w >= 1 && r.h >= 1, "{:?} empty", kind);
                assert!(r.right() <= work.right(), "{:?} too wide: {:?}", kind, r);
                assert!(r.bottom() <= work.bottom(), "{:?} too tall: {:?}", kind, r);
            }
        }
    }

    #[test]
    fn default_windows_fit_small_screens() {
        let work = work_area(320, 200);
        for kind in WindowKind::ALL {
            let r = default_window_rect(kind, work, 0);
            assert!(r.right() <= work.right());
            assert!(r.bottom() <= work.bottom());
        }
    }

    #[test]
    fn expected_geometry_for_1280x800() {
        let work = work_area(SCREEN_W, SCREEN_H);
        let start = start_button(work);
        assert_eq!(start, Rect::new(0, 752, 48, 48));
        let pill = launcher_pill(work);
        assert!(pill.is_empty(), "centered pill was removed");
        let menu = menu_rect(work, 4);
        assert_eq!(menu, Rect::new(0, 0, 1280, 752));
        let search = menu_search_rect(work, 4);
        assert_eq!(search, Rect::new(430, 24, 420, 42));
        let terminal_item = menu_item_rect(work, 0, 4);
        assert_eq!(terminal_item, Rect::new(32, 120, 128, 88));
        let (left, center, right) = launcher_columns(work);
        assert_eq!(left, Rect::new(32, 120, 256, 568));
        assert_eq!(center, Rect::new(312, 120, 708, 568));
        assert_eq!(right, Rect::new(1044, 120, 204, 568));
        assert_eq!(launcher_app_rect(work, 0), Rect::new(312, 120, 177, 106));
        assert_eq!(launcher_category_rect(work, 0), Rect::new(1044, 120, 204, 40));
        assert_eq!(launcher_footer_rect(work, 0), Rect::new(32, 698, 220, 40));
        let about = default_window_rect(WindowKind::About, work, 0);
        assert_eq!(about, Rect::new(416, 391, 448, 230));
        let files = default_window_rect(WindowKind::Files, work, 0);
        assert_eq!(files, Rect::new(36, 56, 576, 270));
        let terminal = default_window_rect(WindowKind::Terminal, work, 0);
        assert_eq!(terminal, Rect::new(668, 56, 576, 278));
    }

    #[test]
    fn task_buttons_sit_between_pinned_apps_and_tray() {
        let work = work_area(1024, 768);
        let pinned = pinned_app_rect(work, PINNED_APPS.len() - 1);
        let first = task_button_rect(work, 0, 3);
        assert_eq!(first.x, pinned.right() + 10);
        assert_eq!(first.y, work.bottom() + 4);
        assert_eq!(first.w, 190);
        let third = task_button_rect(work, 2, 3);
        assert!(third.right() <= tray_network_rect(work).x.saturating_sub(8));
        let point = Point::new((first.x + 5) as i32, (first.y + 5) as i32);
        assert_eq!(task_button_at(work, point, 3), Some(0));
        assert_eq!(task_button_at(work, Point::new(0, 0), 3), None);
    }

    #[test]
    fn compact_task_buttons_keep_all_sixteen_windows_reachable_on_small_screens() {
        let work = work_area(800, 600);
        let count = 16usize;
        let mut previous_right = pinned_app_rect(work, PINNED_APPS.len() - 1).right();
        let limit = tray_network_rect(work).x.saturating_sub(8);
        for i in 0..count {
            let rect = task_button_rect(work, i, count);
            assert!(!rect.is_empty(), "task {i} disappeared from the panel");
            assert!(rect.w >= 20, "task {i} is too narrow: {rect:?}");
            assert!(rect.x >= previous_right, "task {i} overlaps the previous button");
            assert!(rect.right() <= limit, "task {i} overlaps the tray: {rect:?}");
            assert!(rect.w < 120, "compact task {i} should use the icon-only slot");
            let point = Point::new((rect.x + rect.w / 2) as i32, (rect.y + rect.h / 2) as i32);
            assert_eq!(task_button_at(work, point, count), Some(i));
            previous_right = rect.right();
        }
    }

    #[test]
    fn flat_shell_is_anchored_to_screen_corners_at_all_resolutions() {
        for (w, h) in [(800, 600), (1280, 800), (1920, 1080)] {
            let work = work_area(w, h);
            let panel = panel_rect(w, h);
            assert_eq!(panel, Rect::new(0, h - theme::PANEL_H, w, theme::PANEL_H));
            let start = start_button(work);
            assert_eq!(start, Rect::new(0, h - theme::PANEL_H, 48, 48));
            assert!(contains(start, Point::new(0, h as i32 - 1)));
            assert!(contains(start, Point::new(47, h as i32 - 1)));
            assert!(!contains(start, Point::new(48, h as i32 - 1)));
            assert!(!contains(start, Point::new(0, h as i32 - 49)));
            assert_eq!(start_hit_rect(work).bottom(), h);
            assert!(clock_rect(work).right() <= w);
            assert!(tray_sound_rect(work).right() <= clock_rect(work).x);
            assert!(tray_network_rect(work).right() <= tray_sound_rect(work).x);
            assert!(!pinned_app_rect(work, 0).is_empty());
            assert!(!task_button_rect(work, 0, 3).is_empty());
        }
    }

    #[test]
    fn tray_popover_settings_button_fits_and_stays_above_the_panel() {
        for (w, h) in [(800, 600), (1280, 800), (1920, 1080)] {
            let work = work_area(w, h);
            let panel = panel_rect(w, h);
            let popover = tray_popover_rect(work);
            let button = tray_settings_rect(work);
            assert!(!popover.is_empty());
            assert!(!button.is_empty());
            assert!(popover.bottom() <= panel.y);
            assert!(button.intersect(&popover) == button);
            assert_eq!(button.bottom() + 10, popover.bottom());
            assert!(button.x >= popover.x && button.right() <= popover.right());
            assert!(popover.w > 0 && popover.h >= 252.min(work.h));
        }
        let tiny = work_area(40, 10);
        assert!(tray_settings_rect(tiny).is_empty());
    }

    #[test]
    fn fullscreen_launcher_columns_do_not_overlap_and_filters_are_real() {
        use crate::menu::{LauncherCategory, StartMenu};
        for (w, h) in [(800, 600), (1280, 800), (1920, 1080)] {
            let work = work_area(w, h);
            let (left, center, right) = launcher_columns(work);
            assert!(!left.is_empty() && !center.is_empty() && !right.is_empty());
            assert!(left.right() < center.x);
            assert!(center.right() < right.x);
            for i in 0..FAVORITES.len() {
                let r = launcher_favorites_rect(work, i);
                assert!(r.x >= left.x && r.right() <= left.x + left.w);
                assert!(r.y >= left.y && r.bottom() <= left.y + left.h);
            }
            for i in 0..LAUNCHER_APPS.len() {
                let r = launcher_app_rect(work, i);
                assert!(!r.is_empty(), "{w}x{h} app {i} must fit");
                assert!(r.x >= center.x && r.right() <= center.x + center.w);
                assert!(r.y >= center.y && r.bottom() <= center.y + center.h);
                for j in 0..i {
                    assert!(!r.intersects(&launcher_app_rect(work, j)));
                }
            }
            for i in 0..LAUNCHER_CATEGORIES.len() {
                let r = launcher_category_rect(work, i);
                assert!(r.x >= right.x && r.right() <= right.x + right.w);
                assert!(!r.intersects(&launcher_footer_rect(work, 0)));
            }
            for i in 0..LAUNCHER_FOOTER.len() {
                let r = launcher_footer_rect(work, i);
                assert!(!r.is_empty());
                assert!(r.bottom() <= work.bottom());
            }
            let menu = StartMenu::new();
            assert_eq!(menu.visible_apps().len, 8);
            assert_eq!(LauncherCategory::Power.includes(WindowKind::Files), false);
            assert_eq!(LauncherCategory::System.includes(WindowKind::Settings), true);
        }
    }

    #[test]
    fn file_rows_start_after_sidebar_and_header() {
        let client = Rect::new(40, 100, 460, 220);
        let list = file_list_rect(client);
        assert_eq!(list.x, 172);
        let row = file_row_rect(client, 2);
        assert_eq!(row.x, 172);
        assert_eq!(row.y, 100 + FM_HEADER_H + 2 * theme::ROW_H);
        let point = Point::new((row.x + 10) as i32, (row.y + 5) as i32);
        assert_eq!(file_row_at(client, point), Some(2));
        // Clicking in the sidebar is not a row click.
        assert_eq!(
            file_row_at(client, Point::new(client.x as i32 + 10, point.y)),
            None
        );
        // Header clicks are not rows either.
        assert_eq!(
            file_row_at(client, Point::new(point.x, client.y as i32 + 5)),
            None
        );
    }

    #[test]
    fn compact_files_controls_do_not_overlap_or_accept_partial_rows() {
        let client = Rect::new(37, 91, 418, 194);
        let home = file_home_rect(client);
        let up = file_up_rect(client);
        let search = file_search_rect(client);
        assert!(!home.intersects(&up));
        assert!(!up.intersects(&search));
        for i in 0..3 {
            let place = file_place_rect(client, i);
            assert!(!place.is_empty());
            assert!(!place.intersects(&file_list_rect(client)));
            assert!(!place.intersects(&file_place_rect(client, i + 1)));
        }
        assert!(file_place_rect(client, usize::MAX).is_empty());
        let last = Point::new(256, client.bottom() as i32 - 1);
        assert_eq!(file_row_at(client, last), None);
    }

    #[test]
    fn place_clamps_origin_and_size() {
        let work = Rect::new(10, 20, 100, 80);
        assert_eq!(
            place(Rect::new(0, 0, 50, 40), work),
            Rect::new(10, 20, 50, 40)
        );
        assert_eq!(
            place(Rect::new(500, 500, 50, 40), work),
            Rect::new(60, 60, 50, 40)
        );
        assert_eq!(
            place(Rect::new(0, 0, 500, 400), work),
            Rect::new(10, 20, 100, 80)
        );
    }

    #[test]
    fn readability_and_hit_targets_hold_at_standard_resolutions() {
        for (w, h) in STANDARD_RESOLUTIONS {
            let work = work_area(w, h);
            let panel = panel_rect(w, h);
            assert!(panel.h >= theme::spacing::PREFERRED_HIT_TARGET);
            assert_eq!(work.bottom(), panel.y);

            // Start, pinned apps, tray buttons and clock must meet minimum target sizes.
            let start = start_button(work);
            assert!(start.w >= theme::spacing::PREFERRED_HIT_TARGET);
            assert!(start.h >= theme::spacing::PREFERRED_HIT_TARGET);
            for i in 0..PINNED_APPS.len() {
                let r = pinned_app_rect(work, i);
                assert!(!r.is_empty(), "{w}x{h} pinned app {i} missing");
                assert!(r.w >= theme::spacing::PREFERRED_HIT_TARGET);
                assert!(r.h >= theme::spacing::PREFERRED_HIT_TARGET);
            }
            for tray_btn in [tray_network_rect(work), tray_sound_rect(work), clock_rect(work)] {
                assert!(tray_btn.w >= theme::spacing::PREFERRED_HIT_TARGET);
                assert!(tray_btn.h >= theme::spacing::PREFERRED_HIT_TARGET);
            }
            let tray_settings = tray_settings_rect(work);
            assert!(tray_settings.h >= theme::spacing::PREFERRED_HIT_TARGET);

            // Every default window fits work area with readable client area and valid margins.
            for kind in WindowKind::ALL {
                let win = default_window_rect(kind, work, 0);
                assert!(win.right() <= work.right(), "{kind:?} overflows width at {w}x{h}");
                assert!(win.bottom() <= work.bottom(), "{kind:?} overflows height at {w}x{h}");
                assert!(
                    win.w >= 320 && win.h >= 200,
                    "{kind:?} too cramped at {w}x{h}: {win:?}"
                );
            }

            // Terminal has enough columns and rows to read commands cleanly.
            let term = default_window_rect(WindowKind::Terminal, work, 0);
            let term_client = Rect::new(
                term.x + theme::BORDER_W,
                term.y + theme::BORDER_W + theme::TITLE_H,
                term.w.saturating_sub(theme::BORDER_W * 2),
                term.h.saturating_sub(theme::TITLE_H + theme::BORDER_W * 2),
            );
            let grid = terminal_grid(term_client);
            assert!(grid.columns >= 40, "terminal columns too narrow at {w}x{h}: {}", grid.columns);
            assert!(grid.rows >= 8, "terminal rows too short at {w}x{h}: {}", grid.rows);

            // About window uses canonical horizontal padding and all 6 cells stay readable.
            let about = default_window_rect(WindowKind::About, work, 0);
            let about_client = Rect::new(
                about.x + theme::BORDER_W,
                about.y + theme::BORDER_W + theme::TITLE_H,
                about.w.saturating_sub(theme::BORDER_W * 2),
                about.h.saturating_sub(theme::TITLE_H + theme::BORDER_W * 2),
            );
            let first_val = about_value_rect(about_client, 0);
            assert_eq!(first_val.x - about_client.x, theme::spacing::WINDOW_PAD_X);
            for i in 0..6 {
                let r = about_value_rect(about_client, i);
                assert!(r.w >= 80 && r.h >= theme::typography::TypeRole::Body.line_height());
            }
        }
    }
}
