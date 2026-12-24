// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Integration tests for the unified design system, High Contrast theme,
//! control interaction states, consistent window padding and readability
//! across 800x600, 1280x800 and 1920x1080.

use rustos_console::gop::PixelLayout;
use rustos_console::surface::Surface;
use rustos_console::Rect;
use rustos_gui::controls::{control_state, ControlState};
use rustos_gui::layout::{self, STANDARD_RESOLUTIONS};
use rustos_gui::notes;
use rustos_gui::paint::{paint_scene, Painter};
use rustos_gui::system::{
    devices_content, properties_content, properties_footer, settings_content, SettingsPrefs,
    ThemeMode,
};
use rustos_gui::theme::{
    self, contrast_ratio_x100, focus, meets_contrast, palette, radius, spacing,
    typography::{TypeRole, MIN_READABLE_PX},
    ControlEmphasis, CONTRAST_AAA_TEXT, CONTRAST_AA_TEXT, CONTRAST_AA_UI,
};
use rustos_gui::workspace::{task_button, task_row};
use rustos_gui::{Buttons, Key, MousePacket, Point, Ui, WindowKind};

fn make_surface(memory: &mut [u8], w: usize, h: usize) -> Surface<'_> {
    // SAFETY: callers allocate exactly w * h * 4 bytes.
    unsafe { Surface::new(memory, w, h, w * 4, PixelLayout::Bgrx32) }
}

#[test]
fn design_tokens_form_consistent_scales() {
    assert_eq!(spacing::WINDOW_PAD_X, 16);
    assert!(spacing::XS < spacing::SM);
    assert!(spacing::SM < spacing::MD);
    assert!(spacing::MD < spacing::LG);
    assert!(spacing::LG < spacing::XL);
    assert!(spacing::XL < spacing::XXL);
    assert!(spacing::MIN_HIT_TARGET >= 24);
    assert!(spacing::PREFERRED_HIT_TARGET >= spacing::MIN_HIT_TARGET);

    assert!(radius::NONE < radius::XS);
    assert!(radius::XS < radius::SM);
    assert!(radius::SM < radius::CONTROL);
    assert!(radius::CONTROL < radius::MD);
    assert!(radius::MD < radius::WINDOW);
    assert!(radius::WINDOW < radius::CARD);
    assert!(radius::CARD < radius::DIALOG);

    assert!(focus::HIGH_CONTRAST_RING_WIDTH > focus::RING_WIDTH);
    assert!(focus::HIGH_CONTRAST_BORDER_WIDTH > focus::BORDER_WIDTH);

    for role in TypeRole::ALL {
        assert!(
            role.px() >= MIN_READABLE_PX,
            "{role:?} font size {} < {}",
            role.px(),
            MIN_READABLE_PX
        );
        assert!(role.line_height() >= role.px() as usize);
    }
    assert!(TypeRole::Caption.px() <= TypeRole::Body.px());
    assert!(TypeRole::Body.px() < TypeRole::Heading.px());
    assert!(TypeRole::Heading.px() < TypeRole::Title.px());
}

#[test]
fn all_themes_satisfy_wcag_contrast_and_high_contrast_reaches_aaa() {
    for mode in ThemeMode::ALL {
        let p = palette(mode);
        let text_min = if p.high_contrast {
            CONTRAST_AAA_TEXT
        } else {
            CONTRAST_AA_TEXT
        };
        let ui_min = if p.high_contrast {
            CONTRAST_AAA_TEXT
        } else {
            CONTRAST_AA_UI
        };

        let text_pairs = [
            ("window text", p.text, p.window_client),
            ("window dim text", p.dim_text, p.window_client),
            ("title active", p.title_text, p.title_active_top),
            ("panel text", p.panel_text, p.panel_bg),
            ("panel dim", p.panel_dim, p.panel_bg),
            ("menu text", p.menu_text, p.menu_bg),
            ("search text", p.search_text, p.search_bg),
            ("primary button", p.on_accent, p.accent_strong),
            ("primary hover", p.on_accent, p.accent_hover),
            ("primary pressed", p.on_accent, p.accent_pressed),
            ("danger button", p.on_danger, p.danger),
            ("selected row", p.selected_text, p.selected_bg),
            ("disabled control", p.control_disabled_fg, p.control_disabled_bg),
            ("pressed control", p.control_pressed_fg, p.control_pressed_bg),
            ("terminal text", p.term_fg, p.term_bg),
            ("terminal prompt", p.term_prompt, p.term_bg),
            ("terminal error", p.term_err, p.term_bg),
            ("terminal ok", p.term_ok, p.term_bg),
        ];
        for (name, fg, bg) in text_pairs {
            assert!(
                meets_contrast(fg, bg, text_min),
                "{mode:?} {name}: contrast {:.2}:1 < {:.2}:1",
                contrast_ratio_x100(fg, bg) as f32 / 100.0,
                text_min as f32 / 100.0
            );
        }

        assert!(
            meets_contrast(p.focus_ring, p.window_client, ui_min),
            "{mode:?} focus ring contrast below threshold"
        );
        assert!(
            meets_contrast(p.focus_ring, p.focus_fill, ui_min),
            "{mode:?} focus ring on focus fill below threshold"
        );
    }
}

#[test]
fn all_windows_share_identical_horizontal_padding_at_standard_resolutions() {
    let pad = spacing::WINDOW_PAD_X;
    for (width, height) in STANDARD_RESOLUTIONS {
        let mut ui = Ui::new(width, height);
        for kind in [
            WindowKind::Settings,
            WindowKind::Devices,
            WindowKind::Properties,
            WindowKind::About,
            WindowKind::Tasks,
            WindowKind::Editor,
        ] {
            ui.open_window(kind);
            let client = ui
                .wm
                .find_kind(kind)
                .expect("window should open")
                .client_rect();
            assert!(!client.is_empty(), "{kind:?} empty at {width}x{height}");
            match kind {
                WindowKind::Settings => {
                    let content = settings_content(client);
                    assert_eq!(content.x - client.x, pad, "Settings left pad at {width}x{height}");
                    assert_eq!(
                        client.right() - content.right(),
                        pad,
                        "Settings right pad at {width}x{height}"
                    );
                }
                WindowKind::Devices => {
                    let content = devices_content(client);
                    assert_eq!(content.x - client.x, pad, "Devices left pad at {width}x{height}");
                    assert_eq!(
                        client.right() - content.right(),
                        pad,
                        "Devices right pad at {width}x{height}"
                    );
                }
                WindowKind::Properties => {
                    let content = properties_content(client);
                    let footer = properties_footer(client);
                    assert_eq!(
                        content.x - client.x,
                        pad,
                        "Properties left pad at {width}x{height}"
                    );
                    assert_eq!(
                        client.right() - content.right(),
                        pad,
                        "Properties right pad at {width}x{height}"
                    );
                    assert_eq!(
                        footer[0].x - client.x,
                        pad,
                        "Properties footer left pad at {width}x{height}"
                    );
                    let right_pad = client.right() - footer[2].right();
                    assert!(
                        right_pad >= pad && right_pad <= pad + 2,
                        "Properties footer right pad {right_pad} out of range at {width}x{height}"
                    );
                }
                WindowKind::About => {
                    let first = layout::about_value_rect(client, 0);
                    let third = layout::about_value_rect(client, 2);
                    assert_eq!(first.x - client.x, pad, "About left pad at {width}x{height}");
                    assert!(
                        client.right() - third.right() >= pad,
                        "About right pad too small at {width}x{height}"
                    );
                }
                WindowKind::Tasks => {
                    let row = task_row(client, 0);
                    let close = task_button(client, true);
                    assert_eq!(row.x - client.x, pad, "Tasks row left pad at {width}x{height}");
                    assert_eq!(
                        client.right() - row.right(),
                        pad,
                        "Tasks row right pad at {width}x{height}"
                    );
                    assert_eq!(
                        client.right() - close.right(),
                        pad,
                        "Tasks button right pad at {width}x{height}"
                    );
                }
                WindowKind::Editor => {
                    let [undo, _, save, area] = notes::controls(client);
                    assert_eq!(undo.x - client.x, pad, "Editor undo left pad at {width}x{height}");
                    assert_eq!(
                        client.right() - save.right(),
                        pad,
                        "Editor save right pad at {width}x{height}"
                    );
                    assert_eq!(area.x - client.x, pad, "Editor area left pad at {width}x{height}");
                    assert_eq!(
                        client.right() - area.right(),
                        pad,
                        "Editor area right pad at {width}x{height}"
                    );
                }
                _ => {}
            }
        }

        // Tray popover button shares the same 16px horizontal padding token.
        let pop = layout::tray_popover_rect(ui.work);
        let btn = layout::tray_settings_rect(ui.work);
        assert_eq!(btn.x - pop.x, pad, "Tray popover left pad at {width}x{height}");
        assert_eq!(
            pop.right() - btn.right(),
            pad,
            "Tray popover right pad at {width}x{height}"
        );
    }
}

#[test]
fn readability_and_hit_targets_hold_across_800x600_1280x800_and_1920x1080() {
    for (width, height) in STANDARD_RESOLUTIONS {
        let ui = Ui::new(width, height);
        let panel = layout::panel_rect(width, height);
        let start = layout::start_button(ui.work);
        let menu = layout::menu_rect(ui.work, ui.menu.len());
        let search = layout::menu_search_rect(ui.work, ui.menu.len());
        let tray_btn = layout::tray_settings_rect(ui.work);

        assert_eq!(panel.bottom(), height);
        assert_eq!(ui.work.bottom(), panel.y);
        assert!(start.w >= spacing::MIN_HIT_TARGET && start.h >= spacing::MIN_HIT_TARGET);
        assert!(tray_btn.h >= spacing::PREFERRED_HIT_TARGET);
        assert!(search.h >= spacing::PREFERRED_HIT_TARGET);
        assert!(menu.right() <= width && menu.bottom() <= ui.work.bottom());

        for kind in WindowKind::DESKTOP {
            let cell = layout::shortcut_rect(ui.work, kind);
            assert!(cell.w >= 64 && cell.h >= 64);
            assert!(cell.bottom() <= ui.work.bottom());
        }

        let sample_client = Rect::new(0, 0, 520, 380);
        let content = layout::window_content_rect(
            sample_client,
            spacing::WINDOW_HEADER_H,
            spacing::WINDOW_FOOTER_H,
        );
        assert_eq!(content.x, spacing::WINDOW_PAD_X);
        assert_eq!(sample_client.right() - content.right(), spacing::WINDOW_PAD_X);
        assert_eq!(content.y, spacing::WINDOW_HEADER_H);
        assert_eq!(
            sample_client.bottom() - content.bottom(),
            spacing::WINDOW_FOOTER_H
        );
    }
}

#[test]
fn control_states_track_hover_press_focus_disabled_and_visual_output() {
    let mut ui = Ui::new(1280, 800);
    let target = layout::start_hit_rect(ui.work);

    assert_eq!(control_state(&ui, target, true, false), ControlState::Idle);
    assert_eq!(control_state(&ui, target, true, true), ControlState::Focused);
    assert_eq!(
        control_state(&ui, target, false, true),
        ControlState::Disabled
    );

    let center = Point::new(
        (target.x + target.w / 2) as i32,
        (target.y + target.h / 2) as i32,
    );
    ui.handle_mouse(MousePacket {
        dx: center.x - ui.cursor.x,
        dy: center.y - ui.cursor.y,
        ..MousePacket::default()
    });
    assert_eq!(control_state(&ui, target, true, false), ControlState::Hover);

    ui.handle_mouse(MousePacket {
        buttons: Buttons {
            left: true,
            ..Buttons::default()
        },
        ..MousePacket::default()
    });
    assert_eq!(
        control_state(&ui, target, true, false),
        ControlState::Pressed
    );
    assert_eq!(
        control_state(&ui, target, false, true),
        ControlState::Disabled
    );

    // Every theme renders distinct style tokens across states and emphases.
    for mode in ThemeMode::ALL {
        let pal = palette(mode);
        let rect = Rect::new(4, 4, 88, 32);
        for emphasis in [ControlEmphasis::Secondary, ControlEmphasis::Primary] {
            let paint_state = |state: ControlState| {
                let mut mem = vec![0u8; 96 * 40 * 4];
                let mut s = make_surface(&mut mem, 96, 40);
                s.fill(pal.window_client);
                let mut p = Painter::with_theme(&mut s, Rect::new(0, 0, 96, 40), mode);
                let _ = p.control_surface(state, rect, radius::CONTROL, false, emphasis);
                mem
            };
            let idle = paint_state(ControlState::Idle);
            let hover = paint_state(ControlState::Hover);
            let pressed = paint_state(ControlState::Pressed);
            let focused = paint_state(ControlState::Focused);
            let disabled = paint_state(ControlState::Disabled);
            assert_ne!(idle, hover, "{mode:?} {emphasis:?}: idle == hover");
            assert_ne!(hover, pressed, "{mode:?} {emphasis:?}: hover == pressed");
            assert_ne!(idle, focused, "{mode:?} {emphasis:?}: idle == focused");
            assert_ne!(idle, disabled, "{mode:?} {emphasis:?}: idle == disabled");
        }
    }
}

#[test]
fn high_contrast_theme_cycles_and_paints_distinct_scene() {
    let mut prefs = SettingsPrefs::default();
    assert_eq!(prefs.theme, ThemeMode::Dark);
    prefs.theme = ThemeMode::HighContrast;
    assert!(prefs.theme.is_high_contrast());
    assert_eq!(prefs.theme.label(), "High Contrast");

    // Keyboard cycling through Settings activates High Contrast and produces a
    // visibly distinct scene at 800x600.
    let mut ui = Ui::new(800, 600);
    ui.open_window(WindowKind::Settings);
    ui.system.settings_focus = 17;

    let mut dark_mem = vec![0u8; 800 * 600 * 4];
    let mut dark_surface = make_surface(&mut dark_mem, 800, 600);
    paint_scene(&mut dark_surface, Rect::new(0, 0, 800, 600), &ui);

    // Dark -> Light -> HighContrast
    ui.handle_key(Key::Right, false, false);
    assert_eq!(ui.system.prefs.theme, ThemeMode::Light);
    ui.handle_key(Key::Right, false, false);
    assert_eq!(ui.system.prefs.theme, ThemeMode::HighContrast);

    let mut hc_mem = vec![0u8; 800 * 600 * 4];
    let mut hc_surface = make_surface(&mut hc_mem, 800, 600);
    paint_scene(&mut hc_surface, Rect::new(0, 0, 800, 600), &ui);
    let hc_background = hc_surface.read_color(0, 0);
    drop(hc_surface);
    drop(dark_surface);

    assert_ne!(dark_mem, hc_mem, "High Contrast scene must differ from Dark");
    // Top-left wallpaper pixel in High Contrast is pure black for maximum legibility.
    assert_eq!(
        hc_background,
        Some(theme::palette(ThemeMode::HighContrast).desktop_fallback)
    );

    // Reverse cycling returns cleanly through Light -> Dark -> HighContrast.
    ui.handle_key(Key::Left, false, false);
    assert_eq!(ui.system.prefs.theme, ThemeMode::Light);
    ui.handle_key(Key::Left, false, false);
    assert_eq!(ui.system.prefs.theme, ThemeMode::Dark);
    ui.handle_key(Key::Left, false, false);
    assert_eq!(ui.system.prefs.theme, ThemeMode::HighContrast);
}
