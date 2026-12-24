//! Host tests for the shell's pure logic: line editing and command parsing.

use rustos_kernel_v2::shell::{self, Command, Edit, LineEditor, MAX_LINE};

#[test]
fn types_a_line_and_enters() {
    let mut editor = LineEditor::new();
    for byte in b"help" {
        assert_eq!(editor.feed(*byte), Edit::Echo(*byte));
    }
    assert_eq!(editor.line(), "help");
    assert_eq!(editor.feed(b'\r'), Edit::Line);
    assert_eq!(editor.line(), "help");
    editor.clear();
    assert!(editor.is_empty());
    assert_eq!(editor.len(), 0);
}

#[test]
fn lf_alone_also_enters() {
    let mut editor = LineEditor::new();
    editor.feed(b't');
    assert_eq!(editor.feed(b'\n'), Edit::Line);
}

#[test]
fn crlf_pair_is_one_line() {
    let mut editor = LineEditor::new();
    editor.feed(b'x');
    assert_eq!(editor.feed(b'\r'), Edit::Line);
    editor.clear();
    // The LF of CRLF must not produce a second, empty line.
    assert_eq!(editor.feed(b'\n'), Edit::Ignored);
    assert_eq!(editor.feed(b'y'), Edit::Echo(b'y'));
}

#[test]
fn backspace_edits_but_stops_at_empty() {
    let mut editor = LineEditor::new();
    assert_eq!(editor.feed(0x7f), Edit::Ignored);
    editor.feed(b'a');
    editor.feed(b'b');
    assert_eq!(editor.feed(0x7f), Edit::Backspace);
    assert_eq!(editor.line(), "a");
    assert_eq!(editor.feed(0x08), Edit::Backspace);
    assert_eq!(editor.line(), "");
    assert_eq!(editor.feed(0x08), Edit::Ignored);
}

#[test]
fn control_bytes_are_ignored() {
    let mut editor = LineEditor::new();
    for byte in [0x00, 0x01, 0x1b, 0x09, 0xff] {
        assert_eq!(editor.feed(byte), Edit::Ignored);
    }
    assert!(editor.is_empty());
}

#[test]
fn line_overflows_at_max_line() {
    let mut editor = LineEditor::new();
    for _ in 0..MAX_LINE {
        assert_eq!(editor.feed(b'a'), Edit::Echo(b'a'));
    }
    assert_eq!(editor.len(), MAX_LINE);
    assert_eq!(editor.feed(b'b'), Edit::Full);
    assert_eq!(editor.len(), MAX_LINE);
    // Backspace still works after the overflow.
    assert_eq!(editor.feed(0x7f), Edit::Backspace);
    assert_eq!(editor.len(), MAX_LINE - 1);
}

#[test]
fn parses_commands() {
    assert_eq!(shell::parse(""), Command::Empty);
    assert_eq!(shell::parse("   "), Command::Empty);
    assert_eq!(shell::parse("help"), Command::Help);
    assert_eq!(shell::parse("HELP"), Command::Help);
    assert_eq!(shell::parse("  TiCkS  "), Command::Ticks);
    assert_eq!(shell::parse("mem"), Command::Mem);
    assert_eq!(shell::parse("paging"), Command::Paging);
    assert_eq!(shell::parse("clear"), Command::Clear);
    assert_eq!(shell::parse("reboot"), Command::Reboot);
    assert_eq!(shell::parse("shutdown"), Command::Shutdown);
    assert_eq!(shell::parse("selftest"), Command::Selftest);
    // Extra arguments are ignored.
    assert_eq!(shell::parse("mem now"), Command::Mem);
    assert_eq!(shell::parse("bogus"), Command::Unknown);
    assert_eq!(shell::parse("helpme"), Command::Unknown);
}

#[test]
fn help_lists_every_command() {
    for command in [
        "help", "ticks", "mem", "paging", "clear", "reboot", "shutdown", "selftest",
    ] {
        assert!(shell::HELP_TEXT.contains(command), "missing {command}");
    }
}
