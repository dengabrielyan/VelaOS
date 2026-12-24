//! Colours and metrics shared by the compositor and the widgets.

use rustos_console::text::Color;

// Tide palette.
//
// Desktop wallpaper
pub const DESKTOP_TOP: Color = Color::from_hex(0xe6efff);
pub const DESKTOP_BOTTOM: Color = Color::from_hex(0xf8ecf7);
pub const DESKTOP_GRID: Color = Color::from_hex(0xffffff);
pub const DESKTOP_WATERMARK: Color = Color::from_hex(0xffffff);
pub const WALL_BLOB_BLUE: Color = Color::from_hex(0x9cc6ff);
pub const WALL_BLOB_VIOLET: Color = Color::from_hex(0xd3b4ff);
pub const WALL_BLOB_PINK: Color = Color::from_hex(0xffc5d8);
pub const WALL_PETAL_A: Color = Color::from_hex(0x5f93ff);
pub const WALL_PETAL_B: Color = Color::from_hex(0x6fb9ff);
pub const WALL_PETAL_C: Color = Color::from_hex(0xb98dff);
pub const WALL_PETAL_D: Color = Color::from_hex(0xff9fc0);

// Panel / taskbar
pub const PANEL_TOP: Color = Color::from_hex(0x111a24);
pub const PANEL_BG: Color = Color::from_hex(0x0b1118);
pub const PANEL_LINE: Color = Color::from_hex(0x25303c);
pub const PANEL_TEXT: Color = Color::from_hex(0xdbe5ef);
pub const PANEL_HOVER: Color = Color::from_hex(0x141e2a);
pub const PANEL_ACTIVE: Color = Color::from_hex(0x182838);
pub const PANEL_PRESSED: Color = Color::from_hex(0x22364a);
pub const TRAY_POPOVER_BG: Color = Color::from_hex(0x10161f);
pub const TRAY_TEXT: Color = Color::from_hex(0xe6edf5);
pub const TRAY_DIM: Color = Color::from_hex(0x93a4b8);
pub const TRAY_BLUE: Color = Color::from_hex(0x3daee9);
pub const TEXT: Color = Color::from_hex(0x142b40);
pub const DIM_TEXT: Color = Color::from_hex(0x4f6374);
pub const START_BG: Color = Color::from_hex(0x0b1118);
pub const START_TOP: Color = Color::from_hex(0x2b98d1);
pub const START_BOTTOM: Color = Color::from_hex(0x1b6f9f);
pub const START_HOVER: Color = Color::from_hex(0x162331);
pub const ACCENT: Color = Color::from_hex(0x3daee9);
pub const ACCENT_STRONG: Color = Color::from_hex(0x1d8fc7);
pub const ACCENT_LIGHT: Color = Color::from_hex(0xe3f4fc);
pub const CONTROL_HOVER: Color = Color::from_hex(0xd7edf9);
pub const CONTROL_HOVER_SELECTED: Color = Color::from_hex(0xc3e5f7);
pub const CONTROL_PRESSED: Color = Color::from_hex(0x9ed5f0);
pub const CONTROL_EDGE: Color = Color::from_hex(0x7fb6d3);
pub const SUCCESS: Color = Color::from_hex(0x22a06b);

// Windows
pub const WINDOW_BG: Color = Color::from_hex(0xf6f9fc);
pub const WINDOW_CLIENT: Color = Color::from_hex(0xf6f9fc);
pub const SHADOW: Color = Color::from_hex(0x061527);
pub const TITLE_ACTIVE_TOP: Color = Color::from_hex(0xffffff);
pub const TITLE_ACTIVE_BOTTOM: Color = Color::from_hex(0xf0f5f8);
pub const TITLE_INACTIVE_TOP: Color = Color::from_hex(0xf3f6fc);
pub const TITLE_INACTIVE_BOTTOM: Color = Color::from_hex(0xe7edf6);
pub const BORDER_ACTIVE: Color = Color::from_hex(0x90b9bd);
pub const BORDER_INACTIVE: Color = Color::from_hex(0xdce6f5);
pub const CLOSE_BG: Color = Color::from_hex(0xe5484d);
pub const CLOSE_PRESSED: Color = Color::from_hex(0xb31f36);
pub const CLOSE_FG: Color = Color::from_hex(0x5f6f8c);
pub const MAX_BG: Color = Color::from_hex(0xedf3fd);
pub const MAX_FG: Color = Color::from_hex(0x5f6f8c);

// Terminal (dark surface)
pub const TERM_BG: Color = Color::from_hex(0x0b1c2b);
pub const TERM_TITLE_BG: Color = Color::from_hex(0x122d41);
pub const TERM_TITLE_INACTIVE: Color = Color::from_hex(0x191d29);
pub const TERM_FG: Color = Color::from_hex(0xd4dcec);
pub const TERM_PROMPT: Color = Color::from_hex(0x6bdcd8);
pub const TERM_DIM: Color = Color::from_hex(0xa5b3d0);
pub const TERM_ERR: Color = Color::from_hex(0xff8a93);
pub const TERM_OK: Color = Color::from_hex(0x8be9a8);
pub const TERM_KEY: Color = Color::from_hex(0xb6a7ff);
pub const TERM_STR: Color = Color::from_hex(0xffd17d);
pub const TERM_CURSOR: Color = Color::from_hex(0xeaf2ff);
pub const TERM_TAB_BG: Color = Color::from_hex(0x111118);

// File manager (light table)
pub const FM_HEADER: Color = Color::from_hex(0x10636b);
pub const FM_DIR: Color = Color::from_hex(0xd67912);
pub const FM_FILE: Color = Color::from_hex(0x55729a);
pub const FM_SELECTED: Color = Color::from_hex(0xd9f2f0);
pub const FM_SELECTED_TEXT: Color = Color::from_hex(0x10636b);
pub const FM_HEADER_BG: Color = Color::from_hex(0xf6f9fc);
pub const FM_SIDEBAR_BG: Color = Color::from_hex(0xeaf1f5);
pub const FM_SIDEBAR_ACTIVE: Color = Color::from_hex(0xd9f2f0);
pub const FM_LINE: Color = Color::from_hex(0xd6e1e6);

// Start menu (flat dark launcher)
pub const MENU_BG: Color = Color::from_hex(0x0b0f14);
pub const MENU_BORDER: Color = Color::from_hex(0x25303c);
pub const MENU_HEADER: Color = Color::from_hex(0x10161f);
pub const MENU_HOVER: Color = Color::from_hex(0x162331);
pub const MENU_TEXT: Color = Color::from_hex(0xe6edf5);
pub const MENU_ICON: Color = ACCENT;
pub const MENU_SEARCH_BG: Color = Color::from_hex(0x10161f);
pub const MENU_SEARCH_TEXT: Color = Color::from_hex(0x93a4b8);
pub const TILE_BLUE_A: Color = Color::from_hex(0x7ab8ff);
pub const TILE_BLUE_B: Color = Color::from_hex(0x3f6fee);
pub const TILE_TEAL_A: Color = Color::from_hex(0x42d6c8);
pub const TILE_TEAL_B: Color = Color::from_hex(0x1d7a9c);
pub const TILE_VIOLET_A: Color = Color::from_hex(0xa58cff);
pub const TILE_VIOLET_B: Color = Color::from_hex(0x6650d8);
pub const TILE_AMBER_A: Color = Color::from_hex(0xffc36b);
pub const TILE_AMBER_B: Color = Color::from_hex(0xe07862);

// Splash
pub const SPLASH_TOP: Color = Color::from_hex(0xeaf2ff);
pub const SPLASH_BOTTOM: Color = Color::from_hex(0xf9ecf7);
pub const SPLASH_TITLE: Color = Color::from_hex(0x142b40);
pub const SPLASH_SUB: Color = Color::from_hex(0x4f6374);
pub const SPLASH_BAR_BG: Color = Color::from_hex(0xdce6f7);
pub const SPLASH_BAR: Color = ACCENT;
pub const SPLASH_LOGO: Color = ACCENT;
pub const SPLASH_LOGO_TEXT: Color = Color::from_hex(0xffffff);

// Metrics (Lumen)
pub const PANEL_H: usize = 48;
/// Soft-shadow margin painted around windows and menus (also damage margin).
pub const SHADOW_EXTENT: usize = 16;
/// Legacy offset name kept for host/Python helpers; shadow damage now expands
/// by [`SHADOW_EXTENT`] on every side.
pub const SHADOW_OFFSET: usize = SHADOW_EXTENT;
pub const WINDOW_RADIUS: usize = 10;
pub const TITLE_H: usize = 34;
pub const BORDER_W: usize = 1;
pub const CLOSE_W: usize = 28;
pub const CLOSE_H: usize = 22;
pub const ROW_H: usize = 27;
pub const MENU_W: usize = 400;
pub const MENU_H: usize = 340;
pub const MENU_HEADER_H: usize = 34;
pub const MENU_ITEM_H: usize = 58;
pub const START_W: usize = 48;
pub const START_H: usize = 48;
pub const SEARCH_W: usize = 170;
pub const SEARCH_H: usize = 32;
pub const SEARCH_GAP: usize = 6;
pub const TASK_W: usize = 140;
pub const TASK_H: usize = 40;
pub const TASK_GAP: usize = 4;
pub const CURSOR_W: usize = 12;
pub const CURSOR_H: usize = 19;

/// Product version shown in the splash, about window and panel.
pub const VERSION: &str = "0.4.0";

/// Linear interpolation between two colours (`t` in 0..=255).
pub fn lerp(a: Color, b: Color, t: u32) -> Color {
    let t = t.min(255);
    let mix = |x: u8, y: u8| -> u8 {
        let x = x as u32;
        let y = y as u32;
        ((x * (255 - t) + y * t) / 255) as u8
    };
    Color::new(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lerp_endpoints_and_middle() {
        let a = Color::new(0, 0, 0);
        let b = Color::new(255, 128, 64);
        assert_eq!(lerp(a, b, 0), a);
        assert_eq!(lerp(a, b, 255), b);
        let mid = lerp(a, b, 128);
        assert!(mid.r > 120 && mid.r < 135);
        assert!(mid.g > 60 && mid.g < 70);
    }

    #[test]
    fn lerp_clamps_t() {
        let a = Color::new(10, 20, 30);
        let b = Color::new(200, 100, 50);
        assert_eq!(lerp(a, b, 999), b);
    }
}
