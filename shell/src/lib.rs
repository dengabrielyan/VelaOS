// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-shell` - the reusable shell/console core of RustOS.
//!
//! The crate is `no_std`, has **zero external dependencies** and does not
//! touch hardware: the kernel supplies a [`ConsoleSink`] (framebuffer
//! console, serial, ...) and a [`KeyInput`] (PS/2 keyboard, serial, ...),
//! and the shell drives them.
//!
//! Layers:
//!
//! * [`console`] - the [`ConsoleSink`] / [`KeyInput`] traits the kernel
//!   implements.
//! * [`editor`] - a fixed-capacity line editor with echo, backspace,
//!   Ctrl+C/Ctrl+D, a maximum line length and optional ring-buffer history
//!   driven by the Up/Down arrow escape sequences.
//! * [`parser`] - [`Command`] and [`parse`]: case-insensitive command names,
//!   double-quoted arguments with spaces, detailed [`ParseError`]s.
//! * [`dispatch`] - [`CommandHandler`], [`CommandResult`] and [`Shell`]
//!   with blocking [`Shell::run_once`] / [`Shell::run_forever`] and
//!   non-blocking [`Shell::poll`].
//! * [`format`] - output helpers: aligned `dir` table, `type` text
//!   sanitising, hexdump and prompt.
//! * [`help`] - the help text shared by the kernel and user shells.
//!
//! # Example
//!
//! ```
//! use rustos_shell::{parse, Command};
//!
//! assert_eq!(parse("  RUN \"demo app.exe\" "), Ok(Command::Run { path: "demo app.exe" }));
//! assert_eq!(parse("help").unwrap().name(), "help");
//! assert!(parse("frobnicate").is_err());
//! ```

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod console;
pub mod dispatch;
pub mod editor;
pub mod format;
pub mod help;
pub mod parser;

#[cfg(test)]
mod test_support;

pub use console::{ConsoleSink, KeyInput, SinkWriter};
pub use dispatch::{CommandHandler, CommandResult, DefaultShell, Shell, DEFAULT_PROMPT};
pub use editor::{DefaultLineEditor, Edit, LineEditor, DEFAULT_HISTORY, DEFAULT_MAX_LINE};
pub use format::{
    write_dir_table, write_hexdump, write_prompt, write_text, DirEntry, DIR_NAME_MAX,
};
pub use help::{write_help, HELP_TEXT};
pub use parser::{parse, Command, ParseError};
