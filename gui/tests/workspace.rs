//! Route through the same press/release, overlay and key paths as the kernel.
use rustos_console::Rect;
use rustos_gui::{
    workspace::{self, Action},
    Buttons, Key, MousePacket, Ui, WindowKind,
};
fn packet(ui: &mut Ui, x: usize, y: usize, left: bool, right: bool) {
    ui.handle_mouse(MousePacket {
        dx: x as i32 - ui.cursor.x,
        dy: y as i32 - ui.cursor.y,
        buttons: Buttons {
            left,
            right,
            middle: false,
        },
        wheel: 0,
        overflow: false,
    });
}
fn click(ui: &mut Ui, r: Rect) {
    let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
    packet(ui, x, y, true, false);
    packet(ui, x, y, false, false);
}
fn desktop() -> Ui {
    let mut ui = Ui::new(800, 600);
    for k in WindowKind::ALL {
        let id = ui.wm.find_kind(k).unwrap().id;
        ui.wm.close(id);
    }
    ui
}
fn context(ui: &mut Ui, x: usize, y: usize) {
    packet(ui, x, y, false, true);
    packet(ui, x, y, false, false);
}
fn command(ui: &mut Ui, a: Action) {
    let menu = ui.desk.popup.unwrap();
    let i = menu.actions[..menu.len]
        .iter()
        .position(|&b| b == a)
        .unwrap();
    click(ui, menu.row(i));
}
fn key(ui: &mut Ui, k: Key) {
    ui.handle_key(k, false, false);
}
fn type_text(ui: &mut Ui, s: &str) {
    for ch in s.bytes() {
        key(ui, Key::Char(ch));
    }
}
#[test]
fn clamp_dismiss_capture_and_cancel() {
    let mut u = desktop();
    context(&mut u, 799, 551);
    let r = u.desk.popup.unwrap().rect;
    assert_eq!(u.work.intersect(&r), r);
    let terminal = rustos_gui::layout::shortcut_rect(u.work, WindowKind::Terminal);
    click(&mut u, terminal);
    assert!(!u.has_overlay() && u.wm.is_empty());
    context(&mut u, 200, 205);
    command(&mut u, Action::New(0));
    type_text(&mut u, "cancel");
    click(&mut u, terminal);
    assert!(u.wm.is_empty());
    let ok = workspace::button(workspace::dialog(u.work), true);
    packet(&mut u, ok.x + 5, ok.y + 4, true, false);
    packet(&mut u, 0, 0, false, false);
    assert!(u.desk.dialog.is_some());
    key(&mut u, Key::Escape);
    assert!(!u.desk.dirty && u.desk.home.children(0).next().is_none());
}
#[test]
fn duplicate_and_nonempty_delete_cannot_lose_data() {
    let mut u = desktop();
    let a = u.desk.home.mkdir(0, "docs").unwrap();
    u.desk.home.create(a, "important", b"data").unwrap();
    context(&mut u, 350, 200);
    command(&mut u, Action::New(0));
    type_text(&mut u, "docs");
    key(&mut u, Key::Enter);
    assert!(!u.desk.dialog.unwrap().error.is_empty());
    key(&mut u, Key::Escape);
    context(&mut u, 54, 395);
    command(&mut u, Action::Delete(a));
    let confirm = workspace::button(workspace::dialog(u.work), true);
    click(&mut u, confirm);
    assert!(!u.desk.dialog.unwrap().error.is_empty());
    assert!(u.desk.home.lookup(a, "important").is_some());
}
#[test]
fn task_search_restore_close() {
    let mut u = desktop();
    u.open_window(WindowKind::Terminal);
    u.handle_key(Key::Char(13), false, true);
    key(&mut u, Key::Start);
    type_text(&mut u, "tasks");
    key(&mut u, Key::Enter);
    let c = u.wm.find_kind(WindowKind::Tasks).unwrap().client_rect();
    click(&mut u, workspace::task_button(c, false));
    assert_eq!(u.wm.focused_window().unwrap().kind, WindowKind::Terminal);
    u.handle_key(Key::Escape, true, true);
    click(&mut u, workspace::task_button(c, true));
    assert!(u.wm.find_kind(WindowKind::Terminal).is_none());
    assert!(u.task_selection().is_none());
}
#[test]
fn document_caret_and_selection_keep_file_in_sync() {
    let mut u = desktop();
    context(&mut u, 250, 80);
    command(&mut u, Action::Note(0));
    key(&mut u, Key::Enter);
    let id = u.note.id.unwrap();
    type_text(&mut u, "rust");
    let c = u.wm.find_kind(WindowKind::Editor).unwrap().client_rect();
    let area = rustos_gui::notes::controls(c)[3];
    click(&mut u, Rect::new(area.x + 16, area.y + 4, 1, 1));
    type_text(&mut u, "!");
    assert_eq!(u.desk.home.file(id).unwrap(), b"r!ust");
    u.handle_key(Key::Char(1), false, true);
    type_text(&mut u, "x");
    assert_eq!(u.desk.home.file(id).unwrap(), b"x");
    click(&mut u, rustos_gui::notes::controls(c)[0]);
    assert_eq!(u.desk.home.file(id).unwrap(), b"r!ust");
}
#[test]
fn clipboard_copies_directories_and_moves_children() {
    let mut u = desktop();
    let dir = u.desk.home.mkdir(0, "docs").unwrap();
    let file = u.desk.home.create(dir, "readme.txt", b"written").unwrap();
    context(&mut u, 54, 395);
    command(&mut u, Action::Copy(dir));
    context(&mut u, 250, 200);
    command(&mut u, Action::Paste(0));
    key(&mut u, Key::Enter);
    let copy = u.desk.home.lookup(0, "Copy of docs").unwrap();
    let child = u.desk.home.lookup(copy, "readme.txt").unwrap();
    assert_ne!(child, file);
    u.open_folder(dir);
    u.files.select(1, 5);
    u.handle_key(Key::Char(24), false, true);
    u.open_folder(0);
    u.handle_key(Key::Char(22), false, true);
    assert_eq!(u.desk.home.lookup(0, "readme.txt"), Some(file));
    assert_eq!(u.desk.home.file(child).unwrap(), b"written");
    assert_eq!(u.desk.clipboard.item(), None);
}
#[test]
fn editor_clipboard_survives_switching_documents() {
    let mut u = desktop();
    let a = u.desk.home.create(0, "a", b"hello").unwrap();
    let b = u.desk.home.create(0, "b", b"").unwrap();
    u.open_item(a);
    u.handle_key(Key::Char(1), false, true);
    u.handle_key(Key::Char(3), false, true);
    u.open_item(b);
    u.handle_key(Key::Char(22), false, true);
    assert_eq!(u.desk.home.file(b).unwrap(), b"hello");
}
