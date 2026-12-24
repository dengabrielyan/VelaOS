//! The help text shared by the kernel and user shells.

use crate::console::ConsoleSink;

/// Commands understood by the RustOS shell.
pub const HELP_TEXT: &str = "\
RustOS shell commands:
  help              show this help
  dir [path]        list a directory (default: the current one)
  cd <path>         change the current directory
  type <file>       print a text file
  run <file>        run a PE program (or type its .exe name)
  mem               memory statistics
  ticks             timer ticks since boot
  paging            page-table information
  clear             clear the screen
  selftest          run the kernel self-test
  reboot            reboot the machine
  shutdown          power off the machine";

/// Write [`HELP_TEXT`] followed by a newline.
pub fn write_help(out: &mut dyn ConsoleSink) {
    out.write_bytes(HELP_TEXT.as_bytes());
    out.write_byte(b'\n');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::VecSink;

    #[test]
    fn help_lists_every_command() {
        for command in [
            "help", "dir", "cd", "type", "run", "mem", "ticks", "paging", "clear", "selftest",
            "reboot", "shutdown",
        ] {
            assert!(
                HELP_TEXT.contains(&format!("  {command}")),
                "missing {command} in help"
            );
        }
    }

    #[test]
    fn write_help_appends_a_newline() {
        let mut sink = VecSink::default();
        write_help(&mut sink);
        assert_eq!(sink.text(), format!("{HELP_TEXT}\n"));
    }
}
