//! Keyboard and pointer interactions with the same widget state as kernel-v3.
use rustos_gui::{Buttons, Effect, Key, KeyDecoder, MousePacket, Point, Ui, WindowKind, layout};

fn type_text(ui: &mut Ui, text: &str) {
    for byte in text.bytes() {
        ui.handle_key(Key::Char(byte), false, false);
    }
}

fn click(ui: &mut Ui, rect: rustos_console::Rect) -> Effect {
    let target = Point::new((rect.x + rect.w / 2) as i32, (rect.y + rect.h / 2) as i32);
    ui.handle_mouse(MousePacket {
        dx: target.x - ui.cursor.x,
        dy: target.y - ui.cursor.y,
        buttons: Buttons { left: true, ..Buttons::default() },
        ..MousePacket::default()
    });
    ui.handle_mouse(MousePacket::default())
}

#[test]
fn keyboard_only_boot_can_launch_an_app_and_ignore_an_empty_search() {
    let mut ui = Ui::new(800, 600);
    for kind in WindowKind::ALL {
        ui.wm.close(ui.wm.find_kind(kind).unwrap().id);
    }
    let mut keyboard = KeyDecoder::new();
    assert_eq!(keyboard.feed(0x3b), Some(Key::Start));
    assert_eq!(keyboard.feed(0xe0), None);
    assert_eq!(keyboard.feed(0x5b), Some(Key::Start));
    type_text(&mut ui, "zzzzz");
    assert_eq!(ui.handle_key(Key::Enter, false, false), Effect::None);
    assert!(ui.menu.open && !ui.quit && ui.wm.is_empty());
    ui.handle_key(Key::Escape, false, false);
    type_text(&mut ui, "fiLes");
    assert_eq!(ui.handle_key(Key::Enter, false, false), Effect::WindowOpened(WindowKind::Files));
}

#[test]
fn launcher_click_resolves_actual_entry_even_when_files_is_filtered() {
    let mut ui = Ui::new(1024, 768);
    ui.open_window(WindowKind::Files);
    type_text(&mut ui, "demo");
    assert_eq!(ui.files.len(), 2);
    ui.handle_key(Key::Start, false, false);
    let search = layout::menu_search_rect(ui.work, 4);
    assert_eq!(click(&mut ui, search), Effect::None);
    assert!(ui.menu.open);
    type_text(&mut ui, "TXT");
    let result = layout::menu_rec_row_rect(ui.work, 0, 4);
    assert_eq!(click(&mut ui, result), Effect::FileOpen);
    assert_eq!(ui.files.selected().unwrap().name(), "readme.txt");
    assert!(!ui.files.searching());
    assert!(!ui.menu.open);
}

#[test]
fn long_names_do_not_alias_and_empty_space_does_not_select_last_entry() {
    let mut ui = Ui::new(1920, 1080);
    ui.open_window(WindowKind::Files);
    let client = ui.wm.focused_window().unwrap().client_rect();
    ui.files.clear();
    let prefix = "a".repeat(246);
    for suffix in ["First.txt", "Other.txt"] {
        assert!(ui.files.push(&format!("{prefix}{suffix}"), 10, false));
    }
    assert!(!ui.files.push(&"x".repeat(256), 10, false));
    click(&mut ui, layout::file_row_rect(client, 4));
    assert_eq!(ui.files.selected_index(), 0);
    click(&mut ui, layout::file_search_rect(client));
    type_text(&mut ui, "othe");
    assert_eq!(ui.files.len(), 1);
    assert_eq!(ui.files.selected().unwrap().name(), format!("{prefix}Other.txt"));
    ui.handle_key(Key::Escape, false, false);
    assert_eq!(ui.files.len(), 2);
    assert_eq!(click(&mut ui, layout::file_up_rect(client)), Effect::Navigate(".."));
    assert_eq!(click(&mut ui, layout::file_place_rect(client, 2)), Effect::Navigate("/EFI/RustOS"));
}

fn click_point(ui: &mut Ui, x: usize, y: usize) -> Effect {
    let target = Point::new(x as i32, y as i32);
    ui.handle_mouse(MousePacket {
        dx: target.x - ui.cursor.x,
        dy: target.y - ui.cursor.y,
        buttons: Buttons {
            left: true,
            ..Buttons::default()
        },
        ..MousePacket::default()
    });
    ui.handle_mouse(MousePacket::default())
}

#[test]
fn flat_panel_start_corner_tray_popover_and_labeled_tasks() {
    for (w, h) in [(800usize, 600usize), (1280, 800), (1920, 1080)] {
        let mut ui = Ui::new(w, h);
        for kind in WindowKind::ALL {
            let id = ui.wm.find_kind(kind).unwrap().id;
            ui.wm.close(id);
        }
        let panel = layout::panel_rect(w, h);
        assert_eq!(panel.y + panel.h, h, "{w}x{h} panel is flush to bottom");
        let start = layout::start_button(ui.work);
        assert_eq!((start.x, start.y, start.w, start.h), (0, h - 48, 48, 48));
        assert_eq!(layout::start_hit_rect(ui.work).bottom(), h);
        // Exact screen-bottom-left pixel, not a centered capsule or padded
        // visual button: hover, press and release all use the same control.
        let target = Point::new(0, h as i32 - 1);
        ui.handle_mouse(MousePacket {
            dx: target.x - ui.cursor.x,
            dy: target.y - ui.cursor.y,
            ..MousePacket::default()
        });
        assert_eq!(ui.hover_rect(), Some(start));
        ui.handle_mouse(MousePacket {
            buttons: Buttons {
                left: true,
                ..Buttons::default()
            },
            ..MousePacket::default()
        });
        assert_eq!(ui.pressed_rect(), Some(start));
        assert_eq!(ui.handle_mouse(MousePacket::default()), Effect::MenuOpened);
        assert!(ui.menu.open);
        assert_eq!(layout::menu_rect(ui.work, 4), ui.work);
        // Second click at the bottom-left corner closes the fullscreen menu.
        assert_eq!(click_point(&mut ui, 0, h - 1), Effect::MenuClosed);
        assert!(!ui.menu.open);

        // Pinned apps are real launchers, not decorative buttons.
        let pinned = layout::pinned_app_rect(ui.work, 0);
        assert!(!pinned.is_empty());
        assert!(click_point(&mut ui, pinned.x as usize + 8, pinned.y as usize + 8)
            != Effect::None);
        assert!(ui.wm.find_kind(WindowKind::Files).is_some());
        ui.open_window(WindowKind::Terminal);
        let count = ui.wm.len();
        let first_task = layout::task_button_rect(ui.work, 0, count);
        assert!(!first_task.is_empty());
        assert!(first_task.x >= pinned.right());
        assert!(first_task.w >= 48);
        let _ = click_point(&mut ui, first_task.x as usize + 8, first_task.y as usize + 8);
        assert_eq!(
            ui.wm.focused_window().map(|window| window.kind),
            Some(WindowKind::Files)
        );

        // Tray popover opens from the real network/sound area, closes by a
        // second tray click or outside click, and never blocks the panel.
        let network = layout::tray_network_rect(ui.work);
        let sound = layout::tray_sound_rect(ui.work);
        let clock = layout::clock_rect(ui.work);
        assert!(!network.is_empty() && !sound.is_empty() && !clock.is_empty());
        let _ = click_point(&mut ui, network.x as usize + 8, network.y as usize + 8);
        assert!(ui.tray_popover);
        let _ = click_point(&mut ui, clock.x as usize + 8, clock.y as usize + 8);
        assert!(!ui.tray_popover);
        let _ = click_point(&mut ui, sound.x as usize + 8, sound.y as usize + 8);
        assert!(ui.tray_popover);
        let _ = click_point(&mut ui, 4, 4);
        assert!(!ui.tray_popover);

        // Context menu on the panel reuses the workspace popup with real
        // shell actions, and task right-click exposes window actions.
        let empty_panel_x = layout::start_button(ui.work).right() as usize + 2;
        let y = h - 1;
        ui.handle_mouse(MousePacket {
            dx: empty_panel_x as i32 - ui.cursor.x,
            dy: y as i32 - ui.cursor.y,
            buttons: Buttons {
                right: true,
                ..Buttons::default()
            },
            ..MousePacket::default()
        });
        let popup = ui.desk.popup.expect("panel context menu");
        let actions = &popup.actions[..popup.len];
        assert!(actions.contains(&rustos_gui::workspace::Action::Tasks));
        assert!(actions.contains(&rustos_gui::workspace::Action::Settings));
        assert!(actions.contains(&rustos_gui::workspace::Action::Properties));
        assert!(actions.contains(&rustos_gui::workspace::Action::About));
        ui.handle_mouse(MousePacket::default());
        let _ = click_point(&mut ui, 4, 4);
        ui.tray_popover = false;
    }
}

#[test]
fn launcher_categories_are_honest_and_search_enter_opens_first_result() {
    let mut ui = Ui::new(1280, 800);
    for kind in WindowKind::ALL {
        let id = ui.wm.find_kind(kind).unwrap().id;
        ui.wm.close(id);
    }
    ui.handle_key(Key::Start, false, false);
    assert!(ui.menu.open);
    let files_category = layout::launcher_category_rect(ui.work, 1);
    let _ = click_point(
        &mut ui,
        files_category.x as usize + 12,
        files_category.y as usize + 8,
    );
    assert_eq!(ui.menu.category().label(), "Files");
    let apps = ui.menu.visible_apps();
    assert_eq!(apps.len, 2);
    assert_eq!(apps.get(0), Some(WindowKind::Files));
    assert_eq!(apps.get(1), Some(WindowKind::Exchange));
    // Power section lists no fake applications; real power actions are in
    // the footer and remain available.
    let power = layout::launcher_category_rect(ui.work, 4);
    let _ = click_point(&mut ui, power.x as usize + 12, power.y as usize + 8);
    assert_eq!(ui.menu.category().label(), "Power");
    assert_eq!(ui.menu.visible_apps().len, 0);
    assert!(!layout::launcher_footer_rect(ui.work, 2).is_empty());
    // Enter on a nonempty query activates the first matching real app.
    for byte in "tasks".bytes() {
        ui.handle_key(Key::Char(byte), false, false);
    }
    assert_eq!(ui.handle_key(Key::Enter, false, false), Effect::WindowOpened(WindowKind::Tasks));
    assert!(!ui.menu.open);
}
