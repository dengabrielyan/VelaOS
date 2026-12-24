//! VFS-backed shell commands: `dir`, `cd` and `type`.
//!
//! The layer is deliberately independent of the kernel: it wraps an optional
//! [`Vfs`] and writes through the `rustos-shell` [`ConsoleSink`] trait, so the
//! same code runs in the UEFI kernel over AHCI/FAT32 and in host tests over a
//! file-backed FAT32 image.
//!
//! Read-only: there is no write, create, delete or rename path.

use core::fmt::{self, Write};

use rustos_shell::ConsoleSink;
use rustos_storage::block::BlockDevice;
use rustos_vfs::{DirEntryInfo, Path, Vfs};
use rustos_vfs::shell::{cmd_cd, cmd_dir, cmd_type_with_buffer, ShellError};

/// `core::fmt::Write` adapter over a shell console sink.
struct SinkWriter<'a> {
    out: &'a mut dyn ConsoleSink,
}

impl<'a> SinkWriter<'a> {
    fn new(out: &'a mut dyn ConsoleSink) -> Self {
        Self { out }
    }
}

impl Write for SinkWriter<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.out.write_str(text);
        Ok(())
    }
}

fn report(out: &mut dyn ConsoleSink, command: &str, error: ShellError) {
    let mut writer = SinkWriter::new(out);
    let _ = writeln!(writer, "{}: {}", command, error);
}

fn no_volume(out: &mut dyn ConsoleSink, command: &str) {
    let mut writer = SinkWriter::new(out);
    let _ = writeln!(
        writer,
        "{}: no FAT32 volume mounted (attach a FAT32 disk)",
        command
    );
}

/// The kernel shell's filesystem state: at most one mounted FAT32 volume.
pub struct FsShell<D: BlockDevice> {
    vfs: Option<Vfs<D>>,
}

impl<D: BlockDevice> FsShell<D> {
    /// A shell with no volume: `dir`/`cd`/`type` report that honestly.
    pub const fn without_volume() -> Self {
        Self { vfs: None }
    }

    /// A shell over a mounted volume; the cwd is the VFS's.
    pub fn new(vfs: Vfs<D>) -> Self {
        Self { vfs: Some(vfs) }
    }

    /// Whether a volume is mounted.
    pub fn is_mounted(&self) -> bool {
        self.vfs.is_some()
    }

    /// The current directory, when a volume is mounted.
    pub fn cwd(&self) -> Option<&Path> {
        self.vfs.as_ref().map(|vfs| vfs.cwd())
    }

    /// Visit every entry of `path` (default: the cwd) without formatting.
    ///
    /// The GUI File Manager uses this to build its real listing from the
    /// mounted volume instead of a static demo table. Returns false when no
    /// volume is mounted or the directory cannot be read.
    pub fn list_dir<F>(&mut self, path: Option<&str>, mut callback: F) -> bool
    where
        F: FnMut(&DirEntryInfo<'_>),
    {
        let Some(vfs) = self.vfs.as_mut() else {
            return false;
        };
        let resolved = match path {
            Some(path) => vfs.resolve(path),
            None => Ok(*vfs.cwd()),
        };
        let Ok(resolved) = resolved else {
            return false;
        };
        vfs.list_dir(resolved.as_str(), |entry| callback(entry))
            .is_ok()
    }

    /// `dir [path]`: list the cwd, a directory or one file.
    pub fn dir(&mut self, path: Option<&str>, out: &mut dyn ConsoleSink) -> bool {
        let Some(vfs) = self.vfs.as_mut() else {
            no_volume(out, "dir");
            return false;
        };
        let one;
        let args: &[&str] = match path {
            Some(path) => {
                one = [path];
                &one
            }
            None => &[],
        };
        let result = {
            let mut writer = SinkWriter::new(out);
            cmd_dir(vfs, args, &mut writer)
        };
        match result {
            Ok(()) => true,
            Err(error) => {
                report(out, "dir", error);
                false
            }
        }
    }

    /// `cd <path>`: change the cwd and print where we are.
    pub fn cd(&mut self, path: &str, out: &mut dyn ConsoleSink) -> bool {
        let Some(vfs) = self.vfs.as_mut() else {
            no_volume(out, "cd");
            return false;
        };
        let result = {
            let mut writer = SinkWriter::new(out);
            cmd_cd(vfs, &[path], &mut writer)
        };
        match result {
            Ok(()) => {
                let cwd = *vfs.cwd();
                let mut writer = SinkWriter::new(out);
                let _ = writeln!(writer, "cwd is now {}", cwd);
                true
            }
            Err(error) => {
                report(out, "cd", error);
                false
            }
        }
    }

    #[cfg(feature = "gui")]
    pub fn read_preview(&mut self, name: &str, bytes: &mut [u8]) -> Result<usize, rustos_vfs::VfsError> {
        self.vfs.as_mut().ok_or(rustos_vfs::VfsError::Unsupported("volume not mounted"))?.read_file(name, bytes)
    }

    /// Read a binary from the mounted volume. Only an unqualified program
    /// name gets a second lookup in the system directory.
    pub fn read_program(&mut self, path: &str, buffer: &mut [u8]) -> Result<usize, rustos_vfs::VfsError> {
        use rustos_vfs::VfsError;
        let vfs = self.vfs.as_mut().ok_or(VfsError::Unsupported("no FAT32 volume mounted"))?;
        match vfs.read_file(path, buffer) {
            Err(VfsError::NotFound) if !path.contains(['/', '\\']) && path.len() <= 255 => {
                const BIN: &str = "/EFI/RustOS/";
                let mut file = [0u8; BIN.len() + 255];
                file[..BIN.len()].copy_from_slice(BIN.as_bytes());
                let end = BIN.len() + path.len();
                file[BIN.len()..end].copy_from_slice(path.as_bytes());
                vfs.read_file(core::str::from_utf8(&file[..end]).unwrap(), buffer)
            }
            result => result,
        }
    }

    /// `type <file>`: print a text file (binary files are summarized).
    ///
    /// `buffer` must hold the whole file; a too-small buffer is reported as a
    /// normal command error, not a panic.
    pub fn type_file(
        &mut self,
        path: &str,
        buffer: &mut [u8],
        out: &mut dyn ConsoleSink,
    ) -> bool {
        let Some(vfs) = self.vfs.as_mut() else {
            no_volume(out, "type");
            return false;
        };
        let result = {
            let mut writer = SinkWriter::new(out);
            cmd_type_with_buffer(vfs, &[path], &mut writer, buffer)
        };
        match result {
            Ok(()) => true,
            Err(error) => {
                report(out, "type", error);
                false
            }
        }
    }
}
