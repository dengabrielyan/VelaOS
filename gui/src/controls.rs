//! Pointer routing for the desktop. The same hit test drives painting,
//! capture on button down and validation on button up. No heap or widget
//! tree is needed: layout and the visible window stack describe each frame.

use crate::geom::{contains, Point};
use crate::layout;
use crate::system::{self, SystemControl};
use crate::ui::Ui;
use crate::wm::{Hit, WindowKind};
use rustos_console::Rect;

/// Unified interactive visual state shared by hit testing, keyboard focus
/// and the compositor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlState {
    Idle,
    Hover,
    Pressed,
    Focused,
    Disabled,
}

impl ControlState {
    pub const ALL: [Self; 5] = [
        Self::Idle,
        Self::Hover,
        Self::Pressed,
        Self::Focused,
        Self::Disabled,
    ];

    /// Resolve a control's state with deterministic priority:
    /// `Disabled` overrides all pointer/focus feedback; otherwise
    /// `Pressed > Hover > Focused > Idle`.
    pub const fn resolve(enabled: bool, focused: bool, hovered: bool, pressed: bool) -> Self {
        if !enabled {
            Self::Disabled
        } else if pressed {
            Self::Pressed
        } else if hovered {
            Self::Hover
        } else if focused {
            Self::Focused
        } else {
            Self::Idle
        }
    }

    /// True when the control can respond to pointer or keyboard activation.
    pub const fn is_interactive(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    /// True when the control should render a keyboard focus frame.
    pub const fn shows_focus(self) -> bool {
        matches!(self, Self::Focused)
    }
}

/// Resolve the live [`ControlState`] of `rect` against `ui`'s hover and press
/// capture state.
pub fn control_state(ui: &Ui, rect: Rect, enabled: bool, focused: bool) -> ControlState {
    if rect.is_empty() {
        return if enabled {
            ControlState::Idle
        } else {
            ControlState::Disabled
        };
    }
    let hovered = ui.hover_rect() == Some(rect);
    let pressed = ui.pressed_rect() == Some(rect);
    ControlState::resolve(enabled, focused, hovered, pressed)
}

/// Stable identities keep two controls with the same action (or the same
/// bounds in different windows) distinct. Row indices include scroll offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Start,
    Shortcut(WindowKind),
    Action(crate::workspace::Action),
    Launcher,
    Task(u32),
    MenuSearch,
    MenuCategory(usize),
    ViewerSearch(u32),
    TerminalInput(u32),
    MenuResult(usize),
    Close(u32),
    Minimize(u32),
    Maximize(u32),
    Files(u32, FileControl),
    System(u32, SystemControl),
    Tray,
    Clock,
    TraySettings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileControl {
    Home,
    Up,
    Search,
    Place(&'static str),
    Row(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Widget {
    pub control: Control,
    pub rect: Rect,
}

/// Non-interactive window and popup surfaces block everything below them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Widget(Widget),
    Window(Hit),
    Popup,
    Background,
}

impl Target {
    pub(crate) fn widget(control: Control, rect: Rect) -> Self {
        Self::Widget(Widget { control, rect })
    }

    pub(crate) fn outside_menu(self) -> bool {
        !matches!(
            self,
            Self::Popup
                | Self::Widget(Widget {
                    control: Control::MenuSearch
                        | Control::MenuResult(_)
                        | Control::MenuCategory(_)
                        | Control::Action(crate::workspace::Action::Launch(_))
                        | Control::Action(crate::workspace::Action::Tasks)
                        | Control::Action(crate::workspace::Action::Restart)
                        | Control::Action(crate::workspace::Action::Shutdown)
                        | Control::Start
                        | Control::Launcher,
                    ..
                })
        )
    }
}

/// Resolve one frontmost target. Outside the popup a press can dismiss it
/// and reach this same target, without replaying or synthesizing an event.
pub fn hit_test(ui: &Ui, p: Point) -> Target {
    use crate::workspace::{self, Action};
    if let Some(t) = ui.overlay_target(p) {
        return t;
    }
    let work = ui.work;
    let count = ui.menu.len();
    if ui.menu.open && contains(layout::menu_rect(work, count), p) {
        let search = layout::menu_search_rect(work, count);
        if contains(search, p) {
            return Target::widget(Control::MenuSearch, search);
        }
        for (index, kind) in layout::FAVORITES.iter().enumerate() {
            let rect = layout::launcher_favorites_rect(work, index);
            if !rect.is_empty() && contains(rect, p) {
                return Target::widget(Control::Action(Action::Launch(*kind)), rect);
            }
        }
        let apps = ui.menu.visible_apps();
        for index in 0..apps.len {
            let Some(kind) = apps.get(index) else {
                continue;
            };
            let rect = layout::launcher_app_rect(work, index);
            if !rect.is_empty() && contains(rect, p) {
                return Target::widget(Control::Action(Action::Launch(kind)), rect);
            }
        }
        let results = ui.menu.search_results(&ui.files);
        for i in 0..results.len {
            let rect = layout::menu_rec_row_rect(work, i, count);
            if !rect.is_empty() && contains(rect, p) {
                return Target::widget(
                    Control::MenuResult(ui.menu.result_offset() + i),
                    rect,
                );
            }
        }
        for index in 0..crate::menu::LauncherCategory::ALL.len() {
            let rect = layout::launcher_category_rect(work, index);
            if !rect.is_empty() && contains(rect, p) {
                return Target::widget(Control::MenuCategory(index), rect);
            }
        }
        for index in 0..layout::LAUNCHER_FOOTER.len() {
            let rect = layout::launcher_footer_rect(work, index);
            if !rect.is_empty() && contains(rect, p) {
                let action = match index {
                    0 => Action::Tasks,
                    1 => Action::Restart,
                    _ => Action::Shutdown,
                };
                return Target::widget(Control::Action(action), rect);
            }
        }
        return Target::Popup;
    }
    if ui.tray_popover && contains(layout::tray_popover_rect(work), p) {
        let settings = layout::tray_settings_rect(work);
        if contains(settings, p) {
            return Target::widget(Control::TraySettings, settings);
        }
        return Target::Popup;
    }
    let start = layout::start_hit_rect(work);
    if contains(start, p) {
        return Target::widget(Control::Start, start);
    }
    if let Some(index) = layout::pinned_app_at(work, p) {
        let rect = layout::pinned_app_rect(work, index);
        return Target::widget(
            Control::Action(Action::Launch(layout::PINNED_APPS[index])),
            rect,
        );
    }
    if contains(layout::tray_network_rect(work), p) || contains(layout::tray_sound_rect(work), p) {
        let rect = if contains(layout::tray_network_rect(work), p) {
            layout::tray_network_rect(work)
        } else {
            layout::tray_sound_rect(work)
        };
        return Target::widget(Control::Tray, rect);
    }
    if contains(layout::clock_rect(work), p) {
        return Target::widget(Control::Clock, layout::clock_rect(work));
    }
    let tasks = ui.wm.len();
    if let Some(i) = layout::task_button_at(work, p, tasks) {
        if let Some(task) = ui.wm.tasks().nth(i) {
            let rect = layout::task_button_rect(work, i, tasks);
            if rect.is_empty() {
                return Target::Background;
            }
            return Target::widget(
                Control::Task(task.id),
                rect,
            );
        }
    }

    let Some(hit) = ui.wm.hit_test(p) else {
        for (i, e) in ui
            .desk
            .home
            .children(0)
            .filter(|e| !crate::system::is_internal_home_entry(e.name))
            .enumerate()
        {
            let rect = workspace::item_rect(work, i);
            if contains(rect, p) {
                return Target::widget(Control::Action(Action::Open(e.id)), rect);
            }
        }
        for kind in WindowKind::DESKTOP {
            let rect = layout::shortcut_rect(work, kind);
            if contains(rect, p) {
                return Target::widget(Control::Shortcut(kind), rect);
            }
        }
        return Target::Background;
    };
    let id = hit.id();
    let Some(window) = ui.wm.get(id) else {
        return Target::Background;
    };
    match hit {
        Hit::Close(_) => Target::widget(Control::Close(id), window.close_rect()),
        Hit::Maximize(_) => Target::widget(Control::Maximize(id), window.maximize_rect()),
        Hit::Minimize(_) => Target::widget(Control::Minimize(id), window.minimize_rect()),
        Hit::Client(_) if window.kind == WindowKind::Tasks => {
            let c = window.client_rect();
            let rows = crate::workspace::tasks_list_rows(c);
            let total = ui
                .wm
                .tasks()
                .filter(|w| w.kind != WindowKind::Tasks)
                .count();
            let first = ui.desk.tasks_scroll.min(total.saturating_sub(rows));
            for slot in 0..rows {
                let row = workspace::task_row(c, slot);
                let Some(other) = ui
                    .wm
                    .tasks()
                    .filter(|w| w.kind != WindowKind::Tasks)
                    .nth(first + slot)
                else {
                    break;
                };
                if contains(row, p) {
                    return Target::widget(Control::Action(Action::TaskRow(id, other.id)), row);
                }
            }
            for end in [false, true] {
                let r = workspace::task_button(c, end);
                if ui.task_selection().is_some() && contains(r, p) {
                    return Target::widget(Control::Action(Action::TaskDo(end)), r);
                }
            }
            Target::Window(hit)
        }
        Hit::Client(_) if window.kind == WindowKind::Terminal => {
            if let Some((rect, _)) = layout::terminal_input(window.client_rect(), &ui.terminal) {
                if contains(rect, p) {
                    return Target::widget(Control::TerminalInput(id), rect);
                }
            }
            Target::Window(hit)
        }
        Hit::Client(_) if window.kind == WindowKind::Editor => {
            let c = window.client_rect();
            for (i, r) in crate::notes::controls(c).into_iter().enumerate() {
                if contains(r, p) {
                    return Target::widget(Control::Action(Action::Edit(id, i)), r);
                }
            }
            Target::Window(hit)
        }
        Hit::Client(_) if window.kind == WindowKind::Settings => {
            if let Some((control, rect)) = system::settings_action_at(ui, window.client_rect(), p) {
                Target::widget(Control::System(id, control), rect)
            } else {
                Target::Window(hit)
            }
        }
        Hit::Client(_) if window.kind == WindowKind::Devices => {
            if let Some((control, rect)) = system::devices_hit(ui, window.client_rect(), p) {
                Target::widget(Control::System(id, control), rect)
            } else {
                Target::Window(hit)
            }
        }
        Hit::Client(_) if window.kind == WindowKind::Properties => {
            if let Some((control, rect)) = system::properties_hit(ui, window.client_rect(), p) {
                Target::widget(Control::System(id, control), rect)
            } else {
                Target::Window(hit)
            }
        }
        Hit::Client(_) if window.kind == WindowKind::Viewer => {
            let rect = ui
                .viewer
                .search_rect(layout::viewer_bounds(window.client_rect()));
            if contains(rect, p) {
                Target::widget(Control::ViewerSearch(id), rect)
            } else {
                Target::Window(hit)
            }
        }
        Hit::Client(_) if window.kind == WindowKind::Files => {
            let client = window.client_rect();
            let file = |action, rect| Target::widget(Control::Files(id, action), rect);
            if let Some(parent) = ui.desk.folder {
                let r = workspace::new_button(client);
                if contains(r, p) {
                    return Target::widget(Control::Action(Action::New(parent)), r);
                }
            }
            let path = workspace::path_rect(client, ui.desk.folder.is_some());
            if ui.files.cwd() != "/" && contains(path, p) {
                return file(FileControl::Up, path);
            }
            for (action, rect) in [
                (FileControl::Home, layout::file_home_rect(client)),
                (FileControl::Up, layout::file_up_rect(client)),
                (FileControl::Search, layout::file_search_rect(client)),
            ] {
                if contains(rect, p) {
                    return file(action, rect);
                }
            }
            for (i, path) in ["/", "/EFI", "/EFI/RustOS", "Desktop"]
                .into_iter()
                .enumerate()
            {
                let rect = layout::file_place_rect(client, i);
                if contains(rect, p) {
                    return file(FileControl::Place(path), rect);
                }
            }
            if let Some(row) = layout::file_row_at(client, p) {
                let index = ui.files.top() + row;
                if index < ui.files.len() {
                    return file(FileControl::Row(index), layout::file_row_rect(client, row));
                }
            }
            Target::Window(hit)
        }
        _ => Target::Window(hit),
    }
}

/// A press stays bound to its original widget during excursions. Moving
/// onto another widget while held cannot arm it, even after cancellation.
#[derive(Default)]
pub(crate) struct Capture(Option<Widget>);

impl Capture {
    pub fn begin(&mut self, widget: Widget) {
        self.0 = Some(widget);
    }

    pub fn cancel(&mut self) {
        self.0 = None;
    }

    pub fn release(&mut self, target: Target) -> Option<Control> {
        let pressed = self.0.take()?;
        (Target::Widget(pressed) == target).then_some(pressed.control)
    }

    pub fn hover(&self, ui: &Ui) -> Option<Rect> {
        if ui.wm.dragging().is_some() || (ui.buttons.left && self.0.is_none()) {
            return None;
        }
        match hit_test(ui, ui.cursor) {
            Target::Widget(w) if !ui.buttons.left || self.0 == Some(w) => Some(w.rect),
            Target::Window(Hit::Resize(id)) if !ui.buttons.left => {
                Some(ui.wm.get(id)?.resize_grip_rect())
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Buttons, MousePacket};

    #[test]
    fn control_state_precedence_is_deterministic() {
        assert_eq!(ControlState::resolve(false, true, true, true), ControlState::Disabled);
        assert!(!ControlState::Disabled.is_interactive());
        assert!(!ControlState::Disabled.shows_focus());

        assert_eq!(ControlState::resolve(true, true, true, true), ControlState::Pressed);
        assert_eq!(ControlState::resolve(true, true, true, false), ControlState::Hover);
        assert_eq!(ControlState::resolve(true, true, false, false), ControlState::Focused);
        assert!(ControlState::Focused.shows_focus());
        assert_eq!(ControlState::resolve(true, false, false, false), ControlState::Idle);
        assert!(ControlState::Idle.is_interactive());
    }

    #[test]
    fn capture_binds_press_and_ignores_excursions() {
        let a = Widget {
            control: Control::Start,
            rect: Rect::new(0, 752, 48, 48),
        };
        let b = Widget {
            control: Control::Clock,
            rect: Rect::new(1176, 753, 104, 47),
        };
        let mut capture = Capture::default();
        capture.begin(a);
        assert_eq!(capture.release(Target::Widget(b)), None);

        capture.begin(a);
        assert_eq!(capture.release(Target::Widget(a)), Some(Control::Start));

        capture.begin(a);
        capture.cancel();
        assert_eq!(capture.release(Target::Widget(a)), None);
    }

    #[test]
    fn live_control_state_tracks_hover_press_focus_and_disabled() {
        let mut ui = Ui::new(1280, 800);
        let start = layout::start_button(ui.work);
        assert_eq!(control_state(&ui, start, true, false), ControlState::Idle);
        assert_eq!(control_state(&ui, start, true, true), ControlState::Focused);
        assert_eq!(control_state(&ui, start, false, true), ControlState::Disabled);

        let target = Point::new(start.x as i32 + 12, start.y as i32 + 12);
        let _ = ui.handle_mouse(MousePacket {
            dx: target.x - ui.cursor.x,
            dy: target.y - ui.cursor.y,
            ..MousePacket::default()
        });
        assert_eq!(control_state(&ui, start, true, false), ControlState::Hover);
        assert_eq!(control_state(&ui, start, false, false), ControlState::Disabled);

        let _ = ui.handle_mouse(MousePacket {
            buttons: Buttons {
                left: true,
                ..Buttons::default()
            },
            ..MousePacket::default()
        });
        assert_eq!(control_state(&ui, start, true, true), ControlState::Pressed);
        assert_eq!(control_state(&ui, start, false, true), ControlState::Disabled);
    }
}
