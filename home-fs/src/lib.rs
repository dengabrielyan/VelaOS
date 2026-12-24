// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-home-fs` — a small, self-contained user home directory tree.
//!
//! The crate is `#![no_std]`, has no dependencies and no allocator
//! requirement. A [`Home`] stores up to [`MAX_OBJECTS`] objects (including the
//! root directory), names of up to [`MAX_NAME_BYTES`] UTF-8 bytes and up to
//! [`MAX_DATA_BYTES`] bytes of file content. Its on-disk form is always
//! exactly [`IMAGE_SIZE`] bytes, protected by a CRC32 checksum and strict
//! structural validation.
//!
//! File content is arbitrary bytes. Empty files are allowed; nothing in this
//! layer constrains the encoding or size of file bytes beyond
//! [`MAX_DATA_BYTES`] for the complete tree.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

/// Identifier of the root directory (`Desktop`).
pub const ROOT: u16 = 0;

/// Name of the root directory.
pub const ROOT_NAME: &str = "Desktop";

/// Exact size of an encoded home image.
pub const IMAGE_SIZE: usize = 65_536;

/// Maximum number of object slots, including [`ROOT`].
pub const MAX_OBJECTS: usize = 128;

/// Maximum UTF-8 byte length of one file or directory name.
pub const MAX_NAME_BYTES: usize = 96;

/// Maximum total bytes of all files in one [`Home`].
pub const MAX_DATA_BYTES: usize = 48 * 1024;

const MAGIC: [u8; 8] = *b"RUSTHOME";
const VERSION: u16 = 1;
const HEADER_SIZE: usize = 16;
const RECORD_HEADER_SIZE: usize = 8;
const CHECKSUM_SIZE: usize = 4;
const BODY_LIMIT: usize = IMAGE_SIZE - CHECKSUM_SIZE;

const KIND_FREE: u8 = 0;
const KIND_DIR: u8 = 1;
const KIND_FILE: u8 = 2;

/// Errors returned by [`Home`] operations and image validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// An encoded or decoded image buffer was not exactly [`IMAGE_SIZE`] bytes.
    InvalidLength {
        /// Required length ([`IMAGE_SIZE`]).
        expected: usize,
        /// Length of the supplied buffer.
        actual: usize,
    },
    /// The name is empty, is `.` or `..`, or contains `/`, `\`, or NUL.
    InvalidName,
    /// The name exceeds [`MAX_NAME_BYTES`] UTF-8 bytes.
    NameTooLong,
    /// Another child of the same parent already has this exact name.
    NameConflict,
    /// The requested object or parent does not exist.
    NotFound,
    /// The requested parent is a file rather than a directory.
    NotDirectory,
    /// The requested object is a directory, not a file.
    IsDirectory,
    /// A directory still has children and cannot be removed.
    DirectoryNotEmpty,
    /// The root directory cannot be renamed, moved, or removed.
    RootProtected,
    /// The move would place a directory inside itself or a descendant.
    Cycle,
    /// All [`MAX_OBJECTS`] slots are in use.
    TooManyEntries,
    /// The tree does not have enough file-data capacity.
    NoSpace,
    /// The image does not start with the RustOS home magic.
    BadMagic,
    /// The image uses a format version this library does not support.
    UnsupportedVersion(u16),
    /// The image checksum does not match its contents.
    ChecksumMismatch,
    /// The checksum matched, but the image violates the format or tree rules.
    CorruptImage(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength { expected, actual } => {
                write!(
                    f,
                    "invalid image length: expected {expected} bytes, got {actual}"
                )
            }
            Self::InvalidName => f.write_str("invalid name"),
            Self::NameTooLong => write!(f, "name is longer than {MAX_NAME_BYTES} bytes"),
            Self::NameConflict => f.write_str("a sibling with this name already exists"),
            Self::NotFound => f.write_str("object not found"),
            Self::NotDirectory => f.write_str("object is not a directory"),
            Self::IsDirectory => f.write_str("object is a directory"),
            Self::DirectoryNotEmpty => f.write_str("directory is not empty"),
            Self::RootProtected => f.write_str("the root directory is protected"),
            Self::Cycle => f.write_str("move would create a directory cycle"),
            Self::TooManyEntries => write!(f, "object limit of {MAX_OBJECTS} reached"),
            Self::NoSpace => write!(f, "file data limit of {MAX_DATA_BYTES} bytes reached"),
            Self::BadMagic => f.write_str("bad home image magic"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported home image version {version}")
            }
            Self::ChecksumMismatch => f.write_str("home image checksum mismatch"),
            Self::CorruptImage(reason) => write!(f, "corrupt home image: {reason}"),
        }
    }
}

impl core::error::Error for Error {}

/// One visible directory entry returned by [`Home::entry`] or
/// [`Home::children`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Stable slot identifier while this tree remains in memory.
    pub id: u16,
    /// Identifier of the containing directory.
    pub parent: u16,
    /// UTF-8 name.
    pub name: &'a str,
    /// Whether the entry is a directory.
    pub dir: bool,
    /// File length in bytes; zero for directories.
    pub size: usize,
}

#[derive(Clone, Copy)]
struct Slot {
    name: [u8; MAX_NAME_BYTES],
    parent: u16,
    data_start: u16,
    data_len: u16,
    name_len: u8,
    kind: u8,
}

impl Slot {
    const EMPTY: Self = Self {
        name: [0; MAX_NAME_BYTES],
        parent: 0,
        data_start: 0,
        data_len: 0,
        name_len: 0,
        kind: KIND_FREE,
    };

    const fn root() -> Self {
        let mut slot = Self::EMPTY;
        slot.kind = KIND_DIR;
        slot.parent = ROOT;
        slot.name_len = ROOT_NAME.len() as u8;
        let source = ROOT_NAME.as_bytes();
        let mut i = 0;
        while i < source.len() {
            slot.name[i] = source[i];
            i += 1;
        }
        slot
    }

    fn active(&self) -> bool {
        self.kind != KIND_FREE
    }

    fn name_bytes(&self) -> &[u8] {
        &self.name[..self.name_len as usize]
    }

    fn name_str(&self) -> &str {
        core::str::from_utf8(self.name_bytes()).unwrap_or("")
    }

    fn entry(&self, id: u16) -> Entry<'_> {
        Entry {
            id,
            parent: self.parent,
            name: self.name_str(),
            dir: self.kind == KIND_DIR,
            size: if self.kind == KIND_FILE {
                self.data_len as usize
            } else {
                0
            },
        }
    }
}

/// A user's home directory tree held in a fixed, allocator-free structure.
///
/// `Home` itself is about 62 KiB. In a kernel, keep it in static storage or
/// behind the kernel's allocator rather than constructing it on a small
/// kernel stack. Encoding and decoding do not create an image-sized temporary.
pub struct Home {
    entries: [Slot; MAX_OBJECTS],
    data: [u8; MAX_DATA_BYTES],
    data_used: u16,
}

impl Default for Home {
    fn default() -> Self {
        Self::new()
    }
}

impl Home {
    /// Creates an empty home with the root directory `Desktop` ([`ROOT`]).
    pub const fn new() -> Self {
        let mut entries = [Slot::EMPTY; MAX_OBJECTS];
        entries[ROOT as usize] = Slot::root();
        Self {
            entries,
            data: [0; MAX_DATA_BYTES],
            data_used: 0,
        }
    }

    /// Creates a directory under `parent`.
    ///
    /// Names are compared exactly and case-sensitively within one parent.
    pub fn mkdir(&mut self, parent: u16, name: &str) -> Result<u16, Error> {
        let name_len = validate_name(name)?;
        self.require_dir(parent)?;
        if self.name_conflicts(parent, name.as_bytes(), None) {
            return Err(Error::NameConflict);
        }
        let index = self.find_free()?;
        let mut slot = Slot::EMPTY;
        slot.parent = parent;
        slot.kind = KIND_DIR;
        slot.name_len = name_len as u8;
        slot.name[..name_len].copy_from_slice(name.as_bytes());
        self.entries[index] = slot;
        Ok(index as u16)
    }

    /// Creates a file with initial `bytes` under `parent`.
    pub fn create(&mut self, parent: u16, name: &str, bytes: &[u8]) -> Result<u16, Error> {
        let name_len = validate_name(name)?;
        self.require_dir(parent)?;
        if self.name_conflicts(parent, name.as_bytes(), None) {
            return Err(Error::NameConflict);
        }
        let index = self.find_free()?;

        let used = self.data_used as usize;
        if bytes.len() > MAX_DATA_BYTES - used {
            return Err(Error::NoSpace);
        }
        let insert_at = self.entries[..index]
            .iter()
            .filter(|slot| slot.kind == KIND_FILE)
            .map(|slot| slot.data_len as usize)
            .sum::<usize>();
        let file_len = bytes.len();

        self.data.copy_within(insert_at..used, insert_at + file_len);
        self.data[insert_at..insert_at + file_len].copy_from_slice(bytes);
        for slot in &mut self.entries[index + 1..] {
            if slot.kind == KIND_FILE {
                slot.data_start = (slot.data_start as usize + file_len) as u16;
            }
        }

        let mut slot = Slot::EMPTY;
        slot.parent = parent;
        slot.kind = KIND_FILE;
        slot.name_len = name_len as u8;
        slot.name[..name_len].copy_from_slice(name.as_bytes());
        slot.data_start = insert_at as u16;
        slot.data_len = file_len as u16;
        self.entries[index] = slot;
        self.data_used = (used + file_len) as u16;
        Ok(index as u16)
    }

    /// Renames an existing non-root object.
    pub fn rename(&mut self, id: u16, name: &str) -> Result<(), Error> {
        if id == ROOT {
            return Err(Error::RootProtected);
        }
        let index = id as usize;
        let slot = match self.entries.get(index) {
            Some(slot) if slot.active() => *slot,
            _ => return Err(Error::NotFound),
        };
        let name_len = validate_name(name)?;
        if self.name_conflicts(slot.parent, name.as_bytes(), Some(id)) {
            return Err(Error::NameConflict);
        }

        let target = &mut self.entries[index];
        target.name[..name_len].copy_from_slice(name.as_bytes());
        target.name[name_len..].fill(0);
        target.name_len = name_len as u8;
        Ok(())
    }

    /// Removes a file or an empty directory. Non-empty directories are kept.
    pub fn remove(&mut self, id: u16) -> Result<(), Error> {
        if id == ROOT {
            return Err(Error::RootProtected);
        }
        let index = id as usize;
        let slot = match self.entries.get(index) {
            Some(slot) if slot.active() => *slot,
            _ => return Err(Error::NotFound),
        };

        if slot.kind == KIND_DIR {
            if self.has_children(id) {
                return Err(Error::DirectoryNotEmpty);
            }
            self.entries[index] = Slot::EMPTY;
            return Ok(());
        }

        let used = self.data_used as usize;
        let start = slot.data_start as usize;
        let len = slot.data_len as usize;
        let end = match start.checked_add(len) {
            Some(end) if end <= used => end,
            _ => {
                return Err(Error::CorruptImage(
                    "in-memory file data layout is inconsistent",
                ))
            }
        };

        self.data.copy_within(end..used, start);
        if len != 0 {
            self.data[used - len..used].fill(0);
        }
        self.data_used = (used - len) as u16;
        for slot in &mut self.entries[index + 1..] {
            if slot.kind == KIND_FILE {
                slot.data_start = (slot.data_start as usize - len) as u16;
            }
        }
        self.entries[index] = Slot::EMPTY;
        Ok(())
    }

    /// Moves an object under another existing directory.
    pub fn move_to(&mut self, id: u16, parent: u16) -> Result<(), Error> {
        if id == ROOT {
            return Err(Error::RootProtected);
        }
        let index = id as usize;
        let slot = match self.entries.get(index) {
            Some(slot) if slot.active() => *slot,
            _ => return Err(Error::NotFound),
        };
        self.require_dir(parent)?;
        if slot.parent == parent {
            return Ok(());
        }

        let mut ancestor = parent;
        let mut steps = 0usize;
        while ancestor != ROOT {
            if ancestor == id {
                return Err(Error::Cycle);
            }
            steps += 1;
            if steps > MAX_OBJECTS {
                return Err(Error::Cycle);
            }
            let parent_slot = match self.entries.get(ancestor as usize) {
                Some(slot) if slot.kind == KIND_DIR => slot,
                _ => return Err(Error::NotFound),
            };
            ancestor = parent_slot.parent;
        }

        if self.name_conflicts(parent, slot.name_bytes(), Some(id)) {
            return Err(Error::NameConflict);
        }
        self.entries[index].parent = parent;
        Ok(())
    }

    /// Copies a file or a complete directory tree under `dest_parent`.
    ///
    /// The copied top-level object receives `new_name`; descendants keep their
    /// names and relative structure. The returned identifier is the new
    /// top-level object. Copying a directory into itself or a descendant is
    /// rejected with [`Error::Cycle`]; this also rejects copying [`ROOT`],
    /// since every directory is the root or one of its descendants.
    ///
    /// All name, cycle, object-slot and data-capacity checks complete before
    /// any mutation. On error, both the tree and its encoded image stay
    /// unchanged. The traversal is iterative and uses fixed arrays only.
    pub fn copy_to(&mut self, id: u16, dest_parent: u16, new_name: &str) -> Result<u16, Error> {
        let source = match self.entries.get(id as usize) {
            Some(slot) if slot.active() => *slot,
            _ => return Err(Error::NotFound),
        };
        self.require_dir(dest_parent)?;
        let new_name_len = validate_name(new_name)?;

        if source.kind == KIND_DIR {
            let mut cursor = dest_parent;
            let mut steps = 0usize;
            loop {
                if cursor == id {
                    return Err(Error::Cycle);
                }
                if cursor == ROOT {
                    break;
                }
                steps += 1;
                if steps > MAX_OBJECTS {
                    return Err(Error::Cycle);
                }
                cursor = match self.entries.get(cursor as usize) {
                    Some(slot) if slot.kind == KIND_DIR => slot.parent,
                    _ => return Err(Error::NotFound),
                };
            }
        }
        if self.name_conflicts(dest_parent, new_name.as_bytes(), None) {
            return Err(Error::NameConflict);
        }

        // Preflight with fixed storage: free slot list, old->new ID map and an
        // explicit breadth-first queue. At most 768 bytes of arrays are used,
        // and every node is visited once without recursion.
        let mut free_slots = [0u16; MAX_OBJECTS];
        let mut free_count = 0usize;
        for (index, slot) in self.entries.iter().enumerate().skip(1) {
            if !slot.active() {
                free_slots[free_count] = index as u16;
                free_count += 1;
            }
        }

        let mut old_to_new = [u16::MAX; MAX_OBJECTS];
        let mut queue = [0u16; MAX_OBJECTS];
        queue[0] = id;
        let mut head = 0usize;
        let mut tail = 1usize;
        let remaining_data = MAX_DATA_BYTES - self.data_used as usize;
        let mut added_data = 0usize;

        while head < tail {
            let queue_pos = head;
            let source_id = queue[head];
            head += 1;

            if queue_pos >= free_count {
                return Err(Error::TooManyEntries);
            }
            old_to_new[source_id as usize] = free_slots[queue_pos];

            let source_slot = self.entries[source_id as usize];
            if source_slot.kind == KIND_FILE {
                let len = source_slot.data_len as usize;
                if len > remaining_data - added_data {
                    return Err(Error::NoSpace);
                }
                added_data += len;
            }

            for (index, child) in self.entries.iter().enumerate().skip(1) {
                if child.active() && child.parent == source_id {
                    if tail >= MAX_OBJECTS {
                        return Err(Error::CorruptImage("in-memory tree is inconsistent"));
                    }
                    queue[tail] = index as u16;
                    tail += 1;
                }
            }
        }

        // Every check above succeeded. The commit below is infallible.
        // New IDs come from free_slots in ascending order, so queue order is
        // also ascending target-ID order; inserting each file blob at its
        // canonical position keeps all existing and new data packed by ID.
        let new_id = old_to_new[id as usize];
        for (queue_pos, &source_id) in queue.iter().take(tail).enumerate() {
            let source_slot = self.entries[source_id as usize];
            let target_id = old_to_new[source_id as usize] as usize;
            let target_parent = if queue_pos == 0 {
                dest_parent
            } else {
                old_to_new[source_slot.parent as usize]
            };

            let mut target = Slot::EMPTY;
            target.parent = target_parent;
            target.kind = source_slot.kind;
            if queue_pos == 0 {
                target.name_len = new_name_len as u8;
                target.name[..new_name_len].copy_from_slice(new_name.as_bytes());
            } else {
                let name_len = source_slot.name_len as usize;
                target.name_len = source_slot.name_len;
                target.name[..name_len].copy_from_slice(&source_slot.name[..name_len]);
            }

            if source_slot.kind == KIND_FILE {
                let len = source_slot.data_len as usize;
                let used = self.data_used as usize;
                let insert_at = self.entries[..target_id]
                    .iter()
                    .filter(|slot| slot.kind == KIND_FILE)
                    .map(|slot| slot.data_len as usize)
                    .sum::<usize>();

                self.data.copy_within(insert_at..used, insert_at + len);
                for entry in &mut self.entries[target_id + 1..] {
                    if entry.kind == KIND_FILE {
                        entry.data_start = (entry.data_start as usize + len) as u16;
                    }
                }

                // Insertions for lower IDs may have moved the source blob;
                // read its current offset after updating all higher slots.
                let moved_source = self.entries[source_id as usize];
                let source_start = moved_source.data_start as usize;
                let source_len = moved_source.data_len as usize;
                self.data
                    .copy_within(source_start..source_start + source_len, insert_at);

                target.data_start = insert_at as u16;
                target.data_len = source_slot.data_len;
                self.data_used = (used + len) as u16;
            }
            self.entries[target_id] = target;
        }

        Ok(new_id)
    }

    /// Replaces the contents of a file.
    pub fn write(&mut self, id: u16, bytes: &[u8]) -> Result<(), Error> {
        let index = id as usize;
        let slot = match self.entries.get(index) {
            Some(slot) if slot.kind == KIND_FILE => *slot,
            Some(slot) if slot.kind == KIND_DIR => return Err(Error::IsDirectory),
            _ => return Err(Error::NotFound),
        };

        let used = self.data_used as usize;
        let start = slot.data_start as usize;
        let old_len = slot.data_len as usize;
        let new_len = bytes.len();
        let others = used.checked_sub(old_len).ok_or(Error::CorruptImage(
            "in-memory file data layout is inconsistent",
        ))?;
        if new_len > MAX_DATA_BYTES - others {
            return Err(Error::NoSpace);
        }

        if new_len == old_len {
            self.data[start..start + new_len].copy_from_slice(bytes);
            return Ok(());
        }

        if new_len > old_len {
            let delta = new_len - old_len;
            self.data
                .copy_within(start + old_len..used, start + new_len);
            self.data[start..start + new_len].copy_from_slice(bytes);
            self.data_used = (used + delta) as u16;
            self.entries[index].data_len = new_len as u16;
            for entry in &mut self.entries[index + 1..] {
                if entry.kind == KIND_FILE {
                    entry.data_start = (entry.data_start as usize + delta) as u16;
                }
            }
        } else {
            let delta = old_len - new_len;
            self.data
                .copy_within(start + old_len..used, start + new_len);
            self.data[start..start + new_len].copy_from_slice(bytes);
            self.data[used - delta..used].fill(0);
            self.data_used = (used - delta) as u16;
            self.entries[index].data_len = new_len as u16;
            for entry in &mut self.entries[index + 1..] {
                if entry.kind == KIND_FILE {
                    entry.data_start = (entry.data_start as usize - delta) as u16;
                }
            }
        }
        Ok(())
    }

    /// Returns a file's bytes, or `None` for directories and missing objects.
    pub fn file(&self, id: u16) -> Option<&[u8]> {
        let slot = self.entries.get(id as usize)?;
        if slot.kind != KIND_FILE {
            return None;
        }
        let start = slot.data_start as usize;
        let end = start.checked_add(slot.data_len as usize)?;
        self.data.get(start..end)
    }

    /// Looks up a direct child of `parent` by exact UTF-8 name.
    pub fn lookup(&self, parent: u16, name: &str) -> Option<u16> {
        if !self.is_dir(parent) {
            return None;
        }
        let wanted = name.as_bytes();
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(index, slot)| {
                (slot.active() && slot.parent == parent && slot.name_bytes() == wanted)
                    .then_some(index as u16)
            })
    }

    /// Returns metadata for an active object, including [`ROOT`].
    pub fn entry(&self, id: u16) -> Option<Entry<'_>> {
        let slot = self.entries.get(id as usize)?;
        slot.active().then(|| slot.entry(id))
    }

    /// Iterates over direct children of a directory in ascending slot order.
    ///
    /// A file or missing parent yields an empty iterator.
    pub fn children(&self, parent: u16) -> impl Iterator<Item = Entry<'_>> {
        let is_directory = self.is_dir(parent);
        self.entries
            .iter()
            .enumerate()
            .filter_map(move |(index, slot)| {
                if is_directory && index != ROOT as usize && slot.active() && slot.parent == parent
                {
                    Some(slot.entry(index as u16))
                } else {
                    None
                }
            })
    }

    /// Encodes the complete tree into exactly [`IMAGE_SIZE`] bytes.
    pub fn encode(&self, out: &mut [u8]) -> Result<(), Error> {
        if out.len() != IMAGE_SIZE {
            return Err(Error::InvalidLength {
                expected: IMAGE_SIZE,
                actual: out.len(),
            });
        }
        self.check_invariants()?;

        let slot_count = self
            .entries
            .iter()
            .rposition(|slot| slot.active())
            .map(|index| index + 1)
            .unwrap_or(1);
        let mut records_len = 0usize;
        for slot in &self.entries[..slot_count] {
            records_len = records_len
                .checked_add(RECORD_HEADER_SIZE)
                .ok_or(Error::CorruptImage("record layout overflows"))?;
            if slot.active() {
                records_len = records_len
                    .checked_add(slot.name_len as usize)
                    .ok_or(Error::CorruptImage("record layout overflows"))?;
            }
        }
        let data_at = HEADER_SIZE
            .checked_add(records_len)
            .ok_or(Error::CorruptImage("image layout overflows"))?;
        let data_end = data_at
            .checked_add(self.data_used as usize)
            .ok_or(Error::CorruptImage("image layout overflows"))?;
        if data_end > BODY_LIMIT {
            return Err(Error::CorruptImage("image layout overflows"));
        }

        out.fill(0);
        out[..MAGIC.len()].copy_from_slice(&MAGIC);
        put_u16(out, 8, VERSION);
        put_u16(out, 10, slot_count as u16);
        put_u32(out, 12, self.data_used as u32);

        let mut at = HEADER_SIZE;
        for slot in &self.entries[..slot_count] {
            put_u16(out, at, slot.parent);
            out[at + 2] = slot.kind;
            let name_len = if slot.active() {
                slot.name_len as usize
            } else {
                0
            };
            out[at + 3] = name_len as u8;
            let file_len = if slot.kind == KIND_FILE {
                slot.data_len as u32
            } else {
                0
            };
            put_u32(out, at + 4, file_len);
            at += RECORD_HEADER_SIZE;
            if name_len != 0 {
                out[at..at + name_len].copy_from_slice(&slot.name[..name_len]);
                at += name_len;
            }
        }
        debug_assert_eq!(at, data_at);
        out[data_at..data_end].copy_from_slice(&self.data[..self.data_used as usize]);

        let checksum = crc32(&out[..BODY_LIMIT]);
        put_u32(out, BODY_LIMIT, checksum);
        Ok(())
    }

    /// Validates and loads an image of exactly [`IMAGE_SIZE`] bytes.
    ///
    /// Validation completes before `self` is touched. On any error the
    /// previous contents remain unchanged.
    pub fn decode(&mut self, input: &[u8]) -> Result<(), Error> {
        let validated = validate_image(input)?;

        self.entries.fill(Slot::EMPTY);
        self.data.fill(0);
        self.data_used = 0;

        let mut at = HEADER_SIZE;
        let mut data_at = 0usize;
        for id in 0..validated.slot_count {
            let parent = get_u16(input, at);
            let kind = input[at + 2];
            let name_len = input[at + 3] as usize;
            let file_len = get_u32(input, at + 4) as usize;
            let name_at = at + RECORD_HEADER_SIZE;

            let mut slot = Slot::EMPTY;
            slot.parent = parent;
            slot.kind = kind;
            slot.name_len = name_len as u8;
            if kind != KIND_FREE {
                slot.name[..name_len].copy_from_slice(&input[name_at..name_at + name_len]);
            }
            if kind == KIND_FILE {
                slot.data_start = data_at as u16;
                slot.data_len = file_len as u16;
                let input_at = validated.records_end + data_at;
                self.data[data_at..data_at + file_len]
                    .copy_from_slice(&input[input_at..input_at + file_len]);
                data_at += file_len;
            }
            self.entries[id] = slot;
            at = name_at + name_len;
        }
        self.data_used = data_at as u16;
        debug_assert_eq!(data_at, validated.data_len);
        Ok(())
    }

    fn require_dir(&self, id: u16) -> Result<(), Error> {
        match self.entries.get(id as usize) {
            Some(slot) if slot.kind == KIND_DIR => Ok(()),
            Some(slot) if slot.kind == KIND_FILE => Err(Error::NotDirectory),
            _ => Err(Error::NotFound),
        }
    }

    fn is_dir(&self, id: u16) -> bool {
        matches!(self.entries.get(id as usize), Some(slot) if slot.kind == KIND_DIR)
    }

    fn find_free(&self) -> Result<usize, Error> {
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(index, slot)| (!slot.active()).then_some(index))
            .ok_or(Error::TooManyEntries)
    }

    fn name_conflicts(&self, parent: u16, name: &[u8], skip: Option<u16>) -> bool {
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .any(|(index, slot)| {
                slot.active()
                    && slot.parent == parent
                    && !matches!(skip, Some(id) if id == index as u16)
                    && slot.name_bytes() == name
            })
    }

    fn has_children(&self, parent: u16) -> bool {
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .any(|(_, slot)| slot.active() && slot.parent == parent)
    }

    fn check_invariants(&self) -> Result<(), Error> {
        let bad = || Error::CorruptImage("in-memory tree is inconsistent");
        if self.data_used as usize > MAX_DATA_BYTES {
            return Err(bad());
        }

        let root = &self.entries[ROOT as usize];
        if root.kind != KIND_DIR
            || root.parent != ROOT
            || root.data_start != 0
            || root.data_len != 0
            || root.name_bytes() != ROOT_NAME.as_bytes()
        {
            return Err(bad());
        }

        let mut file_cursor = 0usize;
        for (index, slot) in self.entries.iter().enumerate() {
            match slot.kind {
                KIND_FREE => {
                    if slot.parent != 0
                        || slot.data_start != 0
                        || slot.data_len != 0
                        || slot.name_len != 0
                    {
                        return Err(bad());
                    }
                }
                KIND_DIR => {
                    if index != ROOT as usize {
                        if !slot_has_valid_name(slot) {
                            return Err(bad());
                        }
                        let parent = slot.parent as usize;
                        if parent >= MAX_OBJECTS
                            || parent == index
                            || self.entries[parent].kind != KIND_DIR
                        {
                            return Err(bad());
                        }
                    }
                    if slot.data_start != 0 || slot.data_len != 0 {
                        return Err(bad());
                    }
                }
                KIND_FILE => {
                    if index == ROOT as usize || !slot_has_valid_name(slot) {
                        return Err(bad());
                    }
                    let parent = slot.parent as usize;
                    if parent >= MAX_OBJECTS
                        || parent == index
                        || self.entries[parent].kind != KIND_DIR
                    {
                        return Err(bad());
                    }
                    if slot.data_start as usize != file_cursor {
                        return Err(bad());
                    }
                    let end = match file_cursor.checked_add(slot.data_len as usize) {
                        Some(end) if end <= self.data_used as usize => end,
                        _ => return Err(bad()),
                    };
                    file_cursor = end;
                }
                _ => return Err(bad()),
            }
        }
        if file_cursor != self.data_used as usize {
            return Err(bad());
        }

        for index in 1..MAX_OBJECTS {
            let slot = &self.entries[index];
            if !slot.active() {
                continue;
            }
            for other in 1..index {
                let sibling = &self.entries[other];
                if sibling.active()
                    && sibling.parent == slot.parent
                    && sibling.name_bytes() == slot.name_bytes()
                {
                    return Err(bad());
                }
            }

            let mut cursor = index as u16;
            let mut hops = 0usize;
            while cursor != ROOT {
                hops += 1;
                if hops > MAX_OBJECTS {
                    return Err(bad());
                }
                let parent = match self.entries.get(cursor as usize) {
                    Some(slot) if (slot.parent as usize) < MAX_OBJECTS => slot.parent,
                    _ => return Err(bad()),
                };
                if self.entries[parent as usize].kind != KIND_DIR {
                    return Err(bad());
                }
                cursor = parent;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct ImageSlot {
    parent: u16,
    name_at: u16,
    data_start: u16,
    data_len: u16,
    name_len: u8,
    kind: u8,
}

impl ImageSlot {
    const EMPTY: Self = Self {
        parent: 0,
        name_at: 0,
        data_start: 0,
        data_len: 0,
        name_len: 0,
        kind: KIND_FREE,
    };
}

struct ValidatedImage {
    slot_count: usize,
    records_end: usize,
    data_len: usize,
}

fn validate_image(input: &[u8]) -> Result<ValidatedImage, Error> {
    if input.len() != IMAGE_SIZE {
        return Err(Error::InvalidLength {
            expected: IMAGE_SIZE,
            actual: input.len(),
        });
    }
    if input[..MAGIC.len()] != MAGIC {
        return Err(Error::BadMagic);
    }
    let version = get_u16(input, 8);
    if version != VERSION {
        return Err(Error::UnsupportedVersion(version));
    }
    if get_u32(input, BODY_LIMIT) != crc32(&input[..BODY_LIMIT]) {
        return Err(Error::ChecksumMismatch);
    }

    let slot_count = get_u16(input, 10) as usize;
    if slot_count == 0 || slot_count > MAX_OBJECTS {
        return Err(Error::CorruptImage("slot count is out of range"));
    }
    let declared_data = get_u32(input, 12) as usize;
    if declared_data > MAX_DATA_BYTES {
        return Err(Error::CorruptImage("data length is out of range"));
    }

    let mut slots = [ImageSlot::EMPTY; MAX_OBJECTS];
    let mut at = HEADER_SIZE;
    let mut total_data = 0usize;
    for slot in slots.iter_mut().take(slot_count) {
        let name_at = at
            .checked_add(RECORD_HEADER_SIZE)
            .ok_or(Error::CorruptImage("slot record offset overflows"))?;
        if name_at > BODY_LIMIT {
            return Err(Error::CorruptImage("truncated slot record"));
        }
        let parent = get_u16(input, at);
        let kind = input[at + 2];
        let name_len = input[at + 3] as usize;
        let file_len = get_u32(input, at + 4) as usize;
        let end = name_at
            .checked_add(name_len)
            .ok_or(Error::CorruptImage("slot name offset overflows"))?;
        if end > BODY_LIMIT {
            return Err(Error::CorruptImage("truncated slot name"));
        }
        let name = &input[name_at..end];

        let mut meta = ImageSlot::EMPTY;
        meta.parent = parent;
        meta.kind = kind;
        match kind {
            KIND_FREE => {
                if parent != 0 || name_len != 0 || file_len != 0 {
                    return Err(Error::CorruptImage("invalid free slot"));
                }
            }
            KIND_DIR => {
                if name_len == 0 || name_len > MAX_NAME_BYTES {
                    return Err(Error::CorruptImage("invalid directory name length"));
                }
                if file_len != 0 {
                    return Err(Error::CorruptImage("directory has file data"));
                }
                validate_image_name(name)?;
                meta.name_at = name_at as u16;
                meta.name_len = name_len as u8;
            }
            KIND_FILE => {
                if name_len == 0 || name_len > MAX_NAME_BYTES {
                    return Err(Error::CorruptImage("invalid file name length"));
                }
                if file_len > MAX_DATA_BYTES {
                    return Err(Error::CorruptImage("file length is out of range"));
                }
                validate_image_name(name)?;
                let next_total = total_data
                    .checked_add(file_len)
                    .ok_or(Error::CorruptImage("total data length overflows"))?;
                if next_total > MAX_DATA_BYTES {
                    return Err(Error::CorruptImage("total file data is out of range"));
                }
                meta.name_at = name_at as u16;
                meta.name_len = name_len as u8;
                meta.data_start = total_data as u16;
                meta.data_len = file_len as u16;
                total_data = next_total;
            }
            _ => return Err(Error::CorruptImage("unknown slot kind")),
        }
        *slot = meta;
        at = end;
    }

    if total_data != declared_data {
        return Err(Error::CorruptImage(
            "declared data length does not match slots",
        ));
    }
    let data_end = at
        .checked_add(total_data)
        .ok_or(Error::CorruptImage("image payload offset overflows"))?;
    if data_end > BODY_LIMIT {
        return Err(Error::CorruptImage("image payload exceeds body"));
    }

    let root = slots[0];
    if root.kind != KIND_DIR
        || root.parent != ROOT
        || root.data_len != 0
        || image_slot_name(input, root) != ROOT_NAME.as_bytes()
    {
        return Err(Error::CorruptImage("invalid root directory"));
    }

    for id in 1..slot_count {
        let slot = slots[id];
        if slot.kind == KIND_FREE {
            continue;
        }
        let parent = slot.parent as usize;
        if parent >= slot_count || parent == id || slots[parent].kind != KIND_DIR {
            return Err(Error::CorruptImage("invalid parent reference"));
        }
        let name = image_slot_name(input, slot);
        for sibling in slots.iter().take(id).skip(1) {
            if sibling.kind != KIND_FREE
                && sibling.parent == slot.parent
                && image_slot_name(input, *sibling) == name
            {
                return Err(Error::CorruptImage("duplicate sibling name"));
            }
        }
    }

    for id in 1..slot_count {
        if slots[id].kind == KIND_FREE {
            continue;
        }
        let mut cursor = id as u16;
        let mut hops = 0usize;
        while cursor != ROOT {
            hops += 1;
            if hops > MAX_OBJECTS {
                return Err(Error::CorruptImage("parent cycle"));
            }
            let parent = slots[cursor as usize].parent;
            if parent as usize >= slot_count || slots[parent as usize].kind != KIND_DIR {
                return Err(Error::CorruptImage("invalid parent chain"));
            }
            cursor = parent;
        }
    }

    if input[data_end..BODY_LIMIT].iter().any(|&byte| byte != 0) {
        return Err(Error::CorruptImage("non-zero image padding"));
    }

    Ok(ValidatedImage {
        slot_count,
        records_end: at,
        data_len: total_data,
    })
}

fn image_slot_name(input: &[u8], slot: ImageSlot) -> &[u8] {
    let start = slot.name_at as usize;
    &input[start..start + slot.name_len as usize]
}

fn validate_name(name: &str) -> Result<usize, Error> {
    validate_name_bytes(name.as_bytes())?;
    Ok(name.len())
}

fn validate_name_bytes(bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() > MAX_NAME_BYTES {
        return Err(Error::NameTooLong);
    }
    if bytes.is_empty() || bytes == b"." || bytes == b".." {
        return Err(Error::InvalidName);
    }
    if bytes
        .iter()
        .any(|&byte| byte == b'/' || byte == b'\\' || byte == 0)
    {
        return Err(Error::InvalidName);
    }
    Ok(())
}

fn validate_image_name(bytes: &[u8]) -> Result<(), Error> {
    if core::str::from_utf8(bytes).is_err() {
        return Err(Error::CorruptImage("name is not valid UTF-8"));
    }
    match validate_name_bytes(bytes) {
        Ok(()) => Ok(()),
        Err(Error::NameTooLong) => Err(Error::CorruptImage("name is too long")),
        Err(_) => Err(Error::CorruptImage("invalid name")),
    }
}

fn slot_has_valid_name(slot: &Slot) -> bool {
    let len = slot.name_len as usize;
    if len == 0 || len > MAX_NAME_BYTES {
        return false;
    }
    let bytes = &slot.name[..len];
    core::str::from_utf8(bytes).is_ok() && validate_name_bytes(bytes).is_ok()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= byte as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            bit += 1;
        }
    }
    !crc
}

fn get_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn get_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::{crc32, Home, IMAGE_SIZE, MAX_NAME_BYTES, MAX_OBJECTS};

    #[test]
    fn crc32_matches_standard_test_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn constants_meet_minimum_contract() {
        const {
            assert!(IMAGE_SIZE == 65_536);
            assert!(MAX_OBJECTS >= 65);
            assert!(MAX_NAME_BYTES >= 64);
            assert!(core::mem::size_of::<Home>() <= IMAGE_SIZE);
        }
    }
}
