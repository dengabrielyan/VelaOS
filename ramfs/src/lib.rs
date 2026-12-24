// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-ramfs` — a fixed-capacity, read/write in-memory filesystem.
//!
//! This is the first RW filesystem building block for VelaOS. It is
//! `#![no_std]`, contains no unsafe code, and uses no heap allocation:
//!
//! * `DATA_BLOCKS` fixed-size 256-byte data blocks hold file contents. A
//!   free list recycles blocks after truncate/unlink;
//! * `MAX_NODES` inline node slots hold files and directories in a parent /
//!   sibling tree;
//! * `MAX_HANDLES` inline handle slots give callers stable [`FileHandle`]s
//!   with a cursor, read/write permissions and stale-handle detection.
//!
//! Paths are normalized in place: `/` and `\` are separators, repeated
//! separators and `.` are ignored, and `..` never escapes the root. Names
//! are case-sensitive UTF-8 strings. The default instance uses 256 blocks
//! (64 KiB of file data), 128 nodes and 64 open handles, which makes it
//! suitable for a future root filesystem or a test/recovery volume.
//!
//! The filesystem is volatile by design. Persistence, journaling and a block
//! device adapter are separate layers; this crate deliberately provides the
//! exact in-memory semantics those layers can build on.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

/// Size of one data block in bytes.
pub const BLOCK_SIZE: usize = 256;
/// Maximum UTF-8 byte length of a single file or directory name.
pub const MAX_NAME_BYTES: usize = 96;
/// Maximum normalized path length accepted by the path parser.
pub const MAX_PATH_BYTES: usize = 1024;
/// Maximum number of path components.
pub const MAX_PATH_COMPONENTS: usize = 32;

const NONE: u32 = u32::MAX;

/// Kind of a filesystem node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Directory,
    File,
}

/// Stable identifier of a node while the filesystem is alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(u32);

impl NodeId {
    /// Identifier of the root directory.
    pub const ROOT: Self = Self(0);

    /// Raw slot index, useful for diagnostics.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Handle returned by [`RamFs::open`], [`RamFs::create`] and
/// [`RamFs::create_new`]. A handle is only valid for the filesystem that
/// issued it and becomes stale after [`RamFs::close`], unlink of its node,
/// or reuse of its handle slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileHandle {
    slot: u32,
    tag: u32,
}

impl FileHandle {
    /// Raw handle slot, useful for diagnostics.
    pub const fn slot(self) -> u32 {
        self.slot
    }
}

/// File open mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    ReadOnly,
    WriteOnly,
    ReadWrite,
}

impl OpenMode {
    /// Whether reads are permitted.
    pub const fn can_read(self) -> bool {
        matches!(self, Self::ReadOnly | Self::ReadWrite)
    }

    /// Whether writes and truncation are permitted.
    pub const fn can_write(self) -> bool {
        matches!(self, Self::WriteOnly | Self::ReadWrite)
    }
}

/// Filesystem error. Errors are semantic and contain no OS-ABI numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    AlreadyExists,
    NotFound,
    NotEmpty,
    NotDirectory,
    IsDirectory,
    InvalidName,
    NameTooLong,
    PathTooLong,
    TooManyComponents,
    RootProtected,
    Cycle,
    NoSpace,
    TooManyOpenFiles,
    StaleHandle,
    AccessDenied,
    InvalidOffset,
    CorruptState,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AlreadyExists => "entry already exists",
            Self::NotFound => "entry not found",
            Self::NotEmpty => "directory is not empty",
            Self::NotDirectory => "entry is not a directory",
            Self::IsDirectory => "entry is a directory",
            Self::InvalidName => "invalid file or directory name",
            Self::NameTooLong => "name is too long",
            Self::PathTooLong => "path is too long",
            Self::TooManyComponents => "path has too many components",
            Self::RootProtected => "the root directory is protected",
            Self::Cycle => "rename would create a directory cycle",
            Self::NoSpace => "filesystem capacity is exhausted",
            Self::TooManyOpenFiles => "open-handle limit reached",
            Self::StaleHandle => "file handle is stale or closed",
            Self::AccessDenied => "handle permissions do not allow this operation",
            Self::InvalidOffset => "file offset is outside the supported range",
            Self::CorruptState => "internal filesystem invariant was violated",
        })
    }
}

impl core::error::Error for Error {}

/// Metadata returned by [`RamFs::stat`] and [`RamFs::handle_stat`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub id: NodeId,
    pub kind: NodeKind,
    pub size: usize,
    pub version: u64,
}

/// One entry passed to the [`RamFs::list_dir`] callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirEntry<'a> {
    pub id: NodeId,
    pub name: &'a str,
    pub kind: NodeKind,
    pub size: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum SlotKind {
    Free = 0,
    Directory = 1,
    File = 2,
}

impl SlotKind {
    fn public(self) -> Option<NodeKind> {
        match self {
            Self::Free => None,
            Self::Directory => Some(NodeKind::Directory),
            Self::File => Some(NodeKind::File),
        }
    }
}

#[derive(Clone, Copy)]
struct DataBlock {
    next: u32,
    data: [u8; BLOCK_SIZE],
}

impl DataBlock {
    const EMPTY: Self = Self {
        next: NONE,
        data: [0; BLOCK_SIZE],
    };
}

#[derive(Clone, Copy)]
struct Node {
    kind: SlotKind,
    parent: u32,
    first_child: u32,
    last_child: u32,
    next_sibling: u32,
    first_block: u32,
    size: usize,
    name_len: u16,
    version: u64,
    name: [u8; MAX_NAME_BYTES],
}

impl Node {
    const FREE: Self = Self {
        kind: SlotKind::Free,
        parent: NONE,
        first_child: NONE,
        last_child: NONE,
        next_sibling: NONE,
        first_block: NONE,
        size: 0,
        name_len: 0,
        version: 0,
        name: [0; MAX_NAME_BYTES],
    };

    const ROOT: Self = {
        let mut name = [0u8; MAX_NAME_BYTES];
        name[0] = b'/';
        Self {
            kind: SlotKind::Directory,
            parent: NONE,
            first_child: NONE,
            last_child: NONE,
            next_sibling: NONE,
            first_block: NONE,
            size: 0,
            name_len: 1,
            version: 0,
            name,
        }
    };
}

#[derive(Clone, Copy)]
struct HandleSlot {
    active: bool,
    mode: OpenMode,
    node: u32,
    cursor: usize,
    tag: u32,
}

impl HandleSlot {
    const FREE: Self = Self {
        active: false,
        mode: OpenMode::ReadOnly,
        node: NONE,
        cursor: 0,
        tag: 0,
    };
}

/// Fixed-capacity in-memory read/write filesystem.
///
/// `DATA_BLOCKS`, `MAX_NODES` and `MAX_HANDLES` are compile-time capacities,
/// so the structure can be placed in a kernel static without an allocator.
pub struct RamFs<
    const DATA_BLOCKS: usize = 256,
    const MAX_NODES: usize = 128,
    const MAX_HANDLES: usize = 64,
> {
    blocks: [DataBlock; DATA_BLOCKS],
    nodes: [Node; MAX_NODES],
    handles: [HandleSlot; MAX_HANDLES],
    free_head: u32,
    free_blocks: usize,
    generation: u64,
}

impl<const DATA_BLOCKS: usize, const MAX_NODES: usize, const MAX_HANDLES: usize>
    RamFs<DATA_BLOCKS, MAX_NODES, MAX_HANDLES>
{
    /// Create an empty filesystem with an empty root directory.
    ///
    /// This is a `const fn`, so a filesystem can live in a kernel static.
    /// If `MAX_NODES` is zero no root can be allocated and every operation
    /// behaves as a full filesystem.
    pub const fn new() -> Self {
        let mut blocks = [DataBlock::EMPTY; DATA_BLOCKS];
        let mut index = 0usize;
        while index < DATA_BLOCKS {
            blocks[index].next = if index + 1 < DATA_BLOCKS {
                (index + 1) as u32
            } else {
                NONE
            };
            index += 1;
        }

        let mut nodes = [Node::FREE; MAX_NODES];
        if MAX_NODES > 0 {
            nodes[0] = Node::ROOT;
        }

        Self {
            blocks,
            nodes,
            handles: [HandleSlot::FREE; MAX_HANDLES],
            free_head: if DATA_BLOCKS == 0 { NONE } else { 0 },
            free_blocks: DATA_BLOCKS,
            generation: 0,
        }
    }

    /// Total file-data capacity in bytes.
    pub fn data_capacity(&self) -> usize {
        DATA_BLOCKS.saturating_mul(BLOCK_SIZE)
    }

    /// Remaining unallocated file-data capacity in bytes.
    pub fn free_bytes(&self) -> usize {
        self.free_blocks.saturating_mul(BLOCK_SIZE)
    }

    /// Number of allocated file-data blocks.
    pub fn used_blocks(&self) -> usize {
        DATA_BLOCKS.saturating_sub(self.free_blocks)
    }

    /// Number of active nodes, including the root directory when present.
    pub fn node_count(&self) -> usize {
        self.nodes
            .iter()
            .filter(|node| node.kind != SlotKind::Free)
            .count()
    }

    /// Number of currently open file handles.
    pub fn open_handle_count(&self) -> usize {
        self.handles.iter().filter(|slot| slot.active).count()
    }

    /// Monotonic mutation generation. It changes on every metadata/content
    /// write and can be used by page caches or snapshots later.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Create a directory at `path`.
    ///
    /// The parent must already exist. The root path itself is already a
    /// directory and returns [`Error::AlreadyExists`].
    pub fn mkdir(&mut self, path: &str) -> Result<NodeId, Error> {
        let (components, count) = parse_path(path)?;
        if count == 0 {
            return Err(Error::AlreadyExists);
        }
        let (parent, name) = self.resolve_parent(&components[..count])?;
        if self.find_child(parent, name).is_some() {
            return Err(Error::AlreadyExists);
        }

        let node = self.allocate_node(parent, name, SlotKind::Directory)?;
        self.link_child(parent, node);
        self.bump_node(parent);
        self.bump_node(node);
        Ok(NodeId(node))
    }

    /// Create an empty file and return its node identifier. No handle is
    /// opened. Use [`RamFs::create`] when a handle is needed.
    pub fn create_file(&mut self, path: &str) -> Result<NodeId, Error> {
        Ok(NodeId(self.create_file_node(path)?))
    }

    /// Create a new file and open it read/write at offset zero.
    pub fn create(&mut self, path: &str) -> Result<FileHandle, Error> {
        self.create_new(path, OpenMode::ReadWrite)
    }

    /// Create a new file with the requested open mode.
    ///
    /// Fails with [`Error::AlreadyExists`] if the name already exists, and
    /// with [`Error::TooManyOpenFiles`] before touching the tree if all
    /// handle slots are occupied.
    pub fn create_new(&mut self, path: &str, mode: OpenMode) -> Result<FileHandle, Error> {
        let (components, count) = parse_path(path)?;
        if count == 0 {
            return Err(Error::AlreadyExists);
        }
        let (parent, name) = self.resolve_parent(&components[..count])?;
        if self.find_child(parent, name).is_some() {
            return Err(Error::AlreadyExists);
        }
        let slot = self.free_handle_slot().ok_or(Error::TooManyOpenFiles)?;
        let node = self.allocate_node(parent, name, SlotKind::File)?;
        self.link_child(parent, node);
        self.bump_node(parent);
        self.bump_node(node);
        Ok(self.install_handle(slot, node, mode))
    }

    /// Open an existing file.
    pub fn open(&mut self, path: &str, mode: OpenMode) -> Result<FileHandle, Error> {
        let node = self.resolve_node(path)?;
        if self.nodes[node as usize].kind != SlotKind::File {
            return Err(Error::IsDirectory);
        }
        let slot = self.free_handle_slot().ok_or(Error::TooManyOpenFiles)?;
        Ok(self.install_handle(slot, node, mode))
    }

    /// Open an existing file or create an empty one if it does not exist.
    pub fn open_or_create(&mut self, path: &str, mode: OpenMode) -> Result<FileHandle, Error> {
        match self.resolve_node(path) {
            Ok(node) => {
                if self.nodes[node as usize].kind != SlotKind::File {
                    return Err(Error::IsDirectory);
                }
                let slot = self.free_handle_slot().ok_or(Error::TooManyOpenFiles)?;
                Ok(self.install_handle(slot, node, mode))
            }
            Err(Error::NotFound) => self.create_new(path, mode),
            Err(error) => Err(error),
        }
    }

    /// Close a handle. Closing an already closed/stale handle is an error.
    pub fn close(&mut self, handle: FileHandle) -> Result<(), Error> {
        let slot = self.handle_slot(handle)?;
        let entry = &mut self.handles[slot];
        entry.active = false;
        entry.node = NONE;
        entry.cursor = 0;
        entry.tag = next_tag(entry.tag);
        Ok(())
    }

    /// Move a handle's cursor to an absolute byte offset.
    pub fn seek(&mut self, handle: FileHandle, offset: usize) -> Result<usize, Error> {
        if offset > self.data_capacity() {
            return Err(Error::InvalidOffset);
        }
        let slot = self.handle_slot(handle)?;
        self.handles[slot].cursor = offset;
        Ok(offset)
    }

    /// Current cursor position of a handle.
    pub fn tell(&self, handle: FileHandle) -> Result<usize, Error> {
        Ok(self.handles[self.handle_slot(handle)?].cursor)
    }

    /// Read from the handle's cursor into `out`, advancing the cursor by the
    /// number of bytes read. Returns `Ok(0)` at end of file.
    pub fn read(&mut self, handle: FileHandle, out: &mut [u8]) -> Result<usize, Error> {
        let slot = self.handle_slot(handle)?;
        let offset = self.handles[slot].cursor;
        let count = self.read_at(handle, offset, out)?;
        self.handles[slot].cursor = offset.saturating_add(count);
        Ok(count)
    }

    /// Read at an explicit byte offset without changing the handle cursor.
    pub fn read_at(
        &self,
        handle: FileHandle,
        offset: usize,
        out: &mut [u8],
    ) -> Result<usize, Error> {
        let (_, node, _) = self.checked_handle(handle, false)?;
        let size = self.nodes[node as usize].size;
        if offset > self.data_capacity() {
            return Err(Error::InvalidOffset);
        }
        if offset >= size || out.is_empty() {
            return Ok(0);
        }
        let available = size - offset;
        let count = core::cmp::min(out.len(), available);
        self.read_node_bytes(node, offset, &mut out[..count])?;
        Ok(count)
    }

    /// Write at the handle's cursor, advancing the cursor by bytes written.
    /// A write at end of file extends the file with zero-filled gaps.
    pub fn write(&mut self, handle: FileHandle, data: &[u8]) -> Result<usize, Error> {
        let slot = self.handle_slot(handle)?;
        let offset = self.handles[slot].cursor;
        let count = self.write_at(handle, offset, data)?;
        self.handles[slot].cursor = offset.saturating_add(count);
        Ok(count)
    }

    /// Write at an explicit byte offset without changing the handle cursor.
    ///
    /// All capacity checks happen before any block is allocated, so
    /// [`Error::NoSpace`] leaves the file unchanged.
    pub fn write_at(
        &mut self,
        handle: FileHandle,
        offset: usize,
        data: &[u8],
    ) -> Result<usize, Error> {
        let (_, node, _) = self.checked_handle(handle, true)?;
        let capacity = self.data_capacity();
        if offset > capacity {
            return Err(Error::InvalidOffset);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let end = offset.checked_add(data.len()).ok_or(Error::NoSpace)?;
        if end > capacity {
            return Err(Error::NoSpace);
        }

        let old_size = self.nodes[node as usize].size;
        if end > old_size {
            self.resize_node(node, end)?;
        }
        self.write_node_bytes(node, offset, data)?;
        self.bump_node(node);
        Ok(data.len())
    }

    /// Truncate or extend a file by path. Extension fills the new range with
    /// zero bytes; shrinking frees trailing blocks.
    pub fn truncate(&mut self, path: &str, new_size: usize) -> Result<(), Error> {
        let node = self.resolve_node(path)?;
        if self.nodes[node as usize].kind != SlotKind::File {
            return Err(Error::IsDirectory);
        }
        self.resize_node(node, new_size)?;
        self.bump_node(node);
        Ok(())
    }

    /// Truncate or extend the file referenced by a writable handle.
    pub fn truncate_handle(&mut self, handle: FileHandle, new_size: usize) -> Result<(), Error> {
        let (slot, node, _) = self.checked_handle(handle, true)?;
        self.resize_node(node, new_size)?;
        self.bump_node(node);
        if self.handles[slot].cursor > new_size {
            self.handles[slot].cursor = new_size;
        }
        Ok(())
    }

    /// Delete a file or an empty directory.
    pub fn unlink(&mut self, path: &str) -> Result<(), Error> {
        self.remove_internal(path, None)
    }

    /// Delete a regular file. Directories are rejected with
    /// [`Error::IsDirectory`].
    pub fn remove_file(&mut self, path: &str) -> Result<(), Error> {
        self.remove_internal(path, Some(SlotKind::File))
    }

    /// Delete an empty directory. Files are rejected with
    /// [`Error::NotDirectory`].
    pub fn remove_dir(&mut self, path: &str) -> Result<(), Error> {
        self.remove_internal(path, Some(SlotKind::Directory))
    }

    /// Rename or move a file or directory to a new path.
    ///
    /// The destination must not exist; this implementation deliberately does
    /// not replace an existing entry. Moving a directory into itself or one
    /// of its descendants returns [`Error::Cycle`]. Open handles remain
    /// attached to the moved node.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        let (source_components, source_count) = parse_path(from)?;
        let (target_components, target_count) = parse_path(to)?;
        if source_count == 0 || target_count == 0 {
            return Err(Error::RootProtected);
        }
        if source_components[..source_count] == target_components[..target_count] {
            let _ = self.resolve_node(from)?;
            return Ok(());
        }

        let source = self.resolve_node(from)?;
        let source_parent = self.resolve_parent(&source_components[..source_count])?.0;
        let (target_parent, target_name) =
            self.resolve_parent(&target_components[..target_count])?;
        if self.find_child(target_parent, target_name).is_some() {
            return Err(Error::AlreadyExists);
        }

        let mut ancestor = target_parent;
        loop {
            if ancestor == source {
                return Err(Error::Cycle);
            }
            if ancestor == 0 {
                break;
            }
            ancestor = self.nodes[ancestor as usize].parent;
        }

        self.detach_child(source_parent, source);
        set_node_name(&mut self.nodes[source as usize], target_name);
        self.link_child(target_parent, source);
        self.bump_node(source_parent);
        self.bump_node(target_parent);
        self.bump_node(source);
        Ok(())
    }

    /// Metadata for `path`.
    pub fn stat(&self, path: &str) -> Result<Stat, Error> {
        let node = self.resolve_node(path)?;
        Ok(self.stat_node(node)?)
    }

    /// Resolve a path to its stable node identifier.
    pub fn lookup(&self, path: &str) -> Result<NodeId, Error> {
        Ok(NodeId(self.resolve_node(path)?))
    }

    /// Metadata for the file referenced by an open handle.
    pub fn handle_stat(&self, handle: FileHandle) -> Result<Stat, Error> {
        let slot = self.handle_slot(handle)?;
        let node = self.handles[slot].node;
        if node as usize >= MAX_NODES || self.nodes[node as usize].kind != SlotKind::File {
            return Err(Error::StaleHandle);
        }
        self.stat_node(node)
    }

    /// Whether a path currently resolves to a file or directory.
    pub fn exists(&self, path: &str) -> bool {
        self.resolve_node(path).is_ok()
    }

    /// Visit direct children of a directory in creation order.
    ///
    /// Returns the number of children visited. The callback receives entries
    /// borrowing this filesystem; it must not mutate the filesystem (which
    /// is prevented by the shared borrow).
    pub fn list_dir<F>(&self, path: &str, mut callback: F) -> Result<usize, Error>
    where
        F: for<'a> FnMut(DirEntry<'a>),
    {
        let node = self.resolve_node(path)?;
        if self.nodes[node as usize].kind != SlotKind::Directory {
            return Err(Error::NotDirectory);
        }
        let mut count = 0usize;
        let mut child = self.nodes[node as usize].first_child;
        while child != NONE {
            let entry = &self.nodes[child as usize];
            let name = node_name(entry).map_err(|_| Error::InvalidName)?;
            callback(DirEntry {
                id: NodeId(child),
                name,
                kind: entry.kind.public().ok_or(Error::CorruptState)?,
                size: entry.size,
            });
            count += 1;
            child = entry.next_sibling;
        }
        Ok(count)
    }

    // ---- internal tree/nodes -------------------------------------------

    fn resolve_node(&self, path: &str) -> Result<u32, Error> {
        if MAX_NODES == 0 {
            return Err(Error::NotFound);
        }
        let (components, count) = parse_path(path)?;
        let mut node = 0u32;
        for (index, component) in components[..count].iter().enumerate() {
            let child = self.find_child(node, component).ok_or(Error::NotFound)?;
            if index + 1 < count && self.nodes[child as usize].kind != SlotKind::Directory {
                return Err(Error::NotDirectory);
            }
            node = child;
        }
        Ok(node)
    }

    fn resolve_parent<'a>(&self, components: &[&'a str]) -> Result<(u32, &'a str), Error> {
        if MAX_NODES == 0 {
            return Err(Error::NoSpace);
        }
        if components.is_empty() {
            return Err(Error::RootProtected);
        }
        let mut parent = 0u32;
        for component in &components[..components.len() - 1] {
            let child = self.find_child(parent, component).ok_or(Error::NotFound)?;
            if self.nodes[child as usize].kind != SlotKind::Directory {
                return Err(Error::NotDirectory);
            }
            parent = child;
        }
        Ok((parent, components[components.len() - 1]))
    }

    fn find_child(&self, parent: u32, name: &str) -> Option<u32> {
        let mut child = self.nodes.get(parent as usize)?.first_child;
        while child != NONE {
            let entry = self.nodes.get(child as usize)?;
            if node_name(entry).ok()? == name {
                return Some(child);
            }
            child = entry.next_sibling;
        }
        None
    }

    fn allocate_node(&mut self, parent: u32, name: &str, kind: SlotKind) -> Result<u32, Error> {
        validate_name(name)?;
        let mut index = 1usize;
        while index < MAX_NODES {
            if self.nodes[index].kind == SlotKind::Free {
                let node = &mut self.nodes[index];
                *node = Node::FREE;
                node.kind = kind;
                node.parent = parent;
                set_node_name(node, name);
                return Ok(index as u32);
            }
            index += 1;
        }
        Err(Error::NoSpace)
    }

    fn link_child(&mut self, parent: u32, child: u32) {
        let previous_last = self.nodes[parent as usize].last_child;
        self.nodes[child as usize].parent = parent;
        self.nodes[child as usize].next_sibling = NONE;
        if previous_last == NONE {
            self.nodes[parent as usize].first_child = child;
        } else {
            self.nodes[previous_last as usize].next_sibling = child;
        }
        self.nodes[parent as usize].last_child = child;
    }

    fn detach_child(&mut self, parent: u32, child: u32) {
        let mut previous = NONE;
        let mut current = self.nodes[parent as usize].first_child;
        while current != NONE {
            if current == child {
                let next = self.nodes[current as usize].next_sibling;
                if previous == NONE {
                    self.nodes[parent as usize].first_child = next;
                } else {
                    self.nodes[previous as usize].next_sibling = next;
                }
                if self.nodes[parent as usize].last_child == current {
                    self.nodes[parent as usize].last_child = previous;
                }
                self.nodes[current as usize].next_sibling = NONE;
                return;
            }
            previous = current;
            current = self.nodes[current as usize].next_sibling;
        }
    }

    fn create_file_node(&mut self, path: &str) -> Result<u32, Error> {
        let (components, count) = parse_path(path)?;
        if count == 0 {
            return Err(Error::AlreadyExists);
        }
        let (parent, name) = self.resolve_parent(&components[..count])?;
        if self.find_child(parent, name).is_some() {
            return Err(Error::AlreadyExists);
        }
        let node = self.allocate_node(parent, name, SlotKind::File)?;
        self.link_child(parent, node);
        self.bump_node(parent);
        self.bump_node(node);
        Ok(node)
    }

    fn remove_internal(&mut self, path: &str, expected: Option<SlotKind>) -> Result<(), Error> {
        let (components, count) = parse_path(path)?;
        if count == 0 {
            return Err(Error::RootProtected);
        }
        let (parent, name) = self.resolve_parent(&components[..count])?;
        let node = self.find_child(parent, name).ok_or(Error::NotFound)?;
        let kind = self.nodes[node as usize].kind;
        if let Some(expected) = expected {
            if kind != expected {
                return Err(match (expected, kind) {
                    (SlotKind::File, SlotKind::Directory) => Error::IsDirectory,
                    (SlotKind::Directory, SlotKind::File) => Error::NotDirectory,
                    _ => Error::NotFound,
                });
            }
        }
        if kind == SlotKind::Directory && self.nodes[node as usize].first_child != NONE {
            return Err(Error::NotEmpty);
        }

        self.detach_child(parent, node);
        self.bump_node(parent);
        if kind == SlotKind::File {
            self.free_file_blocks(node);
        }
        self.invalidate_handles_for_node(node);
        self.nodes[node as usize] = Node::FREE;
        Ok(())
    }

    fn stat_node(&self, node: u32) -> Result<Stat, Error> {
        if node as usize >= MAX_NODES {
            return Err(Error::NotFound);
        }
        let entry = &self.nodes[node as usize];
        let kind = entry.kind.public().ok_or(Error::NotFound)?;
        Ok(Stat {
            id: NodeId(node),
            kind,
            size: if kind == NodeKind::File {
                entry.size
            } else {
                0
            },
            version: entry.version,
        })
    }

    fn bump_node(&mut self, node: u32) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.generation = 1;
        }
        if let Some(entry) = self.nodes.get_mut(node as usize) {
            entry.version = self.generation;
        }
    }

    // ---- internal file data --------------------------------------------

    fn blocks_for_size(size: usize) -> usize {
        if size == 0 {
            0
        } else {
            size.saturating_add(BLOCK_SIZE - 1) / BLOCK_SIZE
        }
    }

    fn block_at(&self, node: u32, index: usize) -> Option<u32> {
        let mut block = self.nodes[node as usize].first_block;
        let mut current = 0usize;
        while current < index {
            if block == NONE {
                return None;
            }
            block = self.blocks[block as usize].next;
            current += 1;
        }
        (block != NONE).then_some(block)
    }

    fn alloc_block(&mut self) -> Result<u32, Error> {
        if self.free_head == NONE || self.free_blocks == 0 {
            return Err(Error::NoSpace);
        }
        let block = self.free_head;
        self.free_head = self.blocks[block as usize].next;
        self.blocks[block as usize].next = NONE;
        self.blocks[block as usize].data = [0; BLOCK_SIZE];
        self.free_blocks -= 1;
        Ok(block)
    }

    fn free_file_blocks(&mut self, node: u32) {
        let mut block = self.nodes[node as usize].first_block;
        self.nodes[node as usize].first_block = NONE;
        while block != NONE {
            let next = self.blocks[block as usize].next;
            self.blocks[block as usize].next = self.free_head;
            self.free_head = block;
            self.free_blocks += 1;
            block = next;
        }
    }

    fn resize_node(&mut self, node: u32, new_size: usize) -> Result<(), Error> {
        let capacity = self.data_capacity();
        if new_size > capacity {
            return Err(Error::NoSpace);
        }
        let old_size = self.nodes[node as usize].size;
        if new_size == old_size {
            return Ok(());
        }
        let old_blocks = Self::blocks_for_size(old_size);
        let new_blocks = Self::blocks_for_size(new_size);

        if new_blocks > old_blocks {
            let additional = new_blocks - old_blocks;
            if self.free_blocks < additional {
                return Err(Error::NoSpace);
            }
            let mut tail = if old_blocks == 0 {
                NONE
            } else {
                self.block_at(node, old_blocks - 1)
                    .ok_or(Error::CorruptState)?
            };
            for _ in 0..additional {
                let block = self.alloc_block()?;
                if tail == NONE {
                    self.nodes[node as usize].first_block = block;
                } else {
                    self.blocks[tail as usize].next = block;
                }
                tail = block;
            }
        }

        if new_size > old_size {
            // Newly allocated blocks are already zero-filled. Only the old
            // partial tail block can contain stale bytes in the grown gap.
            let offset = old_size % BLOCK_SIZE;
            if offset != 0 {
                let block = self
                    .block_at(node, old_size / BLOCK_SIZE)
                    .ok_or(Error::CorruptState)?;
                let delta = new_size - old_size;
                let end = core::cmp::min(BLOCK_SIZE, offset.saturating_add(delta));
                self.blocks[block as usize].data[offset..end].fill(0);
            }
        } else {
            if new_size % BLOCK_SIZE != 0 && new_blocks > 0 {
                let block = self
                    .block_at(node, new_blocks - 1)
                    .ok_or(Error::CorruptState)?;
                let offset = new_size % BLOCK_SIZE;
                self.blocks[block as usize].data[offset..BLOCK_SIZE].fill(0);
            }
            let mut free_start = if new_blocks == 0 {
                self.nodes[node as usize].first_block
            } else {
                let block = self
                    .block_at(node, new_blocks - 1)
                    .ok_or(Error::CorruptState)?;
                let next = self.blocks[block as usize].next;
                self.blocks[block as usize].next = NONE;
                next
            };
            if new_blocks == 0 {
                self.nodes[node as usize].first_block = NONE;
            }
            while free_start != NONE {
                let next = self.blocks[free_start as usize].next;
                self.blocks[free_start as usize].next = self.free_head;
                self.free_head = free_start;
                self.free_blocks += 1;
                free_start = next;
            }
        }
        self.nodes[node as usize].size = new_size;
        Ok(())
    }

    fn write_node_bytes(&mut self, node: u32, offset: usize, data: &[u8]) -> Result<(), Error> {
        let mut block_index = offset / BLOCK_SIZE;
        let mut block = self
            .block_at(node, block_index)
            .ok_or(Error::CorruptState)?;
        let mut in_block = offset % BLOCK_SIZE;
        let mut source = 0usize;
        while source < data.len() {
            let count = core::cmp::min(BLOCK_SIZE - in_block, data.len() - source);
            self.blocks[block as usize].data[in_block..in_block + count]
                .copy_from_slice(&data[source..source + count]);
            source += count;
            in_block += count;
            if in_block == BLOCK_SIZE && source < data.len() {
                block_index += 1;
                block = self
                    .block_at(node, block_index)
                    .ok_or(Error::CorruptState)?;
                in_block = 0;
            }
        }
        Ok(())
    }

    fn read_node_bytes(&self, node: u32, offset: usize, out: &mut [u8]) -> Result<(), Error> {
        let mut block_index = offset / BLOCK_SIZE;
        let mut block = self
            .block_at(node, block_index)
            .ok_or(Error::CorruptState)?;
        let mut in_block = offset % BLOCK_SIZE;
        let mut target = 0usize;
        while target < out.len() {
            let count = core::cmp::min(BLOCK_SIZE - in_block, out.len() - target);
            out[target..target + count]
                .copy_from_slice(&self.blocks[block as usize].data[in_block..in_block + count]);
            target += count;
            in_block += count;
            if in_block == BLOCK_SIZE && target < out.len() {
                block_index += 1;
                block = self
                    .block_at(node, block_index)
                    .ok_or(Error::CorruptState)?;
                in_block = 0;
            }
        }
        Ok(())
    }

    // ---- internal handles ----------------------------------------------

    fn free_handle_slot(&self) -> Option<usize> {
        self.handles.iter().position(|slot| !slot.active)
    }

    fn install_handle(&mut self, slot: usize, node: u32, mode: OpenMode) -> FileHandle {
        let entry = &mut self.handles[slot];
        entry.active = true;
        entry.mode = mode;
        entry.node = node;
        entry.cursor = 0;
        entry.tag = next_tag(entry.tag);
        FileHandle {
            slot: slot as u32,
            tag: entry.tag,
        }
    }

    fn handle_slot(&self, handle: FileHandle) -> Result<usize, Error> {
        let slot = handle.slot as usize;
        if slot >= MAX_HANDLES {
            return Err(Error::StaleHandle);
        }
        let entry = &self.handles[slot];
        if !entry.active || entry.tag != handle.tag {
            return Err(Error::StaleHandle);
        }
        Ok(slot)
    }

    fn checked_handle(
        &self,
        handle: FileHandle,
        write: bool,
    ) -> Result<(usize, u32, OpenMode), Error> {
        let slot = self.handle_slot(handle)?;
        let entry = &self.handles[slot];
        if write {
            if !entry.mode.can_write() {
                return Err(Error::AccessDenied);
            }
        } else if !entry.mode.can_read() {
            return Err(Error::AccessDenied);
        }
        if entry.node as usize >= MAX_NODES
            || self.nodes[entry.node as usize].kind != SlotKind::File
        {
            return Err(Error::StaleHandle);
        }
        Ok((slot, entry.node, entry.mode))
    }

    fn invalidate_handles_for_node(&mut self, node: u32) {
        for slot in &mut self.handles {
            if slot.active && slot.node == node {
                slot.active = false;
                slot.node = NONE;
                slot.cursor = 0;
                slot.tag = next_tag(slot.tag);
            }
        }
    }
}

impl<const DATA_BLOCKS: usize, const MAX_NODES: usize, const MAX_HANDLES: usize> Default
    for RamFs<DATA_BLOCKS, MAX_NODES, MAX_HANDLES>
{
    fn default() -> Self {
        Self::new()
    }
}

fn next_tag(tag: u32) -> u32 {
    let next = tag.wrapping_add(1);
    if next == 0 {
        1
    } else {
        next
    }
}

fn validate_name(name: &str) -> Result<(), Error> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(Error::InvalidName);
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(Error::NameTooLong);
    }
    if name
        .bytes()
        .any(|byte| byte == 0 || byte < 0x20 || byte == 0x7f || byte == b':')
    {
        return Err(Error::InvalidName);
    }
    Ok(())
}

fn parse_path<'a>(path: &'a str) -> Result<([&'a str; MAX_PATH_COMPONENTS], usize), Error> {
    if path.len() > MAX_PATH_BYTES {
        return Err(Error::PathTooLong);
    }
    let mut components: [&'a str; MAX_PATH_COMPONENTS] = [""; MAX_PATH_COMPONENTS];
    let mut count = 0usize;
    for component in path.split(['/', '\\']) {
        match component {
            "" | "." => {}
            ".." => {
                if count > 0 {
                    count -= 1;
                }
            }
            name => {
                validate_name(name)?;
                if count >= MAX_PATH_COMPONENTS {
                    return Err(Error::TooManyComponents);
                }
                components[count] = name;
                count += 1;
            }
        }
    }
    Ok((components, count))
}

fn set_node_name(node: &mut Node, name: &str) {
    let bytes = name.as_bytes();
    node.name_len = bytes.len() as u16;
    node.name[..bytes.len()].copy_from_slice(bytes);
    for byte in &mut node.name[bytes.len()..] {
        *byte = 0;
    }
}

fn node_name(node: &Node) -> Result<&str, core::str::Utf8Error> {
    core::str::from_utf8(&node.name[..node.name_len as usize])
}
