# rustos-shell

The reusable shell/console core of RustOS: a line editor, a command parser, a
dispatcher and small output formatters. It is `no_std`, has **zero external
dependencies**, contains no `unsafe` code and does not touch hardware - the
kernel supplies the console and the keyboard through two traits.

Stable Rust 1.98.1. Host-tested; the UEFI target is only type-checked (this
crate is a library, not an application).

## Layout

| File | Contents |
|---|---|
| `src/console.rs` | `ConsoleSink`, `KeyInput`, `SinkWriter` (`core::fmt::Write` adapter) |
| `src/editor.rs` | `LineEditor<MAX, HISTORY>`, `Edit` |
| `src/parser.rs` | `Command`, `ParseError`, `parse()` |
| `src/dispatch.rs` | `CommandHandler`, `CommandResult`, `Shell<S, K, H, MAX, HISTORY>` |
| `src/format.rs` | `DirEntry`, `write_dir_table`, `write_text`, `write_hexdump`, `write_prompt` |
| `src/help.rs` | `HELP_TEXT`, `write_help` |
| `src/test_support.rs` | `VecSink` / `SliceKeys` fakes (test only) |
| `tests/session.rs` | End-to-end scripted keyboard session |

## API summary

### Hardware traits

```rust
pub trait ConsoleSink {
    fn write_bytes(&mut self, bytes: &[u8]);
    fn clear(&mut self);
    // provided: write_byte, write_str, write_line
}

pub trait KeyInput {
    fn read_key(&mut self) -> Option<u8>;
}
```

`read_key` returns raw bytes: printable ASCII as itself, Enter as `\r`/`\n`,
Backspace as `\x08`/`\x7f`, Ctrl+C as `\x03`, Ctrl+D as `\x04`, arrows as
`ESC [ A` / `ESC [ B` (or `ESC O A` / `ESC O B`). `None` means "no key right
now".

### Line editor

```rust
let mut editor = LineEditor::<128, 8>::new(); // MAX line bytes, HISTORY entries
match editor.feed(key) {
    Edit::Echo(b) => { /* echo b */ }
    Edit::Backspace => { /* erase one column */ }
    Edit::Repaint => { /* redraw the whole line (history recall) */ }
    Edit::Line => {
        let line = editor.line(); // dispatch it
        editor.commit_line();     // remember + reset
    }
    Edit::Cancel => { /* Ctrl+C, line discarded */ }
    Edit::Eof => { /* Ctrl+D on an empty line */ }
    Edit::Full | Edit::Ignored => {}
}
```

Behaviour:

- printable ASCII is inserted and echoed; the line is always valid UTF-8;
- non-ASCII bytes (including all multi-byte UTF-8) are **dropped**, never
  half-inserted, so arbitrary bytes cannot corrupt the line;
- Backspace / DEL remove one byte, and are ignored on an empty line;
- Enter (`\r` or `\n`) yields `Edit::Line`; the second half of a CRLF pair is
  swallowed;
- Ctrl+C discards the line; Ctrl+D yields `Edit::Eof` only on an empty line
  (ignored otherwise); Tab is inserted as one space;
- Up/Down (`ESC [ A/B` or `ESC O A/B`) walk the history ring, saving the
  current draft and restoring it when you come back down. `HISTORY = 0`
  disables history; other escape sequences are consumed and ignored.

The editor never panics on any byte value (0..=255 is covered by a test).

### Parser

```rust
match parse(line) {
    Ok(Command::Empty) => { /* whitespace-only line */ }
    Ok(Command::Dir { path }) => { /* path: Option<&str> */ }
    Ok(Command::Run { path }) => { /* path: &str */ }
    Ok(command) => { /* Help, Cd, Type, Mem, Ticks, Reboot, Shutdown,
                        Clear, Paging, Selftest */ }
    Err(error) => { /* detailed ParseError */ }
}
```

`Command` and `ParseError` borrow from the input, so parsing needs no
allocator. Command names are ASCII case-insensitive. Arguments may be wrapped
in double quotes to keep spaces: `run "demo app.exe"`. Quotes must surround a
whole argument (no `a"b"`), there are no escape sequences, and a path
containing `"` is unsupported. `ParseError` distinguishes an empty command
name, unknown commands, unterminated/unexpected quotes, missing arguments and
too many arguments (it implements `Display`).

`dir` takes an optional path; `cd`, `type` and `run` require exactly one;
the remaining commands take none. Empty quoted arguments count as missing.

### Dispatcher

```rust
pub enum CommandResult { Continue, Exit, Shutdown, Reboot }

pub trait CommandHandler {
    fn execute(&mut self, command: Command<'_>, out: &mut dyn ConsoleSink) -> CommandResult;
}

let mut shell: DefaultShell<_, _, _> =
    DefaultShell::with_prompt(console, keys, handler, "rustos> ");
shell.poll();        // non-blocking: consume available keys, Option<CommandResult>
shell.run_once();    // blocking: handle one line
shell.run_forever(); // blocking: until Exit/Shutdown/Reboot
```

`poll` stops early on a terminal result; `feed_key` is public for kernels
that already have the key in hand. A finished shell is sticky and returns its
result forever. `Shell::out`, `handler`, `input`, `editor` (and `_mut`
variants) expose the parts; `into_parts` gives them back. `DefaultShell` and
`DefaultLineEditor` are the 3-parameter / no-parameter aliases with the
default limits.

### Formatters

```rust
write_dir_table(out, &[
    DirEntry::dir("EFI"),
    DirEntry::file("kernel.efi", 393_216),
]);
// NAME          SIZE  TYPE
// ----------  ------  ----
// EFI          <DIR>  DIR
// kernel.efi  393216  FILE

write_text(out, b"hello\n\x01"); // "hello\n."
write_hexdump(out, bytes);       // 16 bytes/line, hex + ASCII columns
write_prompt(out, "rustos> ");
```

`write_text` keeps printable ASCII and `\n`, replaces every other byte with
`.`, and adds no trailing newline. `write_dir_table` caps the name column at
`DIR_NAME_MAX` (32) characters, truncating on a `char` boundary.

## Integration example for kernel-v3

The kernel wraps its framebuffer console and PS/2 keyboard and owns the
filesystem state in the handler:

```rust
use rustos_shell::{
    write_dir_table, write_text, Command, CommandHandler, CommandResult,
    ConsoleSink, DefaultShell, KeyInput,
};

struct ConsoleSinkAdapter<'a>(&'a mut rustos_console::FramebufferConsole);
impl ConsoleSink for ConsoleSinkAdapter<'_> {
    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0.put_byte(byte);
        }
    }
    fn clear(&mut self) {
        self.0.clear();
    }
}

struct KeyInputAdapter<'a>(&'a mut rustos_console::keyboard::Keyboard);
impl KeyInput for KeyInputAdapter<'_> {
    fn read_key(&mut self) -> Option<u8> {
        self.0.read_char()
    }
}

struct KernelHandler {
    fs: rustos_storage::fat32::Volume,
    cwd: [u8; 260],
}

impl CommandHandler for KernelHandler {
    fn execute(&mut self, command: Command<'_>, out: &mut dyn ConsoleSink) -> CommandResult {
        match command {
            Command::Empty => {}
            Command::Help => rustos_shell::write_help(out),
            Command::Dir { path } => {
                let path = path.unwrap_or(core::str::from_utf8(&self.cwd).unwrap_or("."));
                match self.fs.list(path) {
                    Ok(entries) => write_dir_table(out, &entries),
                    Err(_) => out.write_line("dir: cannot read directory"),
                }
            }
            Command::Type { path } => match self.fs.read_file(path) {
                Ok(bytes) => write_text(out, &bytes),
                Err(_) => out.write_line("type: cannot read file"),
            },
            Command::Run { .. } => { /* load the PE, spawn a ring-3 process */ }
            Command::Mem => { /* print frame/heap stats */ }
            Command::Ticks => { /* print the PIT tick count */ }
            Command::Paging => { /* print CR3 / PML4 info */ }
            Command::Clear => out.clear(),
            Command::Selftest => { /* run the kernel selftest */ }
            Command::Reboot => return CommandResult::Reboot,
            Command::Shutdown => return CommandResult::Shutdown,
            Command::Cd { path } => { /* resolve path and copy it into self.cwd */ }
        }
        CommandResult::Continue
    }
}

// Main loop (the kernel already owns `console` and `keyboard`):
let mut shell: DefaultShell<_, _, _> = DefaultShell::new(
    ConsoleSinkAdapter(&mut console),
    KeyInputAdapter(&mut keyboard),
    KernelHandler { fs, cwd: [0; 260] },
);
loop {
    match shell.poll() {
        Some(CommandResult::Reboot) => machine.reboot(),
        Some(CommandResult::Shutdown) => power::acpi_shutdown_q35(),
        Some(CommandResult::Exit) => break,
        Some(CommandResult::Continue) | None => scheduler.yield_now(),
    }
}
```

(The `fs` methods are illustrative; the real handler maps `KernelError` to a
short message written to `out`.)

## Build and test

```sh
cd outputs/rustos/shell
cargo test
cargo check --target x86_64-unknown-uefi
```

`cargo test` runs 69 unit tests, 3 integration tests and 2 doc tests.
