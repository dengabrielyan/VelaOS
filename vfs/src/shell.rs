//! Shell-style commands over a [`Vfs`], with no kernel dependency.
//!
//! Each command formats human-readable output into a [`core::fmt::Write`]
//! sink (a serial console, a `String` in tests, a GUI text widget, ...) and
//! returns [`ShellError`] on a VFS failure or a failing sink.

use core::fmt::{self, Write};

use rustos_storage::block::BlockDevice;

use crate::error::VfsError;
use crate::vfs::Vfs;

/// Size of the stack buffer [`cmd_type`] uses for one file.
pub const TYPE_BUFFER_SIZE: usize = 32 * 1024;

/// Errors from a shell command: the VFS operation or the output sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellError {
    /// The filesystem operation failed.
    Vfs(VfsError),
    /// The output sink returned [`fmt::Error`].
    Output,
}

impl From<VfsError> for ShellError {
    fn from(error: VfsError) -> Self {
        ShellError::Vfs(error)
    }
}

impl From<fmt::Error> for ShellError {
    fn from(_: fmt::Error) -> Self {
        ShellError::Output
    }
}

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShellError::Vfs(error) => write!(f, "{}", error),
            ShellError::Output => f.write_str("output error"),
        }
    }
}

impl core::error::Error for ShellError {}

/// `dir [path]`: list a directory (or describe one file).
///
/// With no argument the current directory is listed. Output:
///
/// ```text
/// Volume is RUSTOSTEST
/// Directory of /EFI/RustOS
///
///   <DIR>  RustOS
///       27  HELLO.TXT
///
/// 1 dir(s), 1 file(s), 27 bytes
/// ```
pub fn cmd_dir<D: BlockDevice, W: Write>(
    vfs: &mut Vfs<D>,
    args: &[&str],
    out: &mut W,
) -> Result<(), ShellError> {
    let target = match args {
        [] => *vfs.cwd(),
        [only] => vfs.resolve(only)?,
        _ => return Err(VfsError::InvalidPath("dir takes at most one path").into()),
    };

    let stat = vfs.stat(target.as_str())?;
    if !stat.is_dir {
        writeln!(
            out,
            "  {:>8}  {}  cluster {}",
            stat.size,
            target.file_name().unwrap_or(target.as_str()),
            stat.first_cluster
        )?;
        return Ok(());
    }

    writeln!(out, "Volume is {}", vfs.volume_label())?;
    writeln!(out, "Directory of {}", target)?;
    writeln!(out)?;

    let mut dirs = 0usize;
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut write_error: fmt::Result = Ok(());
    vfs.list_dir(target.as_str(), |entry| {
        if write_error.is_err() {
            return;
        }
        if entry.is_dir {
            dirs += 1;
            write_error = writeln!(out, "  <DIR>  {}", entry.name);
        } else {
            files += 1;
            bytes += entry.size;
            write_error = writeln!(out, "  {:>8}  {}", entry.size, entry.name);
        }
    })?;
    write_error?;

    writeln!(out)?;
    writeln!(out, "{} dir(s), {} file(s), {} bytes", dirs, files, bytes)?;
    Ok(())
}

/// `cd [path]`: change the current directory, or print it with no argument.
pub fn cmd_cd<D: BlockDevice, W: Write>(
    vfs: &mut Vfs<D>,
    args: &[&str],
    out: &mut W,
) -> Result<(), ShellError> {
    match args {
        [] => {
            writeln!(out, "{}", vfs.cwd())?;
            Ok(())
        }
        [only] => {
            vfs.chdir(only)?;
            Ok(())
        }
        _ => Err(VfsError::InvalidPath("cd takes at most one path").into()),
    }
}

/// `type <file>`: write a text file to the output sink.
///
/// Uses a [`TYPE_BUFFER_SIZE`] stack buffer; files that do not fit fail with
/// [`VfsError::BufferTooSmall`]. Binary files (invalid UTF-8 or embedded controls) are hidden. A
/// one-line notice with their size is printed instead.
pub fn cmd_type<D: BlockDevice, W: Write>(
    vfs: &mut Vfs<D>,
    args: &[&str],
    out: &mut W,
) -> Result<(), ShellError> {
    let mut buffer = [0u8; TYPE_BUFFER_SIZE];
    cmd_type_with_buffer(vfs, args, out, &mut buffer)
}

/// [`cmd_type`] with a caller-provided buffer, for kernels that cannot spare
/// 32 KiB of stack.
pub fn cmd_type_with_buffer<D: BlockDevice, W: Write>(
    vfs: &mut Vfs<D>,
    args: &[&str],
    out: &mut W,
    buffer: &mut [u8],
) -> Result<(), ShellError> {
    let [only] = args else {
        return Err(VfsError::InvalidPath("type takes exactly one path").into());
    };
    let mut file = vfs.open(only)?;
    let size = vfs.read(&mut file, buffer)?;
    // UTF-8 validity alone admits NULs, escape sequences and control codes
    // that erase console output. Only text whitespace may affect the terminal.
    match core::str::from_utf8(&buffer[..size]) {
        Ok(text) if is_display_text(text) => out.write_str(text)?,
        _ => writeln!(out, "<binary file: {} bytes not shown>", size)?,
    }
    Ok(())
}

fn is_display_text(text: &str) -> bool {
    text.chars()
        .all(|ch| !ch.is_control() || matches!(ch, '\t' | '\r' | '\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keeps_unicode_and_whitespace_but_not_terminal_controls() {
        assert!(is_display_text("Текст\r\n\tline 2\n"));
        for value in ["A\0B", "\x1b[2J", "\x08", "\u{9b}"] {
            assert!(!is_display_text(value));
        }
    }
}
