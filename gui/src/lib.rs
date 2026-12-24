// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-gui` - the reusable GUI foundation for RustOS.
//!
//! Everything that is not UEFI plumbing lives here so it can be unit tested on
//! the host:
//!
//! * [`input`] - PS/2 mouse packet assembly/decoding and scan-code set 1
//!   keyboard decoding into semantic [`input::Key`] events.
//! * [`wm`] - the window manager: z-order, focus, hit testing, dragging and
//!   clamping, with no drawing.
//! * [`layout`] - deterministic geometry for windows, the panel, the start
//!   button and the start menu.
//! * [`apps`] - the widget state behind the terminal, file manager and about
//!   windows.
//! * [`desktop`] - application shortcuts under the window stack.
//! * [`controls`] - hit testing, hover feedback and mouse capture.
//! * [`ui`] - the event state machine that ties cursor, buttons, keyboard,
//!   menu and window manager together and records dirty rectangles.
//! * [`paint`] - the compositor: draws the scene into a RAM [`Surface`]
//!   clipped to one dirty rectangle at a time.
//! * [`clock`] - BCD/RTC decoding and uptime formatting helpers.
//!
//! The UEFI selftest in `selftest/` owns the hardware side: GOP capture, the
//! RAM backbuffer allocation, `ExitBootServices`, i8042 programming, the TSC
//! clock and the main loop that presents dirty rectangles to VRAM.
//!
//! [`Surface`]: rustos_console::surface::Surface

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod apps;
pub mod browser;
pub mod clock;
pub mod controls;
pub mod desktop;
pub mod exchange;
pub mod notes;
pub mod workspace;
pub use rustos_viewer as viewer;
pub mod geom;
pub mod icons;
pub mod input;
pub mod layout;
pub mod menu;
pub mod paint;
pub mod runtime;
pub mod system;
pub mod theme;
pub mod ui;
pub mod wallpaper;
pub mod wm;
pub mod winapps;

pub use geom::{Point, Size};
pub use input::{Buttons, Key, KeyDecoder, MouseMode, MousePacket, MouseParser};
pub use menu::{MenuItem, StartMenu};
pub use ui::{Effect, Ui};
pub use wm::{Hit, Window, WindowKind, WindowManager};
