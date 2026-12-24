//! The persistent serial shell: pure line-editing and command parsing.
//!
//! Nothing in this module touches hardware, so the host unit tests exercise
//! exactly the state machine the kernel uses. The kernel side (`kernel.rs`)
//! feeds COM1 bytes into [`LineEditor`], echoes what [`Edit`] reports and
//! dispatches the parsed [`Command`].

/// Longest accepted input line (bytes, excluding the terminator).
pub const MAX_LINE: usize = 128;

/// The shell prompt.
pub const PROMPT: &str = "rustos> ";

/// What a byte did to the line editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Consumed with no visible effect (e.g. the LF of a CRLF pair).
    Ignored,
    /// A printable byte was appended; echo it.
    Echo(u8),
    /// A character was removed; erase it on screen.
    Backspace,
    /// The buffer is full; the printable byte was dropped.
    Full,
    /// Enter: one complete line is ready in [`LineEditor::line`].
    Line,
}

/// A fixed-capacity line editor with basic editing (echo, backspace, Enter).
pub struct LineEditor {
    buffer: [u8; MAX_LINE],
    len: usize,
    /// Set after Enter so the LF of a CRLF pair (or CR of an LFCR pair) is
    /// not treated as a second, empty line.
    swallow_newline: bool,
}

impl LineEditor {
    /// An empty editor.
    pub const fn new() -> Self {
        Self { buffer: [0; MAX_LINE], len: 0, swallow_newline: false }
    }

    /// Feed one received byte.
    pub fn feed(&mut self, byte: u8) -> Edit {
        if self.swallow_newline {
            self.swallow_newline = false;
            if byte == b'\r' || byte == b'\n' {
                return Edit::Ignored;
            }
        }
        match byte {
            b'\r' | b'\n' => {
                self.swallow_newline = true;
                Edit::Line
            }
            // DEL (typical serial backspace) and BS.
            0x7f | 0x08 => {
                if self.len == 0 {
                    Edit::Ignored
                } else {
                    self.len -= 1;
                    Edit::Backspace
                }
            }
            // Printable ASCII only; control bytes are ignored.
            0x20..=0x7e => {
                if self.len == MAX_LINE {
                    Edit::Full
                } else {
                    self.buffer[self.len] = byte;
                    self.len += 1;
                    Edit::Echo(byte)
                }
            }
            _ => Edit::Ignored,
        }
    }

    /// The current line (always valid UTF-8: only ASCII is accepted).
    pub fn line(&self) -> &str {
        core::str::from_utf8(&self.buffer[..self.len]).unwrap_or("")
    }

    /// Drop the current line (call after handling an [`Edit::Line`]).
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Current line length in bytes.
    #[allow(dead_code)] // used by the host tests
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the current line is empty.
    #[allow(dead_code)] // used by the host tests
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for LineEditor {
    fn default() -> Self {
        Self::new()
    }
}

/// A parsed shell command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Nothing but whitespace was entered.
    Empty,
    Help,
    Ticks,
    Mem,
    Paging,
    Clear,
    Reboot,
    Shutdown,
    Selftest,
    /// Unrecognized command; the shell prints help.
    Unknown,
}

/// Parse one line into a [`Command`]. The first whitespace-separated token is
/// the command, compared ASCII case-insensitively; extra arguments are
/// ignored.
pub fn parse(line: &str) -> Command {
    let line = line.trim();
    if line.is_empty() {
        return Command::Empty;
    }
    let token = line.split_ascii_whitespace().next().unwrap_or("");
    if token.eq_ignore_ascii_case("help") {
        Command::Help
    } else if token.eq_ignore_ascii_case("ticks") {
        Command::Ticks
    } else if token.eq_ignore_ascii_case("mem") {
        Command::Mem
    } else if token.eq_ignore_ascii_case("paging") {
        Command::Paging
    } else if token.eq_ignore_ascii_case("clear") {
        Command::Clear
    } else if token.eq_ignore_ascii_case("reboot") {
        Command::Reboot
    } else if token.eq_ignore_ascii_case("shutdown") {
        Command::Shutdown
    } else if token.eq_ignore_ascii_case("selftest") {
        Command::Selftest
    } else {
        Command::Unknown
    }
}

/// Help text (also printed for an unknown command).
pub const HELP_TEXT: &str = "\
commands:
  help      show this text
  ticks     PIT tick count since IRQ0 was unmasked
  mem       frame allocator and heap statistics
  paging    CR3/PML4 info and a fresh mapping test
  clear     clear the screen
  reboot    reset the machine
  shutdown  ACPI S5 power off
  selftest  run the deterministic checks and power off";
