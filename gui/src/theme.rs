//! Colours, design tokens, palettes and accessibility helpers shared by the
//! compositor and the widgets.

use rustos_console::text::Color;

use crate::controls::ControlState;
use crate::system::ThemeMode;

// ---------------------------------------------------------------------------
// Unified design-system tokens
// ---------------------------------------------------------------------------

/// Spacing and window-inset scale (pixels).
pub mod spacing {
    pub const XS: usize = 4;
    pub const SM: usize = 8;
    pub const MD: usize = 12;
    pub const LG: usize = 16;
    pub const XL: usize = 24;
    pub const XXL: usize = 32;

    /// Standard horizontal inner margin for all application windows.
    pub const WINDOW_PAD_X: usize = LG;
    /// Standard vertical inner margin for window sections and cards.
    pub const WINDOW_PAD_Y: usize = MD;
    /// Bottom clearance inside scrollable window clients.
    pub const WINDOW_BOTTOM_PAD: usize = 10;
    /// Standard height of the header block inside system windows.
    pub const WINDOW_HEADER_H: usize = 44;
    /// Standard height of the action footer inside system windows.
    pub const WINDOW_FOOTER_H: usize = 48;
    /// Gap between adjacent sections or rows.
    pub const SECTION_GAP: usize = MD;
    /// Gap between adjacent controls (buttons, steppers, cards).
    pub const CONTROL_GAP: usize = SM;
    /// Inner horizontal padding for list rows and buttons.
    pub const ROW_PAD_X: usize = SM;
    /// Inner vertical padding for buttons and steppers inside rows.
    pub const ROW_PAD_Y: usize = XS;
    /// Minimum interactive hit-target dimension for accessibility.
    pub const MIN_HIT_TARGET: usize = 24;
    /// Preferred interactive hit-target dimension for toolbar/footer controls.
    pub const PREFERRED_HIT_TARGET: usize = 28;
}
/// Corner-radius scale (pixels).
pub mod radius {
    pub const NONE: usize = 0;
    pub const XS: usize = 2;
    pub const SM: usize = 4;
    pub const CONTROL: usize = 6;
    pub const MD: usize = 8;
    pub const WINDOW: usize = 10;
    pub const CARD: usize = 12;
    pub const DIALOG: usize = 16;
}

/// Focus-frame and border thickness tokens (pixels).
pub mod focus {
    /// Focus ring thickness in standard themes.
    pub const RING_WIDTH: usize = 2;
    /// Thicker focus ring in High Contrast mode for unambiguous keyboard focus.
    pub const HIGH_CONTRAST_RING_WIDTH: usize = 3;
    /// Standard border thickness.
    pub const BORDER_WIDTH: usize = 1;
    /// Reinforced border thickness in High Contrast mode.
    pub const HIGH_CONTRAST_BORDER_WIDTH: usize = 2;
}

/// Semantic typography scale backed by baked `rustos-type` faces.
pub mod typography {
    use rustos_type::Face;

    /// Minimum readable font size across all supported desktop resolutions.
    pub const MIN_READABLE_PX: u8 = 12;

    /// Semantic typographic roles shared across shell and application windows.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TypeRole {
        /// Small metadata, timestamps, hints and table column labels (12 px).
        Caption,
        /// Small emphasised labels, section headers and buttons (12 px SemiBold).
        Label,
        /// Primary body text and list rows (14 px).
        Body,
        /// Emphasised body text, window titles and primary controls (14 px SemiBold).
        BodyStrong,
        /// Window headers and prominent metric values (16 px SemiBold).
        Heading,
        /// Dialog titles, splash titles and hero metrics (20 px SemiBold).
        Title,
        /// Fixed-width terminal and editor text (13 px Mono).
        Mono,
    }

    impl TypeRole {
        pub const ALL: [Self; 7] = [
            Self::Caption,
            Self::Label,
            Self::Body,
            Self::BodyStrong,
            Self::Heading,
            Self::Title,
            Self::Mono,
        ];

        pub const fn face(self) -> &'static Face {
            match self {
                Self::Caption => &rustos_type::SANS_12,
                Self::Label => &rustos_type::SANS_SEMIBOLD_12,
                Self::Body => &rustos_type::SANS_14,
                Self::BodyStrong => &rustos_type::SANS_SEMIBOLD_14,
                Self::Heading => &rustos_type::SANS_SEMIBOLD_16,
                Self::Title => &rustos_type::SANS_SEMIBOLD_20,
                Self::Mono => &rustos_type::MONO_13,
            }
        }

        pub const fn px(self) -> u8 {
            self.face().px
        }

        pub const fn line_height(self) -> usize {
            self.face().line_height as usize
        }
    }
}

// ---------------------------------------------------------------------------
// Legacy Tide colour constants (kept public for source compatibility)
// ---------------------------------------------------------------------------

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
pub const WINDOW_RADIUS: usize = radius::WINDOW;
pub const TITLE_H: usize = 34;
pub const BORDER_W: usize = focus::BORDER_WIDTH;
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

// ---------------------------------------------------------------------------
// Semantic theme palette & interactive control states
// ---------------------------------------------------------------------------

/// Visual prominence of an interactive widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlEmphasis {
    /// Transparent at rest (list rows, sidebar items, icon buttons).
    Subtle,
    /// Framed secondary button or stepper.
    Secondary,
    /// Accent-filled primary action button or active toggle.
    Primary,
    /// Destructive action button (Close window, Delete).
    Danger,
}

/// Resolved visual tokens for one interactive widget in a specific state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlStyle {
    pub bg: Option<Color>,
    pub border: Option<Color>,
    pub fg: Color,
    pub focus_ring: Option<Color>,
    pub alpha: u8,
}

/// Complete colour and stroke palette for one [`ThemeMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub mode: ThemeMode,
    pub high_contrast: bool,
    pub border_w: usize,
    pub focus_ring_w: usize,
    pub disabled_alpha: u8,

    // Desktop & shell
    pub desktop_fallback: Color,
    pub panel_bg: Color,
    pub panel_text: Color,
    pub panel_line: Color,
    pub panel_hover: Color,
    pub panel_active: Color,
    pub panel_pressed: Color,
    pub panel_accent: Color,
    pub panel_dim: Color,
    pub popover_bg: Color,
    pub menu_bg: Color,
    pub menu_text: Color,
    pub menu_hover: Color,
    pub menu_border: Color,
    pub search_bg: Color,
    pub search_text: Color,

    // Window chrome & surfaces
    pub window_bg: Color,
    pub window_client: Color,
    pub surface_elevated: Color,
    pub input_bg: Color,
    pub sidebar_bg: Color,
    pub header_bg: Color,
    pub title_active_top: Color,
    pub title_active_bottom: Color,
    pub title_inactive_top: Color,
    pub title_inactive_bottom: Color,
    pub title_text: Color,
    pub caption_fg: Color,
    pub border_active: Color,
    pub border_inactive: Color,
    pub line: Color,

    // Content & semantic accents
    pub text: Color,
    pub dim_text: Color,
    pub accent: Color,
    pub accent_strong: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub accent_light: Color,
    pub on_accent: Color,
    pub danger: Color,
    pub danger_hover: Color,
    pub danger_pressed: Color,
    pub on_danger: Color,
    pub success: Color,
    pub selected_bg: Color,
    pub selected_text: Color,

    // Interactive control states & keyboard focus
    pub control_bg: Color,
    pub control_border: Color,
    pub control_hover_bg: Color,
    pub control_hover_border: Color,
    pub control_hover_selected_bg: Color,
    pub control_pressed_bg: Color,
    pub control_pressed_border: Color,
    pub control_pressed_fg: Color,
    pub control_disabled_bg: Color,
    pub control_disabled_border: Color,
    pub control_disabled_fg: Color,
    pub focus_ring: Color,
    pub focus_fill: Color,

    // Terminal surface
    pub term_bg: Color,
    pub term_title_active: Color,
    pub term_title_inactive: Color,
    pub term_fg: Color,
    pub term_prompt: Color,
    pub term_dim: Color,
    pub term_err: Color,
    pub term_ok: Color,
    pub term_cursor: Color,
    pub term_border_active: Color,
    pub term_border_inactive: Color,
    pub term_line: Color,
    pub term_caption: Color,
}

impl Palette {
    /// Resolve fill, border, text and focus-ring colours for any control state.
    pub const fn control_style(
        &self,
        state: ControlState,
        selected: bool,
        emphasis: ControlEmphasis,
    ) -> ControlStyle {
        if matches!(state, ControlState::Disabled) {
            return match emphasis {
                ControlEmphasis::Subtle => ControlStyle {
                    bg: None,
                    border: None,
                    fg: self.control_disabled_fg,
                    focus_ring: None,
                    alpha: self.disabled_alpha,
                },
                ControlEmphasis::Secondary | ControlEmphasis::Primary | ControlEmphasis::Danger => {
                    ControlStyle {
                        bg: Some(self.control_disabled_bg),
                        border: Some(self.control_disabled_border),
                        fg: self.control_disabled_fg,
                        focus_ring: None,
                        alpha: self.disabled_alpha,
                    }
                }
            };
        }

        match emphasis {
            ControlEmphasis::Subtle => match (state, selected) {
                (ControlState::Idle, false) => ControlStyle {
                    bg: None,
                    border: None,
                    fg: self.text,
                    focus_ring: None,
                    alpha: 255,
                },
                (ControlState::Idle, true) => ControlStyle {
                    bg: Some(self.selected_bg),
                    border: if self.high_contrast {
                        Some(self.border_active)
                    } else {
                        None
                    },
                    fg: self.selected_text,
                    focus_ring: None,
                    alpha: 255,
                },
                (ControlState::Focused, false) => ControlStyle {
                    bg: Some(self.focus_fill),
                    border: Some(self.focus_ring),
                    fg: self.text,
                    focus_ring: Some(self.focus_ring),
                    alpha: 255,
                },
                (ControlState::Focused, true) => ControlStyle {
                    bg: Some(self.selected_bg),
                    border: Some(self.focus_ring),
                    fg: self.selected_text,
                    focus_ring: Some(self.focus_ring),
                    alpha: 255,
                },
                (ControlState::Hover, false) => ControlStyle {
                    bg: Some(self.control_hover_bg),
                    border: Some(self.control_hover_border),
                    fg: self.text,
                    focus_ring: None,
                    alpha: 255,
                },
                (ControlState::Hover, true) => ControlStyle {
                    bg: Some(self.control_hover_selected_bg),
                    border: Some(self.accent_strong),
                    fg: self.selected_text,
                    focus_ring: None,
                    alpha: 255,
                },
                (ControlState::Pressed, _) => ControlStyle {
                    bg: Some(self.control_pressed_bg),
                    border: Some(self.control_pressed_border),
                    fg: self.control_pressed_fg,
                    focus_ring: None,
                    alpha: 255,
                },
                (ControlState::Disabled, _) => unreachable!(),
            },
            ControlEmphasis::Secondary => match state {
                ControlState::Idle => ControlStyle {
                    bg: Some(self.control_bg),
                    border: Some(self.control_border),
                    fg: self.text,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Focused => ControlStyle {
                    bg: Some(self.focus_fill),
                    border: Some(self.focus_ring),
                    fg: self.text,
                    focus_ring: Some(self.focus_ring),
                    alpha: 255,
                },
                ControlState::Hover => ControlStyle {
                    bg: Some(self.control_hover_bg),
                    border: Some(self.control_hover_border),
                    fg: self.text,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Pressed => ControlStyle {
                    bg: Some(self.control_pressed_bg),
                    border: Some(self.control_pressed_border),
                    fg: self.control_pressed_fg,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Disabled => unreachable!(),
            },
            ControlEmphasis::Primary => match state {
                ControlState::Idle => ControlStyle {
                    bg: Some(self.accent_strong),
                    border: if self.high_contrast {
                        Some(self.border_active)
                    } else {
                        None
                    },
                    fg: self.on_accent,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Focused => ControlStyle {
                    bg: Some(self.accent_strong),
                    border: Some(self.focus_ring),
                    fg: self.on_accent,
                    focus_ring: Some(self.focus_ring),
                    alpha: 255,
                },
                ControlState::Hover => ControlStyle {
                    bg: Some(self.accent_hover),
                    border: Some(self.border_active),
                    fg: self.on_accent,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Pressed => ControlStyle {
                    bg: Some(self.accent_pressed),
                    border: Some(self.border_active),
                    fg: self.on_accent,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Disabled => unreachable!(),
            },
            ControlEmphasis::Danger => match state {
                ControlState::Idle => ControlStyle {
                    bg: Some(self.danger),
                    border: if self.high_contrast {
                        Some(self.border_active)
                    } else {
                        None
                    },
                    fg: self.on_danger,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Focused => ControlStyle {
                    bg: Some(self.danger),
                    border: Some(self.focus_ring),
                    fg: self.on_danger,
                    focus_ring: Some(self.focus_ring),
                    alpha: 255,
                },
                ControlState::Hover => ControlStyle {
                    bg: Some(self.danger_hover),
                    border: Some(self.border_active),
                    fg: self.on_danger,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Pressed => ControlStyle {
                    bg: Some(self.danger_pressed),
                    border: Some(self.border_active),
                    fg: self.on_danger,
                    focus_ring: None,
                    alpha: 255,
                },
                ControlState::Disabled => unreachable!(),
            },
        }
    }
}

/// Return the complete verified colour and focus palette for `mode`.
pub const fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => Palette {
            mode: ThemeMode::Dark,
            high_contrast: false,
            border_w: focus::BORDER_WIDTH,
            focus_ring_w: focus::RING_WIDTH,
            disabled_alpha: 255,

            desktop_fallback: PANEL_BG,
            panel_bg: PANEL_BG,
            panel_text: PANEL_TEXT,
            panel_line: PANEL_LINE,
            panel_hover: PANEL_HOVER,
            panel_active: PANEL_ACTIVE,
            panel_pressed: PANEL_PRESSED,
            panel_accent: TRAY_BLUE,
            panel_dim: TRAY_DIM,
            popover_bg: TRAY_POPOVER_BG,
            menu_bg: MENU_BG,
            menu_text: MENU_TEXT,
            menu_hover: MENU_HOVER,
            menu_border: MENU_BORDER,
            search_bg: MENU_SEARCH_BG,
            search_text: MENU_SEARCH_TEXT,

            window_bg: WINDOW_BG,
            window_client: WINDOW_CLIENT,
            surface_elevated: Color::from_hex(0xe3eef1),
            input_bg: Color::from_hex(0xffffff),
            sidebar_bg: FM_SIDEBAR_BG,
            header_bg: FM_HEADER_BG,
            title_active_top: TITLE_ACTIVE_TOP,
            title_active_bottom: TITLE_ACTIVE_BOTTOM,
            title_inactive_top: TITLE_INACTIVE_TOP,
            title_inactive_bottom: TITLE_INACTIVE_BOTTOM,
            title_text: Color::from_hex(0x2e3b55),
            caption_fg: Color::from_hex(0x5f6f8c),
            border_active: BORDER_ACTIVE,
            border_inactive: Color::from_hex(0xcfdcf0),
            line: FM_LINE,

            text: TEXT,
            dim_text: DIM_TEXT,
            accent: ACCENT,
            accent_strong: Color::from_hex(0x156d9c),
            accent_hover: Color::from_hex(0x115b84),
            accent_pressed: Color::from_hex(0x0c4566),
            accent_light: ACCENT_LIGHT,
            on_accent: Color::from_hex(0xffffff),
            danger: Color::from_hex(0xb53d42),
            danger_hover: Color::from_hex(0x9b2c32),
            danger_pressed: Color::from_hex(0x7e1e24),
            on_danger: Color::from_hex(0xffffff),
            success: Color::from_hex(0x157347),
            selected_bg: FM_SELECTED,
            selected_text: Color::from_hex(0x0c4f56),

            control_bg: WINDOW_BG,
            control_border: Color::from_hex(0x9cb4c0),
            control_hover_bg: CONTROL_HOVER,
            control_hover_border: Color::from_hex(0x156d9c),
            control_hover_selected_bg: CONTROL_HOVER_SELECTED,
            control_pressed_bg: CONTROL_PRESSED,
            control_pressed_border: Color::from_hex(0x0c4566),
            control_pressed_fg: Color::from_hex(0x0b2538),
            control_disabled_bg: Color::from_hex(0xe8eef3),
            control_disabled_border: Color::from_hex(0xc5d2dc),
            control_disabled_fg: Color::from_hex(0x526475),
            focus_ring: Color::from_hex(0x0e639c),
            focus_fill: ACCENT_LIGHT,

            term_bg: TERM_BG,
            term_title_active: TERM_TITLE_BG,
            term_title_inactive: TERM_TITLE_INACTIVE,
            term_fg: TERM_FG,
            term_prompt: TERM_PROMPT,
            term_dim: TERM_DIM,
            term_err: TERM_ERR,
            term_ok: TERM_OK,
            term_cursor: TERM_CURSOR,
            term_border_active: TERM_PROMPT,
            term_border_inactive: Color::from_hex(0x363646),
            term_line: Color::from_hex(0x252530),
            term_caption: Color::from_hex(0xaab5ca),
        },
        ThemeMode::Light => Palette {
            mode: ThemeMode::Light,
            high_contrast: false,
            border_w: focus::BORDER_WIDTH,
            focus_ring_w: focus::RING_WIDTH,
            disabled_alpha: 255,

            desktop_fallback: DESKTOP_TOP,
            panel_bg: Color::from_hex(0xeef2f6),
            panel_text: Color::from_hex(0x18212b),
            panel_line: Color::from_hex(0xc7d2dd),
            panel_hover: Color::from_hex(0xdfe8f0),
            panel_active: Color::from_hex(0xd3e6f4),
            panel_pressed: Color::from_hex(0xc0dbed),
            panel_accent: Color::from_hex(0x136796),
            panel_dim: Color::from_hex(0x4a5a6a),
            popover_bg: Color::from_hex(0xf7f9fb),
            menu_bg: Color::from_hex(0xf5f7fa),
            menu_text: Color::from_hex(0x18212b),
            menu_hover: Color::from_hex(0xe2edf6),
            menu_border: Color::from_hex(0xc7d2dd),
            search_bg: Color::from_hex(0xffffff),
            search_text: Color::from_hex(0x4a5a6a),

            window_bg: WINDOW_BG,
            window_client: WINDOW_CLIENT,
            surface_elevated: Color::from_hex(0xe3eef1),
            input_bg: Color::from_hex(0xffffff),
            sidebar_bg: FM_SIDEBAR_BG,
            header_bg: FM_HEADER_BG,
            title_active_top: TITLE_ACTIVE_TOP,
            title_active_bottom: TITLE_ACTIVE_BOTTOM,
            title_inactive_top: TITLE_INACTIVE_TOP,
            title_inactive_bottom: TITLE_INACTIVE_BOTTOM,
            title_text: Color::from_hex(0x2e3b55),
            caption_fg: Color::from_hex(0x5f6f8c),
            border_active: BORDER_ACTIVE,
            border_inactive: Color::from_hex(0xcfdcf0),
            line: FM_LINE,

            text: TEXT,
            dim_text: DIM_TEXT,
            accent: ACCENT,
            accent_strong: Color::from_hex(0x156d9c),
            accent_hover: Color::from_hex(0x115b84),
            accent_pressed: Color::from_hex(0x0c4566),
            accent_light: ACCENT_LIGHT,
            on_accent: Color::from_hex(0xffffff),
            danger: Color::from_hex(0xb53d42),
            danger_hover: Color::from_hex(0x9b2c32),
            danger_pressed: Color::from_hex(0x7e1e24),
            on_danger: Color::from_hex(0xffffff),
            success: Color::from_hex(0x157347),
            selected_bg: FM_SELECTED,
            selected_text: Color::from_hex(0x0c4f56),

            control_bg: Color::from_hex(0xffffff),
            control_border: Color::from_hex(0x8da6b8),
            control_hover_bg: CONTROL_HOVER,
            control_hover_border: Color::from_hex(0x156d9c),
            control_hover_selected_bg: CONTROL_HOVER_SELECTED,
            control_pressed_bg: CONTROL_PRESSED,
            control_pressed_border: Color::from_hex(0x0c4566),
            control_pressed_fg: Color::from_hex(0x0b2538),
            control_disabled_bg: Color::from_hex(0xe8eef3),
            control_disabled_border: Color::from_hex(0xc5d2dc),
            control_disabled_fg: Color::from_hex(0x526475),
            focus_ring: Color::from_hex(0x0e639c),
            focus_fill: ACCENT_LIGHT,

            term_bg: TERM_BG,
            term_title_active: TERM_TITLE_BG,
            term_title_inactive: TERM_TITLE_INACTIVE,
            term_fg: TERM_FG,
            term_prompt: TERM_PROMPT,
            term_dim: TERM_DIM,
            term_err: TERM_ERR,
            term_ok: TERM_OK,
            term_cursor: TERM_CURSOR,
            term_border_active: TERM_PROMPT,
            term_border_inactive: Color::from_hex(0x363646),
            term_line: Color::from_hex(0x252530),
            term_caption: Color::from_hex(0xaab5ca),
        },
        ThemeMode::HighContrast => Palette {
            mode: ThemeMode::HighContrast,
            high_contrast: true,
            border_w: focus::HIGH_CONTRAST_BORDER_WIDTH,
            focus_ring_w: focus::HIGH_CONTRAST_RING_WIDTH,
            disabled_alpha: 255,

            desktop_fallback: Color::from_hex(0x000000),
            panel_bg: Color::from_hex(0x000000),
            panel_text: Color::from_hex(0xffffff),
            panel_line: Color::from_hex(0xffffff),
            panel_hover: Color::from_hex(0x1c2b3a),
            panel_active: Color::from_hex(0x1a1a00),
            panel_pressed: Color::from_hex(0x00e5ff),
            panel_accent: Color::from_hex(0xffff00),
            panel_dim: Color::from_hex(0xd8d8d8),
            popover_bg: Color::from_hex(0x000000),
            menu_bg: Color::from_hex(0x000000),
            menu_text: Color::from_hex(0xffffff),
            menu_hover: Color::from_hex(0x1c2b3a),
            menu_border: Color::from_hex(0xffffff),
            search_bg: Color::from_hex(0x0d0d0d),
            search_text: Color::from_hex(0xd8d8d8),

            window_bg: Color::from_hex(0x000000),
            window_client: Color::from_hex(0x000000),
            surface_elevated: Color::from_hex(0x0d0d0d),
            input_bg: Color::from_hex(0x0d0d0d),
            sidebar_bg: Color::from_hex(0x0d0d0d),
            header_bg: Color::from_hex(0x0d0d0d),
            title_active_top: Color::from_hex(0x000000),
            title_active_bottom: Color::from_hex(0x000000),
            title_inactive_top: Color::from_hex(0x121212),
            title_inactive_bottom: Color::from_hex(0x121212),
            title_text: Color::from_hex(0xffffff),
            caption_fg: Color::from_hex(0xffffff),
            border_active: Color::from_hex(0xffff00),
            border_inactive: Color::from_hex(0xffffff),
            line: Color::from_hex(0xffffff),

            text: Color::from_hex(0xffffff),
            dim_text: Color::from_hex(0xd8d8d8),
            accent: Color::from_hex(0x00e5ff),
            accent_strong: Color::from_hex(0x00e5ff),
            accent_hover: Color::from_hex(0x66f0ff),
            accent_pressed: Color::from_hex(0xffff00),
            accent_light: Color::from_hex(0x1a1a00),
            on_accent: Color::from_hex(0x000000),
            danger: Color::from_hex(0xff7070),
            danger_hover: Color::from_hex(0xff9494),
            danger_pressed: Color::from_hex(0xffb3b3),
            on_danger: Color::from_hex(0x000000),
            success: Color::from_hex(0x5cff8a),
            selected_bg: Color::from_hex(0xffff00),
            selected_text: Color::from_hex(0x000000),

            control_bg: Color::from_hex(0x000000),
            control_border: Color::from_hex(0xffffff),
            control_hover_bg: Color::from_hex(0x1c2b3a),
            control_hover_border: Color::from_hex(0x00e5ff),
            control_hover_selected_bg: Color::from_hex(0x00e5ff),
            control_pressed_bg: Color::from_hex(0x00e5ff),
            control_pressed_border: Color::from_hex(0xffff00),
            control_pressed_fg: Color::from_hex(0x000000),
            control_disabled_bg: Color::from_hex(0x161616),
            control_disabled_border: Color::from_hex(0x888888),
            control_disabled_fg: Color::from_hex(0xb8b8b8),
            focus_ring: Color::from_hex(0xffff00),
            focus_fill: Color::from_hex(0x1a1a00),

            term_bg: Color::from_hex(0x000000),
            term_title_active: Color::from_hex(0x000000),
            term_title_inactive: Color::from_hex(0x121212),
            term_fg: Color::from_hex(0xffffff),
            term_prompt: Color::from_hex(0x00e5ff),
            term_dim: Color::from_hex(0xd8d8d8),
            term_err: Color::from_hex(0xff7070),
            term_ok: Color::from_hex(0x5cff8a),
            term_cursor: Color::from_hex(0xffff00),
            term_border_active: Color::from_hex(0xffff00),
            term_border_inactive: Color::from_hex(0xffffff),
            term_line: Color::from_hex(0xffffff),
            term_caption: Color::from_hex(0xffffff),
        },
    }
}

// ---------------------------------------------------------------------------
// Integer WCAG 2.1 luminance and contrast verification (no_std, no FPU)
// ---------------------------------------------------------------------------

/// WCAG 2.1 AA minimum contrast for UI components and large text (3.00:1).
pub const CONTRAST_AA_UI: u32 = 300;
/// WCAG 2.1 AA minimum contrast for normal text (4.50:1).
pub const CONTRAST_AA_TEXT: u32 = 450;
/// WCAG 2.1 AAA enhanced contrast for normal text (7.00:1).
pub const CONTRAST_AAA_TEXT: u32 = 700;

/// Linearised sRGB channel table scaled by 10_000 (WCAG 2.1 formula).
const SRGB_LINEAR: [u16; 256] = [
        0,     3,     6,     9,    12,    15,    18,    21,    24,    27,    30,    33,    37,    40,    44,    48,
       52,    56,    60,    65,    70,    75,    80,    86,    91,    97,   103,   110,   116,   123,   130,   137,
      144,   152,   160,   168,   176,   185,   194,   203,   212,   222,   232,   242,   252,   262,   273,   284,
      296,   307,   319,   331,   343,   356,   369,   382,   395,   409,   423,   437,   452,   467,   482,   497,
      513,   529,   545,   561,   578,   595,   612,   630,   648,   666,   685,   704,   723,   742,   762,   782,
      802,   823,   844,   865,   887,   908,   931,   953,   976,   999,  1022,  1046,  1070,  1095,  1119,  1144,
     1170,  1195,  1221,  1248,  1274,  1301,  1329,  1356,  1384,  1413,  1441,  1470,  1500,  1529,  1559,  1590,
     1620,  1651,  1683,  1714,  1746,  1779,  1812,  1845,  1878,  1912,  1946,  1981,  2016,  2051,  2086,  2122,
     2159,  2195,  2232,  2270,  2307,  2346,  2384,  2423,  2462,  2502,  2542,  2582,  2623,  2664,  2705,  2747,
     2789,  2831,  2874,  2918,  2961,  3005,  3050,  3095,  3140,  3185,  3231,  3278,  3325,  3372,  3419,  3467,
     3515,  3564,  3613,  3663,  3712,  3763,  3813,  3864,  3916,  3968,  4020,  4072,  4125,  4179,  4233,  4287,
     4342,  4397,  4452,  4508,  4564,  4621,  4678,  4735,  4793,  4851,  4910,  4969,  5029,  5089,  5149,  5210,
     5271,  5333,  5395,  5457,  5520,  5583,  5647,  5711,  5776,  5841,  5906,  5972,  6038,  6105,  6172,  6240,
     6308,  6376,  6445,  6514,  6584,  6654,  6724,  6795,  6867,  6939,  7011,  7084,  7157,  7231,  7305,  7379,
     7454,  7529,  7605,  7682,  7758,  7835,  7913,  7991,  8070,  8148,  8228,  8308,  8388,  8469,  8550,  8632,
     8714,  8796,  8879,  8963,  9047,  9131,  9216,  9301,  9387,  9473,  9560,  9647,  9734,  9823,  9911, 10000,
];

/// Relative luminance scaled by `10_000` (`0` for black, `10_000` for white).
pub const fn relative_luminance_x10000(color: Color) -> u32 {
    let r = SRGB_LINEAR[color.r as usize] as u32;
    let g = SRGB_LINEAR[color.g as usize] as u32;
    let b = SRGB_LINEAR[color.b as usize] as u32;
    (2126 * r + 7152 * g + 722 * b + 5000) / 10_000
}

/// WCAG 2.1 contrast ratio scaled by `100` (`100` = 1.00:1, `2100` = 21.00:1).
pub const fn contrast_ratio_x100(a: Color, b: Color) -> u32 {
    let l1 = relative_luminance_x10000(a);
    let l2 = relative_luminance_x10000(b);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    ((hi + 500) * 100 + (lo + 500) / 2) / (lo + 500)
}

/// True when the colour pair satisfies a minimum contrast ratio (`min_x100`).
pub const fn meets_contrast(fg: Color, bg: Color, min_x100: u32) -> bool {
    contrast_ratio_x100(fg, bg) >= min_x100
}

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

    #[test]
    fn token_scales_are_strictly_ordered_and_readable() {
        assert!(spacing::XS < spacing::SM);
        assert!(spacing::SM < spacing::MD);
        assert!(spacing::MD < spacing::LG);
        assert!(spacing::LG < spacing::XL);
        assert!(spacing::XL < spacing::XXL);
        assert!(spacing::MIN_HIT_TARGET <= spacing::PREFERRED_HIT_TARGET);

        assert!(radius::NONE < radius::XS);
        assert!(radius::XS < radius::SM);
        assert!(radius::SM < radius::CONTROL);
        assert!(radius::CONTROL < radius::MD);
        assert!(radius::MD < radius::WINDOW);
        assert!(radius::WINDOW < radius::CARD);
        assert!(radius::CARD < radius::DIALOG);

        assert!(focus::RING_WIDTH >= 2);
        assert!(focus::HIGH_CONTRAST_RING_WIDTH > focus::RING_WIDTH);
        assert!(focus::HIGH_CONTRAST_BORDER_WIDTH > focus::BORDER_WIDTH);

        for role in typography::TypeRole::ALL {
            assert!(
                role.px() >= typography::MIN_READABLE_PX,
                "{role:?} is smaller than minimum readable size"
            );
            assert!(role.line_height() >= role.px() as usize);
        }
        assert!(typography::TypeRole::Caption.px() < typography::TypeRole::Body.px());
        assert!(typography::TypeRole::Body.px() < typography::TypeRole::Heading.px());
        assert!(typography::TypeRole::Heading.px() < typography::TypeRole::Title.px());
    }

    #[test]
    fn contrast_math_matches_wcag_endpoints_and_symmetry() {
        let black = Color::new(0, 0, 0);
        let white = Color::new(255, 255, 255);
        assert_eq!(relative_luminance_x10000(black), 0);
        assert_eq!(relative_luminance_x10000(white), 10_000);
        assert_eq!(contrast_ratio_x100(black, white), 2100);
        assert_eq!(contrast_ratio_x100(white, black), 2100);
        assert_eq!(contrast_ratio_x100(white, white), 100);
        assert_eq!(contrast_ratio_x100(black, black), 100);
    }

    #[test]
    fn all_themes_meet_wcag_contrast_requirements() {
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::HighContrast] {
            let pal = palette(mode);
            let min_text = if pal.high_contrast {
                CONTRAST_AAA_TEXT
            } else {
                CONTRAST_AA_TEXT
            };
            assert!(
                meets_contrast(pal.panel_text, pal.panel_bg, min_text),
                "{mode:?}: panel text contrast"
            );
            assert!(
                meets_contrast(pal.panel_dim, pal.panel_bg, min_text),
                "{mode:?}: panel dim contrast"
            );
            assert!(
                meets_contrast(pal.panel_accent, pal.panel_bg, min_text),
                "{mode:?}: panel accent contrast"
            );
            assert!(
                meets_contrast(pal.menu_text, pal.menu_bg, min_text),
                "{mode:?}: menu text contrast"
            );
            assert!(
                meets_contrast(pal.text, pal.window_client, min_text),
                "{mode:?}: window text contrast"
            );
            assert!(
                meets_contrast(pal.dim_text, pal.window_client, min_text),
                "{mode:?}: dim text contrast"
            );
            assert!(
                meets_contrast(pal.accent_strong, pal.window_client, min_text),
                "{mode:?}: accent text contrast"
            );
            assert!(
                meets_contrast(pal.on_accent, pal.accent_strong, min_text),
                "{mode:?}: primary button contrast"
            );
            assert!(
                meets_contrast(pal.on_accent, pal.accent_hover, min_text),
                "{mode:?}: primary hover contrast"
            );
            assert!(
                meets_contrast(pal.on_accent, pal.accent_pressed, min_text),
                "{mode:?}: primary pressed contrast"
            );
            assert!(
                meets_contrast(pal.on_danger, pal.danger, min_text),
                "{mode:?}: danger button contrast"
            );
            assert!(
                meets_contrast(pal.selected_text, pal.selected_bg, min_text),
                "{mode:?}: selected text contrast"
            );
            assert!(
                meets_contrast(pal.control_pressed_fg, pal.control_pressed_bg, min_text),
                "{mode:?}: pressed control contrast"
            );
            assert!(
                meets_contrast(pal.control_disabled_fg, pal.control_disabled_bg, min_text),
                "{mode:?}: disabled control contrast"
            );
            assert!(
                meets_contrast(
                    pal.focus_ring,
                    pal.window_client,
                    if pal.high_contrast {
                        CONTRAST_AAA_TEXT
                    } else {
                        CONTRAST_AA_UI
                    }
                ),
                "{mode:?}: focus ring contrast"
            );
            assert!(
                meets_contrast(pal.term_fg, pal.term_bg, min_text),
                "{mode:?}: terminal fg contrast"
            );
            assert!(
                meets_contrast(pal.term_prompt, pal.term_bg, min_text),
                "{mode:?}: terminal prompt contrast"
            );
            assert!(
                meets_contrast(pal.term_err, pal.term_bg, min_text),
                "{mode:?}: terminal error contrast"
            );
            assert!(
                meets_contrast(pal.term_ok, pal.term_bg, min_text),
                "{mode:?}: terminal ok contrast"
            );
        }
    }

    #[test]
    fn control_styles_differentiate_hover_pressed_focused_and_disabled() {
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::HighContrast] {
            let pal = palette(mode);
            let idle = pal.control_style(ControlState::Idle, false, ControlEmphasis::Secondary);
            let hover = pal.control_style(ControlState::Hover, false, ControlEmphasis::Secondary);
            let pressed =
                pal.control_style(ControlState::Pressed, false, ControlEmphasis::Secondary);
            let focused =
                pal.control_style(ControlState::Focused, false, ControlEmphasis::Secondary);
            let disabled =
                pal.control_style(ControlState::Disabled, false, ControlEmphasis::Secondary);

            assert_ne!(idle.bg, hover.bg);
            assert_ne!(hover.bg, pressed.bg);
            assert_ne!(idle.bg, disabled.bg);
            assert!(focused.focus_ring.is_some());
            assert!(idle.focus_ring.is_none());
            assert!(disabled.focus_ring.is_none());
        }
    }
}
