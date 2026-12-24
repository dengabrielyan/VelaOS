//! Command-line parsing.
//!
//! The grammar is intentionally tiny and allocation-free:
//!
//! * tokens are separated by ASCII whitespace;
//! * command names are matched ASCII case-insensitively;
//! * a whole token may be wrapped in double quotes to keep spaces:
//!   `run "demo app.exe"`; quotes inside an unquoted token are an error;
//! * there are no escape sequences - a path containing `"` is unsupported.
//!
//! [`Command`] and [`ParseError`] borrow from the input line, so parsing
//! needs no allocator.

use core::fmt;

/// A parsed command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    /// Nothing but whitespace was entered.
    Empty,
    /// `help`
    Help,
    /// `dir [path]`
    Dir {
        /// Directory to list; `None` means the current directory.
        path: Option<&'a str>,
    },
    /// `cd <path>`
    Cd {
        /// Directory to change to.
        path: &'a str,
    },
    /// `type <file>`
    Type {
        /// Text file to print.
        path: &'a str,
    },
    /// `run <file>`
    Run {
        /// PE image to execute.
        path: &'a str,
    },
    /// `mem`
    Mem,
    /// `ticks`
    Ticks,
    /// `reboot`
    Reboot,
    /// `shutdown`
    Shutdown,
    /// `clear`
    Clear,
    /// `paging`
    Paging,
    /// `selftest`
    Selftest,
}

impl Command<'_> {
    /// The canonical (lower-case) command name; `""` for [`Command::Empty`].
    pub fn name(&self) -> &'static str {
        match self {
            Command::Empty => "",
            Command::Help => "help",
            Command::Dir { .. } => "dir",
            Command::Cd { .. } => "cd",
            Command::Type { .. } => "type",
            Command::Run { .. } => "run",
            Command::Mem => "mem",
            Command::Ticks => "ticks",
            Command::Reboot => "reboot",
            Command::Shutdown => "shutdown",
            Command::Clear => "clear",
            Command::Paging => "paging",
            Command::Selftest => "selftest",
        }
    }
}

/// Why a line could not be parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError<'a> {
    /// The command name is an empty quoted string (`""`).
    EmptyCommand,
    /// The command name is not one of the known commands.
    UnknownCommand {
        /// The offending name.
        name: &'a str,
    },
    /// A quoted argument has no closing quote.
    UnterminatedQuote,
    /// A quote appeared inside an unquoted token, or right after a quoted
    /// token (`a"b"`, `"a"b`). Quotes must surround a whole argument.
    UnexpectedQuote,
    /// A command that needs an argument got none (or an empty one).
    MissingArgument {
        /// The command name.
        command: &'static str,
        /// What was expected, e.g. `"a path"`.
        expected: &'static str,
    },
    /// More arguments were supplied than the command accepts.
    TooManyArguments {
        /// The command name.
        command: &'static str,
        /// Maximum accepted argument count.
        max: usize,
    },
}

impl fmt::Display for ParseError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::EmptyCommand => f.write_str("the command name is empty"),
            ParseError::UnknownCommand { name } => write!(f, "unknown command `{name}`"),
            ParseError::UnterminatedQuote => f.write_str("unterminated quoted argument"),
            ParseError::UnexpectedQuote => f.write_str("a quote must surround a whole argument"),
            ParseError::MissingArgument { command, expected } => {
                write!(f, "`{command}` needs {expected}")
            }
            ParseError::TooManyArguments { command, max } => {
                write!(f, "`{command}` takes at most {max} argument(s)")
            }
        }
    }
}

/// Split a line into whitespace-separated, optionally quoted tokens.
struct Tokens<'a> {
    rest: &'a str,
}

impl<'a> Tokens<'a> {
    fn new(line: &'a str) -> Self {
        Self { rest: line }
    }

    fn next(&mut self) -> Result<Option<&'a str>, ParseError<'a>> {
        let rest = self
            .rest
            .trim_start_matches(|ch: char| ch.is_ascii_whitespace());
        if rest.is_empty() {
            self.rest = rest;
            return Ok(None);
        }
        if let Some(quoted) = rest.strip_prefix('"') {
            let Some(end) = quoted.find('"') else {
                return Err(ParseError::UnterminatedQuote);
            };
            let token = &quoted[..end];
            let after = &quoted[end + 1..];
            if !after.is_empty() && !after.starts_with(|ch: char| ch.is_ascii_whitespace()) {
                return Err(ParseError::UnexpectedQuote);
            }
            self.rest = after;
            Ok(Some(token))
        } else {
            let end = rest
                .find(|ch: char| ch.is_ascii_whitespace())
                .unwrap_or(rest.len());
            let token = &rest[..end];
            if token.contains('"') {
                return Err(ParseError::UnexpectedQuote);
            }
            self.rest = &rest[end..];
            Ok(Some(token))
        }
    }
}

fn no_arguments<'a>(tokens: &mut Tokens<'a>, command: &'static str) -> Result<(), ParseError<'a>> {
    if tokens.next()?.is_some() {
        return Err(ParseError::TooManyArguments { command, max: 0 });
    }
    Ok(())
}

fn optional_argument<'a>(
    tokens: &mut Tokens<'a>,
    command: &'static str,
    expected: &'static str,
) -> Result<Option<&'a str>, ParseError<'a>> {
    match tokens.next()? {
        None => Ok(None),
        Some("") => Err(ParseError::MissingArgument { command, expected }),
        Some(argument) => {
            if tokens.next()?.is_some() {
                return Err(ParseError::TooManyArguments { command, max: 1 });
            }
            Ok(Some(argument))
        }
    }
}

fn required_argument<'a>(
    tokens: &mut Tokens<'a>,
    command: &'static str,
    expected: &'static str,
) -> Result<&'a str, ParseError<'a>> {
    match optional_argument(tokens, command, expected)? {
        Some(argument) => Ok(argument),
        None => Err(ParseError::MissingArgument { command, expected }),
    }
}

/// Parse one shell line.
///
/// Empty and whitespace-only lines produce [`Command::Empty`]. A malformed
/// line produces a [`ParseError`] describing the problem.
pub fn parse(line: &str) -> Result<Command<'_>, ParseError<'_>> {
    let mut tokens = Tokens::new(line);
    let Some(name) = tokens.next()? else {
        return Ok(Command::Empty);
    };
    if name.is_empty() {
        return Err(ParseError::EmptyCommand);
    }
    if name.eq_ignore_ascii_case("help") {
        no_arguments(&mut tokens, "help")?;
        Ok(Command::Help)
    } else if name.eq_ignore_ascii_case("dir") {
        Ok(Command::Dir {
            path: optional_argument(&mut tokens, "dir", "a path")?,
        })
    } else if name.eq_ignore_ascii_case("cd") {
        Ok(Command::Cd {
            path: required_argument(&mut tokens, "cd", "a path")?,
        })
    } else if name.eq_ignore_ascii_case("type") {
        Ok(Command::Type {
            path: required_argument(&mut tokens, "type", "a file path")?,
        })
    } else if name.eq_ignore_ascii_case("run") {
        Ok(Command::Run {
            path: required_argument(&mut tokens, "run", "a file path")?,
        })
    } else if name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("exe")) {
        no_arguments(&mut tokens, "EXE")?;
        Ok(Command::Run { path: name })
    } else if name.eq_ignore_ascii_case("mem") {
        no_arguments(&mut tokens, "mem")?;
        Ok(Command::Mem)
    } else if name.eq_ignore_ascii_case("ticks") {
        no_arguments(&mut tokens, "ticks")?;
        Ok(Command::Ticks)
    } else if name.eq_ignore_ascii_case("reboot") {
        no_arguments(&mut tokens, "reboot")?;
        Ok(Command::Reboot)
    } else if name.eq_ignore_ascii_case("shutdown") {
        no_arguments(&mut tokens, "shutdown")?;
        Ok(Command::Shutdown)
    } else if name.eq_ignore_ascii_case("clear") {
        no_arguments(&mut tokens, "clear")?;
        Ok(Command::Clear)
    } else if name.eq_ignore_ascii_case("paging") {
        no_arguments(&mut tokens, "paging")?;
        Ok(Command::Paging)
    } else if name.eq_ignore_ascii_case("selftest") {
        no_arguments(&mut tokens, "selftest")?;
        Ok(Command::Selftest)
    } else {
        Err(ParseError::UnknownCommand { name })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_lines() {
        assert_eq!(parse(""), Ok(Command::Empty));
        assert_eq!(parse("   "), Ok(Command::Empty));
        assert_eq!(parse("\t \r\n"), Ok(Command::Empty));
    }

    #[test]
    fn command_names_are_case_insensitive() {
        assert_eq!(parse("HELP"), Ok(Command::Help));
        assert_eq!(parse("Help"), Ok(Command::Help));
        assert_eq!(parse("DiR"), Ok(Command::Dir { path: None }));
        assert_eq!(parse("TICKS"), Ok(Command::Ticks));
        assert_eq!(parse("RUN \"a.exe\""), Ok(Command::Run { path: "a.exe" }));
    }

    #[test]
    fn direct_windows_launch_accepts_quoted_paths_without_silent_argument_loss() {
        assert_eq!(parse("native.EXE"), Ok(Command::Run { path: "native.EXE" }));
        assert_eq!(parse(r#""A B.EXE""#), Ok(Command::Run { path: "A B.EXE" }));
        assert!(parse("native.exe extra").is_err());
        assert!(parse("native.exe.bak").is_err());
    }

    #[test]
    fn every_simple_command() {
        assert_eq!(parse("help"), Ok(Command::Help));
        assert_eq!(parse("mem"), Ok(Command::Mem));
        assert_eq!(parse("ticks"), Ok(Command::Ticks));
        assert_eq!(parse("reboot"), Ok(Command::Reboot));
        assert_eq!(parse("shutdown"), Ok(Command::Shutdown));
        assert_eq!(parse("clear"), Ok(Command::Clear));
        assert_eq!(parse("paging"), Ok(Command::Paging));
        assert_eq!(parse("selftest"), Ok(Command::Selftest));
    }

    #[test]
    fn dir_path_is_optional() {
        assert_eq!(parse("dir"), Ok(Command::Dir { path: None }));
        assert_eq!(parse("dir EFI"), Ok(Command::Dir { path: Some("EFI") }));
        assert_eq!(
            parse("dir \"My Folder\""),
            Ok(Command::Dir {
                path: Some("My Folder")
            })
        );
    }

    #[test]
    fn quoted_paths_keep_spaces() {
        assert_eq!(
            parse("cd \"My Documents\""),
            Ok(Command::Cd {
                path: "My Documents"
            })
        );
        assert_eq!(
            parse("run \"demo app.exe\""),
            Ok(Command::Run {
                path: "demo app.exe"
            })
        );
        assert_eq!(
            parse("type \"a b.txt\""),
            Ok(Command::Type { path: "a b.txt" })
        );
    }

    #[test]
    fn quoted_paths_may_contain_utf8() {
        assert_eq!(
            parse("cd \"папка с пробелом\""),
            Ok(Command::Cd {
                path: "папка с пробелом"
            })
        );
    }

    #[test]
    fn quotes_must_surround_a_whole_argument() {
        assert_eq!(parse("run a\"b\""), Err(ParseError::UnexpectedQuote));
        assert_eq!(parse("run \"a\"b"), Err(ParseError::UnexpectedQuote));
        assert_eq!(parse("\"\"x"), Err(ParseError::UnexpectedQuote));
    }

    #[test]
    fn unterminated_quote() {
        assert_eq!(parse("run \"demo"), Err(ParseError::UnterminatedQuote));
        assert_eq!(parse("\""), Err(ParseError::UnterminatedQuote));
    }

    #[test]
    fn empty_quoted_command_name() {
        assert_eq!(parse("\"\""), Err(ParseError::EmptyCommand));
    }

    #[test]
    fn missing_arguments() {
        assert_eq!(
            parse("cd"),
            Err(ParseError::MissingArgument {
                command: "cd",
                expected: "a path"
            })
        );
        assert_eq!(
            parse("type"),
            Err(ParseError::MissingArgument {
                command: "type",
                expected: "a file path"
            })
        );
        assert_eq!(
            parse("run"),
            Err(ParseError::MissingArgument {
                command: "run",
                expected: "a file path"
            })
        );
        // An empty quoted argument counts as missing.
        assert_eq!(
            parse("run \"\""),
            Err(ParseError::MissingArgument {
                command: "run",
                expected: "a file path"
            })
        );
        assert_eq!(
            parse("dir \"\""),
            Err(ParseError::MissingArgument {
                command: "dir",
                expected: "a path"
            })
        );
    }

    #[test]
    fn too_many_arguments() {
        assert_eq!(
            parse("mem 1"),
            Err(ParseError::TooManyArguments {
                command: "mem",
                max: 0
            })
        );
        assert_eq!(
            parse("reboot now"),
            Err(ParseError::TooManyArguments {
                command: "reboot",
                max: 0
            })
        );
        assert_eq!(
            parse("dir a b"),
            Err(ParseError::TooManyArguments {
                command: "dir",
                max: 1
            })
        );
        assert_eq!(
            parse("cd a b"),
            Err(ParseError::TooManyArguments {
                command: "cd",
                max: 1
            })
        );
    }

    #[test]
    fn unknown_command_keeps_the_name() {
        assert_eq!(
            parse("frobnicate"),
            Err(ParseError::UnknownCommand { name: "frobnicate" })
        );
        assert_eq!(
            parse("  What  x y "),
            Err(ParseError::UnknownCommand { name: "What" })
        );
    }

    #[test]
    fn command_names() {
        assert_eq!(Command::Empty.name(), "");
        assert_eq!(Command::Help.name(), "help");
        assert_eq!(Command::Dir { path: None }.name(), "dir");
        assert_eq!(Command::Cd { path: "x" }.name(), "cd");
        assert_eq!(Command::Type { path: "x" }.name(), "type");
        assert_eq!(Command::Run { path: "x" }.name(), "run");
        assert_eq!(Command::Mem.name(), "mem");
        assert_eq!(Command::Ticks.name(), "ticks");
        assert_eq!(Command::Reboot.name(), "reboot");
        assert_eq!(Command::Shutdown.name(), "shutdown");
        assert_eq!(Command::Clear.name(), "clear");
        assert_eq!(Command::Paging.name(), "paging");
        assert_eq!(Command::Selftest.name(), "selftest");
    }

    #[test]
    fn error_messages_are_detailed() {
        assert_eq!(
            format!("{}", ParseError::UnknownCommand { name: "foo" }),
            "unknown command `foo`"
        );
        assert_eq!(
            format!(
                "{}",
                ParseError::MissingArgument {
                    command: "run",
                    expected: "a file path"
                }
            ),
            "`run` needs a file path"
        );
        assert_eq!(
            format!(
                "{}",
                ParseError::TooManyArguments {
                    command: "dir",
                    max: 1
                }
            ),
            "`dir` takes at most 1 argument(s)"
        );
        assert_eq!(
            format!("{}", ParseError::UnterminatedQuote),
            "unterminated quoted argument"
        );
        assert_eq!(
            format!("{}", ParseError::UnexpectedQuote),
            "a quote must surround a whole argument"
        );
        assert_eq!(
            format!("{}", ParseError::EmptyCommand),
            "the command name is empty"
        );
    }

    #[test]
    fn args_borrow_from_the_input() {
        let line = String::from("run \"demo app.exe\"");
        let command = parse(&line).unwrap();
        match command {
            Command::Run { path } => {
                assert_eq!(path, "demo app.exe");
                // The path points into `line`, not into a copy.
                let offset = path.as_ptr() as usize - line.as_ptr() as usize;
                assert_eq!(offset, 5);
            }
            other => panic!("expected run, got {other:?}"),
        }
    }
}
