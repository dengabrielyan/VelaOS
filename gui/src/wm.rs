// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Window manager state: z-order, focus, hit testing and dragging.
//!
//! This module never draws. It owns a fixed-capacity stack of windows (last =
//! topmost), the focused window id and the active drag. The compositor walks
//! [`WindowManager::iter`] bottom-to-top; the UI state machine calls
//! [`WindowManager::hit_test`], [`WindowManager::raise`],
//! [`WindowManager::begin_drag`] and friends.

use rustos_console::Rect;

use crate::geom::{contains, Point};
use crate::theme;

/// Maximum number of simultaneously open windows.
pub const MAX_WINDOWS: usize = 16;

/// Which application a window hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    Terminal,
    Files,
    About,
    Viewer,
    Tasks,
    Editor,
    Browser,
    Exchange,
    Settings,
    Devices,
    Properties,
    /// Hosted Win64 top-level window (managed by `crate::winapps`).
    WinApp,
}

impl WindowKind {
    /// Standalone launchers (the viewer is opened from Files), in the order used by the start menu.
    pub const ALL: [WindowKind; 3] = [WindowKind::Terminal, WindowKind::Files, WindowKind::About];
    pub const DESKTOP: [WindowKind; 4] = [
        WindowKind::Terminal,
        WindowKind::Files,
        WindowKind::About,
        WindowKind::Tasks,
    ];
    /// New MVP shell apps shown as compact Start quick-launch buttons.
    pub const QUICK_APPS: [WindowKind; 5] = [
        WindowKind::Browser,
        WindowKind::Exchange,
        WindowKind::Settings,
        WindowKind::Devices,
        WindowKind::Properties,
    ];

    /// Title shown in the title bar and menu.
    pub const fn title(self) -> &'static str {
        match self {
            WindowKind::Terminal => "Terminal",
            WindowKind::Files => "File Manager",
            WindowKind::About => "About RustOS",
            WindowKind::Viewer => "File viewer",
            WindowKind::Editor => "Text editor",
            WindowKind::Tasks => "Task Manager",
            WindowKind::Browser => "Browser",
            WindowKind::Exchange => "PC Exchange",
            WindowKind::Settings => "Settings",
            WindowKind::Devices => "Device Registry",
            WindowKind::Properties => "System Properties",
            WindowKind::WinApp => "Win64 App",
        }
    }

    /// Short stable name used in serial markers.
    pub const fn name(self) -> &'static str {
        match self {
            WindowKind::Terminal => "Terminal",
            WindowKind::Files => "Files",
            WindowKind::About => "About",
            WindowKind::Viewer => "Viewer",
            WindowKind::Editor => "Editor",
            WindowKind::Tasks => "Tasks",
            WindowKind::Browser => "Browser",
            WindowKind::Exchange => "Exchange",
            WindowKind::Settings => "Settings",
            WindowKind::Devices => "Devices",
            WindowKind::Properties => "Properties",
            WindowKind::WinApp => "WinApp",
        }
    }

    /// Smallest useful client size while resizing (width, height).
    pub const fn min_size(self) -> (usize, usize) {
        match self {
            WindowKind::Terminal => (420, 240),
            WindowKind::Files => (420, 220),
            WindowKind::About => (320, 210),
            WindowKind::Viewer | WindowKind::Editor => (380, 210),
            WindowKind::Tasks => (448, 400),
            WindowKind::Browser => (420, 300),
            WindowKind::Exchange => (420, 260),
            WindowKind::Settings => (430, 300),
            WindowKind::Devices => (420, 280),
            WindowKind::Properties => (420, 300),
            WindowKind::WinApp => (320, 220),
        }
    }
}

/// One open window.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    /// Stable id, unique for the lifetime of the manager.
    pub id: u32,
    /// Application hosted in the window.
    pub kind: WindowKind,
    /// Outer rectangle including the border and title bar.
    pub rect: Rect,
    /// Geometry saved while the window is maximized; `None` when normal.
    pub restore_rect: Option<Rect>,
    /// Minimized windows keep their geometry, app state and task slot.
    pub minimized: bool,
}

impl Window {
    const EMPTY: Window = Window {
        id: 0,
        kind: WindowKind::Terminal,
        rect: Rect::new(0, 0, 0, 0),
        restore_rect: None,
        minimized: false,
    };

    /// Title bar rectangle (inside the border).
    pub fn title_rect(&self) -> Rect {
        Rect::new(
            self.rect.x + theme::BORDER_W,
            self.rect.y + theme::BORDER_W,
            self.rect.w.saturating_sub(theme::BORDER_W * 2),
            theme::TITLE_H,
        )
    }

    /// Close button rectangle, right-aligned in the title bar.
    pub fn close_rect(&self) -> Rect {
        let title = self.title_rect();
        let w = theme::CLOSE_W.min(title.w);
        let h = theme::CLOSE_H.min(title.h);
        Rect::new(
            title.right().saturating_sub(w.saturating_add(8)),
            title.y.saturating_add(title.h.saturating_sub(h) / 2),
            w,
            h,
        )
    }

    /// Maximize/restore button, left of the close button.
    pub fn maximize_rect(&self) -> Rect {
        let title = self.title_rect();
        let close = self.close_rect();
        let w = theme::CLOSE_W.min(title.w);
        Rect::new(
            close.x.saturating_sub(w.saturating_add(2)).max(title.x),
            close.y,
            w.min(close.x.saturating_sub(title.x)),
            theme::CLOSE_H,
        )
    }

    /// Minimize button, immediately left of maximize/restore.
    pub fn minimize_rect(&self) -> Rect {
        let max = self.maximize_rect();
        let left = max
            .x
            .saturating_sub(theme::CLOSE_W + 2)
            .max(self.title_rect().x);
        Rect::new(
            left,
            max.y,
            theme::CLOSE_W.min(max.x.saturating_sub(left)),
            max.h,
        )
    }

    /// Bottom-right resize grip inside the client area (normal windows only).
    pub fn resize_grip_rect(&self) -> Rect {
        let client = self.client_rect();
        let size = 14.min(client.w).min(client.h);
        Rect::new(
            client.right().saturating_sub(size),
            client.bottom().saturating_sub(size),
            size,
            size,
        )
    }

    /// Client area below the title bar and inside the border.
    pub fn client_rect(&self) -> Rect {
        Rect::new(
            self.rect.x + theme::BORDER_W,
            self.rect.y + theme::BORDER_W + theme::TITLE_H,
            self.rect.w.saturating_sub(theme::BORDER_W * 2),
            self.rect
                .h
                .saturating_sub(theme::BORDER_W * 2 + theme::TITLE_H),
        )
    }

    /// Everything this window paints: its rectangle plus the drop shadow.
    pub fn outer_rect(&self) -> Rect {
        crate::geom::shadow_outer(self.rect)
    }
}

/// What lies under a point, topmost window first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The title bar (drag handle).
    Title(u32),
    /// The close button.
    Close(u32),
    /// The minimize button.
    Minimize(u32),
    /// The maximize/restore button.
    Maximize(u32),
    /// The bottom-right resize grip.
    Resize(u32),
    /// The client area.
    Client(u32),
}

impl Hit {
    /// Window id of the hit.
    pub const fn id(self) -> u32 {
        match self {
            Hit::Title(id)
            | Hit::Close(id)
            | Hit::Minimize(id)
            | Hit::Maximize(id)
            | Hit::Resize(id)
            | Hit::Client(id) => id,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum DragMode {
    Move { offset: Point },
    Resize { start: Point, start_rect: Rect },
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    id: u32,
    mode: DragMode,
}

/// Fixed-capacity window stack.
pub struct WindowManager {
    windows: [Window; MAX_WINDOWS],
    len: usize,
    next_id: u32,
    focused: Option<u32>,
    drag: Option<Drag>,
}

impl Default for WindowManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowManager {
    /// An empty manager.
    pub fn new() -> Self {
        Self {
            windows: [Window::EMPTY; MAX_WINDOWS],
            len: 0,
            next_id: 1,
            focused: None,
            drag: None,
        }
    }

    /// Number of open windows.
    pub fn len(&self) -> usize {
        self.len
    }

    /// No windows open.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Visible windows in z-order, bottom first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Window> {
        self.windows[..self.len].iter().filter(|w| !w.minimized)
    }

    /// Taskbar and Tab order are independent of stacking. Raising a window
    /// must neither move its button nor exclude other windows from Tab.
    pub fn tasks(&self) -> impl Iterator<Item = &Window> {
        let mut ordered = [None; MAX_WINDOWS];
        for (slot, window) in ordered.iter_mut().zip(&self.windows[..self.len]) {
            *slot = Some(window);
        }
        ordered[..self.len].sort_unstable_by_key(|w| w.map(|window| window.id));
        ordered.into_iter().flatten()
    }

    /// Visible windows in z-order, top first.
    pub fn iter_top_down(&self) -> impl Iterator<Item = &Window> {
        self.iter().rev()
    }

    /// The focused window id.
    pub fn focused(&self) -> Option<u32> {
        self.focused
    }

    /// The focused window, if any.
    pub fn focused_window(&self) -> Option<&Window> {
        self.focused.and_then(|id| self.get(id))
    }

    /// The topmost window.
    pub fn top(&self) -> Option<&Window> {
        self.iter_top_down().next()
    }

    /// Look a window up by id.
    pub fn get(&self, id: u32) -> Option<&Window> {
        self.windows[..self.len].iter().find(|w| w.id == id)
    }

    /// Find an open window of `kind`.
    pub fn find_kind(&self, kind: WindowKind) -> Option<&Window> {
        self.windows[..self.len].iter().find(|w| w.kind == kind)
    }

    /// Z-order index (0 = bottom), if open.
    pub fn z_index(&self, id: u32) -> Option<usize> {
        self.windows[..self.len].iter().position(|w| w.id == id)
    }

    /// Open a window at `rect`. Returns `(id, newly_created)`.
    ///
    /// Opening a kind that is already open raises the existing window
    /// instead of creating a duplicate.
    pub fn open(&mut self, kind: WindowKind, rect: Rect) -> (u32, bool) {
        if let Some(existing) = self.find_kind(kind) {
            let id = existing.id;
            self.raise(id);
            return (id, false);
        }
        if self.len == MAX_WINDOWS {
            return (0, false);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.windows[self.len] = Window {
            id,
            kind,
            rect,
            restore_rect: None,
            minimized: false,
        };
        self.len += 1;
        self.focused = Some(id);
        (id, true)
    }

    /// Close a window. Returns true when it was open.
    pub fn close(&mut self, id: u32) -> bool {
        let Some(index) = self.z_index(id) else {
            return false;
        };
        for i in index..self.len - 1 {
            self.windows[i] = self.windows[i + 1];
        }
        self.len -= 1;
        if self.focused == Some(id) {
            self.focus_top();
        }
        if self.drag.map(|d| d.id) == Some(id) {
            self.drag = None;
        }
        true
    }

    /// Hide a window without losing its normal or maximized geometry.
    pub fn minimize(&mut self, id: u32) -> bool {
        let Some(index) = self.z_index(id) else {
            return false;
        };
        if self.windows[index].minimized {
            return false;
        }
        self.windows[index].minimized = true;
        if self.dragging() == Some(id) {
            self.drag = None;
        }
        if self.focused == Some(id) {
            self.focus_top();
        }
        true
    }

    /// Bring a window to the top, restoring it if it was minimized.
    pub fn raise(&mut self, id: u32) -> bool {
        let Some(index) = self.z_index(id) else {
            return false;
        };
        self.windows[index].minimized = false;
        let window = self.windows[index];
        for i in index..self.len - 1 {
            self.windows[i] = self.windows[i + 1];
        }
        self.windows[self.len - 1] = window;
        self.focused = Some(id);
        true
    }

    /// Focus an existing window without changing z-order.
    pub fn focus(&mut self, id: u32) -> bool {
        if self.get(id).is_some_and(|w| !w.minimized) {
            self.focused = Some(id);
            true
        } else {
            false
        }
    }

    /// Focus the topmost window.
    pub fn focus_top(&mut self) -> Option<u32> {
        let id = self.top().map(|w| w.id);
        self.focused = id;
        id
    }

    /// Cycle focus in taskbar order and raise the selected window. Returns the newly focused id.
    pub fn cycle_focus(&mut self, forward: bool) -> Option<u32> {
        if self.len == 0 {
            self.focused = None;
            return None;
        }
        let current = self
            .focused
            .and_then(|id| self.tasks().position(|w| w.id == id))
            .unwrap_or(if forward { self.len - 1 } else { 0 });
        let next = if forward {
            (current + 1) % self.len
        } else {
            (current + self.len - 1) % self.len
        };
        let id = self.tasks().nth(next)?.id;
        self.raise(id);
        self.focused
    }

    /// Topmost window under `point`, and which part of it.
    pub fn hit_test(&self, point: Point) -> Option<Hit> {
        for window in self.iter_top_down() {
            if !contains(window.rect, point) {
                continue;
            }
            if contains(window.close_rect(), point) {
                return Some(Hit::Close(window.id));
            }
            if contains(window.maximize_rect(), point) {
                return Some(Hit::Maximize(window.id));
            }
            if contains(window.minimize_rect(), point) {
                return Some(Hit::Minimize(window.id));
            }
            if contains(window.title_rect(), point) {
                return Some(Hit::Title(window.id));
            }
            if window.restore_rect.is_none() && contains(window.resize_grip_rect(), point) {
                return Some(Hit::Resize(window.id));
            }
            return Some(Hit::Client(window.id));
        }
        None
    }

    /// Start dragging a window from `point` (the grab offset is preserved).
    ///
    /// The caller normally raises the window first.
    pub fn begin_drag(&mut self, id: u32, point: Point) -> bool {
        let Some(window) = self.get(id) else {
            return false;
        };
        if window.minimized || window.restore_rect.is_some() {
            return false;
        }
        self.drag = Some(Drag {
            id,
            mode: DragMode::Move {
                offset: Point::new(
                    point.x - window.rect.x as i32,
                    point.y - window.rect.y as i32,
                ),
            },
        });
        true
    }

    /// Start resizing a normal window from its bottom-right grip.
    pub fn begin_resize(&mut self, id: u32, point: Point) -> bool {
        let Some(window) = self.get(id) else {
            return false;
        };
        if window.minimized || window.restore_rect.is_some() {
            return false;
        }
        self.drag = Some(Drag {
            id,
            mode: DragMode::Resize {
                start: point,
                start_rect: window.rect,
            },
        });
        true
    }

    /// The window being dragged, if any.
    pub fn dragging(&self) -> Option<u32> {
        self.drag.map(|d| d.id)
    }

    /// Move the dragged window so that the grabbed point follows `point`.
    ///
    /// The window stays fully inside `work` (title bar always reachable).
    /// Returns the old and new rectangles when the position changed.
    pub fn drag_to(&mut self, point: Point, work: Rect) -> Option<(Rect, Rect)> {
        let drag = self.drag?;
        let index = self.z_index(drag.id)?;
        let old = self.windows[index].rect;
        let new = match drag.mode {
            DragMode::Move { offset } => {
                let max_x = work.right() as i32 - old.w as i32;
                let max_y = work.bottom() as i32 - old.h as i32;
                let x = (point.x - offset.x)
                    .max(work.x as i32)
                    .min(max_x.max(work.x as i32));
                let y = (point.y - offset.y)
                    .max(work.y as i32)
                    .min(max_y.max(work.y as i32));
                Rect::new(x as usize, y as usize, old.w, old.h)
            }
            DragMode::Resize { start, start_rect } => {
                let (min_w, min_h) = self.windows[index].kind.min_size();
                let max_w = work
                    .right()
                    .saturating_sub(start_rect.x)
                    .max(1)
                    .min(work.w.max(1));
                let max_h = work
                    .bottom()
                    .saturating_sub(start_rect.y)
                    .max(1)
                    .min(work.h.max(1));
                let min_w = min_w.min(max_w);
                let min_h = min_h.min(max_h);
                let dx = point.x - start.x;
                let dy = point.y - start.y;
                let w = (start_rect.w as i32)
                    .saturating_add(dx)
                    .max(min_w as i32)
                    .min(max_w as i32) as usize;
                let h = (start_rect.h as i32)
                    .saturating_add(dy)
                    .max(min_h as i32)
                    .min(max_h as i32) as usize;
                Rect::new(start_rect.x, start_rect.y, w, h)
            }
        };
        if new == old {
            return None;
        }
        self.windows[index].rect = new;
        Some((old, new))
    }

    /// Toggle maximize for a window, returning its old and new rectangles.
    ///
    /// Maximizing fills the work area; restoring returns to the saved size
    /// (clamped to `work`). Any active drag for that window is cancelled.
    pub fn toggle_maximize(&mut self, id: u32, work: Rect) -> Option<(Rect, Rect)> {
        let index = self.z_index(id)?;
        if self.windows[index].minimized {
            return None;
        }
        let old = self.windows[index].rect;
        let new = if let Some(restore) = self.windows[index].restore_rect.take() {
            crate::layout::place(restore, work)
        } else {
            self.windows[index].restore_rect = Some(old);
            work
        };
        self.windows[index].rect = new;
        if self.drag.map(|d| d.id) == Some(id) {
            self.drag = None;
        }
        Some((old, new))
    }

    /// Reflow every open window after the work area changed (display mode
    /// switch). Windows keep their identity, z-order, focus and minimized
    /// state; normal windows are clamped inside the new work area and
    /// maximized windows fill it while their restore rect is clamped too.
    pub fn reflow(&mut self, work: Rect) {
        self.drag = None;
        for window in &mut self.windows[..self.len] {
            if let Some(restore) = window.restore_rect {
                window.rect = work;
                window.restore_rect = Some(crate::layout::place(restore, work));
            } else {
                window.rect = crate::layout::place(window.rect, work);
            }
        }
    }

    /// Finish a drag. Returns the dragged window id.
    pub fn end_drag(&mut self) -> Option<u32> {
        self.drag.take().map(|d| d.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rects() -> [Rect; 4] {
        [
            Rect::new(10, 10, 200, 150),
            Rect::new(100, 80, 220, 160),
            Rect::new(300, 200, 180, 140),
            Rect::new(400, 300, 160, 120),
        ]
    }

    fn manager() -> WindowManager {
        let mut wm = WindowManager::new();
        for (kind, rect) in WindowKind::ALL.iter().zip(rects()) {
            wm.open(*kind, rect);
        }
        wm
    }

    #[test]
    fn open_raises_existing_instead_of_duplicating() {
        let mut wm = manager();
        assert_eq!(wm.len(), 3);
        assert_eq!(wm.top().unwrap().kind, WindowKind::About);
        let (id, created) = wm.open(WindowKind::Terminal, Rect::new(0, 0, 50, 50));
        assert!(!created);
        assert_eq!(id, wm.top().unwrap().id);
        assert_eq!(wm.top().unwrap().kind, WindowKind::Terminal);
        assert_eq!(wm.len(), 3);
        assert_eq!(wm.focused(), Some(id));
    }

    #[test]
    fn capacity_is_bounded() {
        let mut wm = WindowManager::new();
        for i in 0..MAX_WINDOWS {
            let kind = match i % 3 {
                0 => WindowKind::Terminal,
                1 => WindowKind::Files,
                _ => WindowKind::About,
            };
            // Only 3 distinct kinds exist, so duplicates raise: the stack
            // never exceeds the number of kinds, let alone MAX_WINDOWS.
            wm.open(kind, Rect::new(i, i, 10, 10));
        }
        assert!(wm.len() <= MAX_WINDOWS);
        assert_eq!(wm.len(), 3);
    }

    #[test]
    fn close_refocuses_topmost_and_compacts() {
        let mut wm = manager();
        let about = wm.find_kind(WindowKind::About).unwrap().id;
        let files = wm.find_kind(WindowKind::Files).unwrap().id;
        assert!(wm.close(about));
        assert_eq!(wm.len(), 2);
        assert_eq!(wm.focused(), Some(files));
        assert!(wm.get(about).is_none());
        assert!(!wm.close(about));
    }

    #[test]
    fn raise_reorders_z_stack() {
        let mut wm = manager();
        let terminal = wm.find_kind(WindowKind::Terminal).unwrap().id;
        assert_eq!(wm.z_index(terminal), Some(0));
        assert!(wm.raise(terminal));
        assert_eq!(wm.z_index(terminal), Some(2));
        assert_eq!(wm.top().unwrap().id, terminal);
        assert_eq!(wm.focused(), Some(terminal));
    }

    #[test]
    fn hit_test_prefers_topmost_window_and_parts() {
        let wm = manager();
        let about = wm.find_kind(WindowKind::About).unwrap().id;
        // Point inside both About and (partly) Terminal: About is on top.
        let p = Point::new(320, 240);
        assert_eq!(wm.hit_test(p), Some(Hit::Client(about)));

        let close = wm.get(about).unwrap().close_rect();
        let p = Point::new(close.x as i32 + 2, close.y as i32 + 2);
        assert_eq!(wm.hit_test(p), Some(Hit::Close(about)));

        let title = wm.get(about).unwrap().title_rect();
        let p = Point::new(title.x as i32 + 20, title.y as i32 + 5);
        assert_eq!(wm.hit_test(p), Some(Hit::Title(about)));

        // Empty desktop.
        assert_eq!(wm.hit_test(Point::new(1270, 700)), None);
    }

    #[test]
    fn drag_moves_window_and_clamps_to_work_area() {
        let mut wm = manager();
        let work = Rect::new(0, 0, 640, 480);
        let about = wm.find_kind(WindowKind::About).unwrap().id;
        let r = wm.get(about).unwrap().rect;
        // Grab the title at its centre.
        let grab = Point::new(r.x as i32 + 30, r.y as i32 + 8);
        assert!(wm.begin_drag(about, grab));
        assert_eq!(wm.dragging(), Some(about));

        let (old, new) = wm
            .drag_to(Point::new(grab.x + 20, grab.y + 10), work)
            .unwrap();
        assert_eq!(new.x, old.x + 20);
        assert_eq!(new.y, old.y + 10);

        // Far outside: clamped so the window stays inside the work area.
        let (_, clamped) = wm
            .drag_to(Point::new(10_000, 10_000), work)
            .expect("position changed");
        assert_eq!(clamped.right(), work.right());
        assert_eq!(clamped.bottom(), work.bottom());

        let (_, clamped) = wm
            .drag_to(Point::new(-10_000, -10_000), work)
            .expect("position changed");
        assert_eq!((clamped.x, clamped.y), (work.x, work.y));

        assert_eq!(wm.end_drag(), Some(about));
        assert_eq!(wm.dragging(), None);
    }

    #[test]
    fn drag_does_not_exceed_large_window() {
        let mut wm = WindowManager::new();
        let (id, _) = wm.open(WindowKind::Terminal, Rect::new(0, 0, 800, 600));
        let work = Rect::new(0, 0, 320, 200);
        assert!(wm.begin_drag(id, Point::new(10, 10)));
        assert_eq!(wm.drag_to(Point::new(100, 100), work), None);
        // Larger than the work area: pinned to its origin instead of
        // producing a negative clamp range.
        let rect = wm.get(id).unwrap().rect;
        assert_eq!((rect.x, rect.y), (0, 0));
    }

    #[test]
    fn cycle_focus_wraps_both_ways() {
        let mut wm = manager();
        let ids: Vec<_> = wm.tasks().map(|w| w.id).collect();
        for (forward, index) in [(true, 0), (true, 1), (false, 0), (false, 2)] {
            assert_eq!(wm.cycle_focus(forward), Some(ids[index]));
            assert_eq!(wm.top().unwrap().id, ids[index]);
            assert_eq!(wm.tasks().map(|w| w.id).collect::<Vec<_>>(), ids);
        }
    }

    #[test]
    fn minimize_excludes_hit_testing_and_restores_saved_geometry() {
        let mut wm = manager();
        let old = *wm.top().unwrap();
        let work = Rect::new(0, 0, 1024, 768);
        wm.toggle_maximize(old.id, work).unwrap();
        assert!(wm.minimize(old.id));
        assert!(!wm.minimize(old.id));
        assert_eq!(wm.iter().count(), 2);
        assert_eq!(wm.tasks().count(), 3);
        assert_eq!(wm.top().unwrap().kind, WindowKind::Files);
        assert_eq!(wm.focused(), Some(wm.top().unwrap().id));
        let p = Point::new(900, 500);
        assert_eq!(wm.hit_test(p), None);
        assert!(!wm.focus(old.id));
        assert!(!wm.begin_drag(old.id, p));
        assert!(!wm.begin_resize(old.id, p));
        assert_eq!(wm.open(old.kind, Rect::default()), (old.id, false));
        assert_eq!(wm.top().unwrap().rect, work);
        assert_eq!(wm.toggle_maximize(old.id, work), Some((work, old.rect)));
    }

    #[test]
    fn minimizing_a_drag_cancels_it_and_closing_skips_hidden_windows() {
        let mut wm = manager();
        let top = wm.top().unwrap().id;
        assert!(wm.begin_drag(top, Point::new(320, 205)));
        wm.minimize(top);
        assert_eq!(wm.dragging(), None);
        wm.close(wm.focused().unwrap());
        assert_eq!(wm.focused_window().unwrap().kind, WindowKind::Terminal);
        wm.close(wm.focused().unwrap());
        assert_eq!(wm.focused(), None);
        assert!(wm.top().is_none());
        assert_eq!(wm.cycle_focus(false), Some(top));
    }

    #[test]
    fn closing_dragged_window_cancels_drag() {
        let mut wm = manager();
        let about = wm.find_kind(WindowKind::About).unwrap().id;
        wm.begin_drag(about, Point::new(310, 208));
        assert_eq!(wm.dragging(), Some(about));
        wm.close(about);
        assert_eq!(wm.dragging(), None);
    }

    #[test]
    fn window_sub_rectangles_are_consistent() {
        let w = Window {
            id: 1,
            kind: WindowKind::Files,
            rect: Rect::new(20, 30, 300, 200),
            restore_rect: None,
            minimized: false,
        };
        let title = w.title_rect();
        let client = w.client_rect();
        let close = w.close_rect();
        assert_eq!(title.y, 31);
        assert_eq!(client.y, title.bottom());
        assert_eq!(client.bottom(), 229);
        assert!(title.intersects(&close));
        assert!(close.right() <= title.right());
    }

    #[test]
    fn maximize_toggles_between_work_area_and_saved_rect() {
        let mut wm = WindowManager::new();
        let work = Rect::new(0, 0, 1024, 736);
        let original = Rect::new(40, 60, 420, 300);
        let (id, _) = wm.open(WindowKind::Terminal, original);
        let (old, new) = wm.toggle_maximize(id, work).unwrap();
        assert_eq!(old, original);
        assert_eq!(new, work);
        assert_eq!(wm.get(id).unwrap().rect, work);
        assert!(wm.get(id).unwrap().restore_rect.is_some());
        // A maximized window cannot start a move drag.
        assert!(!wm.begin_drag(id, Point::new(100, 8)));

        let (old, new) = wm.toggle_maximize(id, work).unwrap();
        assert_eq!(old, work);
        assert_eq!(new, original);
        assert_eq!(wm.get(id).unwrap().restore_rect, None);
    }

    #[test]
    fn resize_changes_size_and_enforces_min_and_work_bounds() {
        let mut wm = WindowManager::new();
        let work = Rect::new(0, 0, 1024, 736);
        let original = Rect::new(100, 80, 400, 300);
        let (id, _) = wm.open(WindowKind::Files, original);
        assert!(wm.begin_resize(id, Point::new(500, 380)));
        let (old, new) = wm.drag_to(Point::new(560, 430), work).unwrap();
        assert_eq!(old, original);
        assert_eq!(new, Rect::new(100, 80, 460, 350));
        // Shrinking below the kind's minimum clamps to the minimum.
        let (_, tiny) = wm.drag_to(Point::new(0, 0), work).unwrap();
        let (min_w, min_h) = WindowKind::Files.min_size();
        assert_eq!((tiny.w, tiny.h), (min_w, min_h));
        // Growing past the work area clamps to its right/bottom edge.
        let (_, huge) = wm.drag_to(Point::new(5000, 5000), work).unwrap();
        assert_eq!(huge.right(), work.right());
        assert_eq!(huge.bottom(), work.bottom());
        assert_eq!(wm.end_drag(), Some(id));
    }

    #[test]
    fn hit_test_reports_maximize_and_resize_grip() {
        let wm = manager();
        let about = wm.find_kind(WindowKind::About).unwrap();
        let max = about.maximize_rect();
        assert_eq!(
            wm.hit_test(Point::new(max.x as i32 + 2, max.y as i32 + 2)),
            Some(Hit::Maximize(about.id))
        );
        let grip = about.resize_grip_rect();
        assert_eq!(
            wm.hit_test(Point::new(grip.x as i32 + 2, grip.y as i32 + 2)),
            Some(Hit::Resize(about.id))
        );
    }

    #[test]
    fn reflow_keeps_windows_in_new_work_area_and_preserves_state() {
        let mut wm = WindowManager::new();
        let old_work = Rect::new(0, 0, 1920, 1032);
        let new_work = Rect::new(0, 0, 1280, 752);
        let (terminal, _) = wm.open(WindowKind::Terminal, Rect::new(900, 600, 800, 500));
        let (settings, _) = wm.open(WindowKind::Settings, Rect::new(400, 300, 600, 400));
        let (browser, _) = wm.open(WindowKind::Browser, Rect::new(100, 80, 500, 400));
        let _ = wm.toggle_maximize(settings, old_work);
        assert!(wm.minimize(browser));
        let order_before: Vec<u32> = wm.tasks().map(|w| w.id).collect();
        let focus_before = wm.focused();

        wm.reflow(new_work);

        for window in [terminal, settings, browser] {
            let w = wm.get(window).unwrap();
            assert!(w.rect.x >= new_work.x && w.rect.y >= new_work.y);
            assert!(w.rect.right() <= new_work.right());
            assert!(w.rect.bottom() <= new_work.bottom());
            if let Some(restore) = w.restore_rect {
                assert!(restore.right() <= new_work.right());
                assert!(restore.bottom() <= new_work.bottom());
            }
        }
        assert_eq!(wm.get(settings).unwrap().rect, new_work);
        assert!(wm.get(settings).unwrap().restore_rect.is_some());
        assert!(wm.get(browser).unwrap().minimized);
        assert!(!wm.get(terminal).unwrap().minimized);
        assert_eq!(wm.tasks().map(|w| w.id).collect::<Vec<_>>(), order_before);
        assert_eq!(wm.focused(), focus_before);
        assert_eq!(wm.dragging(), None);
    }
}
