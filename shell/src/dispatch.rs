//! The shell state machine: editor + parser + command handler.
//!
//! [`Shell`] owns a [`ConsoleSink`], a [`KeyInput`], a [`CommandHandler`] and
//! a [`LineEditor`]. The kernel calls [`Shell::poll`] from its main loop, or
//! [`Shell::run_once`] / [`Shell::run_forever`] when it can block.

use core::fmt::Write as _;

use crate::console::{ConsoleSink, KeyInput, SinkWriter};
use crate::editor::{Edit, LineEditor, DEFAULT_HISTORY, DEFAULT_MAX_LINE};
use crate::parser::{parse, Command};

/// The default prompt.
pub const DEFAULT_PROMPT: &str = "rustos> ";

/// What a command wants the shell (and the kernel) to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandResult {
    /// Keep running.
    Continue,
    /// Leave the shell, back to the caller.
    Exit,
    /// Power the machine off.
    Shutdown,
    /// Reset the machine.
    Reboot,
}

impl CommandResult {
    /// Whether this result ends the shell loop.
    pub fn is_terminal(self) -> bool {
        !matches!(self, CommandResult::Continue)
    }
}

/// Executes parsed commands. The kernel implements this over its VFS,
/// console and power management.
pub trait CommandHandler {
    /// Run one command, writing any output to `out`.
    fn execute(&mut self, command: Command<'_>, out: &mut dyn ConsoleSink) -> CommandResult;
}

/// A reusable shell over a console, a key source and a command handler.
pub struct Shell<
    S: ConsoleSink,
    K: KeyInput,
    H: CommandHandler,
    const MAX_LINE: usize = DEFAULT_MAX_LINE,
    const HISTORY: usize = DEFAULT_HISTORY,
> {
    out: S,
    input: K,
    handler: H,
    editor: LineEditor<MAX_LINE, HISTORY>,
    prompt: &'static str,
    /// Bytes of the current line already on screen (for history repaint).
    shown_len: usize,
    prompt_shown: bool,
    finished: Option<CommandResult>,
}

/// A [`Shell`] with the default line length and history size.
pub type DefaultShell<S, K, H> = Shell<S, K, H, DEFAULT_MAX_LINE, DEFAULT_HISTORY>;

impl<
        S: ConsoleSink,
        K: KeyInput,
        H: CommandHandler,
        const MAX_LINE: usize,
        const HISTORY: usize,
    > Shell<S, K, H, MAX_LINE, HISTORY>
{
    /// A shell with [`DEFAULT_PROMPT`].
    pub fn new(out: S, input: K, handler: H) -> Self {
        Self::with_prompt(out, input, handler, DEFAULT_PROMPT)
    }

    /// A shell with a custom prompt.
    pub fn with_prompt(out: S, input: K, handler: H, prompt: &'static str) -> Self {
        Self {
            out,
            input,
            handler,
            editor: LineEditor::new(),
            prompt,
            shown_len: 0,
            prompt_shown: false,
            finished: None,
        }
    }

    /// The output sink.
    pub fn out(&self) -> &S {
        &self.out
    }

    /// The output sink, mutably.
    pub fn out_mut(&mut self) -> &mut S {
        &mut self.out
    }

    /// The key source.
    pub fn input(&self) -> &K {
        &self.input
    }

    /// The key source, mutably.
    pub fn input_mut(&mut self) -> &mut K {
        &mut self.input
    }

    /// The command handler.
    pub fn handler(&self) -> &H {
        &self.handler
    }

    /// The command handler, mutably.
    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }

    /// The line editor.
    pub fn editor(&self) -> &LineEditor<MAX_LINE, HISTORY> {
        &self.editor
    }

    /// The line editor, mutably.
    pub fn editor_mut(&mut self) -> &mut LineEditor<MAX_LINE, HISTORY> {
        &mut self.editor
    }

    /// The prompt.
    pub fn prompt(&self) -> &'static str {
        self.prompt
    }

    /// Change the prompt (used from now on).
    pub fn set_prompt(&mut self, prompt: &'static str) {
        self.prompt = prompt;
    }

    /// The terminal result, once the shell has stopped.
    pub fn finished(&self) -> Option<CommandResult> {
        self.finished
    }

    /// Consume the shell and return its parts.
    pub fn into_parts(self) -> (S, K, H) {
        (self.out, self.input, self.handler)
    }

    /// Write the prompt and reset the on-screen line length.
    pub fn show_prompt(&mut self) {
        self.out.write_bytes(self.prompt.as_bytes());
        self.shown_len = 0;
        self.prompt_shown = true;
    }

    /// Feed one key byte.
    ///
    /// Returns `Some(result)` when a complete line was handled (the result
    /// may still be [`CommandResult::Continue`]), `None` for keys that only
    /// edit the line.
    pub fn feed_key(&mut self, key: u8) -> Option<CommandResult> {
        if let Some(result) = self.finished {
            return Some(result);
        }
        if !self.prompt_shown {
            self.show_prompt();
        }
        match self.editor.feed(key) {
            Edit::Ignored | Edit::Full => None,
            Edit::Echo(byte) => {
                self.out.write_byte(byte);
                self.shown_len += 1;
                None
            }
            Edit::Backspace => {
                self.out.write_bytes(b"\x08 \x08");
                self.shown_len = self.shown_len.saturating_sub(1);
                None
            }
            Edit::Repaint => {
                self.repaint_line();
                None
            }
            Edit::Line => Some(self.finish_line()),
            Edit::Cancel => {
                self.out.write_bytes(b"^C\r\n");
                self.shown_len = 0;
                self.show_prompt();
                None
            }
            Edit::Eof => {
                self.out.write_bytes(b"\r\n");
                self.shown_len = 0;
                self.prompt_shown = false;
                self.finished = Some(CommandResult::Exit);
                Some(CommandResult::Exit)
            }
        }
    }

    /// Non-blocking: consume all keys that are available right now.
    ///
    /// Returns the result of the last line handled, or `None` if no line was
    /// completed. Stops early when a command returns a terminal result.
    pub fn poll(&mut self) -> Option<CommandResult> {
        if let Some(result) = self.finished {
            return Some(result);
        }
        let mut last = None;
        while let Some(key) = self.input.read_key() {
            if let Some(result) = self.feed_key(key) {
                last = Some(result);
                if result.is_terminal() {
                    break;
                }
            }
        }
        last
    }

    /// Blocking: wait for and handle one complete line.
    ///
    /// [`KeyInput::read_key`] returning `None` means "no key yet"; this method
    /// keeps asking (with a spin hint), so it assumes the input eventually
    /// produces a key. Use [`Shell::poll`] when that is not true.
    pub fn run_once(&mut self) -> CommandResult {
        if let Some(result) = self.finished {
            return result;
        }
        loop {
            match self.input.read_key() {
                Some(key) => {
                    if let Some(result) = self.feed_key(key) {
                        return result;
                    }
                }
                None => core::hint::spin_loop(),
            }
        }
    }

    /// Blocking: run lines until one returns a terminal result.
    pub fn run_forever(&mut self) -> CommandResult {
        loop {
            let result = self.run_once();
            if result.is_terminal() {
                return result;
            }
        }
    }

    fn repaint_line(&mut self) {
        let len = self.editor.len();
        self.out.write_byte(b'\r');
        self.out.write_bytes(self.prompt.as_bytes());
        self.out.write_bytes(self.editor.line_bytes());
        if self.shown_len > len {
            // Erase the stale suffix to the right of the new text, then
            // move the caret back. Backspacing first erased the new text.
            for _ in len..self.shown_len {
                self.out.write_byte(b' ');
            }
            for _ in len..self.shown_len {
                self.out.write_byte(8);
            }
        }
        self.shown_len = len;
        self.prompt_shown = true;
    }

    fn finish_line(&mut self) -> CommandResult {
        self.out.write_bytes(b"\r\n");
        self.shown_len = 0;
        let result = {
            let line = self.editor.line();
            match parse(line) {
                Ok(Command::Empty) => CommandResult::Continue,
                Ok(command) => self.handler.execute(command, &mut self.out),
                Err(error) => {
                    let mut writer = SinkWriter::new(&mut self.out);
                    let _ = writeln!(writer, "error: {error}");
                    CommandResult::Continue
                }
            }
        };
        self.editor.commit_line();
        if result.is_terminal() {
            self.prompt_shown = false;
            self.finished = Some(result);
        } else {
            self.show_prompt();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{SliceKeys, VecSink};

    #[derive(Default)]
    struct RecordingHandler {
        seen: Vec<String>,
        result: Option<CommandResult>,
    }

    impl CommandHandler for RecordingHandler {
        fn execute(&mut self, command: Command<'_>, out: &mut dyn ConsoleSink) -> CommandResult {
            self.seen.push(format!("{command:?}"));
            if command == Command::Clear {
                out.clear();
            }
            self.result.unwrap_or(CommandResult::Continue)
        }
    }

    type TestShell<'a> = Shell<VecSink, SliceKeys<'a>, RecordingHandler, 16, 4>;

    fn shell<'a>(keys: &'a [u8]) -> TestShell<'a> {
        Shell::with_prompt(
            VecSink::default(),
            SliceKeys::new(keys),
            RecordingHandler::default(),
            "> ",
        )
    }

    #[test]
    fn line_is_echoed_and_dispatched() {
        let mut shell = shell(b"help\r");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert_eq!(shell.handler().seen, ["Help"]);
        assert_eq!(shell.out().text(), "> help\r\n> ");
    }

    #[test]
    fn default_shell_alias_uses_the_default_limits() {
        let mut shell: DefaultShell<VecSink, SliceKeys<'_>, RecordingHandler> = DefaultShell::new(
            VecSink::default(),
            SliceKeys::new(b"\r"),
            RecordingHandler::default(),
        );
        assert_eq!(shell.editor().capacity(), DEFAULT_MAX_LINE);
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
    }

    #[test]
    fn poll_handles_every_complete_line_in_the_queue() {
        let mut shell = shell(b"mem\rticks\r");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert_eq!(shell.handler().seen, ["Mem", "Ticks"]);
        assert_eq!(shell.out().text(), "> mem\r\n> ticks\r\n> ");
    }

    #[test]
    fn poll_stops_after_a_terminal_result() {
        let mut shell = shell(b"mem\rmem\r");
        shell.handler_mut().result = Some(CommandResult::Reboot);
        assert_eq!(shell.poll(), Some(CommandResult::Reboot));
        assert_eq!(shell.handler().seen, ["Mem"]);
        assert_eq!(shell.out().text(), "> mem\r\n");
        // Finished shells stay finished and do not touch the remaining keys.
        assert_eq!(shell.poll(), Some(CommandResult::Reboot));
        assert_eq!(shell.handler().seen, ["Mem"]);
    }

    #[test]
    fn ctrl_c_discards_the_line() {
        let mut shell = shell(b"abc\x03");
        assert_eq!(shell.poll(), None);
        assert!(shell.handler().seen.is_empty());
        assert_eq!(shell.out().text(), "> abc^C\r\n> ");
    }

    #[test]
    fn ctrl_d_exits() {
        let mut shell = shell(b"\x04");
        assert_eq!(shell.poll(), Some(CommandResult::Exit));
        assert_eq!(shell.finished(), Some(CommandResult::Exit));
        assert_eq!(shell.out().text(), "> \r\n");
    }

    #[test]
    fn empty_lines_are_not_dispatched() {
        let mut shell = shell(b"\r");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert!(shell.handler().seen.is_empty());
        assert_eq!(shell.out().text(), "> \r\n> ");
    }

    #[test]
    fn parse_errors_are_reported_and_not_dispatched() {
        let mut shell = shell(b"bogus\r");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert!(shell.handler().seen.is_empty());
        assert_eq!(
            shell.out().text(),
            "> bogus\r\nerror: unknown command `bogus`\n> "
        );
    }

    #[test]
    fn backspace_is_erased_on_screen() {
        let mut shell = shell(b"memx\x08\r");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert_eq!(shell.handler().seen, ["Mem"]);
        assert_eq!(shell.out().text(), "> memx\x08 \x08\r\n> ");
    }

    #[test]
    fn arbitrary_bytes_do_not_corrupt_the_line() {
        // High bytes are dropped, Ctrl+D on a non-empty line is ignored and
        // the LF of the CRLF pair does not run a second, empty line.
        let mut shell = shell(b"\xff\xfe\x80mem\x04\r\n");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert_eq!(shell.handler().seen, ["Mem"]);
        assert_eq!(shell.out().text(), "> mem\r\n> ");
    }

    #[test]
    fn history_up_repaints_and_dispatches_again() {
        let mut shell = shell(b"mem\r\x1b[A\r");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert_eq!(shell.handler().seen, ["Mem", "Mem"]);
        assert_eq!(shell.out().text(), "> mem\r\n> \r> mem\r\n> ");
    }

    #[test]
    fn history_down_erases_the_longer_recalled_line() {
        // "mem" is remembered, the draft is "x": Up shows "mem", Down
        // restores "x" and must erase the two extra columns.
        let mut shell = shell(b"mem\rx\x1b[A\x1b[B");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert_eq!(shell.handler().seen, ["Mem"]);
        assert_eq!(shell.out().text(), "> mem\r\n> x\r> mem\r> x  \x08\x08");
    }

    #[test]
    fn clear_command_clears_the_sink() {
        let mut shell = shell(b"clear\r");
        assert_eq!(shell.poll(), Some(CommandResult::Continue));
        assert_eq!(shell.handler().seen, ["Clear"]);
        assert_eq!(shell.out().clears, 1);
        assert_eq!(shell.out().text(), "> ");
    }

    #[test]
    fn run_once_handles_one_line_at_a_time() {
        let mut shell = shell(b"mem\rticks\r");
        assert_eq!(shell.run_once(), CommandResult::Continue);
        assert_eq!(shell.handler().seen, ["Mem"]);
        assert_eq!(shell.run_once(), CommandResult::Continue);
        assert_eq!(shell.handler().seen, ["Mem", "Ticks"]);
    }

    #[test]
    fn run_forever_stops_on_ctrl_d() {
        let mut shell = shell(b"mem\r\x04");
        assert_eq!(shell.run_forever(), CommandResult::Exit);
        assert_eq!(shell.handler().seen, ["Mem"]);
    }

    #[test]
    fn run_forever_stops_on_handler_result() {
        let mut shell = shell(b"mem\rmem\r");
        shell.handler_mut().result = Some(CommandResult::Shutdown);
        assert_eq!(shell.run_forever(), CommandResult::Shutdown);
        assert_eq!(shell.handler().seen, ["Mem"]);
    }

    #[test]
    fn prompt_can_be_changed() {
        let mut shell = shell(b"");
        shell.set_prompt("C:\\> ");
        assert_eq!(shell.prompt(), "C:\\> ");
        shell.show_prompt();
        assert_eq!(shell.out().text(), "C:\\> ");
    }

    #[test]
    fn into_parts_returns_the_handler_state() {
        let mut shell = shell(b"mem\r");
        shell.poll();
        let (sink, keys, handler) = shell.into_parts();
        assert_eq!(handler.seen, ["Mem"]);
        assert_eq!(keys.pos, 4);
        assert_eq!(sink.text(), "> mem\r\n> ");
    }

    #[test]
    fn command_result_terminality() {
        assert!(!CommandResult::Continue.is_terminal());
        assert!(CommandResult::Exit.is_terminal());
        assert!(CommandResult::Shutdown.is_terminal());
        assert!(CommandResult::Reboot.is_terminal());
    }
}
