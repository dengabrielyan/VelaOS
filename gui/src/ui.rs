// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! The GUI event state machine.
//!
//! [`Ui`] owns the cursor, button state, start menu, window manager and the
//! widget state of every app. It consumes semantic mouse packets and key
//! events, mutates the state and records the rectangles that must be
//! repainted in a [`DirtyRegion`]. It performs no I/O and no drawing, which is
//! what makes the whole interaction model testable on the host.

use rustos_console::surface::DirtyRegion;
use rustos_console::Rect;

use crate::apps::{AboutInfo, FileManager, Terminal};
use crate::clock::WallTime;
use crate::controls::{hit_test, Capture, Control, FileControl, Target, Widget};
use crate::geom::{contains, cursor_rect, shadow_outer, Point, Size};
use crate::layout;
use crate::menu::{StartMenu, StartAction};
use crate::system::SystemState;
use crate::theme;
use crate::wm::{Hit, WindowKind, WindowManager};

const TITLE_CLICK_SLOP: i32 = 2;
const TITLE_DOUBLE_CLICK_SLOP: i32 = 3;
const TITLE_DOUBLE_CLICK_TICKS: u64 = 50;

/// What an input event did, for logging and tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing observable happened.
    None,
    /// The user asked to end the session (Ctrl+Q or Shut down).
    Quit,
    /// The start menu opened.
    MenuOpened,
    /// The start menu closed.
    MenuClosed,
    /// A window was opened (new).
    WindowOpened(WindowKind),
    /// A window was closed.
    WindowClosed(WindowKind),
    /// A window was hidden and is still available on the taskbar.
    WindowMinimized(WindowKind),
    /// A window was raised and/or focused.
    WindowFocused(WindowKind),
    /// A title-bar drag started.
    DragStarted(WindowKind),
    /// A title-bar drag ended.
    DragEnded(WindowKind),
    /// A terminal command was submitted.
    TerminalCommand,
    /// A file-manager row was selected.
    FileSelected,
    /// Open the selected entry using the host filesystem.
    FileOpen,
    /// Navigate the mounted volume from a toolbar or sidebar button.
    Navigate(&'static str),
}

/// Last cursor and control that actually reached the display. Input packets
/// can cross many intermediate controls between two frames.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Pointer {
    position: Point,
    hover: Option<Rect>,
    pressed: Option<Rect>,
    drag: Option<Rect>,
}

impl Pointer {
    fn damage_to(self, next: Self, screen: Rect, dirty: &mut DirtyRegion) {
        if self.position != next.position {
            for position in [self.position, next.position] {
                dirty.add(cursor_rect(position).intersect(&screen));
            }
        }
        for (old, new) in [
            (self.hover, next.hover),
            (self.pressed, next.pressed),
            (self.drag, next.drag),
        ] {
            if old != new {
                for rect in [old, new].into_iter().flatten() {
                    dirty.add(rect.intersect(&screen));
                }
            }
        }
    }
}

/// Full GUI state.
pub struct Ui {
    pub note: crate::notes::Note,
    pub(crate) hint: Option<(Rect, &'static str)>,
    hint_since: u64,
    pub desk: crate::workspace::Workspace,
    pub wm: WindowManager,
    pub menu: StartMenu,
    pub terminal: Terminal,
    pub files: FileManager,
    pub viewer: rustos_viewer::Viewer,
    pub browser: crate::browser::Browser,
    pub exchange: crate::exchange::ExchangeUi,
    pub viewed_file: Option<crate::apps::FileEntry>,
    pub about: AboutInfo,
    pub cursor: Point,
    pub buttons: Buttons,
    pub mouse_available: bool,
    pub screen: Size,
    pub work: Rect,
    pub ticks: u64,
    pub uptime_ms: u64,
    pub wall: WallTime,
    pub system: SystemState,
    /// Flat tray popover (network/audio/date details). It is part of the
    /// desktop shell and never opens fake placeholder controls.
    pub tray_popover: bool,
    pub quit: bool,
    dirty: DirtyRegion,
    displayed: Pointer,
    capture: Capture,
    last_about_ticks: u64,
    exchange_click: Option<(u64, Point)>,
    winapp_frame: u32,
    winapp_mouse: Option<(u32, u8)>,
    title_press: Option<(u32, Point)>,
    last_title_click: Option<(u64, u32, Point)>,
}

use crate::input::{Buttons, Key, MousePacket};

impl Ui {
    /// Build the desktop with the three demo windows open.
    ///
    /// Open order is About, Files, Terminal, so the terminal is topmost and
    /// focused and the windows demonstrate a real z-order.
    pub fn new(width: usize, height: usize) -> Self {
        let work = layout::work_area(width, height);
        let mut wm = WindowManager::new();
        for kind in [WindowKind::About, WindowKind::Files, WindowKind::Terminal] {
            wm.open(kind, layout::default_window_rect(kind, work, 0));
        }
        let cursor = Point::new(width as i32 / 2, height as i32 / 2);
        let mut ui = Self {
            note: crate::notes::Note::new(),
            hint: None,
            hint_since: 0,
            desk: crate::workspace::Workspace::new(),
            wm,
            menu: StartMenu::new(),
            terminal: Terminal::new(),
            files: FileManager::new(),
            viewer: rustos_viewer::Viewer::new(),
            browser: crate::browser::Browser::new(),
            exchange: crate::exchange::ExchangeUi::new(),
            viewed_file: None,
            about: AboutInfo::default(),
            cursor,
            capture: Capture::default(),
            displayed: Pointer {
                position: cursor,
                hover: None,
                pressed: None,
                drag: None,
            },
            buttons: Buttons::default(),
            mouse_available: true,
            screen: Size::new(width, height),
            work,
            ticks: 0,
            uptime_ms: 0,
            wall: WallTime::default(),
            system: SystemState::new(),
            tray_popover: false,
            quit: false,
            dirty: DirtyRegion::new(),
            last_about_ticks: 0,
            exchange_click: None,
            winapp_frame: 0,
            winapp_mouse: None,
            title_press: None,
            last_title_click: None,
        };
        crate::winapps::set_screen_size(width, height);
        ui.damage(ui.screen_rect());
        ui
    }

    /// The whole screen as a rectangle.
    pub fn screen_rect(&self) -> Rect {
        Rect::new(0, 0, self.screen.w, self.screen.h)
    }

    /// Apply a successful display-mode change without discarding desktop
    /// state. Windows keep their identity, order, focus, content and
    /// minimized flags; geometry is reflowed into the new work area. The
    /// cursor, pointer overlays and Win64 virtual-screen size are updated and
    /// the entire new framebuffer is marked for repaint.
    ///
    /// Returns `false` for zero dimensions or when the size is unchanged.
    pub fn apply_display_size(&mut self, width: usize, height: usize) -> bool {
        if width == 0 || height == 0 || (self.screen.w == width && self.screen.h == height) {
            return false;
        }
        // Release transient pointer captures and absolute popup rects before
        // changing the coordinate space.
        self.cancel_pointer();
        self.hide_popup();
        self.exchange_click = None;
        self.winapp_mouse = None;
        self.hint = None;

        self.screen = Size::new(width, height);
        self.work = layout::work_area(width, height);
        self.wm.reflow(self.work);
        self.refresh_tasks();
        self.ensure_task_selection_visible();
        self.cursor = self
            .cursor
            .clamp(width.saturating_sub(1) as i32, height.saturating_sub(1) as i32);
        crate::winapps::set_screen_size(width, height);
        if let Some(index) = crate::system::DISPLAY_RESOLUTIONS
            .iter()
            .position(|&(w, h)| w as usize == width && h as usize == height)
        {
            self.system.prefs.resolution = index as u8;
        }

        // Old dirty rectangles were expressed in the previous mode. Replace
        // them with one full-screen damage request and forget stale cursor
        // footprints; the compositor must repaint every pixel of VRAM.
        self.dirty = DirtyRegion::new();
        let displayed = self.pointer();
        self.displayed = displayed;
        self.damage(self.screen_rect());
        true
    }

    /// Mark a rectangle for repaint (clipped to the screen, empty ignored).
    pub fn damage(&mut self, rect: Rect) {
        self.dirty.add(rect.intersect(&self.screen_rect()));
    }

    fn pointer(&self) -> Pointer {
        let hover = self.hover_rect();
        Pointer {
            position: self.cursor,
            hover,
            pressed: if self.buttons.left { hover } else { None },
            drag: self
                .wm
                .dragging()
                .and_then(|id| self.wm.get(id))
                .map(|w| w.outer_rect()),
        }
    }

    /// Compare visible pointer states at presentation time. This handles
    /// keyboard-driven hover changes too, e.g. Start obscuring a close button.
    pub fn take_damage(&mut self) -> Option<Rect> {
        let current = self.pointer();
        self.displayed
            .damage_to(current, self.screen_rect(), &mut self.dirty);
        self.displayed = current;
        self.dirty.take()
    }

    /// Include deferred pointer damage without consuming it.
    pub fn damage_count(&self) -> usize {
        let current = self.pointer();
        if self.displayed == current {
            return self.dirty.len();
        }
        let mut pending = DirtyRegion::new();
        for rect in self.dirty.rects() {
            pending.add(*rect);
        }
        self.displayed
            .damage_to(current, self.screen_rect(), &mut pending);
        pending.len()
    }

    /// Mark a window rectangle together with its drop shadow as damaged.
    fn damage_outer(&mut self, rect: Rect) {
        self.damage(shadow_outer(rect));
    }

    /// Fullscreen flat launcher covers the work area without shadows. The
    /// panel remains visible and Start reflects the open state.
    fn damage_menu(&mut self) {
        self.damage(layout::menu_rect(self.work, self.menu.len()));
        self.damage(layout::start_hit_rect(self.work));
    }

    /// Repaint the old and new focused windows when focus changed: the active
    /// accent border/title gradient and the inactive one differ.
    fn damage_focus_change(&mut self, old_focus: Option<u32>) {
        let new_focus = self.wm.focused();
        if old_focus == new_focus {
            return;
        }
        for id in [old_focus, new_focus].into_iter().flatten() {
            if let Some(window) = self.wm.get(id) {
                let rect = window.rect;
                self.damage_outer(rect);
            }
        }
    }

    /// Update clock-derived state and repaint only what changed.
    ///
    /// `ticks` is a 100 Hz software tick count, `uptime_ms` milliseconds since
    /// boot and `wall` the CMOS time of day.
    pub fn tick(&mut self, ticks: u64, uptime_ms: u64, wall: WallTime) {
        self.ticks = ticks;
        self.system_tick();
        if self.hint.is_none()
            && ticks.saturating_sub(self.hint_since) >= 45
            && !self.buttons.any()
            && !self.menu.open
            && !self.has_overlay()
        {
            self.hint = self.control_hint();
            if let Some((r, _)) = self.hint {
                self.damage(r);
            }
        }
        self.uptime_ms = uptime_ms;
        self.sync_winapp();
        if crate::winapps::has_window() {
            if crate::winapps::poll_timers(self.uptime_ms) {
                self.damage_winapp();
            }
            let generation = crate::winapps::frame_generation();
            if generation != self.winapp_frame {
                self.winapp_frame = generation;
                self.damage_winapp();
            }
        }
        if wall.hour != self.wall.hour
            || wall.minute != self.wall.minute
            || wall.day != self.wall.day
            || wall.month != self.wall.month
            || wall.year != self.wall.year
        {
            self.damage(layout::clock_rect(self.work));
            if self.tray_popover {
                self.damage(layout::tray_popover_rect(self.work));
            }
        }
        self.wall = wall;
        let about = AboutInfo {
            ticks,
            uptime_ms,
            mouse_x: self.cursor.x,
            mouse_y: self.cursor.y,
            hour: wall.hour,
            minute: wall.minute,
            second: wall.second,
        };
        // The About window refreshes at most 10 times per second.
        if about != self.about && ticks / 10 != self.last_about_ticks / 10 {
            let old = self.about;
            self.about = about;
            self.last_about_ticks = ticks;
            if let Some(w) = self
                .wm
                .find_kind(WindowKind::About)
                .filter(|w| !w.minimized)
            {
                let client = w.client_rect();
                let time = (about.hour, about.minute, about.second);
                let pointer = (about.mouse_x, about.mouse_y);
                // The values occupy fixed cells, even when maximized.
                for (i, changed) in [
                    (1, old.uptime_ms / 100 != about.uptime_ms / 100),
                    (2, time != (old.hour, old.minute, old.second)),
                    (3, pointer != (old.mouse_x, old.mouse_y)),
                    (4, about.ticks != old.ticks),
                ] {
                    if changed {
                        self.damage(layout::about_value_rect(client, i));
                    }
                }
            }
        }
    }

    /// Only the topmost interactive target receives hover feedback.
    pub fn hover_rect(&self) -> Option<Rect> {
        self.capture.hover(self)
    }

    /// A held control is visibly pressed only while the pointer is over it.
    pub fn pressed_rect(&self) -> Option<Rect> {
        if self.buttons.left {
            self.hover_rect()
        } else {
            None
        }
    }

    fn keep_selection_visible(&mut self) {
        if let Some(w) = self.wm.find_kind(WindowKind::Files) {
            let rows =
                FileManager::rows_for_height(w.client_rect().h, layout::FM_HEADER_H, theme::ROW_H);
            self.files.scroll_into_view(rows);
        }
    }

    /// Move the cursor by a relative mouse delta (already in screen
    /// direction), clamping the hotspot to the last pixel of the screen.
    /// Like other desktop OSes the arrow image may clip at the edge so the
    /// pointer can reach the bottom taskbar and every screen corner.
    fn move_cursor(&mut self, delta: Point) {
        let max_x = self.screen.w.saturating_sub(1) as i32;
        let max_y = self.screen.h.saturating_sub(1) as i32;
        self.cursor = self.cursor.saturating_add(delta).clamp(max_x, max_y);
    }

    fn clear_hint(&mut self) {
        self.hint_since = self.ticks;
        if let Some((r, _)) = self.hint.take() {
            self.damage(r);
        }
    }
    fn control_hint(&self) -> Option<(Rect, &'static str)> {
        use crate::workspace::Action;
        let Target::Widget(w) = hit_test(self, self.cursor) else {
            return None;
        };
        let text = match w.control {
            Control::Action(Action::Tasks) => "Task Manager",
            Control::Action(Action::About) => "About RustOS",
            Control::Start => "Start",
            Control::Task(id) => self.wm.get(id)?.kind.title(),
            Control::Minimize(_) => "Minimize",
            Control::Maximize(id) => {
                if self.wm.get(id)?.restore_rect.is_some() {
                    "Restore"
                } else {
                    "Maximize"
                }
            }
            Control::Close(_) => "Close",
            Control::Files(_, FileControl::Home) => "Boot volume",
            Control::Files(_, FileControl::Up) => "Parent folder",
            Control::Action(Action::Launch(kind)) => kind.title(),
            Control::Action(Action::Restart) => "Restart",
            Control::Action(Action::Shutdown) => "Shut down",
            Control::Action(Action::Settings) => "Settings",
            Control::Action(Action::Properties) => "System Properties",
            Control::MenuCategory(index) => crate::menu::LauncherCategory::ALL
                .get(index)
                .map_or("Filter applications", |category| category.label()),
            Control::Tray => "Network and sound",
            Control::Clock => "Date and time",
            Control::TraySettings => "Open Settings",
            Control::System(id, control)
                if self.wm.get(id).is_some_and(|w| {
                    matches!(
                        w.kind,
                        WindowKind::Settings | WindowKind::Devices | WindowKind::Properties
                    )
                }) =>
            {
                control.hint()
            }
            _ => return None,
        };
        let width =
            crate::paint::Painter::text_width(&rustos_type::SANS_SEMIBOLD_12, text) as usize + 24;
        let x = (w.rect.x + w.rect.w / 2)
            .saturating_sub(width / 2)
            .min(self.work.right().saturating_sub(width + 4));
        let y = if w.rect.y > 40 {
            w.rect.y - 36
        } else {
            w.rect.bottom() + 6
        };
        Some((Rect::new(x, y, width, 28), text))
    }

    /// Consume one decoded PS/2 mouse packet.
    pub fn handle_mouse(&mut self, packet: MousePacket) -> Effect {
        if packet.dx != 0 || packet.dy != 0 || packet.wheel != 0 || self.buttons != packet.buttons {
            self.clear_hint();
        }
        let right = packet.buttons.right && !self.buttons.right;
        let right_released = !packet.buttons.right && self.buttons.right;
        let pressed = packet.buttons.left && !self.buttons.left;
        let released = !packet.buttons.left && self.buttons.left;
        self.move_cursor(Point::new(packet.dx, packet.dy));
        self.buttons = packet.buttons;
        if packet.dx != 0 || packet.dy != 0 {
            self.forward_winapp_move();
        }
        if right_released && self.dispatch_winapp_release(1) {
            return Effect::None;
        }
        if right && !packet.buttons.left {
            if let Some(id) = self.winapp_client_at() {
                self.focus_window(id);
                self.winapp_button(id, 1, true);
                return Effect::None;
            }
            self.capture.cancel();
            return self.context_click();
        }
        if pressed && self.desk.popup.is_some() && !self.popup_contains(self.cursor) {
            self.hide_popup();
            self.capture.cancel();
            return Effect::None;
        }

        // Geometry follows every packet, but paint only the first and last
        // positions. Press and release also damage their respective bounds
        // when an entire drag happens between two frames.
        if let Some((old, new)) = self.wm.drag_to(self.cursor, self.work) {
            if old.h != new.h {
                self.keep_selection_visible();
            }
        }
        if pressed {
            return self.left_press();
        }
        if released {
            let ended_drag = self.wm.end_drag();
            if let Some((id, press)) = self.title_press.take() {
                let moved = (self.cursor.x - press.x).abs() > TITLE_CLICK_SLOP
                    || (self.cursor.y - press.y).abs() > TITLE_CLICK_SLOP;
                if !moved && self.wm.get(id).is_some() {
                    let double = self.last_title_click.is_some_and(|(tick, prev_id, prev)| {
                        prev_id == id
                            && self.ticks.saturating_sub(tick) <= TITLE_DOUBLE_CLICK_TICKS
                            && (prev.x - press.x).abs() <= TITLE_DOUBLE_CLICK_SLOP
                            && (prev.y - press.y).abs() <= TITLE_DOUBLE_CLICK_SLOP
                    });
                    if double {
                        self.last_title_click = None;
                        if let Some((old, new)) = self.wm.toggle_maximize(id, self.work) {
                            self.keep_selection_visible();
                            self.damage_outer(old);
                            self.damage_outer(new);
                            if let Some(w) = self.wm.get(id) {
                                return Effect::WindowFocused(w.kind);
                            }
                        }
                    } else {
                        self.last_title_click = Some((self.ticks, id, press));
                    }
                } else {
                    self.last_title_click = None;
                }
            }
            if let Some(id) = ended_drag {
                if let Some(w) = self.wm.get(id) {
                    let (rect, kind) = (w.rect, w.kind);
                    self.damage_outer(rect);
                    return Effect::DragEnded(kind);
                }
            }
            if self.dispatch_winapp_release(0) {
                return Effect::None;
            }
            let target = hit_test(self, self.cursor);
            if let Some(control) = self.capture.release(target) {
                return self.activate_control(control);
            }
            if let Target::Window(Hit::Client(id)) = target {
                if let Some(window) = self.wm.get(id).copied() {
                    if window.kind == WindowKind::Browser {
                        let client = window.client_rect();
                        if self.browser.handle_click(self.cursor, client) {
                            self.damage(client);
                        }
                    } else if window.kind == WindowKind::Exchange {
                        let client = window.client_rect();
                        let recent = self.exchange_click.is_some_and(|(tick, point)| {
                            self.ticks.saturating_sub(tick) <= 50
                                && (point.x - self.cursor.x).abs() <= 3
                                && (point.y - self.cursor.y).abs() <= 3
                        });
                        let changed = if recent {
                            self.exchange.handle_double_click(self.cursor, client)
                        } else {
                            self.exchange.handle_click(self.cursor, client)
                        };
                        self.exchange_click = if recent {
                            None
                        } else {
                            Some((self.ticks, self.cursor))
                        };
                        if changed {
                            self.damage(client);
                        }
                    }
                }
            }
            return Effect::None;
        }
        // Keep the content under a captured row stable until release.
        if !self.has_overlay()
            && packet.wheel != 0
            && !self.buttons.left
            && !self.menu.open
            && self.wm.dragging().is_none()
        {
            let Some(Hit::Client(id)) = self.wm.hit_test(self.cursor) else {
                return Effect::None;
            };
            let Some(w) = self.wm.get(id) else {
                return Effect::None;
            };
            let client = w.client_rect();
            if w.kind == WindowKind::Terminal {
                let grid = layout::terminal_grid(client);
                if self
                    .terminal
                    .scroll(grid.columns, grid.rows, 3 * packet.wheel as isize)
                {
                    self.damage(client);
                }
            } else if w.kind == WindowKind::Viewer {
                if self
                    .viewer
                    .handle_wheel(packet.wheel, layout::viewer_bounds(client))
                {
                    self.damage(client);
                }
            } else if w.kind == WindowKind::Files {
                let rows =
                    FileManager::rows_for_height(client.h, layout::FM_HEADER_H, theme::ROW_H);
                let changed = if packet.wheel < 0 {
                    self.files.next(rows)
                } else {
                    self.files.prev(rows)
                };
                if changed {
                    self.damage(client);
                    return Effect::FileSelected;
                }
            } else if w.kind == WindowKind::Browser {
                if self.browser.handle_wheel(packet.wheel, client) {
                    self.damage(client);
                }
            } else if w.kind == WindowKind::Exchange {
                if self.exchange.handle_wheel(packet.wheel, client) {
                    self.damage(client);
                }
            } else if w.kind == WindowKind::Tasks {
                let total = self
                    .wm
                    .tasks()
                    .filter(|window| window.kind != WindowKind::Tasks)
                    .count();
                let rows = crate::workspace::tasks_list_rows(client).max(1);
                let limit = total.saturating_sub(rows);
                let before = self.desk.tasks_scroll.min(limit);
                let next = if packet.wheel < 0 {
                    before.saturating_add(1).min(limit)
                } else {
                    before.saturating_sub(1)
                };
                if next != before {
                    self.desk.tasks_scroll = next;
                    self.damage(client);
                }
            } else if matches!(
                w.kind,
                WindowKind::Settings | WindowKind::Devices | WindowKind::Properties
            ) {
                self.system_wheel(w.kind, client, packet.wheel);
            } else if w.kind == WindowKind::WinApp {
                if crate::winapps::mouse_wheel(
                    client,
                    self.cursor,
                    packet.wheel,
                    &self.buttons,
                    false,
                    false,
                ) {
                    self.damage(client);
                }
            }
        }
        Effect::None
    }

    /// Loss of device synchronization must never synthesize a click.
    pub fn cancel_pointer(&mut self) {
        self.capture.cancel();
        self.title_press = None;
        self.last_title_click = None;
        let winapp = self.winapp_mouse.take();
        self.buttons = Buttons::default();
        if let Some((id, mask)) = winapp {
            if let Some(w) = self.wm.get(id).copied() {
                let client = w.client_rect();
                let point = if client.is_empty() {
                    self.cursor
                } else {
                    self.cursor.clamp_to_rect(client)
                };
                let mut changed = false;
                for button in 0..3u8 {
                    if mask & (1 << button) != 0 {
                        changed |= crate::winapps::mouse_button(
                            client,
                            point,
                            button,
                            false,
                            &self.buttons,
                            false,
                            false,
                        );
                    }
                }
                if changed {
                    self.damage(client);
                }
            }
        }
        if let Some(id) = self.wm.end_drag() {
            if let Some(w) = self.wm.get(id) {
                self.damage_outer(w.rect);
            }
        }
    }

    /// Visible file-list row under the cursor, if Files owns the hit.
    pub fn file_row_at_cursor(&self) -> Option<usize> {
        if self.menu.open {
            return None;
        }
        match hit_test(self, self.cursor) {
            Target::Widget(Widget {
                control: Control::Files(_, FileControl::Row(index)),
                ..
            }) => Some(index),
            _ => None,
        }
    }

    fn focus_window(&mut self, id: u32) {
        let old = self.wm.focused();
        if old != Some(id) {
            self.wm.raise(id);
            self.damage_focus_change(old);
            self.damage(layout::panel_title_rect(self.work));
        }
    }

    fn winapp_client_at(&self) -> Option<u32> {
        if self.menu.open || self.has_overlay() {
            return None;
        }
        let id = match hit_test(self, self.cursor) {
            Target::Window(Hit::Client(id)) => id,
            _ => return None,
        };
        self.wm
            .get(id)
            .filter(|w| w.kind == WindowKind::WinApp && !w.minimized)
            .map(|_| id)
    }

    fn winapp_button(&mut self, id: u32, button: u8, down: bool) -> bool {
        let Some(w) = self.wm.get(id).copied().filter(|w| w.kind == WindowKind::WinApp) else {
            self.winapp_mouse = None;
            return false;
        };
        let client = w.client_rect();
        let point = if client.is_empty() {
            self.cursor
        } else {
            self.cursor.clamp_to_rect(client)
        };
        let changed = crate::winapps::mouse_button(
            client,
            point,
            button,
            down,
            &self.buttons,
            false,
            false,
        );
        let mask = self.winapp_mouse.map_or(0, |(_, mask)| mask);
        if down {
            self.winapp_mouse = Some((id, mask | (1 << button)));
        } else {
            let next = mask & !(1 << button);
            self.winapp_mouse = (next != 0).then_some((id, next));
        }
        if changed {
            self.damage(client);
        }
        true
    }

    fn dispatch_winapp_release(&mut self, button: u8) -> bool {
        let Some((id, mask)) = self.winapp_mouse else {
            return false;
        };
        if mask & (1 << button) == 0 {
            return false;
        }
        self.winapp_button(id, button, false)
    }

    fn forward_winapp_move(&mut self) {
        if self.wm.dragging().is_some() {
            return;
        }
        let Some(id) = self.winapp_client_at() else {
            return;
        };
        let Some(w) = self.wm.get(id).copied() else {
            return;
        };
        let client = w.client_rect();
        if crate::winapps::mouse_move(client, self.cursor, &self.buttons, false, false) {
            self.damage(client);
        }
    }

    fn damage_winapp(&mut self) {
        if let Some(w) = self
            .wm
            .find_kind(WindowKind::WinApp)
            .filter(|w| !w.minimized)
            .copied()
        {
            let client = w.client_rect();
            self.damage(client);
        }
    }

    fn sync_winapp(&mut self) {
        let active = crate::winapps::has_window();
        let existing = self.wm.find_kind(WindowKind::WinApp).copied();
        match (active, existing) {
            (true, None) => {
                let _ = self.open_window(WindowKind::WinApp);
                self.winapp_frame = crate::winapps::frame_generation();
            }
            (false, Some(w)) => {
                let old_focus = self.wm.focused();
                if self.wm.close(w.id) {
                    self.damage_outer(w.rect);
                    self.damage_focus_change(old_focus);
                    self.damage(layout::panel_title_rect(self.work));
                    self.refresh_tasks();
                    self.winapp_mouse = None;
                }
            }
            _ => {}
        }
    }

    /// Start a drag immediately, or capture one button until release.
    fn left_press(&mut self) -> Effect {
        let target = hit_test(self, self.cursor);
        if !matches!(target, Target::Window(Hit::Title(_))) {
            self.title_press = None;
            self.last_title_click = None;
        }
        let tray_control = matches!(
            target,
            Target::Widget(Widget {
                control: Control::Tray | Control::Clock,
                ..
            })
        );
        if self.tray_popover
            && !tray_control
            && !contains(layout::tray_popover_rect(self.work), self.cursor)
        {
            self.close_tray_popover();
        }
        let dismissal = if self.menu.open && target.outside_menu() {
            self.close_menu();
            Effect::MenuClosed
        } else {
            Effect::None
        };
        match target {
            Target::Widget(widget) => {
                if let Control::Action(crate::workspace::Action::Edit(id, _))
                | Control::Action(crate::workspace::Action::TaskRow(id, _))
                | Control::Files(id, _)
                | Control::ViewerSearch(id)
                | Control::System(id, _)
                | Control::TerminalInput(id) = widget.control
                {
                    self.focus_window(id);
                }
                self.capture.begin(widget);
                dismissal
            }
            Target::Window(hit) => {
                let id = hit.id();
                let Some(w) = self.wm.get(id).copied() else {
                    return dismissal;
                };
                self.focus_window(id);
                if matches!(hit, Hit::Client(_))
                    && w.kind == WindowKind::WinApp
                    && crate::winapps::has_window()
                {
                    self.winapp_button(id, 0, true);
                    return Effect::WindowFocused(w.kind);
                }
                if matches!(hit, Hit::Title(_)) {
                    self.title_press = Some((id, self.cursor));
                }
                let started = match hit {
                    Hit::Title(_) => self.wm.begin_drag(id, self.cursor),
                    Hit::Resize(_) => self.wm.begin_resize(id, self.cursor),
                    _ => false,
                };
                if started {
                    self.damage_outer(w.rect);
                    Effect::DragStarted(w.kind)
                } else {
                    Effect::WindowFocused(w.kind)
                }
            }
            Target::Popup | Target::Background => dismissal,
        }
    }

    fn activate_control(&mut self, control: Control) -> Effect {
        match control {
            Control::Action(a) => self.perform(a),
            Control::Start | Control::Launcher => self.toggle_menu(),
            Control::Tray | Control::Clock => {
                self.toggle_tray_popover();
                Effect::None
            }
            Control::TraySettings => {
                self.close_tray_popover();
                self.open_window(WindowKind::Settings)
            }
            Control::MenuCategory(index) => {
                if self.menu.select_category(index) {
                    self.damage_menu();
                }
                Effect::None
            }
            Control::Shortcut(kind) => self.open_window(kind),
            Control::TerminalInput(id) => {
                if let Some(w) = self.wm.get(id) {
                    let client = w.client_rect();
                    if let Some((rect, offset)) = layout::terminal_input(client, &self.terminal) {
                        let advance = layout::terminal_grid(client).advance;
                        let column = ((self.cursor.x as usize).saturating_sub(rect.x)
                            + advance / 2)
                            / advance;
                        self.terminal.set_cursor(offset + column);
                        self.damage(rect);
                    }
                }
                Effect::WindowFocused(WindowKind::Terminal)
            }
            Control::ViewerSearch(id) => {
                if let Some(w) = self.wm.get(id) {
                    let client = w.client_rect();
                    self.viewer.handle_key(
                        rustos_viewer::ViewerKey::Find,
                        layout::viewer_bounds(client),
                    );
                    self.damage(client);
                }
                Effect::WindowFocused(WindowKind::Viewer)
            }
            Control::MenuSearch => Effect::None, // already focused while open
            Control::MenuResult(index) => self.activate_result(index),
            Control::Task(id) => {
                if self.wm.focused() == Some(id) {
                    self.dismiss_window(id, false)
                } else if let Some(w) = self.wm.get(id) {
                    self.open_window(w.kind)
                } else {
                    Effect::None
                }
            }
            Control::Close(id) => self.dismiss_window(id, true),
            Control::Minimize(id) => self.dismiss_window(id, false),
            Control::Maximize(id) => {
                let Some(w) = self.wm.get(id).copied() else {
                    return Effect::None;
                };
                self.focus_window(id);
                if let Some((old, new)) = self.wm.toggle_maximize(id, self.work) {
                    self.keep_selection_visible();
                    self.damage_outer(old);
                    self.damage_outer(new);
                }
                Effect::WindowFocused(w.kind)
            }
            Control::Files(id, action) => {
                let Some(w) = self.wm.get(id) else {
                    return Effect::None;
                };
                let client = w.client_rect();
                match action {
                    FileControl::Home => Effect::Navigate("/"),
                    FileControl::Up => Effect::Navigate(".."),
                    FileControl::Place("Desktop") => self.open_folder(0),
                    FileControl::Place(path) => Effect::Navigate(path),
                    FileControl::Search => {
                        self.files.begin_search();
                        self.damage(layout::file_search_rect(client));
                        Effect::WindowFocused(WindowKind::Files)
                    }
                    FileControl::Row(index) => {
                        let rows = FileManager::rows_for_height(
                            client.h,
                            layout::FM_HEADER_H,
                            theme::ROW_H,
                        );
                        if self.files.select(index, rows) {
                            self.damage(client);
                        }
                        // A second click on the selected row is still a
                        // complete click for the host's double-click timer.
                        Effect::FileSelected
                    }
                }
            }
            Control::System(id, control) => {
                let Some(window) = self.wm.get(id) else {
                    return Effect::None;
                };
                let kind = window.kind;
                self.system_control(control);
                Effect::WindowFocused(kind)
            }
        }
    }

    /// Preserve the app and its geometry on minimize, discard the window
    /// and its task button on close. Both reveal the next visible window.
    pub(crate) fn dismiss_window(&mut self, id: u32, close: bool) -> Effect {
        let Some(w) = self.wm.get(id).copied() else {
            return Effect::None;
        };
        if close && w.kind == WindowKind::WinApp {
            crate::winapps::request_close();
            self.damage(w.rect);
            return Effect::None;
        }
        let previous = self.wm.focused();
        let effect = if close {
            self.wm.close(id);
            if w.kind == WindowKind::Editor {
                self.note.id = None;
                self.desk.save_after = 0;
            }
            self.refresh_tasks();
            self.ensure_task_selection_visible();
            if w.kind == WindowKind::Files {
                self.files.reset_search();
            }
            Effect::WindowClosed(w.kind)
        } else {
            self.wm.minimize(id);
            self.refresh_tasks();
            Effect::WindowMinimized(w.kind)
        };
        self.damage_outer(w.rect);
        self.damage_focus_change(previous);
        self.damage(layout::panel_title_rect(self.work));
        effect
    }

    pub(crate) fn close_menu(&mut self) {
        if self.menu.open {
            self.menu.close();
            self.damage_menu();
        }
    }

    pub(crate) fn close_tray_popover(&mut self) {
        if self.tray_popover {
            self.tray_popover = false;
            self.damage(layout::tray_popover_rect(self.work));
            self.damage(layout::tray_rect(self.work));
        }
    }

    fn toggle_tray_popover(&mut self) {
        if self.menu.open {
            self.close_menu();
        }
        self.tray_popover = !self.tray_popover;
        self.damage(layout::tray_popover_rect(self.work));
        self.damage(layout::tray_rect(self.work));
    }

    fn toggle_menu(&mut self) -> Effect {
        let open = self.menu.toggle();
        if open && self.tray_popover {
            self.tray_popover = false;
            self.damage(layout::tray_popover_rect(self.work));
        }
        self.damage_menu();
        if open {
            Effect::MenuOpened
        } else {
            Effect::MenuClosed
        }
    }

    fn activate_result(&mut self, index: usize) -> Effect {
        let Some(action) = self.menu.action_at(index, &self.files) else {
            return Effect::None;
        };
        match action {
            StartAction::App(kind) => {
                self.close_menu();
                self.open_window(kind)
            }
            StartAction::File(raw_index) => {
                self.close_menu();
                self.files.reset_search();
                self.files.select(raw_index, 1);
                self.keep_selection_visible();
                if self.files.selected().is_some_and(|entry| entry.dir) {
                    // The search result came from the current File Manager
                    // listing; preserve that folder instead of applying the
                    // first-open default Desktop view.
                    self.open_window_inner(WindowKind::Files);
                } else if let Some(w) = self.wm.find_kind(WindowKind::Files) {
                    self.damage(w.client_rect());
                }
                Effect::FileOpen
            }
            StartAction::Category(index) => {
                if self.menu.select_category(index) {
                    self.damage_menu();
                }
                Effect::None
            }
            StartAction::Tasks => {
                self.close_menu();
                self.perform(crate::workspace::Action::Tasks)
            }
            StartAction::Restart => {
                self.close_menu();
                self.perform(crate::workspace::Action::Restart)
            }
            StartAction::Shutdown => {
                self.close_menu();
                self.perform(crate::workspace::Action::Shutdown)
            }
        }
    }

    /// Open (or raise) a window.
    pub fn open_window(&mut self, kind: WindowKind) -> Effect {
        if matches!(
            kind,
            WindowKind::Settings | WindowKind::Devices | WindowKind::Properties
        ) {
            self.ensure_settings_loaded();
        }
        // A newly opened File Manager starts in the writable persistent
        // Desktop tree. The kernel mounts a read-only FAT32 boot volume into
        // `files` and leaves `desk.folder` empty at startup; opening that as
        // the default view hid New/Rename/Delete and context actions. An
        // already open or minimized Files window keeps its current folder,
        // and the sidebar's Boot entries still navigate the FAT32 volume.
        if kind == WindowKind::Files
            && self.desk.folder.is_none()
            && self.wm.find_kind(WindowKind::Files).is_none()
        {
            self.desk.folder = Some(crate::workspace::ROOT);
            self.refresh_folder();
        }
        self.open_window_inner(kind)
    }

    fn open_window_inner(&mut self, kind: WindowKind) -> Effect {
        let rect = layout::default_window_rect(kind, self.work, 0);
        let old_focus = self.wm.focused();
        let (id, created) = self.wm.open(kind, rect);
        if id == 0 {
            return Effect::None;
        }
        if let Some(w) = self.wm.get(id) {
            self.damage_outer(w.rect);
        }
        self.damage_focus_change(old_focus);
        self.damage(layout::panel_title_rect(self.work));
        self.refresh_tasks();
        if created {
            Effect::WindowOpened(kind)
        } else {
            Effect::WindowFocused(kind)
        }
    }

    /// Consume one semantic key.
    pub fn handle_key(&mut self, key: Key, shift: bool, ctrl: bool) -> Effect {
        // Key actions can replace the window, menu results or row under
        // the pointer. Never execute a stale click on a later release.
        self.clear_hint();
        self.capture.cancel();
        self.title_press = None;
        self.last_title_click = None;
        if let Some(effect) = self.workspace_key(key, shift, ctrl) {
            return effect;
        }
        if ctrl && key == Key::Char(0x11) {
            // Ctrl+Q
            self.quit = true;
            return Effect::Quit;
        }

        if key == Key::Start || (ctrl && key == Key::Escape) {
            return self.toggle_menu();
        }
        if !self.menu.open
            && self.wm.focused().is_none()
            && (matches!(key, Key::Char(32..=126)) || key == Key::Enter)
        {
            self.toggle_menu();
            if key == Key::Enter {
                return Effect::MenuOpened;
            }
        }
        if self.menu.open {
            match key {
                Key::Up | Key::Left => self.menu.step(false, &self.files),
                Key::Down | Key::Right => self.menu.step(true, &self.files),
                Key::Char(ch @ 32..=126) if !ctrl => self.menu.edit(ch, &self.files),
                Key::Backspace => self.menu.edit(8, &self.files),
                Key::Enter => return self.activate_result(self.menu.selected),
                Key::Escape | Key::Tab => {
                    self.close_menu();
                    return Effect::MenuClosed;
                }
                _ => return Effect::None,
            }
            self.damage_menu();
            return Effect::None;
        }
        if ctrl {
            if let Some(id) = self.wm.focused() {
                match key {
                    Key::Char(0x0d) => return self.dismiss_window(id, false), // Ctrl+M
                    Key::Char(0x17) => return self.dismiss_window(id, true),  // Ctrl+W
                    _ => {}
                }
            }
        }
        if let Some(window) = self
            .wm
            .focused_window()
            .copied()
            .filter(|w| w.kind == WindowKind::Browser)
        {
            let client = window.client_rect();
            if self.browser.handle_key(key, shift, ctrl, client) {
                self.damage(client);
            }
            return Effect::None;
        }
        if let Some(window) = self
            .wm
            .focused_window()
            .copied()
            .filter(|w| w.kind == WindowKind::Exchange)
        {
            let client = window.client_rect();
            if self.exchange.handle_key(key, client) {
                self.damage(client);
            }
            return Effect::None;
        }
        if let Some(window) = self.wm.focused_window().copied().filter(|w| {
            matches!(
                w.kind,
                WindowKind::Settings | WindowKind::Devices | WindowKind::Properties
            )
        }) {
            let client = window.client_rect();
            if let Some(changed) = self.system_key(window.kind, key, shift, ctrl) {
                if changed {
                    self.damage(client);
                }
                return Effect::None;
            }
        }
        if let Some(window) = self
            .wm
            .focused_window()
            .copied()
            .filter(|w| w.kind == WindowKind::WinApp)
        {
            let client = window.client_rect();
            if crate::winapps::key(key, shift, ctrl) {
                self.damage(client);
            }
            return Effect::None;
        }
        if let Some(w) = self
            .wm
            .focused_window()
            .filter(|w| w.kind == WindowKind::Viewer)
        {
            use rustos_viewer::ViewerKey as V;
            let client = w.client_rect();
            let action = match key {
                Key::Char(6) if ctrl => V::Find,
                Key::Char(ch @ 32..=126) if !ctrl => V::Char(ch),
                Key::Backspace => V::Backspace,
                Key::Escape if !self.viewer.search_active() => {
                    return self.dismiss_window(w.id, true)
                }
                Key::Escape => V::Escape,
                Key::Enter if shift => V::FindPrev,
                Key::Enter => V::Enter,
                Key::Up => V::Up,
                Key::Down => V::Down,
                Key::Home => V::Home,
                Key::End => V::End,
                Key::PageUp => V::PageUp,
                Key::PageDown => V::PageDown,
                _ => return self.handle_navigation(key, shift),
            };
            if self
                .viewer
                .handle_key(action, layout::viewer_bounds(client))
            {
                self.damage(client);
            }
            return Effect::None;
        }
        if let Some(w) = self
            .wm
            .focused_window()
            .filter(|w| w.kind == WindowKind::Files)
        {
            let client = w.client_rect();
            match key {
                Key::Char(6) if ctrl => self.files.begin_search(),
                Key::Char(ch @ 32..=126) if !ctrl => self.files.edit_search(ch),
                Key::Backspace if self.files.searching() => self.files.edit_search(8),
                Key::Backspace => return Effect::Navigate(".."),
                Key::Escape => self.files.reset_search(),
                Key::Enter => {
                    return if self.files.is_empty() {
                        Effect::None
                    } else {
                        Effect::FileOpen
                    }
                }
                _ => return self.handle_navigation(key, shift),
            }
            self.damage(client);
            return Effect::None;
        }
        self.handle_navigation(key, shift)
    }

    fn handle_navigation(&mut self, key: Key, shift: bool) -> Effect {
        match key {
            Key::PageUp | Key::PageDown => {
                if let Some(w) = self
                    .wm
                    .focused_window()
                    .filter(|w| w.kind == WindowKind::Terminal)
                {
                    let client = w.client_rect();
                    let grid = layout::terminal_grid(client);
                    // Leave a single line of context between consecutive pages.
                    let distance = grid.rows.saturating_sub(1).max(1) as isize;
                    let delta = if key == Key::PageUp {
                        distance
                    } else {
                        -distance
                    };
                    if self.terminal.scroll(grid.columns, grid.rows, delta) {
                        self.damage(client);
                    }
                }
            }
            Key::Tab => return self.cycle_focus(!shift),
            Key::Right => return self.cycle_focus(true),
            Key::Left => return self.cycle_focus(false),
            Key::Up | Key::Down => {
                let focused = self.wm.focused_window().map(|w| w.kind);
                if focused == Some(WindowKind::Files) {
                    let rows = self
                        .wm
                        .focused_window()
                        .map(|w| {
                            let client = w.client_rect();
                            FileManager::rows_for_height(
                                client.h,
                                layout::FM_HEADER_H,
                                theme::ROW_H,
                            )
                        })
                        .unwrap_or(1);
                    let changed = if key == Key::Down {
                        self.files.next(rows)
                    } else {
                        self.files.prev(rows)
                    };
                    if changed {
                        if let Some(w) = self.wm.find_kind(WindowKind::Files) {
                            self.damage(w.client_rect());
                        }
                        return Effect::FileSelected;
                    }
                } else {
                    return self.cycle_focus(key == Key::Down);
                }
            }
            Key::Enter => {
                if let Some(w) = self.wm.focused_window() {
                    match w.kind {
                        WindowKind::Terminal => {
                            self.terminal.enter(self.ticks);
                            if let Some(w) = self.wm.find_kind(WindowKind::Terminal) {
                                self.damage(w.client_rect());
                            }
                            return Effect::TerminalCommand;
                        }
                        WindowKind::Files => return Effect::FileOpen,
                        WindowKind::About
                        | WindowKind::Viewer
                        | WindowKind::Editor
                        | WindowKind::Tasks
                        | WindowKind::Browser
                        | WindowKind::Exchange
                        | WindowKind::Settings
                        | WindowKind::Devices
                        | WindowKind::Properties
                        | WindowKind::WinApp => {}
                    }
                }
            }
            Key::Backspace => {
                if self.wm.focused_window().map(|w| w.kind) == Some(WindowKind::Terminal)
                    && self.terminal.backspace()
                {
                    if let Some(w) = self.wm.find_kind(WindowKind::Terminal) {
                        self.damage(w.client_rect());
                    }
                }
            }
            Key::Char(ch)
                if self.wm.focused_window().map(|w| w.kind) == Some(WindowKind::Terminal)
                    && self.terminal.type_char(ch) =>
            {
                if let Some(w) = self.wm.find_kind(WindowKind::Terminal) {
                    self.damage(w.client_rect());
                }
            }
            _ => {}
        }
        Effect::None
    }

    fn cycle_focus(&mut self, forward: bool) -> Effect {
        let old = self.wm.focused();
        let new = self.wm.cycle_focus(forward);
        if old == new {
            return Effect::None;
        }
        for id in [old, new].into_iter().flatten() {
            if let Some(w) = self.wm.get(id) {
                let rect = w.rect;
                self.damage_outer(rect);
            }
        }
        self.damage(layout::panel_title_rect(self.work));
        new.and_then(|id| self.wm.get(id))
            .map(|w| Effect::WindowFocused(w.kind))
            .unwrap_or(Effect::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Buttons;
    use rustos_console::Rect;

    const W: usize = 1280;
    const H: usize = 800;

    fn ui() -> Ui {
        Ui::new(W, H)
    }

    #[test]
    fn display_resize_reflows_windows_keeps_state_and_repaints_everything() {
        let mut ui = Ui::new(1920, 1080);
        ui.open_window(WindowKind::Settings);
        ui.open_window(WindowKind::Files);
        let files_id = ui.wm.find_kind(WindowKind::Files).unwrap().id;
        let settings_id = ui.wm.find_kind(WindowKind::Settings).unwrap().id;
        // Maximize Settings and drag Files to the bottom-right corner so a
        // smaller mode exercises both maximized and normal-window reflow.
        let old_work = ui.work;
        let _ = ui.wm.toggle_maximize(settings_id, old_work);
        let files = *ui.wm.find_kind(WindowKind::Files).unwrap();
        let grab = files.title_rect();
        assert!(ui
            .wm
            .begin_drag(files_id, Point::new(grab.x as i32 + 6, grab.y as i32 + 6)));
        assert!(ui
            .wm
            .drag_to(Point::new(1910, 1026), old_work)
            .is_some());
        ui.wm.end_drag();
        assert!(ui.wm.find_kind(WindowKind::Files).unwrap().rect.right() > 1280
            || ui.wm.find_kind(WindowKind::Files).unwrap().rect.bottom() > 752);
        let order_before: Vec<u32> = ui.wm.tasks().map(|w| w.id).collect();
        ui.cursor = Point::new(1919, 1079);
        ui.buttons = left();
        let _ = ui.take_damage();

        // Shrink: the stale 1920x1080 dirty region is replaced by the full
        // 1280x800 frame, and every window is repositioned into the new work.
        assert!(ui.apply_display_size(1280, 800));
        assert_eq!(ui.screen, crate::geom::Size::new(1280, 800));
        assert_eq!(ui.work, layout::work_area(1280, 800));
        assert_eq!(ui.system.prefs.resolution, 0);
        assert!(ui.cursor.x < 1280 && ui.cursor.y < 800);
        assert_eq!(ui.wm.tasks().map(|w| w.id).collect::<Vec<_>>(), order_before);
        for window in ui.wm.iter() {
            assert!(window.rect.x >= ui.work.x && window.rect.y >= ui.work.y);
            assert!(window.rect.right() <= ui.work.right());
            assert!(window.rect.bottom() <= ui.work.bottom());
        }
        assert_eq!(ui.wm.find_kind(WindowKind::Settings).unwrap().rect, ui.work);
        assert!(ui.wm.find_kind(WindowKind::Settings).unwrap().restore_rect.is_some());
        assert_eq!(ui.wm.find_kind(WindowKind::Files).unwrap().kind, WindowKind::Files);
        assert_eq!(ui.take_damage(), Some(Rect::new(0, 0, 1280, 800)));

        // Grow back: the same state survives and maximized windows fill the
        // larger work area again.
        assert!(ui.apply_display_size(1920, 1080));
        assert_eq!(ui.screen, crate::geom::Size::new(1920, 1080));
        assert_eq!(ui.work, layout::work_area(1920, 1080));
        assert_eq!(ui.system.prefs.resolution, 2);
        assert_eq!(ui.wm.find_kind(WindowKind::Settings).unwrap().rect, ui.work);
        assert_eq!(ui.take_damage(), Some(Rect::new(0, 0, 1920, 1080)));
        // Ui::new starts with About, Files and Terminal; opening Settings
        // adds one more task.  Resizing must not lose any of those windows.
        assert_eq!(ui.wm.len(), 4);
        for window in ui.wm.iter() {
            assert!(window.rect.right() <= ui.work.right());
            assert!(window.rect.bottom() <= ui.work.bottom());
        }
        assert!(!ui.apply_display_size(1920, 1080));
        assert!(!ui.apply_display_size(0, 800));
    }

    fn center(r: Rect) -> Point {
        Point::new((r.x + r.w / 2) as i32, (r.y + r.h / 2) as i32)
    }

    fn no_buttons() -> Buttons {
        Buttons::default()
    }

    fn left() -> Buttons {
        Buttons {
            left: true,
            ..Buttons::default()
        }
    }

    fn packet(dx: i32, dy: i32, buttons: Buttons) -> MousePacket {
        MousePacket {
            dx,
            dy,
            wheel: 0,
            buttons,
            overflow: false,
        }
    }

    fn move_to(ui: &mut Ui, p: Point) {
        let d = Point::new(p.x - ui.cursor.x, p.y - ui.cursor.y);
        ui.handle_mouse(packet(d.x, d.y, ui.buttons));
    }

    fn click(ui: &mut Ui, p: Point) -> Effect {
        move_to(ui, p);
        let pressed = ui.handle_mouse(packet(0, 0, left()));
        let released = ui.handle_mouse(packet(0, 0, no_buttons()));
        if released == Effect::None {
            pressed
        } else {
            released
        }
    }

    #[test]
    fn close_captures_until_release_and_rearms_on_return() {
        let mut ui = ui();
        let window = *ui.wm.focused_window().unwrap();
        let close = window.close_rect();
        move_to(&mut ui, center(close));
        while ui.take_damage().is_some() {}
        assert_eq!(ui.hover_rect(), Some(close));
        assert_eq!(ui.pressed_rect(), None);
        assert_eq!(ui.handle_mouse(packet(0, 0, left())), Effect::None);
        assert_eq!(ui.pressed_rect(), Some(close));
        // No cursor motion, only the control itself changed.
        assert_eq!(ui.take_damage(), Some(close));
        assert!(ui.take_damage().is_none());
        move_to(&mut ui, center(window.maximize_rect()));
        assert_eq!(ui.hover_rect(), None);
        assert_eq!(ui.pressed_rect(), None);
        assert!(ui.wm.get(window.id).is_some());
        move_to(&mut ui, center(close));
        assert_eq!(ui.pressed_rect(), Some(close));
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::WindowClosed(window.kind)
        );
        assert_eq!(ui.pressed_rect(), None);
        assert_eq!(ui.handle_mouse(packet(0, 0, no_buttons())), Effect::None);
        assert_eq!(ui.wm.len(), 2);
    }

    #[test]
    fn different_button_or_escape_cancels_click() {
        let mut ui = ui();
        let start = center(layout::start_button(ui.work));
        let other = center(layout::pinned_app_rect(ui.work, 0));
        move_to(&mut ui, start);
        ui.handle_mouse(packet(0, 0, left()));
        // Releasing on another control cancels the Start press.
        assert_eq!(
            ui.handle_mouse(packet(
                other.x - start.x,
                other.y - start.y,
                no_buttons()
            )),
            Effect::None
        );
        assert!(!ui.menu.open);
        assert_eq!(
            ui.hover_rect(),
            Some(layout::pinned_app_rect(ui.work, 0))
        );
        ui.handle_mouse(packet(0, 0, left()));
        ui.handle_key(Key::Escape, false, false);
        assert_eq!(ui.pressed_rect(), None);
        assert_eq!(ui.handle_mouse(packet(0, 0, no_buttons())), Effect::None);
        assert!(!ui.menu.open);
    }

    #[test]
    fn popup_dismissal_passes_single_click_to_task_without_replaying_it() {
        let mut ui = ui();
        ui.handle_key(Key::Start, false, false);
        let task = layout::task_button_rect(ui.work, 2, ui.wm.len());
        move_to(&mut ui, center(task));
        assert_eq!(ui.hover_rect(), Some(task));
        assert_eq!(ui.handle_mouse(packet(0, 0, left())), Effect::MenuClosed);
        assert!(!ui.menu.open);
        assert_eq!(ui.pressed_rect(), Some(task));
        assert_eq!(ui.wm.focused_window().unwrap().kind, WindowKind::Terminal);
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::WindowMinimized(WindowKind::Terminal)
        );
        assert!(ui.wm.find_kind(WindowKind::Terminal).unwrap().minimized);
    }

    #[test]
    fn fullscreen_launcher_footer_actions_and_outside_cancel() {
        let mut ui = ui();
        ui.handle_key(Key::Start, false, false);
        assert!(ui.menu.open);
        let shutdown = layout::launcher_footer_rect(ui.work, 2);
        assert!(!shutdown.is_empty());
        move_to(&mut ui, center(shutdown));
        assert_eq!(ui.handle_mouse(packet(0, 0, left())), Effect::None);
        assert_eq!(ui.pressed_rect(), Some(shutdown));
        assert!(!ui.quit);
        move_to(&mut ui, Point::new(0, 0));
        assert_eq!(ui.handle_mouse(packet(0, 0, no_buttons())), Effect::None);
        assert!(ui.menu.open);
        assert_eq!(click(&mut ui, center(shutdown)), Effect::Quit);
        assert!(ui.quit);
        assert!(!ui.menu.open);
    }

    #[test]
    fn file_controls_wait_for_release_and_report_repeated_clicks() {
        let mut ui = ui();
        ui.open_window(WindowKind::Files);
        let client = ui.wm.focused_window().unwrap().client_rect();
        let up = layout::file_up_rect(client);
        move_to(&mut ui, center(up));
        assert_eq!(ui.handle_mouse(packet(0, 0, left())), Effect::None);
        assert_eq!(ui.pressed_rect(), Some(up));
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::Navigate("..")
        );
        let row = layout::file_row_rect(client, 2);
        move_to(&mut ui, center(row));
        assert_eq!(ui.handle_mouse(packet(0, 0, left())), Effect::None);
        assert_eq!(ui.pressed_rect(), Some(row));
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::FileSelected
        );
        assert_eq!(ui.files.selected_index(), 2);
        ui.handle_mouse(packet(0, 0, left()));
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::FileSelected
        );
        ui.handle_mouse(packet(0, 0, left()));
        move_to(&mut ui, center(layout::file_row_rect(client, 3)));
        assert_eq!(ui.handle_mouse(packet(0, 0, no_buttons())), Effect::None);
        assert_eq!(ui.files.selected_index(), 2);
    }

    #[test]
    fn resize_grip_feedback_yields_to_drag() {
        let mut ui = ui();
        let window = *ui.wm.focused_window().unwrap();
        let grip = window.resize_grip_rect();
        move_to(&mut ui, center(grip));
        assert_eq!(ui.hover_rect(), Some(grip));
        while ui.take_damage().is_some() {}
        assert_eq!(
            ui.handle_mouse(packet(0, 0, left())),
            Effect::DragStarted(window.kind)
        );
        assert_eq!(ui.hover_rect(), None);
        assert_eq!(ui.pressed_rect(), None);
        assert!(ui.take_damage().is_some());
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::DragEnded(window.kind)
        );
        assert_eq!(ui.hover_rect(), Some(grip));
    }

    #[test]
    fn initial_state_has_three_windows_and_terminal_focused() {
        let ui = ui();
        assert_eq!(ui.wm.len(), 3);
        assert_eq!(ui.wm.focused_window().unwrap().kind, WindowKind::Terminal);
        assert_eq!(ui.wm.top().unwrap().kind, WindowKind::Terminal);
        assert_eq!(ui.cursor, Point::new(640, 400));
        assert!(ui.damage_count() > 0);
    }

    #[test]
    fn minimize_button_and_task_toggle_preserve_order_and_state() {
        let mut ui = ui();
        ui.terminal.set_input("unfinished");
        let terminal = *ui.wm.focused_window().unwrap();
        let task = center(layout::task_button_rect(ui.work, 2, 3));
        let minimize = center(terminal.minimize_rect());
        let ids: Vec<_> = ui.wm.tasks().map(|w| w.id).collect();
        for point in [minimize, task] {
            assert_eq!(
                click(&mut ui, point),
                Effect::WindowMinimized(WindowKind::Terminal)
            );
            assert!(ui.wm.get(terminal.id).unwrap().minimized);
            assert_eq!(ui.wm.tasks().map(|w| w.id).collect::<Vec<_>>(), ids);
            assert_eq!(
                click(&mut ui, task),
                Effect::WindowFocused(WindowKind::Terminal)
            );
            assert!(!ui.wm.get(terminal.id).unwrap().minimized);
            assert_eq!(ui.terminal.input().as_str(), "unfinished");
            assert_eq!(ui.wm.tasks().map(|w| w.id).collect::<Vec<_>>(), ids);
        }
    }

    #[test]
    fn keyboard_only_minimize_all_restore_and_close() {
        let mut ui = ui();
        let mut keys = crate::input::KeyDecoder::new();
        keys.feed(0x1d);
        let minimize = keys.feed(0x32).unwrap(); // Ctrl+M
        let close = keys.feed(0x11).unwrap(); // Ctrl+W
        for kind in WindowKind::ALL {
            assert_eq!(
                ui.handle_key(minimize, false, keys.ctrl()),
                Effect::WindowMinimized(kind)
            );
        }
        assert_eq!(ui.wm.iter().count(), 0);
        assert_eq!(ui.wm.len(), 3);
        assert_eq!(ui.handle_key(Key::Enter, false, false), Effect::MenuOpened);
        assert_eq!(
            ui.handle_key(Key::Enter, false, false),
            Effect::WindowFocused(WindowKind::Files)
        );
        assert_eq!(
            ui.handle_key(close, false, keys.ctrl()),
            Effect::WindowClosed(WindowKind::Files)
        );
        assert_eq!(ui.wm.len(), 2);
        assert_eq!(ui.wm.focused(), None);
        assert_eq!(
            ui.handle_key(Key::Tab, false, false),
            Effect::WindowFocused(WindowKind::About)
        );
    }

    #[test]
    fn cursor_burst_damages_only_the_displayed_and_final_positions() {
        let mut ui = ui();
        while ui.take_damage().is_some() {}
        let old = cursor_rect(ui.cursor);
        for i in 0..100 {
            move_to(&mut ui, Point::new(i * 12, i * 7));
        }
        // Finish on empty wallpaper above the window stack.  Clamping at the
        // bottom-right corner is covered separately by cursor_moves_and_is_clamped;
        // here that corner would also hover the tray and legitimately damage
        // the whole tray control, which is not a cursor-batching regression.
        move_to(&mut ui, Point::new(W as i32 - 32, 32));
        assert_eq!(ui.damage_count(), 2);
        assert_eq!(ui.take_damage(), Some(old));
        assert_eq!(ui.take_damage(), Some(cursor_rect(ui.cursor)));
        assert_eq!(ui.take_damage(), None);
    }

    #[test]
    fn leaving_a_maximized_about_open_damages_only_changed_values() {
        let mut ui = ui();
        ui.open_window(WindowKind::About);
        let maximize = center(ui.wm.focused_window().unwrap().maximize_rect());
        click(&mut ui, maximize);
        let time = WallTime::new(14, 50, 22);
        ui.tick(10, 100, time);
        while ui.take_damage().is_some() {}
        ui.tick(20, 200, time);
        let mut area = 0;
        while let Some(rect) = ui.take_damage() {
            area += rect.area();
        }
        assert!(area > 0 && area < 10_000);
        ui.handle_key(Key::Char(13), false, true);
        while ui.take_damage().is_some() {}
        ui.tick(30, 300, time);
        assert_eq!(ui.take_damage(), None);
    }

    #[test]
    fn cursor_moves_and_is_clamped() {
        let mut ui = ui();
        ui.handle_mouse(packet(100, -50, no_buttons()));
        assert_eq!(ui.cursor, Point::new(740, 350));
        ui.handle_mouse(packet(10_000, 10_000, no_buttons()));
        assert_eq!(ui.cursor, Point::new((W - 1) as i32, (H - 1) as i32));
        ui.handle_mouse(packet(-10_000, -10_000, no_buttons()));
        assert_eq!(ui.cursor, Point::new(0, 0));
    }

    #[test]
    fn clicking_start_opens_menu_and_item_focuses_terminal() {
        let mut ui = ui();
        let start = center(layout::start_button(ui.work));
        assert_eq!(click(&mut ui, start), Effect::MenuOpened);
        assert!(ui.menu.open);

        let item = center(layout::launcher_favorites_rect(ui.work, 1));
        assert_eq!(
            click(&mut ui, item),
            Effect::WindowFocused(WindowKind::Terminal)
        );
        assert!(!ui.menu.open);
        assert_eq!(ui.wm.top().unwrap().kind, WindowKind::Terminal);
    }

    #[test]
    fn tray_popover_settings_button_opens_settings_and_closes_popover() {
        let mut ui = ui();
        let sound = layout::tray_sound_rect(ui.work);
        let _ = click(&mut ui, center(sound));
        assert!(ui.tray_popover);

        let button = layout::tray_settings_rect(ui.work);
        assert!(!button.is_empty());
        assert_eq!(
            click(&mut ui, center(button)),
            Effect::WindowOpened(WindowKind::Settings)
        );
        assert!(!ui.tray_popover);
        assert_eq!(ui.wm.focused_window().unwrap().kind, WindowKind::Settings);
    }

    #[test]
    fn newly_opened_files_starts_on_writable_desktop_and_keeps_state_when_raised() {
        let mut ui = ui();
        ui.desk.home.create(crate::workspace::ROOT, "note.txt", b"hi").unwrap();
        ui.desk.home.mkdir(crate::workspace::ROOT, "docs").unwrap();

        // Simulate the kernel's startup state: Files is closed, the FAT32
        // boot volume is loaded into the view, and no home folder is active.
        let files_id = ui.wm.find_kind(WindowKind::Files).unwrap().id;
        ui.wm.close(files_id);
        ui.desk.folder = None;
        ui.files.clear();
        ui.files.push("EFI", 0, true);

        assert_eq!(
            ui.open_window(WindowKind::Files),
            Effect::WindowOpened(WindowKind::Files)
        );
        assert_eq!(ui.desk.folder, Some(crate::workspace::ROOT));
        assert_eq!(ui.files.cwd(), "Desktop");
        assert!(ui.files.all_entries().any(|entry| entry.name() == "note.txt"));
        assert!(ui.files.all_entries().any(|entry| entry.name() == "docs"));

        // The toolbar now exposes the real creation action instead of an
        // empty read-only listing.
        let client = ui.wm.find_kind(WindowKind::Files).unwrap().client_rect();
        let new_button = center(crate::workspace::new_button(client));
        move_to(&mut ui, new_button);
        assert!(ui.hover_rect().is_some());
        let _ = click(&mut ui, new_button);
        let dialog = ui.desk.dialog.expect("new-folder dialog");
        assert_eq!(dialog.action, crate::workspace::Action::New(crate::workspace::ROOT));
        assert_eq!(dialog.value.as_str(), "New folder");
        let _ = ui.handle_key(Key::Escape, false, false);
        assert!(ui.desk.dialog.is_none());

        // Re-raising an already open Files window must not overwrite a
        // browsed folder (for example the read-only boot volume).
        ui.desk.folder = None;
        ui.files.clear();
        ui.files.push("EFI", 0, true);
        assert_eq!(
            ui.open_window(WindowKind::Files),
            Effect::WindowFocused(WindowKind::Files)
        );
        assert_eq!(ui.desk.folder, None);
        assert_eq!(ui.files.entry(0).unwrap().name(), "EFI");
    }

    #[test]
    fn title_double_click_toggles_maximize_and_expired_click_does_not() {
        let mut ui = ui();
        let window = *ui.wm.focused_window().unwrap();
        let title = center(window.title_rect());
        let _ = click(&mut ui, title);
        let _ = click(&mut ui, title);
        let maximized = *ui.wm.focused_window().unwrap();
        assert_eq!(maximized.rect, ui.work);
        assert!(maximized.restore_rect.is_some());

        let restore_point = center(maximized.title_rect());
        let _ = click(&mut ui, restore_point);
        let _ = click(&mut ui, restore_point);
        let restored = *ui.wm.focused_window().unwrap();
        assert!(restored.restore_rect.is_none());
        assert_eq!(restored.rect, window.rect);

        // The same two clicks beyond the 500 ms window are two single clicks
        // and must not change the window geometry.
        let title_again = center(restored.title_rect());
        let _ = click(&mut ui, title_again);
        ui.tick(100, 1_000, crate::clock::WallTime::default());
        let _ = click(&mut ui, title_again);
        let unchanged = *ui.wm.focused_window().unwrap();
        assert!(unchanged.restore_rect.is_none());
        assert_eq!(unchanged.rect, window.rect);
    }

    #[test]
    fn task_manager_scrolls_long_window_lists_and_selects_visible_rows() {
        let mut ui = Ui::new(800, 600);
        for kind in WindowKind::ALL {
            let id = ui.wm.find_kind(kind).unwrap().id;
            ui.wm.close(id);
        }
        for kind in [
            WindowKind::Files,
            WindowKind::Terminal,
            WindowKind::About,
            WindowKind::Viewer,
            WindowKind::Editor,
            WindowKind::Browser,
            WindowKind::Exchange,
            WindowKind::Settings,
            WindowKind::Devices,
            WindowKind::Properties,
        ] {
            ui.open_window(kind);
        }
        ui.open_window(WindowKind::Tasks);
        let tasks_client = ui.wm.find_kind(WindowKind::Tasks).unwrap().client_rect();
        let rows = crate::workspace::tasks_list_rows(tasks_client);
        assert!(rows >= 4 && rows < 10);
        assert_eq!(ui.desk.tasks_scroll, 0);

        // Wheel down over the Task Manager exposes later windows.
        move_to(&mut ui, center(tasks_client));
        let mut wheel_down = packet(0, 0, no_buttons());
        wheel_down.wheel = -1;
        ui.handle_mouse(wheel_down);
        assert_eq!(ui.desk.tasks_scroll, 1);

        // The first visible row now activates the second task in id order,
        // never the scrolled-off first window.
        let expected = ui
            .wm
            .tasks()
            .filter(|window| window.kind != WindowKind::Tasks)
            .nth(1)
            .unwrap()
            .id;
        let first_visible = center(crate::workspace::task_row(tasks_client, 0));
        let _ = click(&mut ui, first_visible);
        assert_eq!(ui.task_selection(), Some(expected));

        // Keyboard navigation keeps the selected row visible, scrolling the
        // list to its bottom when the last window is reached.
        for _ in 0..8 {
            let _ = ui.handle_key(Key::Down, false, false);
        }
        let last = ui
            .wm
            .tasks()
            .filter(|window| window.kind != WindowKind::Tasks)
            .last()
            .unwrap()
            .id;
        assert_eq!(ui.task_selection(), Some(last));
        assert_eq!(ui.desk.tasks_scroll, 10 - rows);

        // A wheel up moves one row back, and the visible slot hits the
        // corresponding scrolled window rather than row zero of the list.
        let mut wheel_up = packet(0, 0, no_buttons());
        wheel_up.wheel = 1;
        ui.handle_mouse(wheel_up);
        assert_eq!(ui.desk.tasks_scroll, 9 - rows);
    }

    #[test]
    fn start_bottom_edge_and_sides_hit_and_toggle_at_every_resolution() {
        use crate::controls::{hit_test, Control, Target};

        for (width, height) in [(800, 600), (1280, 800), (1920, 1080)] {
            let mut ui = Ui::new(width, height);
            let visual = layout::start_button(ui.work);
            let hit = layout::start_hit_rect(ui.work);
            let bottom = height as i32 - 1;
            assert_eq!(hit.bottom(), height);
            let points = [
                Point::new(visual.x as i32, bottom),
                Point::new((visual.x + visual.w - 1) as i32, bottom),
                Point::new((visual.x + visual.w / 2) as i32, bottom),
            ];
            for (i, point) in points.into_iter().enumerate() {
                move_to(&mut ui, point);
                assert!(
                    matches!(
                        hit_test(&ui, point),
                        Target::Widget(widget) if widget.control == Control::Start && widget.rect == hit
                    ),
                    "{width}x{height} point {point:?}"
                );
                assert_eq!(ui.hover_rect(), Some(hit));
                let effect = click(&mut ui, point);
                assert_eq!(
                    effect,
                    if i == 0 {
                        Effect::MenuOpened
                    } else if i == 1 {
                        Effect::MenuClosed
                    } else {
                        Effect::MenuOpened
                    },
                    "{width}x{height} point {point:?}"
                );
                assert_eq!(ui.menu.open, i % 2 == 0);
            }
            // Close and verify the exact horizontal bounds at the bottom row.
            click(
                &mut ui,
                Point::new((visual.x + visual.w / 2) as i32, bottom),
            );
            assert!(!ui.menu.open);
            for x in [visual.right() as i32] {
                let outside = Point::new(x, bottom);
                move_to(&mut ui, outside);
                assert!(!matches!(
                    hit_test(&ui, outside),
                    Target::Widget(widget) if widget.control == Control::Start
                ));
                assert_ne!(ui.hover_rect(), Some(hit));
            }
            let above = Point::new((visual.x + visual.w / 2) as i32, visual.y as i32 - 1);
            move_to(&mut ui, above);
            assert_ne!(ui.hover_rect(), Some(hit));
        }
    }

    #[test]
    fn start_bottom_capture_survives_inside_moves_and_cancels_cleanly() {
        let mut ui = Ui::new(800, 600);
        let visual = layout::start_button(ui.work);
        let hit = layout::start_hit_rect(ui.work);
        let bottom = 599;
        let mid = (visual.x + visual.w / 2) as i32;

        // Press at the screen's bottom edge, move up into the painted face,
        // then release: the shared hit rectangle keeps the capture bound.
        move_to(&mut ui, Point::new(mid, bottom));
        assert_eq!(ui.handle_mouse(packet(0, 0, left())), Effect::None);
        assert_eq!(ui.pressed_rect(), Some(hit));
        move_to(&mut ui, center(visual));
        assert_eq!(ui.hover_rect(), Some(hit));
        assert_eq!(ui.pressed_rect(), Some(hit));
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::MenuOpened
        );
        assert!(ui.menu.open);
        ui.handle_key(Key::Escape, false, false);
        assert!(!ui.menu.open);

        // Leaving the horizontal bounds while held cancels the click.
        move_to(&mut ui, Point::new(mid, bottom));
        ui.handle_mouse(packet(0, 0, left()));
        move_to(&mut ui, Point::new(visual.right() as i32, bottom));
        assert_eq!(ui.pressed_rect(), None);
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::None
        );
        assert!(!ui.menu.open);

        // Escape cancels a held press; the later release must not click.
        move_to(&mut ui, Point::new(mid, bottom));
        ui.handle_mouse(packet(0, 0, left()));
        assert_eq!(ui.pressed_rect(), Some(hit));
        assert_eq!(ui.handle_key(Key::Escape, false, false), Effect::None);
        assert_eq!(ui.pressed_rect(), None);
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::None
        );
        assert!(!ui.menu.open);

        // Loss of pointer synchronisation cancels the button and drag state.
        move_to(&mut ui, Point::new(mid, bottom));
        ui.handle_mouse(packet(0, 0, left()));
        ui.cancel_pointer();
        assert_eq!(ui.pressed_rect(), None);
        assert_eq!(ui.handle_mouse(packet(0, 0, no_buttons())), Effect::None);
        assert!(!ui.menu.open);
    }

    #[test]
    fn winapp_window_uses_wm_and_close_requests_guest_close() {
        let mut ui = Ui::new(800, 600);
        ui.open_window(WindowKind::WinApp);
        let window = *ui.wm.find_kind(WindowKind::WinApp).expect("WinApp window");
        assert_eq!(window.kind.title(), "Win64 App");
        assert_eq!(window.kind.name(), "WinApp");
        let work = ui.work;
        let rect = layout::default_window_rect(WindowKind::WinApp, work, 0);
        assert!(rect.right() <= work.right() && rect.bottom() <= work.bottom());
        // With no hosted Win32 window, a titlebar close request must not
        // silently destroy the WM entry; the shell waits for the guest.
        let close = center(window.close_rect());
        assert_eq!(click(&mut ui, close), Effect::None);
        assert!(ui.wm.find_kind(WindowKind::WinApp).is_some());
        // Keyboard/pointer routing is a no-op when the adapter has no window.
        let client = window.client_rect();
        let p = center(client);
        move_to(&mut ui, p);
        ui.handle_mouse(packet(0, 0, left()));
        let _ = ui.handle_mouse(packet(0, 0, no_buttons()));
        let _ = ui.handle_key(Key::Char(b'a'), false, false);
        assert!(ui.wm.find_kind(WindowKind::WinApp).is_some());
    }

    #[test]
    fn dragging_title_bar_moves_window_and_raises_it() {
        let mut ui = ui();
        // Raise Files by clicking it (it overlaps nothing at first, so use its
        // title bar directly).
        let files = *ui.wm.find_kind(WindowKind::Files).unwrap();
        let title = Point::new(files.rect.x as i32 + 40, files.rect.y as i32 + 8);
        move_to(&mut ui, title);
        assert_eq!(
            ui.handle_mouse(packet(0, 0, left())),
            Effect::DragStarted(WindowKind::Files)
        );
        ui.handle_mouse(packet(30, 20, left()));
        assert_eq!(
            ui.handle_mouse(packet(0, 0, no_buttons())),
            Effect::DragEnded(WindowKind::Files)
        );
        let moved = *ui.wm.find_kind(WindowKind::Files).unwrap();
        assert_eq!(moved.rect.x, files.rect.x + 30);
        assert_eq!(moved.rect.y, files.rect.y + 20);
        assert_eq!(ui.wm.top().unwrap().kind, WindowKind::Files);
    }

    #[test]
    fn close_button_closes_top_window() {
        let mut ui = ui();
        let terminal = *ui.wm.find_kind(WindowKind::Terminal).unwrap();
        let close = center(terminal.close_rect());
        assert_eq!(
            click(&mut ui, close),
            Effect::WindowClosed(WindowKind::Terminal)
        );
        assert_eq!(ui.wm.len(), 2);
        assert!(ui.wm.find_kind(WindowKind::Terminal).is_none());
    }

    #[test]
    fn tab_cycles_focus_and_damages_windows() {
        let mut ui = ui();
        let before = ui.wm.focused().unwrap();
        let effect = ui.handle_key(Key::Tab, false, false);
        assert!(matches!(effect, Effect::WindowFocused(_)));
        assert_ne!(ui.wm.focused(), Some(before));
        assert!(ui.damage_count() > 0);
        // Shift+Tab goes back.
        ui.handle_key(Key::Tab, true, false);
        assert_eq!(ui.wm.focused(), Some(before));
    }

    #[test]
    fn terminal_typing_and_command_execution() {
        let mut ui = ui();
        for ch in b"help" {
            assert_eq!(ui.handle_key(Key::Char(*ch), false, false), Effect::None);
        }
        assert_eq!(ui.terminal.input().as_str(), "help");
        assert_eq!(
            ui.handle_key(Key::Enter, false, false),
            Effect::TerminalCommand
        );
        assert_eq!(ui.terminal.last_command().as_str(), "help");
    }

    #[test]
    fn ctrl_q_requests_quit() {
        let mut ui = ui();
        assert_eq!(ui.handle_key(Key::Char(0x11), false, true), Effect::Quit);
        assert!(ui.quit);
    }

    #[test]
    fn escape_closes_menu() {
        let mut ui = ui();
        let start = center(layout::start_button(ui.work));
        click(&mut ui, start);
        assert!(ui.menu.open);
        assert_eq!(ui.handle_key(Key::Escape, false, false), Effect::MenuClosed);
        assert!(!ui.menu.open);
    }

    #[test]
    fn file_manager_row_click_selects() {
        let mut ui = ui();
        let files = *ui.wm.find_kind(WindowKind::Files).unwrap();
        let row = layout::file_row_rect(files.client_rect(), 3);
        let p = center(row);
        move_to(&mut ui, p);
        ui.handle_mouse(packet(0, 0, left()));
        ui.handle_mouse(packet(0, 0, no_buttons()));
        assert_eq!(ui.files.selected_index(), 3);
    }

    #[test]
    fn file_row_hit_does_not_pass_through_other_windows_or_menu() {
        let mut ui = ui();
        let files = *ui.wm.find_kind(WindowKind::Files).unwrap();
        let terminal = ui.wm.find_kind(WindowKind::Terminal).unwrap().id;
        ui.wm.close(terminal);
        let row = 2;
        let p = center(layout::file_row_rect(files.client_rect(), row));
        move_to(&mut ui, p);
        assert_eq!(ui.file_row_at_cursor(), Some(row));
        ui.menu.open();
        assert_eq!(ui.file_row_at_cursor(), None);
        ui.menu.close();
        let (cover, _) = ui.wm.open(WindowKind::Terminal, files.rect);
        assert_eq!(ui.file_row_at_cursor(), None);
        ui.wm.close(cover);
        assert_eq!(ui.file_row_at_cursor(), Some(row));
    }

    #[test]
    fn damage_is_clipped_to_screen() {
        let mut ui = ui();
        ui.take_damage();
        while ui.take_damage().is_some() {}
        ui.damage(Rect::new(1000, 700, 1000, 1000));
        let r = ui.take_damage().unwrap();
        assert_eq!(r, Rect::new(1000, 700, 280, 100));
        assert_eq!(ui.take_damage(), None);
    }

    #[test]
    fn keyboard_arrows_cycle_focus_when_not_in_files() {
        let mut ui = ui();
        let first = ui.wm.focused().unwrap();
        ui.handle_key(Key::Right, false, false);
        assert_ne!(ui.wm.focused(), Some(first));
        ui.handle_key(Key::Left, false, false);
        assert_eq!(ui.wm.focused(), Some(first));
    }

    #[test]
    fn wheel_scrolls_visible_terminal_without_focus_and_pages_keep_context() {
        let mut ui = ui();
        ui.terminal.set_input("draft");
        for _ in 0..50 {
            ui.terminal.push("line");
        }
        let client = ui.wm.focused_window().unwrap().client_rect();
        let grid = layout::terminal_grid(client);
        let below = |ui: &Ui| ui.terminal.viewport(grid.columns, grid.rows).rows_below();
        ui.handle_key(Key::PageUp, false, false);
        assert_eq!(below(&ui), grid.rows - 1);
        ui.handle_key(Key::PageDown, false, false);
        assert_eq!(below(&ui), 0);
        ui.open_window(WindowKind::Files);
        move_to(&mut ui, center(client));
        while ui.take_damage().is_some() {}
        let mut wheel = packet(0, 0, no_buttons());
        wheel.wheel = 2;
        ui.handle_mouse(wheel);
        assert_eq!(below(&ui), 6);
        assert_eq!(ui.take_damage(), Some(client));
        assert_eq!(ui.wm.focused_window().unwrap().kind, WindowKind::Files);
        ui.handle_key(Key::PageUp, false, false);
        assert_eq!(below(&ui), 6);
        ui.handle_key(Key::Start, false, false);
        ui.handle_mouse(wheel);
        assert_eq!(below(&ui), 6);
        ui.handle_key(Key::Escape, false, false);
        wheel.wheel = -2;
        ui.handle_mouse(wheel);
        assert_eq!(below(&ui), 0);
        assert_eq!(ui.terminal.input().as_str(), "draft");
    }

    #[test]
    fn mouse_wheel_scrolls_the_focused_file_manager() {
        let mut ui = ui();
        let files = *ui.wm.find_kind(WindowKind::Files).unwrap();
        let p = center(files.client_rect());
        move_to(&mut ui, p);
        click(&mut ui, p); // focus/raise Files
        assert_eq!(ui.wm.focused_window().unwrap().kind, WindowKind::Files);
        let before = ui.files.selected_index();
        let next = (before + 1) % ui.files.len();
        let mut wheel = packet(0, 0, no_buttons());
        wheel.wheel = -1;
        assert_eq!(ui.handle_mouse(wheel), Effect::FileSelected);
        assert_eq!(ui.files.selected_index(), next);
        wheel.wheel = 1;
        ui.handle_mouse(wheel);
        assert_eq!(ui.files.selected_index(), before);
    }
}
