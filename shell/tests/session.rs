//! End-to-end host test: a scripted keyboard drives a `Shell` whose handler
//! behaves like the kernel-v3 command table.

use rustos_shell::{
    help::write_help, write_dir_table, write_text, Command, CommandHandler, CommandResult,
    ConsoleSink, DirEntry, KeyInput, Shell,
};

#[derive(Default)]
struct VecSink {
    bytes: Vec<u8>,
    clears: usize,
}

impl VecSink {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

impl ConsoleSink for VecSink {
    fn write_bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    fn clear(&mut self) {
        self.clears += 1;
        self.bytes.clear();
    }
}

struct SliceKeys<'a> {
    keys: &'a [u8],
    pos: usize,
}

impl<'a> SliceKeys<'a> {
    fn new(keys: &'a [u8]) -> Self {
        Self { keys, pos: 0 }
    }
}

impl KeyInput for SliceKeys<'_> {
    fn read_key(&mut self) -> Option<u8> {
        let key = self.keys.get(self.pos).copied();
        if key.is_some() {
            self.pos += 1;
        }
        key
    }
}

#[derive(Default)]
struct DemoHandler {
    seen: Vec<&'static str>,
}

impl CommandHandler for DemoHandler {
    fn execute(&mut self, command: Command<'_>, out: &mut dyn ConsoleSink) -> CommandResult {
        self.seen.push(command.name());
        match command {
            Command::Empty => {}
            Command::Help => write_help(out),
            Command::Dir { path } => {
                out.write_str("dir ");
                out.write_line(path.unwrap_or("."));
                write_dir_table(
                    out,
                    &[DirEntry::dir("EFI"), DirEntry::file("kernel.efi", 393_216)],
                );
            }
            Command::Cd { path } => {
                out.write_str("cd ");
                out.write_line(path);
            }
            Command::Type { path } => {
                out.write_str("type ");
                out.write_line(path);
                write_text(out, b"hello\n\x01\xff");
                out.write_byte(b'\n');
            }
            Command::Run { path } => {
                out.write_str("run ");
                out.write_line(path);
            }
            Command::Mem => out.write_line("mem: 42 frames"),
            Command::Ticks => out.write_line("ticks: 100"),
            Command::Paging => out.write_line("paging: CR3=0x1000"),
            Command::Clear => out.clear(),
            Command::Selftest => out.write_line("selftest: OK"),
            Command::Reboot => return CommandResult::Reboot,
            Command::Shutdown => return CommandResult::Shutdown,
        }
        CommandResult::Continue
    }
}

#[test]
fn scripted_session_end_to_end() {
    let keys = b"help\r\
                 dir\r\
                 dir \"My Dir\"\r\
                 cd \"My Dir\"\r\
                 type a.txt\r\
                 run \"demo app.exe\"\r\
                 mem\r\
                 ticks\r\
                 paging\r\
                 selftest\r\
                 clear\r\
                 reboot\r\
                 shutdown\r";
    let mut shell: Shell<VecSink, SliceKeys<'_>, DemoHandler, 128, 8> = Shell::with_prompt(
        VecSink::default(),
        SliceKeys::new(keys),
        DemoHandler::default(),
        "> ",
    );

    assert_eq!(shell.poll(), Some(CommandResult::Reboot));
    assert_eq!(shell.finished(), Some(CommandResult::Reboot));
    assert_eq!(
        shell.handler().seen,
        [
            "help", "dir", "dir", "cd", "type", "run", "mem", "ticks", "paging", "selftest",
            "clear", "reboot"
        ]
    );
    // "shutdown" was queued but must not run after "reboot".
    assert_eq!(shell.input().pos, keys.len() - "shutdown\r".len());
    assert_eq!(shell.out().clears, 1);
    // `clear` wiped everything typed before it; the reboot line and its
    // echo were written afterwards, and no prompt follows a terminal result.
    assert_eq!(shell.out().text(), "> reboot\r\n");
}

#[test]
fn interactive_editing_and_history() {
    // Type "memx", erase the "x" with backspace, run "mem", then recall it
    // with Up and run it again.
    let keys = b"memx\x08\r\x1b[A\r";
    let mut shell: Shell<VecSink, SliceKeys<'_>, DemoHandler, 128, 8> = Shell::with_prompt(
        VecSink::default(),
        SliceKeys::new(keys),
        DemoHandler::default(),
        "> ",
    );
    assert_eq!(shell.poll(), Some(CommandResult::Continue));
    assert_eq!(shell.handler().seen, ["mem", "mem"]);
    assert_eq!(
        shell.out().text(),
        "> memx\x08 \x08\r\nmem: 42 frames\n> \r> mem\r\nmem: 42 frames\n> "
    );
}

#[test]
fn shutdown_result_stops_the_shell() {
    let keys = b"shutdown\r";
    let mut shell: Shell<VecSink, SliceKeys<'_>, DemoHandler, 128, 8> = Shell::new(
        VecSink::default(),
        SliceKeys::new(keys),
        DemoHandler::default(),
    );
    assert_eq!(shell.run_forever(), CommandResult::Shutdown);
    assert_eq!(shell.handler().seen, ["shutdown"]);
}
