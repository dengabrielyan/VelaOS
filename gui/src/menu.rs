//! Start menu state and hit testing.

use rustos_console::Rect;

use crate::apps::{matches_query, FileEntry, FileManager, Line};
use crate::geom::{contains, Point};
use crate::layout;
use crate::wm::WindowKind;

/// The four original pinned Start entries, in clickable tile order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Terminal,
    Files,
    About,
    Shutdown,
}

impl MenuItem {
    /// All items, top to bottom.
    pub const ALL: [MenuItem; 4] = [
        MenuItem::Terminal,
        MenuItem::Files,
        MenuItem::About,
        MenuItem::Shutdown,
    ];

    /// Label drawn in the menu.
    pub const fn label(self) -> &'static str {
        match self {
            MenuItem::Terminal => "Terminal",
            MenuItem::Files => "File Manager",
            MenuItem::About => "About RustOS",
            MenuItem::Shutdown => "Shut down",
        }
    }

    /// Small textual icon (the font is ASCII-only).
    pub const fn icon(self) -> &'static str {
        match self {
            MenuItem::Terminal => ">_",
            MenuItem::Files => "[]",
            MenuItem::About => "i",
            MenuItem::Shutdown => "@",
        }
    }

    /// Window this item opens, if any.
    pub const fn window(self) -> Option<WindowKind> {
        match self {
            MenuItem::Terminal => Some(WindowKind::Terminal),
            MenuItem::Files => Some(WindowKind::Files),
            MenuItem::About => Some(WindowKind::About),
            MenuItem::Shutdown => None,
        }
    }
}

/// One result row in the Start popup (applications first, then files).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartResult {
    App(WindowKind),
    /// Raw index into `FileManager::all_entries()`.
    File(usize),
}

/// Up to three visible result rows under the pinned tiles.
#[derive(Clone, Copy, Debug)]
pub struct SearchResults {
    pub items: [Option<StartResult>; 3],
    pub len: usize,
}

impl SearchResults {
    pub const fn empty() -> Self {
        Self {
            items: [None; 3],
            len: 0,
        }
    }

    pub fn get(&self, index: usize) -> Option<StartResult> {
        if index < self.len {
            self.items[index]
        } else {
            None
        }
    }
}

/// Right-hand launcher sections. Each filter maps only to real applications
/// from `layout::LAUNCHER_APPS`; `Power` has no applications (its real
/// actions are Restart/Shut down in the footer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherCategory {
    All,
    Files,
    Network,
    System,
    Power,
}

impl LauncherCategory {
    pub const ALL: [LauncherCategory; 5] = [
        Self::All,
        Self::Files,
        Self::Network,
        Self::System,
        Self::Power,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Files => 1,
            Self::Network => 2,
            Self::System => 3,
            Self::Power => 4,
        }
    }

    pub const fn label(self) -> &'static str {
        layout::LAUNCHER_CATEGORIES[self.index()]
    }

    pub const fn includes(self, kind: WindowKind) -> bool {
        match self {
            Self::All => true,
            Self::Files => matches!(kind, WindowKind::Files | WindowKind::Exchange),
            Self::Network => matches!(kind, WindowKind::Browser | WindowKind::Exchange),
            Self::System => matches!(
                kind,
                WindowKind::Settings
                    | WindowKind::Devices
                    | WindowKind::Properties
                    | WindowKind::Tasks
            ),
            Self::Power => false,
        }
    }
}

const LAUNCHER_APP_ALIASES: [&[&str]; 8] = [
    &["Files", "File Manager", "Explorer"],
    &["Terminal", "Console", "Shell"],
    &["Browser", "Web", "Internet"],
    &["PC Exchange", "Exchange", "Host files", "Shared PC"],
    &["Settings", "Preferences", "System Settings", "Sound", "Audio"],
    &["Device Registry", "Devices", "Device Manager", "Drivers"],
    &["System Properties", "Properties", "System Info", "Hardware"],
    &["Task Manager", "Tasks", "Processes"],
];

pub fn launcher_app_matches(kind: WindowKind, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    let Some(index) = layout::LAUNCHER_APPS.iter().position(|&app| app == kind) else {
        return false;
    };
    matches_query(kind.title(), query)
        || LAUNCHER_APP_ALIASES[index]
            .iter()
            .any(|alias| matches_query(alias, query))
}

/// Filtered Applications grid for the selected category and empty query.
#[derive(Clone, Copy, Debug)]
pub struct VisibleApps {
    pub items: [Option<WindowKind>; 8],
    pub len: usize,
}

impl VisibleApps {
    pub const fn empty() -> Self {
        Self {
            items: [None; 8],
            len: 0,
        }
    }

    pub fn get(&self, index: usize) -> Option<WindowKind> {
        (index < self.len).then(|| self.items[index]).flatten()
    }
}

/// Action selected by keyboard/pointer in the fullscreen launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartAction {
    App(WindowKind),
    File(usize),
    Category(usize),
    Tasks,
    Restart,
    Shutdown,
}

pub fn quick_app_matches(kind: WindowKind, query: &str) -> bool {
    launcher_app_matches(kind, query)
}

/// Open/closed flag and keyboard selection of the start menu.
#[derive(Clone, Copy, Debug)]
pub struct StartMenu {
    pub open: bool,
    pub selected: usize,
    query: Line,
    category: LauncherCategory,
}

impl Default for StartMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl StartMenu {
    /// Closed menu with the first item selected.
    pub const fn new() -> Self {
        Self {
            open: false,
            selected: 0,
            query: Line::new(),
            category: LauncherCategory::All,
        }
    }

    /// Number of items.
    pub const fn len(&self) -> usize {
        MenuItem::ALL.len()
    }

    /// Open and reset the selection to the first item.
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.category = LauncherCategory::All;
    }

    /// Close.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Toggle, returning the new state.
    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
        } else {
            self.open();
        }
        self.open
    }

    pub fn query(&self) -> &str {
        self.query.as_str()
    }

    pub fn category(&self) -> LauncherCategory {
        self.category
    }

    pub fn select_category(&mut self, index: usize) -> bool {
        let Some(category) = LauncherCategory::ALL.get(index).copied() else {
            return false;
        };
        if self.category == category && self.query().is_empty() {
            return false;
        }
        self.category = category;
        self.query.clear();
        self.selected = 0;
        true
    }

    pub fn visible_apps(&self) -> VisibleApps {
        let mut out = VisibleApps::empty();
        if !self.query().is_empty() {
            return out;
        }
        for kind in layout::LAUNCHER_APPS {
            if self.category.includes(kind) {
                out.items[out.len] = Some(kind);
                out.len += 1;
            }
        }
        out
    }

    pub const fn favorites_len(&self) -> usize {
        layout::FAVORITES.len()
    }

    pub fn result_offset(&self) -> usize {
        self.favorites_len() + self.visible_apps().len
    }

    pub fn category_offset(&self, files: &FileManager) -> usize {
        self.result_offset() + self.search_results(files).len
    }

    pub fn footer_offset(&self, files: &FileManager) -> usize {
        self.category_offset(files) + LauncherCategory::ALL.len()
    }

    pub fn navigation_len(&self, files: &FileManager) -> usize {
        self.footer_offset(files) + layout::LAUNCHER_FOOTER.len()
    }

    pub fn matches_app(&self, item: MenuItem) -> bool {
        matches_query(item.label(), self.query())
            || item
                .window()
                .is_some_and(|kind| matches_query(kind.name(), self.query()))
    }

    pub fn file_results<'a>(
        &'a self,
        files: &'a FileManager,
    ) -> impl Iterator<Item = &'a FileEntry> {
        files
            .all_entries()
            .filter(|entry| entry.name() != ".." && matches_query(entry.name(), self.query()))
            .take(3)
    }

    /// Search matches real launcher applications first, then real files.
    /// An empty query shows the Applications grid instead (no result rows).
    pub fn search_results(&self, files: &FileManager) -> SearchResults {
        let mut results = SearchResults::empty();
        let query = self.query();
        if query.is_empty() {
            return results;
        }
        for kind in layout::LAUNCHER_APPS {
            if results.len == results.items.len() {
                break;
            }
            if launcher_app_matches(kind, query) {
                results.items[results.len] = Some(StartResult::App(kind));
                results.len += 1;
            }
        }
        for (raw_index, entry) in files.all_entries().enumerate() {
            if results.len == results.items.len() {
                break;
            }
            if entry.name() != ".." && matches_query(entry.name(), query) {
                results.items[results.len] = Some(StartResult::File(raw_index));
                results.len += 1;
            }
        }
        results
    }

    pub fn task_match(&self) -> bool {
        let q = self.query();
        !q.is_empty() && (matches_query("Task Manager", q) || matches_query("Tasks", q))
    }
    pub fn edit(&mut self, byte: u8, files: &FileManager) {
        if byte == 8 {
            self.query.pop();
        } else if self.query.len() < 36 {
            self.query.push_byte(byte);
        }
        if !self.query().is_empty() {
            let results = self.search_results(files);
            self.selected = if results.len > 0 {
                self.result_offset()
            } else {
                usize::MAX
            };
        } else {
            self.selected = 0;
        }
    }

    /// Move keyboard focus over the same flat order used by paint/hit-test:
    /// Favorites, filtered Applications, search results, Categories, footer.
    pub fn step(&mut self, forward: bool, files: &FileManager) {
        let count = self.navigation_len(files);
        if count == 0 {
            self.selected = usize::MAX;
            return;
        }
        let mut pos = if self.selected >= count {
            if forward {
                count - 1
            } else {
                0
            }
        } else {
            self.selected
        };
        for _ in 0..count {
            pos = if forward {
                (pos + 1) % count
            } else {
                (pos + count - 1) % count
            };
            self.selected = pos;
            return;
        }
        self.selected = usize::MAX;
    }

    pub fn action_at(&self, index: usize, files: &FileManager) -> Option<StartAction> {
        if index < layout::FAVORITES.len() {
            return Some(StartAction::App(layout::FAVORITES[index]));
        }
        let apps = self.visible_apps();
        let app_offset = layout::FAVORITES.len();
        if index < app_offset + apps.len {
            return apps.get(index - app_offset).map(StartAction::App);
        }
        let results = self.search_results(files);
        let result_offset = self.result_offset();
        if index < result_offset + results.len {
            return results.get(index - result_offset).map(|result| match result {
                StartResult::App(kind) => StartAction::App(kind),
                StartResult::File(raw) => StartAction::File(raw),
            });
        }
        let cat_offset = self.category_offset(files);
        if index < cat_offset + LauncherCategory::ALL.len() {
            return Some(StartAction::Category(index - cat_offset));
        }
        let footer = self.footer_offset(files);
        if index < footer + layout::LAUNCHER_FOOTER.len() {
            return Some(match index - footer {
                0 => StartAction::Tasks,
                1 => StartAction::Restart,
                _ => StartAction::Shutdown,
            });
        }
        None
    }

    pub fn activate_selected(&self, files: &FileManager) -> Option<StartAction> {
        self.action_at(self.selected, files)
    }

    /// Legacy item hit helper: returns a Favorites index.
    pub fn hit(&self, point: Point, work: Rect) -> Option<usize> {
        if !self.open {
            return None;
        }
        (0..layout::FAVORITES.len()).find(|&i| {
            contains(layout::launcher_favorites_rect(work, i), point)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect::new(0, 0, 1280, 768);

    #[test]
    fn selection_wraps() {
        let mut menu = StartMenu::new();
        let files = FileManager::empty();
        assert_eq!(menu.selected, 0);
        menu.step(true, &files);
        assert_eq!(menu.selected, 1);
        let count = menu.navigation_len(&files);
        assert_eq!(count, 4 + 8 + 5 + 3);
        for _ in 0..count - 1 {
            menu.step(true, &files);
        }
        assert_eq!(menu.selected, 0);
        menu.step(false, &files);
        assert_eq!(menu.selected, count - 1);
    }

    #[test]
    fn hit_test_only_when_open() {
        let mut menu = StartMenu::new();
        let item = layout::launcher_favorites_rect(WORK, 1);
        let p = Point::new(item.x as i32 + 5, item.y as i32 + 5);
        assert_eq!(menu.hit(p, WORK), None);
        menu.open();
        assert_eq!(menu.hit(p, WORK), Some(1));
        let outside = Point::new(5, 5);
        assert_eq!(menu.hit(outside, WORK), None);
    }

    #[test]
    fn toggle_returns_new_state() {
        let mut menu = StartMenu::new();
        assert!(menu.toggle());
        assert!(menu.open);
        assert!(!menu.toggle());
        assert!(!menu.open);
    }

    #[test]
    fn categories_filter_only_real_apps_and_search_reaches_apps_and_files() {
        let mut menu = StartMenu::new();
        menu.open();
        assert_eq!(menu.visible_apps().len, 8);
        assert!(menu.select_category(1)); // Files: Files + Exchange
        assert_eq!(menu.category(), LauncherCategory::Files);
        let apps = menu.visible_apps();
        assert_eq!(apps.len, 2);
        assert_eq!(apps.get(0), Some(WindowKind::Files));
        assert_eq!(apps.get(1), Some(WindowKind::Exchange));
        assert!(menu.select_category(4)); // Power: no fake apps
        assert_eq!(menu.visible_apps().len, 0);
        assert!(menu.footer_offset(&FileManager::empty()) > 0);
        assert!(menu.select_category(0));
        for byte in "tasks".bytes() {
            menu.edit(byte, &FileManager::empty());
        }
        let results = menu.search_results(&FileManager::empty());
        assert!(results.len >= 1);
        assert_eq!(results.get(0), Some(StartResult::App(WindowKind::Tasks)));
        assert_eq!(menu.activate_selected(&FileManager::empty()), Some(StartAction::App(WindowKind::Tasks)));
    }
}
