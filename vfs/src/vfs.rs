//! The mounted volume, its current directory and the read-only operations.

use rustos_storage::block::BlockDevice;
use rustos_storage::fat32::{DirEntry, Fat32};

use crate::error::VfsError;
use crate::path::Path;

/// Metadata for one path, returned by [`Vfs::stat`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    /// File size in bytes (0 for directories).
    pub size: u64,
    /// True for directory entries.
    pub is_dir: bool,
    /// First FAT cluster (0 for an empty file).
    pub first_cluster: u32,
    /// Raw FAT attribute byte.
    pub attr: u8,
}

impl Stat {
    /// True for a regular file.
    pub fn is_file(&self) -> bool {
        !self.is_dir
    }
}

/// One directory entry handed to a [`Vfs::list_dir`] callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirEntryInfo<'a> {
    /// Long name when present, otherwise the 8.3 name.
    pub name: &'a str,
    /// File size in bytes (0 for directories).
    pub size: u64,
    /// True for directory entries.
    pub is_dir: bool,
    /// First FAT cluster.
    pub first_cluster: u32,
}

/// A read-only file opened with [`Vfs::open`].
///
/// The storage layer exposes whole-entry reads only, so a file is read in one
/// [`Vfs::read`] call (from the start); there is no seek.
pub struct File {
    entry: DirEntry,
    offset: u32,
}

impl File {
    /// Size in bytes.
    pub fn size(&self) -> u64 {
        self.entry.size as u64
    }

    /// Current read offset.
    pub fn offset(&self) -> u32 {
        self.offset
    }

    /// True once the whole file has been read.
    pub fn at_end(&self) -> bool {
        self.offset >= self.entry.size
    }
}

impl core::fmt::Debug for File {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("File")
            .field("name", &self.entry.name())
            .field("size", &self.entry.size)
            .field("offset", &self.offset)
            .finish()
    }
}

/// A mounted FAT32 volume plus the current working directory.
///
/// There is exactly one mount per `Vfs` (no mount table yet); the device is
/// owned by the VFS and given back with [`Vfs::into_inner`].
pub struct Vfs<D: BlockDevice> {
    fs: Fat32<D>,
    cwd: Path,
}

impl<D: BlockDevice> Vfs<D> {
    /// Mount the first FAT32 volume found on `device` (bare volume, MBR or GPT
    /// partition, as supported by `rustos-storage`). The cwd starts at `/`.
    pub fn mount(device: D) -> Result<Self, VfsError> {
        let fs = Fat32::new(device)?;
        Ok(Vfs {
            fs,
            cwd: Path::root(),
        })
    }

    /// Mount and then change into `path`.
    pub fn mount_path(device: D, path: &str) -> Result<Self, VfsError> {
        let mut vfs = Self::mount(device)?;
        vfs.chdir(path)?;
        Ok(vfs)
    }

    /// The volume label from the boot sector, trailing spaces trimmed.
    ///
    /// Returns an empty string if the 11-byte label is not valid UTF-8.
    pub fn volume_label(&self) -> &str {
        core::str::from_utf8(self.fs.volume_label()).unwrap_or("")
    }

    /// Cluster size in bytes.
    pub fn cluster_size(&self) -> u32 {
        self.fs.bpb().cluster_size()
    }

    /// Number of data clusters on the volume.
    pub fn cluster_count(&self) -> u32 {
        self.fs.cluster_count()
    }

    /// The current working directory.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Give the block device back.
    pub fn into_inner(self) -> D {
        self.fs.into_inner()
    }

    /// Resolve `path` against the cwd without touching the disk.
    pub fn resolve(&self, path: &str) -> Result<Path, VfsError> {
        Path::resolve(&self.cwd, path)
    }

    /// Change the current directory. The target must exist and be a directory.
    pub fn chdir(&mut self, path: &str) -> Result<(), VfsError> {
        let resolved = self.resolve(path)?;
        let entry = self.fs.lookup(resolved.as_str())?;
        if !entry.is_dir() {
            return Err(VfsError::NotADirectory);
        }
        self.cwd = resolved;
        Ok(())
    }

    /// Metadata for `path`.
    pub fn stat(&mut self, path: &str) -> Result<Stat, VfsError> {
        let resolved = self.resolve(path)?;
        let entry = self.fs.lookup(resolved.as_str())?;
        Ok(Stat {
            size: u64::from(entry.size),
            is_dir: entry.is_dir(),
            first_cluster: entry.first_cluster,
            attr: entry.attr,
        })
    }

    /// Size of a file in bytes.
    pub fn file_size(&mut self, path: &str) -> Result<u64, VfsError> {
        Ok(self.stat(path)?.size)
    }

    /// List a directory, calling `callback` for every entry except `.`, `..`
    /// and the volume label. Returns the number of entries.
    pub fn list_dir<F>(&mut self, path: &str, mut callback: F) -> Result<usize, VfsError>
    where
        F: FnMut(&DirEntryInfo<'_>),
    {
        let resolved = self.resolve(path)?;
        let mut count = 0usize;
        self.fs.list_dir(resolved.as_str(), |entry| {
            let info = DirEntryInfo {
                name: entry.name(),
                size: u64::from(entry.size),
                is_dir: entry.is_dir(),
                first_cluster: entry.first_cluster,
            };
            callback(&info);
            count += 1;
        })?;
        Ok(count)
    }

    /// Read a whole file into `out`.
    ///
    /// Fails with [`VfsError::BufferTooSmall`] when `out` cannot hold the
    /// file; the FAT layer never reads past the file's size.
    pub fn read_file(&mut self, path: &str, out: &mut [u8]) -> Result<usize, VfsError> {
        let resolved = self.resolve(path)?;
        Ok(self.fs.read_file(resolved.as_str(), out)?)
    }

    /// Open a file for reading. Directories are rejected.
    pub fn open(&mut self, path: &str) -> Result<File, VfsError> {
        let resolved = self.resolve(path)?;
        let entry = self.fs.lookup(resolved.as_str())?;
        if entry.is_dir() {
            return Err(VfsError::IsADirectory);
        }
        Ok(File { entry, offset: 0 })
    }

    /// Read an opened file into `out`.
    ///
    /// `out` must be large enough for everything that remains, because the
    /// storage layer only exposes whole-entry reads. A successful read moves
    /// the file to EOF; later reads return 0.
    pub fn read(&mut self, file: &mut File, out: &mut [u8]) -> Result<usize, VfsError> {
        let size = file.entry.size as usize;
        let offset = file.offset as usize;
        if offset >= size {
            return Ok(0);
        }
        let remaining = size - offset;
        if out.len() < remaining {
            return Err(VfsError::BufferTooSmall {
                buffer: out.len(),
                needed: remaining,
            });
        }
        if offset != 0 {
            return Err(VfsError::Unsupported("partial reads at an offset"));
        }
        let read = self.fs.read_entry(&file.entry, &mut out[..remaining])?;
        file.offset = file.entry.size;
        Ok(read)
    }
}
