//! Desktop objects, transient menus and task controls. No device I/O here.
use crate::{
    apps::Line,
    controls::{hit_test, Control, FileControl, Target},
    geom::{contains, shadow_outer, Point},
    ui::Effect,
    wm::Hit,
    Key, Ui, WindowKind,
};
use rustos_console::Rect;
pub use rustos_home_fs::{Home, IMAGE_SIZE, ROOT};
pub use rustos_system_monitor::Monitor;

pub struct Workspace {
    pub home: Home,
    pub clipboard: rustos_clipboard::Clipboard,
    pub monitor: Monitor,
    pub folder: Option<u16>,
    pub dirty: bool,
    pub save_after: u64,
    pub reboot: bool,
    pub persistent: bool,
    pub failed: bool,
    pub popup: Option<Popup>,
    pub dialog: Option<Dialog>,
    /// First visible row of the Task Manager's open-application list.
    pub tasks_scroll: usize,
    selected: Option<u32>,
}

impl Workspace {
    pub(crate) fn new() -> Self {
        Self {
            home: Home::new(),
            clipboard: rustos_clipboard::Clipboard::new(),
            monitor: Monitor::new(),
            folder: None,
            dirty: false,
            save_after: 0,
            reboot: false,
            persistent: false,
            failed: false,
            popup: None,
            dialog: None,
            tasks_scroll: 0,
            selected: None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Copy(u16),
    Cut(u16),
    Paste(u16),
    Note(u16),
    Edit(u32, usize),
    Tasks,
    About,
    Open(u16),
    New(u16),
    Rename(u16),
    Delete(u16),
    Confirm(bool),
    TaskRow(u32, u32),
    TaskDo(bool),
    Switch(u32),
    Close(u32),
    Launch(WindowKind),
    Settings,
    Properties,
    Restart,
    Shutdown,
}
impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Copy(_) => "Copy",
            Self::Cut(_) => "Cut",
            Self::Paste(_) => "Paste",
            Self::Note(_) => "New text file",
            Self::Tasks => "Task Manager",
            Self::About => "About RustOS",
            Self::Open(ROOT) => "Open Desktop",
            Self::Open(_) | Self::Launch(_) => "Open",
            Self::New(_) => "New folder",
            Self::Rename(_) => "Rename",
            Self::Delete(_) => "Delete",
            Self::Switch(_) => "Switch to",
            Self::Close(_) => "Close window",
            Self::Settings => "Settings",
            Self::Properties => "System Properties",
            Self::Restart => "Restart",
            Self::Shutdown => "Shut down",
            _ => "",
        }
    }
}
#[derive(Clone, Copy)]
pub struct Popup {
    pub rect: Rect,
    pub actions: [Action; 8],
    pub len: usize,
    pub index: Option<usize>,
}
impl Popup {
    pub fn row(&self, i: usize) -> Rect {
        Rect::new(
            self.rect.x + 6,
            self.rect.y + 6 + i * 34,
            self.rect.w.saturating_sub(12),
            34,
        )
    }
}
#[derive(Clone, Copy)]
pub struct Dialog {
    pub action: Action,
    pub value: Line,
    pub error: Line,
    pub replace: bool,
    pub cancel: bool,
}
pub fn dialog(work: Rect) -> Rect {
    let w = 380.min(work.w);
    Rect::new(
        work.x + work.w.saturating_sub(w) / 2,
        work.y + work.h.saturating_sub(194) / 2,
        w,
        194.min(work.h),
    )
}
pub fn button(rect: Rect, ok: bool) -> Rect {
    Rect::new(
        rect.right().saturating_sub(if ok { 116 } else { 220 }),
        rect.bottom().saturating_sub(50),
        96,
        32,
    )
}
pub fn brand(work: Rect) -> Rect {
    if work.w < 512 {
        return Rect::default();
    }
    Rect::new(work.x + 12, work.bottom() + 5, 108, 38)
}
pub fn task_row(c: Rect, i: usize) -> Rect {
    let pad = crate::theme::spacing::WINDOW_PAD_X;
    Rect::new(
        c.x.saturating_add(pad),
        c.y.saturating_add(TASK_LIST_TOP)
            .saturating_add(TASK_ROW_STEP.saturating_mul(i)),
        c.w.saturating_sub(pad.saturating_mul(2)),
        34,
    )
}

/// First row of the Task Manager's application list below its metric cards.
pub const TASK_LIST_TOP: usize = 134;
/// Vertical pitch between Task Manager rows.
pub const TASK_ROW_STEP: usize = 36;
/// Space reserved at the bottom for the stats line and action buttons.
pub const TASK_FOOTER_H: usize = 60;

/// Number of complete application rows that fit in the Task Manager client
/// above its footer. This is shared by painting, hit testing and scrolling.
pub fn tasks_list_rows(client: Rect) -> usize {
    let top = client.y.saturating_add(TASK_LIST_TOP);
    let bottom = client.bottom().saturating_sub(TASK_FOOTER_H);
    if bottom <= top {
        0
    } else {
        (bottom - top) / TASK_ROW_STEP
    }
}
pub fn task_button(c: Rect, end: bool) -> Rect {
    let pad = crate::theme::spacing::WINDOW_PAD_X;
    let gap = crate::theme::spacing::CONTROL_GAP;
    let w = 100usize;
    Rect::new(
        c.right().saturating_sub(if end {
            w + pad
        } else {
            w * 2 + gap + pad
        }),
        c.bottom().saturating_sub(50),
        w,
        32,
    )
}
pub fn item_rect(work: Rect, i: usize) -> Rect {
    let n = (work.h.saturating_sub(4) / 88).max(1);
    let cell = Rect::new(
        work.x + 12 + (i + 4) / n * 96,
        work.y + 12 + (i + 4) % n * 88,
        84,
        80,
    );
    if cell.intersect(&work) == cell {
        cell
    } else {
        Rect::default()
    }
}

impl Ui {
    pub fn has_overlay(&self) -> bool {
        self.desk.popup.is_some() || self.desk.dialog.is_some() || self.tray_popover
    }
    pub(crate) fn popup_contains(&self, p: Point) -> bool {
        self.desk.popup.is_some_and(|m| contains(m.rect, p))
    }
    pub(crate) fn overlay_target(&self, p: Point) -> Option<Target> {
        let target = |a, r| Some(Target::widget(Control::Action(a), r));
        if self.desk.dialog.is_some() {
            for ok in [false, true] {
                let r = button(dialog(self.work), ok);
                if contains(r, p) {
                    return target(Action::Confirm(ok), r);
                }
            }
            return Some(Target::Popup);
        }
        if let Some(m) = self.desk.popup {
            for i in 0..m.len {
                let r = m.row(i);
                if contains(r, p) {
                    return target(m.actions[i], r);
                }
            }
            return Some(Target::Popup);
        }
        None
    }
    pub(crate) fn hide_popup(&mut self) {
        if let Some(p) = self.desk.popup.take() {
            self.damage(shadow_outer(p.rect));
        }
    }
    pub(crate) fn context_click(&mut self) -> Effect {
        use Action::*;
        if self.desk.dialog.is_some() {
            return Effect::None;
        }
        self.hide_popup();
        self.close_menu();
        self.close_tray_popover();
        let target = hit_test(self, self.cursor);
        let mut actions = [About; 8];
        let len = match target {
            Target::Background if self.cursor.y >= self.work.bottom() as i32 => {
                push(&mut actions, &[Tasks, Settings, Properties, About])
            }
            Target::Background => self.directory_actions(ROOT, &mut actions),
            Target::Widget(w) => match w.control {
                Control::Action(Open(id)) => self.object_actions(id, &mut actions),
                Control::Action(TaskRow(_, id)) => push(
                    &mut actions,
                    &[Switch(id), Close(id), Tasks, Settings, Properties],
                ),
                Control::Task(id) => push(
                    &mut actions,
                    &[Switch(id), Close(id), Tasks, Settings, Properties],
                ),
                Control::Shortcut(kind) => push(&mut actions, &[Launch(kind), Tasks]),
                Control::Files(_, FileControl::Row(i)) if self.desk.folder.is_some() => {
                    let parent = self.desk.folder.unwrap();
                    if let Some(id) = self
                        .files
                        .entry(i)
                        .and_then(|e| self.desk.home.lookup(parent, e.name()))
                    {
                        self.object_actions(id, &mut actions)
                    } else {
                        self.directory_actions(parent, &mut actions)
                    }
                }
                Control::Files(_, _) if self.desk.folder.is_some() => {
                    self.directory_actions(self.desk.folder.unwrap(), &mut actions)
                }
                Control::Start
                | Control::Launcher
                | Control::Tray
                | Control::Clock
                | Control::TraySettings
                | Control::Action(_) => {
                    push(&mut actions, &[Tasks, Settings, Properties, About])
                }
                _ => return Effect::None,
            },
            Target::Window(Hit::Client(id))
                if self.wm.get(id).is_some_and(|w| w.kind == WindowKind::Files)
                    && self.desk.folder.is_some() =>
            {
                self.directory_actions(self.desk.folder.unwrap(), &mut actions)
            }
            Target::Window(Hit::Client(id))
                if self.wm.get(id).is_some_and(|w| w.kind == WindowKind::Tasks) =>
            {
                push(&mut actions, &[Tasks, Settings, Properties, About])
            }
            Target::Window(Hit::Title(id)) => push(&mut actions, &[Switch(id), Close(id), Tasks]),
            _ => return Effect::None,
        };
        let (w, h) = (228.min(self.work.w), 12 + 34 * len);
        let rect = Rect::new(
            (self.cursor.x as usize).min(self.work.right().saturating_sub(w)),
            (self.cursor.y as usize).min(self.work.bottom().saturating_sub(h)),
            w,
            h,
        );
        self.desk.popup = Some(Popup {
            rect,
            actions,
            len,
            index: None,
        });
        self.damage(shadow_outer(rect));
        Effect::None
    }

    pub fn open_folder(&mut self, id: u16) -> Effect {
        if id != ROOT && !self.desk.home.entry(id).is_some_and(|e| e.dir) {
            return Effect::None;
        }
        self.desk.folder = Some(id);
        self.refresh_folder();
        self.open_window(WindowKind::Files)
    }
    pub(crate) fn refresh_folder(&mut self) {
        let Some(id) = self.desk.folder else {
            return;
        };
        self.files.clear();
        let mut path = Line::new();
        path.push_str("Desktop");
        if id != ROOT {
            let mut parents = [ROOT; rustos_home_fs::MAX_OBJECTS];
            let mut n = 0;
            let mut current = id;
            while current != ROOT && n < parents.len() {
                let Some(e) = self.desk.home.entry(current) else {
                    break;
                };
                parents[n] = current;
                n += 1;
                current = e.parent;
            }
            for &k in parents[..n].iter().rev() {
                if let Some(e) = self.desk.home.entry(k) {
                    path.push_str("/");
                    path.push_str(e.name);
                }
            }
            self.files.push("..", 0, true);
        }
        self.files.set_cwd(path.as_str());
        for entry in self.desk.home.children(id) {
            if crate::system::is_internal_home_entry(entry.name) {
                continue;
            }
            self.files.push(entry.name, entry.size as u64, entry.dir);
        }
        if let Some(w) = self.wm.find_kind(WindowKind::Files) {
            self.damage(w.client_rect());
        }
    }
    pub fn navigate_home(&mut self, path: &str) -> bool {
        let Some(parent) = self.desk.folder else {
            return false;
        };
        if path.starts_with('/') {
            return false;
        }
        if path == ".." {
            let id = self.desk.home.entry(parent).map_or(ROOT, |e| e.parent);
            self.open_folder(id);
        } else if let Some(id) = self.desk.home.lookup(parent, path) {
            self.open_item(id);
        }
        true
    }
    pub fn task_selection(&self) -> Option<u32> {
        self.desk
            .selected
            .filter(|&id| self.wm.get(id).is_some_and(|w| w.kind != WindowKind::Tasks))
            .or_else(|| {
                self.wm
                    .tasks()
                    .find(|w| w.kind != WindowKind::Tasks)
                    .map(|w| w.id)
            })
    }
    pub fn refresh_tasks(&mut self) {
        let Some(w) = self.wm.find_kind(WindowKind::Tasks) else {
            return;
        };
        let client = w.client_rect();
        let minimized = w.minimized;
        let rows = tasks_list_rows(client).max(1);
        let total = self
            .wm
            .tasks()
            .filter(|window| window.kind != WindowKind::Tasks)
            .count();
        self.desk.tasks_scroll = self.desk.tasks_scroll.min(total.saturating_sub(rows));
        if !minimized {
            self.damage(client);
        }
    }

    /// Keep the selected Task Manager row inside the visible list. Called
    /// when pointer/keyboard selection changes, not on periodic refreshes, so
    /// manual wheel scrolling is not undone every tick.
    pub fn ensure_task_selection_visible(&mut self) {
        let Some(w) = self.wm.find_kind(WindowKind::Tasks) else {
            return;
        };
        let client = w.client_rect();
        let rows = tasks_list_rows(client).max(1);
        let total = self
            .wm
            .tasks()
            .filter(|window| window.kind != WindowKind::Tasks)
            .count();
        if total == 0 {
            self.desk.tasks_scroll = 0;
            return;
        }
        let selected = self.task_selection();
        let index = self
            .wm
            .tasks()
            .filter(|window| window.kind != WindowKind::Tasks)
            .position(|window| Some(window.id) == selected)
            .unwrap_or(0);
        if index < self.desk.tasks_scroll {
            self.desk.tasks_scroll = index;
        } else if index >= self.desk.tasks_scroll.saturating_add(rows) {
            self.desk.tasks_scroll = index.saturating_add(1).saturating_sub(rows);
        }
        self.desk.tasks_scroll = self.desk.tasks_scroll.min(total.saturating_sub(rows));
    }
    pub(crate) fn perform(&mut self, action: Action) -> Effect {
        use Action::*;
        self.hide_popup();
        self.close_menu();
        match action {
            About => return self.open_window(WindowKind::About),
            Tasks => return self.open_window(WindowKind::Tasks),
            Settings => return self.open_window(WindowKind::Settings),
            Properties => return self.open_window(WindowKind::Properties),
            Restart => {
                self.desk.reboot = true;
                self.quit = true;
                return Effect::Quit;
            }
            Shutdown => {
                self.quit = true;
                return Effect::Quit;
            }
            Launch(kind) => return self.open_window(kind),
            Copy(id) | Cut(id) => {
                self.desk.clipboard.set_item(id, matches!(action, Cut(_)));
                self.damage(self.screen_rect());
            }
            Paste(parent) => {
                let Some((id, cut)) = self.desk.clipboard.item() else {
                    return Effect::None;
                };
                let Some(src) = self.desk.home.entry(id) else {
                    return Effect::None;
                };
                let prompt = !cut && self.desk.home.lookup(parent, src.name).is_some();
                let mut value = Line::new();
                use core::fmt::Write;
                if prompt {
                    let _ = value.write_str("Copy of ");
                }
                let _ = value.write_str(src.name);
                self.desk.dialog = Some(Dialog {
                    action,
                    value,
                    error: Line::new(),
                    replace: true,
                    cancel: false,
                });
                self.damage(self.screen_rect());
                if !prompt {
                    self.commit_dialog(true);
                }
            }
            Edit(id, i) => self.note_click(id, i),
            Open(id) => return self.open_item(id),
            Switch(id) => {
                if let Some(w) = self.wm.get(id) {
                    return self.open_window(w.kind);
                }
            }
            Close(id) => return self.dismiss_window(id, true),
            TaskRow(_, id) => {
                self.desk.selected = Some(id);
                self.ensure_task_selection_visible();
                self.refresh_tasks();
            }
            TaskDo(end) => {
                if let Some(id) = self.task_selection() {
                    return self.perform(if end { Close(id) } else { Switch(id) });
                }
            }
            Confirm(ok) => self.commit_dialog(ok),
            New(_) | Note(_) | Rename(_) | Delete(_) => {
                let mut value = Line::new();
                match action {
                    New(parent) | Note(parent) => {
                        for i in 1..=1000 {
                            value.clear();
                            value.push_str(if matches!(action, Note(_)) {
                                "Note"
                            } else {
                                "New folder"
                            });
                            if i > 1 {
                                value.push_str(" ");
                                value.push_u64(i);
                            }
                            if matches!(action, Note(_)) {
                                value.push_str(".txt");
                            }
                            if self.desk.home.lookup(parent, value.as_str()).is_none() {
                                break;
                            }
                        }
                    }
                    Rename(id) | Delete(id) => {
                        if let Some(e) = self.desk.home.entry(id) {
                            value.push_str(e.name);
                        }
                    }
                    _ => {}
                }
                self.desk.dialog = Some(Dialog {
                    action,
                    value,
                    error: Line::new(),
                    replace: true,
                    cancel: matches!(action, Delete(_)),
                });
                self.damage(self.screen_rect());
            }
        }
        Effect::None
    }
    fn commit_dialog(&mut self, ok: bool) {
        let Some(mut d) = self.desk.dialog.take() else {
            return;
        };
        self.damage(self.screen_rect());
        if !ok {
            return;
        }
        let mut created = None;
        let result = match d.action {
            Action::Paste(parent) => {
                let Some((id, cut)) = self.desk.clipboard.item() else {
                    return;
                };
                if cut {
                    let moved = self.desk.home.move_to(id, parent);
                    if moved.is_ok() {
                        self.desk.clipboard.clear();
                    }
                    moved
                } else {
                    self.desk
                        .home
                        .copy_to(id, parent, d.value.as_str())
                        .map(|_| ())
                }
            }
            Action::Note(parent) => self
                .desk
                .home
                .create(parent, d.value.as_str(), b"")
                .map(|id| created = Some(id)),
            Action::New(parent) => self.desk.home.mkdir(parent, d.value.as_str()).map(|_| ()),
            Action::Rename(id) => self.desk.home.rename(id, d.value.as_str()),
            Action::Delete(id) => self.desk.home.remove(id),
            _ => return,
        };
        if let Err(error) = result {
            use core::fmt::Write;
            d.error.clear();
            let _ = write!(d.error, "{}", error);
            d.replace = true;
            self.desk.dialog = Some(d);
            return;
        }
        if let Action::Delete(id) = d.action {
            self.desk.clipboard.invalidate(id);
            if self.note.id == Some(id) {
                if let Some(w) = self.wm.find_kind(WindowKind::Editor) {
                    self.dismiss_window(w.id, true);
                }
            }
            if self.desk.folder == Some(id) {
                self.desk.folder = Some(ROOT);
            }
        }
        self.desk.dirty = true;
        self.desk.save_after = 0;
        self.refresh_folder();
        if let Some(id) = created {
            self.open_item(id);
        }
    }
    pub(crate) fn workspace_key(&mut self, key: Key, shift: bool, ctrl: bool) -> Option<Effect> {
        if self.tray_popover && key == Key::Escape {
            self.close_tray_popover();
            return Some(Effect::None);
        }
        if let Some(d) = &mut self.desk.dialog {
            match key {
                Key::Escape => self.commit_dialog(false),
                Key::Enter => {
                    let ok = !d.cancel;
                    self.commit_dialog(ok);
                }
                Key::Tab => d.cancel = !d.cancel,
                Key::Char(1) if ctrl => d.replace = true,
                Key::Backspace | Key::Delete | Key::Char(32..=126)
                    if !matches!(d.action, Action::Delete(_))
                        && !(matches!(d.action, Action::Paste(_))
                            && self.desk.clipboard.item().is_some_and(|(_, cut)| cut)) =>
                {
                    d.error.clear();
                    if d.replace {
                        d.value.clear();
                    }
                    if let Key::Char(ch) = key {
                        d.value.push_byte(ch);
                    } else if !d.replace {
                        d.value.pop();
                    }
                    d.replace = false;
                    d.cancel = false;
                }
                _ => {}
            }
            self.damage(dialog(self.work));
            return Some(Effect::None);
        }
        if let Some(m) = &mut self.desk.popup {
            match key {
                Key::Up | Key::Down => {
                    m.index = Some(if key == Key::Down {
                        m.index.map_or(0, |i| (i + 1) % m.len)
                    } else {
                        m.index.map_or(m.len - 1, |i| (i + m.len - 1) % m.len)
                    });
                    let r = m.rect;
                    self.damage(r);
                }
                Key::Enter => {
                    let a = m.actions[m.index.unwrap_or(0)];
                    return Some(self.perform(a));
                }
                _ => self.hide_popup(),
            }
            return Some(Effect::None);
        }
        if !self.menu.open
            && self
                .wm
                .focused_window()
                .is_some_and(|w| w.kind == WindowKind::Files)
        {
            if let Some(parent) = self.desk.folder {
                if ctrl && key == Key::Char(22) {
                    return Some(self.perform(Action::Paste(parent)));
                }
                if let Some(id) = self
                    .files
                    .selected()
                    .and_then(|e| self.desk.home.lookup(parent, e.name()))
                {
                    let a = match key {
                        Key::Char(3) if ctrl => Some(Action::Copy(id)),
                        Key::Char(24) if ctrl => Some(Action::Cut(id)),
                        Key::Delete if !self.files.searching() => Some(Action::Delete(id)),
                        _ => None,
                    };
                    if let Some(a) = a {
                        return Some(self.perform(a));
                    }
                }
            }
        }
        if shift && ctrl {
            match key {
                Key::Escape => return Some(self.perform(Action::Tasks)),
                Key::Char(14 | b'n' | b'N') => {
                    let id = if self
                        .wm
                        .focused_window()
                        .is_some_and(|w| w.kind == WindowKind::Files)
                    {
                        self.desk.folder.unwrap_or(ROOT)
                    } else {
                        ROOT
                    };
                    return Some(self.perform(Action::New(id)));
                }
                _ => {}
            }
        }
        if !self.menu.open
            && self
                .wm
                .focused_window()
                .is_some_and(|w| w.kind == WindowKind::Editor)
            && self.note_key(key, shift, ctrl)
        {
            return Some(Effect::None);
        }
        if !self.menu.open
            && self
                .wm
                .focused_window()
                .is_some_and(|w| w.kind == WindowKind::Tasks)
        {
            match key {
                Key::Enter => return Some(self.perform(Action::TaskDo(false))),
                Key::Delete => return Some(self.perform(Action::TaskDo(true))),
                Key::Up | Key::Down => {
                    let n = self.wm.len().saturating_sub(1);
                    if n > 0 {
                        let rows = || self.wm.tasks().filter(|w| w.kind != WindowKind::Tasks);
                        let i = rows()
                            .position(|w| Some(w.id) == self.task_selection())
                            .unwrap_or(0);
                        self.desk.selected = rows()
                            .nth(if key == Key::Up {
                                (i + n - 1) % n
                            } else {
                                (i + 1) % n
                            })
                            .map(|w| w.id);
                        self.ensure_task_selection_visible();
                        self.refresh_tasks();
                    }
                    return Some(Effect::None);
                }
                _ => {}
            }
        }
        None
    }
}

pub fn new_button(client: Rect) -> Rect {
    let path = crate::layout::file_path_rect(client);
    Rect::new(path.right().saturating_sub(92), path.y, 92, path.h)
}
pub fn path_rect(client: Rect, home: bool) -> Rect {
    let mut r = crate::layout::file_path_rect(client);
    if home {
        r.w = r.w.saturating_sub(100);
    }
    r
}

fn push(target: &mut [Action; 8], items: &[Action]) -> usize {
    target[..items.len()].copy_from_slice(items);
    items.len()
}
impl Ui {
    fn directory_actions(&self, parent: u16, actions: &mut [Action; 8]) -> usize {
        use Action::*;
        if self.desk.clipboard.item().is_some() {
            push(
                actions,
                &[
                    New(parent),
                    Note(parent),
                    Paste(parent),
                    Open(ROOT),
                    Tasks,
                    Settings,
                    Properties,
                    About,
                ],
            )
        } else {
            push(
                actions,
                &[
                    New(parent),
                    Note(parent),
                    Open(ROOT),
                    Tasks,
                    Settings,
                    Properties,
                    About,
                ],
            )
        }
    }
    fn object_actions(&self, id: u16, actions: &mut [Action; 8]) -> usize {
        use Action::*;
        if self.desk.home.entry(id).is_some_and(|e| e.dir) && self.desk.clipboard.item().is_some() {
            push(
                actions,
                &[
                    Open(id),
                    Rename(id),
                    Delete(id),
                    Copy(id),
                    Cut(id),
                    Paste(id),
                ],
            )
        } else {
            push(
                actions,
                &[Open(id), Rename(id), Delete(id), Copy(id), Cut(id)],
            )
        }
    }
}
