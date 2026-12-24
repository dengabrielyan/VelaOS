//! Persistent exchange tree, dual metadata generations and FAT-style data.

use crate::hash::{crc32, crc32_update};
use crate::{
    BlockDevice, Error, CLUSTER_SIZE, DATA_CLUSTERS, DATA_START_LBA, DOWNLOADS, EXCHANGE_SECTORS,
    MAX_NAME_BYTES, MAX_OBJECTS, METADATA_LBA0, METADATA_LBA1, METADATA_SECTORS, ROOT, SECTOR_SIZE,
    SHARED,
};

const MAGIC: [u8; 8] = *b"RUSTXFER";
const VERSION: u16 = 1;
const HEADER_SIZE: u32 = 64;
const FAT_ENTRIES: usize = DATA_CLUSTERS + 1;
const FAT_BYTES: usize = FAT_ENTRIES * 2;
const FAT_SECTORS: usize = 32;
const ENTRY_RECORD_SIZE: usize = 112;
const ENTRY_SECTORS: usize = 28;
const ENTRIES_OFFSET: usize = SECTOR_SIZE + FAT_SECTORS * SECTOR_SIZE;
const PAYLOAD_START_SECTOR: u64 = 1;
const PAYLOAD_SECTORS: usize = (METADATA_SECTORS as usize) - 1;
const PADDING_SECTORS: usize = PAYLOAD_SECTORS - FAT_SECTORS - ENTRY_SECTORS;
const FAT_END: u16 = 0xffff;

const KIND_FREE: u8 = 0;
const KIND_DIR: u8 = 1;
const KIND_FILE: u8 = 2;
const STAGED_PARENT: u16 = u16::MAX;

const ROOT_NAME: &str = "Exchange";
const DOWNLOADS_NAME: &str = "Downloads";
const SHARED_NAME: &str = "Shared";

const _: () = {
    assert!(FAT_BYTES <= FAT_SECTORS * SECTOR_SIZE);
    assert!(FAT_SECTORS * SECTOR_SIZE + ENTRY_SECTORS * SECTOR_SIZE + PADDING_SECTORS * SECTOR_SIZE
        == PAYLOAD_SECTORS * SECTOR_SIZE);
    assert!(ENTRY_RECORD_SIZE * MAX_OBJECTS == ENTRY_SECTORS * SECTOR_SIZE);
    assert!(ENTRIES_OFFSET + ENTRY_SECTORS * SECTOR_SIZE + PADDING_SECTORS * SECTOR_SIZE
        == METADATA_SECTORS as usize * SECTOR_SIZE);
    assert!(DATA_CLUSTERS < FAT_END as usize);
};

/// State returned by [`Store::mount`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MountState {
    /// Metadata slots were blank; the in-memory default tree was created and
    /// nothing has been written to the disk yet.
    Fresh,
    /// A validated metadata generation was loaded.
    Loaded(u32),
}

/// One directory entry returned by [`Store::entry`] or [`Store::children`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Object identifier.
    pub id: u16,
    /// Containing directory identifier.
    pub parent: u16,
    /// UTF-8 name.
    pub name: &'a str,
    /// Whether this object is a directory.
    pub dir: bool,
    /// File size in bytes; zero for directories.
    pub size: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Slot {
    name: [u8; MAX_NAME_BYTES],
    parent: u16,
    first_cluster: u16,
    size: u32,
    crc32: u32,
    name_len: u8,
    kind: u8,
}

impl Slot {
    const EMPTY: Self = Self {
        name: [0; MAX_NAME_BYTES],
        parent: 0,
        first_cluster: 0,
        size: 0,
        crc32: 0,
        name_len: 0,
        kind: KIND_FREE,
    };

    const fn dir(parent: u16, name: &str) -> Self {
        let bytes = name.as_bytes();
        let mut slot = Self::EMPTY;
        slot.kind = KIND_DIR;
        slot.parent = parent;
        slot.name_len = bytes.len() as u8;
        let mut i = 0;
        while i < bytes.len() {
            slot.name[i] = bytes[i];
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
            size: self.size,
        }
    }

    fn from_serialized(raw: &[u8; ENTRY_RECORD_SIZE]) -> Result<Self, Error> {
        if raw[6] != 0 || raw[7] != 0 {
            return Err(Error::Corrupt("non-zero entry reserved bytes"));
        }
        let mut name = [0u8; MAX_NAME_BYTES];
        name.copy_from_slice(&raw[16..112]);
        Ok(Self {
            name,
            parent: u16::from_le_bytes([raw[0], raw[1]]),
            first_cluster: u16::from_le_bytes([raw[4], raw[5]]),
            size: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
            crc32: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
            name_len: raw[3],
            kind: raw[2],
        })
    }
}

#[derive(Clone, Copy)]
struct Header {
    generation: u32,
    payload_crc: u32,
}

/// Persistent exchange tree with fixed, allocator-free metadata.
pub struct Store {
    entries: [Slot; MAX_OBJECTS],
    fat: [u16; FAT_ENTRIES],
    generation: u32,
    append_tail: [u16; MAX_OBJECTS],
    free_clusters: u16,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    /// Create the default tree: `Exchange` root containing `Downloads` and
    /// `Shared`. No disk I/O happens here.
    pub const fn new() -> Self {
        let mut entries = [Slot::EMPTY; MAX_OBJECTS];
        entries[ROOT as usize] = Slot::dir(ROOT, ROOT_NAME);
        entries[DOWNLOADS as usize] = Slot::dir(ROOT, DOWNLOADS_NAME);
        entries[SHARED as usize] = Slot::dir(ROOT, SHARED_NAME);
        Self {
            entries,
            fat: [0; FAT_ENTRIES],
            generation: 0,
            append_tail: [0; MAX_OBJECTS],
            free_clusters: DATA_CLUSTERS as u16,
        }
    }

    /// Generation number of the loaded or last committed metadata.
    pub const fn generation(&self) -> u32 {
        self.generation
    }

    /// Mount the newest valid metadata generation on `disk`.
    ///
    /// Blank metadata returns [`MountState::Fresh`] without writing. A
    /// non-blank but invalid newest copy falls back to the other valid copy;
    /// if neither is valid this returns an error and leaves the disk intact.
    pub fn mount<D: BlockDevice>(&mut self, disk: &mut D) -> Result<MountState, Error> {
        if disk.capacity_sectors() < EXCHANGE_SECTORS {
            return Err(Error::Corrupt("exchange device is smaller than 32 MiB"));
        }

        let mut candidates = [(0u32, 0u8); 2];
        let mut candidate_count = 0usize;
        let mut any_nonzero = false;

        for slot_index in 0u8..2 {
            let lba = slot_lba(slot_index);
            match read_header(disk, lba) {
                Ok(None) => {}
                Ok(Some(header)) => {
                    any_nonzero = true;
                    if header.generation % 2 == slot_index as u32
                        && validate_payload_crc(disk, lba, header.payload_crc).is_ok()
                    {
                        candidates[candidate_count] = (header.generation, slot_index);
                        candidate_count += 1;
                    }
                }
                Err(error @ Error::Device) => return Err(error),
                Err(_) => any_nonzero = true,
            }
        }

        if candidate_count == 0 {
            *self = Self::new();
            if any_nonzero {
                return Err(Error::Corrupt("no valid metadata generation"));
            }
            return Ok(MountState::Fresh);
        }

        candidates[..candidate_count]
            .sort_unstable_by_key(|candidate| core::cmp::Reverse(candidate.0));
        for &(expected_generation, slot_index) in &candidates[..candidate_count] {
            let lba = slot_lba(slot_index);
            if self.load_slot(disk, lba).is_ok()
                && self.generation == expected_generation
                && self.validate().is_ok()
            {
                return Ok(MountState::Loaded(expected_generation));
            }
        }

        *self = Self::new();
        Err(Error::Corrupt("no structurally valid metadata generation"))
    }

    /// Write a new metadata generation, then flush it.
    ///
    /// The new generation alternates metadata slots, so a failed write never
    /// destroys the previous valid generation.
    pub fn commit<D: BlockDevice>(&mut self, disk: &mut D) -> Result<(), Error> {
        if disk.capacity_sectors() < EXCHANGE_SECTORS {
            return Err(Error::Corrupt("exchange device is smaller than 32 MiB"));
        }
        self.validate()?;
        let new_generation = self.generation.checked_add(1).ok_or(Error::Full)?;
        let slot_index = (new_generation % 2) as u8;
        let lba = slot_lba(slot_index);
        let payload_crc = self.payload_crc();

        // Publish payload first and flush it, then publish the 512-byte header.
        // Until the header is valid, mount ignores this slot and keeps using
        // the alternating previous generation (or treats a blank disk as Fresh).
        let mut sector_buffer = [0u8; SECTOR_SIZE];
        for sector in 0..FAT_SECTORS {
            self.fill_fat_sector(sector, &mut sector_buffer);
            disk.write_sector(lba + PAYLOAD_START_SECTOR + sector as u64, &sector_buffer)?;
        }
        for sector in 0..ENTRY_SECTORS {
            self.fill_entry_sector(sector, &mut sector_buffer);
            disk.write_sector(
                lba + PAYLOAD_START_SECTOR + (FAT_SECTORS + sector) as u64,
                &sector_buffer,
            )?;
        }
        sector_buffer.fill(0);
        for sector in 0..PADDING_SECTORS {
            disk.write_sector(
                lba + PAYLOAD_START_SECTOR + (FAT_SECTORS + ENTRY_SECTORS + sector) as u64,
                &sector_buffer,
            )?;
        }
        disk.flush()?;

        let mut header = [0u8; SECTOR_SIZE];
        header[..8].copy_from_slice(&MAGIC);
        put_u16(&mut header, 8, VERSION);
        put_u16(&mut header, 10, HEADER_SIZE as u16);
        put_u32(&mut header, 12, new_generation);
        put_u32(&mut header, 16, EXCHANGE_SECTORS as u32);
        put_u32(&mut header, 20, FAT_ENTRIES as u32);
        put_u32(&mut header, 24, MAX_OBJECTS as u32);
        put_u32(&mut header, 28, (CLUSTER_SIZE / SECTOR_SIZE) as u32);
        put_u32(&mut header, 32, DATA_START_LBA as u32);
        put_u32(&mut header, 36, DATA_CLUSTERS as u32);
        put_u32(&mut header, 40, FAT_SECTORS as u32);
        put_u32(&mut header, 44, ENTRY_SECTORS as u32);
        put_u32(&mut header, 48, METADATA_SECTORS as u32);
        put_u32(&mut header, 52, payload_crc);
        let header_crc = crc32(&header[..56]);
        put_u32(&mut header, 56, header_crc);
        disk.write_sector(lba, &header)?;
        disk.flush()?;
        self.generation = new_generation;
        Ok(())
    }

    /// Look up a direct child by exact UTF-8 name.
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

    /// Metadata for one active object.
    pub fn entry(&self, id: u16) -> Option<Entry<'_>> {
        let slot = self.entries.get(id as usize)?;
        slot.active().then(|| slot.entry(id))
    }

    /// Direct children of a directory in ascending object-id order.
    pub fn children(&self, parent: u16) -> impl Iterator<Item = Entry<'_>> {
        let valid = self.is_dir(parent);
        self.entries
            .iter()
            .enumerate()
            .filter_map(move |(index, slot)| {
                if valid && index != ROOT as usize && slot.active() && slot.parent == parent {
                    Some(slot.entry(index as u16))
                } else {
                    None
                }
            })
    }

    /// Create a directory under `parent`.
    pub fn mkdir(&mut self, parent: u16, name: &str) -> Result<u16, Error> {
        self.require_dir(parent)?;
        let name_len = validate_name(name)?;
        if self.name_conflicts(parent, name.as_bytes(), None) {
            return Err(Error::NameConflict);
        }
        let index = self.find_free()?;
        let mut slot = Slot::EMPTY;
        slot.kind = KIND_DIR;
        slot.parent = parent;
        slot.name_len = name_len as u8;
        slot.name[..name_len].copy_from_slice(name.as_bytes());
        self.entries[index] = slot;
        self.append_tail[index] = 0;
        Ok(index as u16)
    }

    /// Create an empty file under `parent`.
    pub fn create_file(&mut self, parent: u16, name: &str) -> Result<u16, Error> {
        self.require_dir(parent)?;
        let name_len = validate_name(name)?;
        if self.name_conflicts(parent, name.as_bytes(), None) {
            return Err(Error::NameConflict);
        }
        let index = self.find_free()?;
        let mut slot = Slot::EMPTY;
        slot.kind = KIND_FILE;
        slot.parent = parent;
        slot.name_len = name_len as u8;
        slot.name[..name_len].copy_from_slice(name.as_bytes());
        self.entries[index] = slot;
        self.append_tail[index] = 0;
        Ok(index as u16)
    }

    /// Reserve an empty file that is not visible in the tree yet.
    ///
    /// Staged files are used for browser downloads: chunks can be appended
    /// without exposing a partial file or committing metadata. Call
    /// [`Store::publish_file`] on success or [`Store::discard_staged`] to
    /// release its clusters.
    pub fn stage_file(&mut self, name: &str) -> Result<u16, Error> {
        let name_len = validate_name(name)?;
        if self.staged_name_exists(name) {
            return Err(Error::NameConflict);
        }
        let index = self.find_free()?;
        let mut slot = Slot::EMPTY;
        slot.kind = KIND_FILE;
        slot.parent = STAGED_PARENT;
        slot.name_len = name_len as u8;
        slot.name[..name_len].copy_from_slice(name.as_bytes());
        self.entries[index] = slot;
        self.append_tail[index] = 0;
        Ok(index as u16)
    }

    /// Whether a staged file currently reserves `name`.
    pub fn staged_name_exists(&self, name: &str) -> bool {
        let wanted = name.as_bytes();
        self.entries.iter().any(|slot| {
            slot.active() && slot.parent == STAGED_PARENT && slot.name_bytes() == wanted
        })
    }

    /// Whether `id` is an unpublished staged file.
    pub fn is_staged(&self, id: u16) -> bool {
        self.entries
            .get(id as usize)
            .is_some_and(|slot| slot.active() && slot.kind == KIND_FILE && slot.parent == STAGED_PARENT)
    }

    /// Publish a staged file under `parent`, checking name conflicts first.
    pub fn publish_file(&mut self, id: u16, parent: u16) -> Result<(), Error> {
        self.require_dir(parent)?;
        let index = id as usize;
        let slot = *self.entries.get(index).ok_or(Error::NotFound)?;
        if !slot.active() || slot.kind != KIND_FILE || slot.parent != STAGED_PARENT {
            return Err(Error::NotFound);
        }
        if self.name_conflicts(parent, slot.name_bytes(), Some(id)) {
            return Err(Error::NameConflict);
        }
        self.entries[index].parent = parent;
        Ok(())
    }

    /// Discard a staged file and free its clusters.
    pub fn discard_staged(&mut self, id: u16) -> Result<(), Error> {
        let index = id as usize;
        let slot = *self.entries.get(index).ok_or(Error::NotFound)?;
        if !slot.active() || slot.kind != KIND_FILE || slot.parent != STAGED_PARENT {
            return Err(Error::NotFound);
        }
        self.free_chain(slot.first_cluster)?;
        self.entries[index] = Slot::EMPTY;
        self.append_tail[index] = 0;
        Ok(())
    }

    /// Rename an existing non-protected object.
    pub fn rename(&mut self, id: u16, name: &str) -> Result<(), Error> {
        if is_protected(id) {
            return Err(Error::Protected);
        }
        let index = id as usize;
        let slot = *self.entries.get(index).ok_or(Error::NotFound)?;
        if !slot.active() {
            return Err(Error::NotFound);
        }
        let name_len = validate_name(name)?;
        if self.name_conflicts(slot.parent, name.as_bytes(), Some(id)) {
            return Err(Error::NameConflict);
        }
        let target = &mut self.entries[index];
        target.name.fill(0);
        target.name[..name_len].copy_from_slice(name.as_bytes());
        target.name_len = name_len as u8;
        Ok(())
    }

    /// Remove a file or an empty directory from the in-memory tree.
    pub fn remove(&mut self, id: u16) -> Result<(), Error> {
        if is_protected(id) {
            return Err(Error::Protected);
        }
        let index = id as usize;
        let slot = *self.entries.get(index).ok_or(Error::NotFound)?;
        if !slot.active() {
            return Err(Error::NotFound);
        }
        if slot.kind == KIND_DIR {
            if self.has_children(id) {
                return Err(Error::DirectoryNotEmpty);
            }
            self.entries[index] = Slot::EMPTY;
            self.append_tail[index] = 0;
            return Ok(());
        }
        self.free_chain(slot.first_cluster)?;
        self.entries[index] = Slot::EMPTY;
        self.append_tail[index] = 0;
        Ok(())
    }

    /// Truncate a file to zero bytes, freeing its old cluster chain.
    pub fn truncate_file(&mut self, id: u16) -> Result<(), Error> {
        let index = id as usize;
        let slot = *self.entries.get(index).ok_or(Error::NotFound)?;
        if !slot.active() {
            return Err(Error::NotFound);
        }
        if slot.kind != KIND_FILE {
            return Err(Error::IsDirectory);
        }
        self.free_chain(slot.first_cluster)?;
        let target = &mut self.entries[index];
        target.first_cluster = 0;
        target.size = 0;
        target.crc32 = 0;
        self.append_tail[index] = 0;
        Ok(())
    }

    /// Append `bytes` to a file, allocating data clusters as needed.
    ///
    /// Capacity is checked before allocating; an insufficient disk returns
    /// [`Error::NoSpace`] without changing the tree.
    pub fn append<D: BlockDevice>(
        &mut self,
        disk: &mut D,
        id: u16,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let index = id as usize;
        let slot = *self.entries.get(index).ok_or(Error::NotFound)?;
        if !slot.active() {
            return Err(Error::NotFound);
        }
        if slot.kind != KIND_FILE {
            return Err(Error::IsDirectory);
        }
        if bytes.is_empty() {
            return Ok(());
        }

        let old_size = slot.size as usize;
        let new_size = old_size.checked_add(bytes.len()).ok_or(Error::FileTooLarge)?;
        if new_size > u32::MAX as usize {
            return Err(Error::FileTooLarge);
        }
        let old_clusters = clusters_for_size(old_size);
        let new_clusters = clusters_for_size(new_size);
        if new_clusters > DATA_CLUSTERS {
            return Err(Error::NoSpace);
        }
        let extra = new_clusters - old_clusters;
        if extra > self.free_clusters as usize {
            return Err(Error::NoSpace);
        }

        let old_tail = if old_clusters == 0 {
            0u16
        } else {
            self.find_tail(index, slot.first_cluster, old_clusters)?
        };
        let mut tail = old_tail;
        if extra != 0 {
            let mut search_from = 1usize;
            for _ in 0..extra {
                let cluster = self
                    .find_free_cluster(search_from)
                    .ok_or(Error::NoSpace)?;
                search_from = cluster as usize + 1;
                self.fat[cluster as usize] = FAT_END;
                if tail == 0 {
                    self.entries[index].first_cluster = cluster;
                } else {
                    self.fat[tail as usize] = cluster;
                }
                tail = cluster;
                self.free_clusters -= 1;
            }
        }

        let mut cluster = if old_size == 0 {
            self.entries[index].first_cluster
        } else if !old_size.is_multiple_of(CLUSTER_SIZE) {
            old_tail
        } else {
            self.fat[old_tail as usize]
        };
        if cluster == 0 || cluster == FAT_END || cluster as usize > DATA_CLUSTERS {
            return Err(Error::Corrupt("missing cluster for append"));
        }
        let mut file_offset = old_size;
        let mut remaining = bytes;

        while !remaining.is_empty() {
            let offset_in_cluster = file_offset % CLUSTER_SIZE;
            let sector_in_cluster = offset_in_cluster / SECTOR_SIZE;
            let offset_in_sector = offset_in_cluster % SECTOR_SIZE;
            let take = remaining.len().min(SECTOR_SIZE - offset_in_sector);
            let lba = cluster_lba(cluster)? + sector_in_cluster as u64;
            let mut sector = [0u8; SECTOR_SIZE];
            if offset_in_sector != 0 || take < SECTOR_SIZE {
                disk.read_sector(lba, &mut sector)?;
            }
            sector[offset_in_sector..offset_in_sector + take]
                .copy_from_slice(&remaining[..take]);
            disk.write_sector(lba, &sector)?;

            file_offset += take;
            remaining = &remaining[take..];
            if file_offset.is_multiple_of(CLUSTER_SIZE) && !remaining.is_empty() {
                cluster = self.fat[cluster as usize];
                if cluster == 0 || cluster == FAT_END || cluster as usize > DATA_CLUSTERS {
                    return Err(Error::Corrupt("cluster chain ended during append"));
                }
            }
        }

        self.append_tail[index] = tail;
        let target = &mut self.entries[index];
        target.size = new_size as u32;
        target.crc32 = crc32_update(target.crc32, bytes);
        Ok(())
    }

    /// Read up to `out.len()` bytes starting at `offset`.
    ///
    /// Returns `Ok(0)` at or beyond end-of-file. Only the touched sectors are
    /// read, so a large file can be consumed in bounded chunks.
    pub fn read_at<D: BlockDevice>(
        &self,
        disk: &mut D,
        id: u16,
        offset: u32,
        out: &mut [u8],
    ) -> Result<usize, Error> {
        let slot = *self.entries.get(id as usize).ok_or(Error::NotFound)?;
        if !slot.active() {
            return Err(Error::NotFound);
        }
        if slot.kind != KIND_FILE {
            return Err(Error::IsDirectory);
        }
        let offset = offset as usize;
        let size = slot.size as usize;
        if offset >= size || out.is_empty() {
            return Ok(0);
        }
        let want = out.len().min(size - offset);
        let mut file_offset = offset;
        let mut written = 0usize;
        let cluster_index = file_offset / CLUSTER_SIZE;
        let mut cluster = self.cluster_at(slot.first_cluster, cluster_index)?;
        let mut sector = [0u8; SECTOR_SIZE];

        while written < want {
            let offset_in_cluster = file_offset % CLUSTER_SIZE;
            let sector_in_cluster = offset_in_cluster / SECTOR_SIZE;
            let offset_in_sector = offset_in_cluster % SECTOR_SIZE;
            let take = (want - written).min(SECTOR_SIZE - offset_in_sector);
            let lba = cluster_lba(cluster)? + sector_in_cluster as u64;
            disk.read_sector(lba, &mut sector)?;
            out[written..written + take]
                .copy_from_slice(&sector[offset_in_sector..offset_in_sector + take]);

            written += take;
            file_offset += take;
            if file_offset.is_multiple_of(CLUSTER_SIZE) && written < want {
                cluster = self.fat[cluster as usize];
                if cluster == 0 || cluster == FAT_END || cluster as usize > DATA_CLUSTERS {
                    return Err(Error::Corrupt("cluster chain ended during read"));
                }
            }
        }
        Ok(written)
    }

    /// Number of currently free 4 KiB data clusters.
    pub fn free_clusters(&self) -> usize {
        self.free_clusters as usize
    }

    /// Number of unused object slots.
    pub fn free_entries(&self) -> usize {
        self.entries.iter().filter(|slot| !slot.active()).count()
    }

    /// Number of active objects, including the root and predefined folders.
    pub fn object_count(&self) -> usize {
        self.entries.iter().filter(|slot| slot.active()).count()
    }

    fn load_slot<D: BlockDevice>(&mut self, disk: &mut D, lba: u64) -> Result<(), Error> {
        let header = read_header(disk, lba)?.ok_or(Error::Corrupt("missing metadata header"))?;
        self.generation = header.generation;
        self.fat.fill(0);
        self.entries.fill(Slot::EMPTY);
        self.append_tail.fill(0);

        let mut sector = [0u8; SECTOR_SIZE];
        for fat_sector in 0..FAT_SECTORS {
            disk.read_sector(lba + PAYLOAD_START_SECTOR + fat_sector as u64, &mut sector)?;
            for index_in_sector in 0..SECTOR_SIZE / 2 {
                let fat_index = fat_sector * (SECTOR_SIZE / 2) + index_in_sector;
                let value = u16::from_le_bytes([
                    sector[index_in_sector * 2],
                    sector[index_in_sector * 2 + 1],
                ]);
                if fat_index < FAT_ENTRIES {
                    self.fat[fat_index] = value;
                } else if value != 0 {
                    return Err(Error::Corrupt("non-zero FAT padding"));
                }
            }
        }

        let mut raw = [0u8; ENTRY_RECORD_SIZE];
        let mut position = SECTOR_SIZE;
        let mut entry_sector = 0usize;
        for entry_index in 0..MAX_OBJECTS {
            let mut filled = 0usize;
            while filled < ENTRY_RECORD_SIZE {
                if position == SECTOR_SIZE {
                    if entry_sector >= ENTRY_SECTORS {
                        return Err(Error::Corrupt("truncated entry area"));
                    }
                    disk.read_sector(
                        lba + PAYLOAD_START_SECTOR + (FAT_SECTORS + entry_sector) as u64,
                        &mut sector,
                    )?;
                    entry_sector += 1;
                    position = 0;
                }
                let take = (ENTRY_RECORD_SIZE - filled).min(SECTOR_SIZE - position);
                raw[filled..filled + take].copy_from_slice(&sector[position..position + take]);
                filled += take;
                position += take;
            }
            self.entries[entry_index] = Slot::from_serialized(&raw)?;
        }

        for padding in 0..PADDING_SECTORS {
            disk.read_sector(
                lba + PAYLOAD_START_SECTOR + (FAT_SECTORS + ENTRY_SECTORS + padding) as u64,
                &mut sector,
            )?;
            if sector.iter().any(|&byte| byte != 0) {
                return Err(Error::Corrupt("non-zero metadata padding"));
            }
        }
        self.free_clusters = self.fat[1..].iter().filter(|&&value| value == 0).count() as u16;
        Ok(())
    }

    fn validate(&self) -> Result<(), Error> {
        if self.entries[ROOT as usize] != Slot::dir(ROOT, ROOT_NAME)
            || self.entries[DOWNLOADS as usize] != Slot::dir(ROOT, DOWNLOADS_NAME)
            || self.entries[SHARED as usize] != Slot::dir(ROOT, SHARED_NAME)
        {
            return Err(Error::Corrupt("predefined exchange folders are invalid"));
        }
        if self.fat[0] != 0 {
            return Err(Error::Corrupt("FAT reserved entry is non-zero"));
        }
        let actual_free = self.fat[1..].iter().filter(|&&value| value == 0).count();
        if self.free_clusters as usize != actual_free {
            return Err(Error::Corrupt("free cluster count mismatch"));
        }
        for cluster in 1..=DATA_CLUSTERS {
            let value = self.fat[cluster];
            if value != 0 && value != FAT_END && (value as usize) > DATA_CLUSTERS {
                return Err(Error::Corrupt("FAT entry is out of range"));
            }
        }

        for (index, slot) in self.entries.iter().enumerate() {
            if !slot.active() {
                if *slot != Slot::EMPTY {
                    return Err(Error::Corrupt("dirty free slot"));
                }
                continue;
            }
            if index == ROOT as usize
                || index == DOWNLOADS as usize
                || index == SHARED as usize
            {
                continue;
            }
            if !slot_name_valid(slot) {
                return Err(Error::Corrupt("invalid slot name"));
            }
            let parent = slot.parent as usize;
            if parent >= MAX_OBJECTS || parent == index {
                return Err(Error::Corrupt("invalid parent reference"));
            }
            let parent_slot = &self.entries[parent];
            if parent_slot.kind != KIND_DIR {
                return Err(Error::Corrupt("parent is not a directory"));
            }
            match slot.kind {
                KIND_DIR => {
                    if slot.first_cluster != 0 || slot.size != 0 || slot.crc32 != 0 {
                        return Err(Error::Corrupt("directory has data"));
                    }
                }
                KIND_FILE => {
                    if slot.size == 0 {
                        if slot.first_cluster != 0 || slot.crc32 != 0 {
                            return Err(Error::Corrupt("empty file has clusters"));
                        }
                    } else if slot.first_cluster == 0
                        || slot.first_cluster as usize > DATA_CLUSTERS
                    {
                        return Err(Error::Corrupt("file has invalid first cluster"));
                    }
                }
                _ => return Err(Error::Corrupt("unknown slot kind")),
            }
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
                    return Err(Error::Corrupt("duplicate sibling name"));
                }
            }
            let mut cursor = index as u16;
            let mut steps = 0usize;
            while cursor != ROOT {
                steps += 1;
                if steps > MAX_OBJECTS {
                    return Err(Error::Corrupt("parent cycle"));
                }
                let parent = self.entries[cursor as usize].parent;
                if parent as usize >= MAX_OBJECTS {
                    return Err(Error::Corrupt("parent out of range"));
                }
                cursor = parent;
            }
        }

        let mut used = [0u8; (DATA_CLUSTERS + 1).div_ceil(8)];
        for slot in &self.entries {
            if !slot.active() || slot.kind != KIND_FILE || slot.size == 0 {
                continue;
            }
            let needed = clusters_for_size(slot.size as usize);
            if needed > DATA_CLUSTERS {
                return Err(Error::Corrupt("file claims more clusters than the disk"));
            }
            let mut cluster = slot.first_cluster;
            for link_index in 0..needed {
                if cluster == 0 || cluster as usize > DATA_CLUSTERS {
                    return Err(Error::Corrupt("cluster chain out of range"));
                }
                let bit = 1u8 << (cluster as usize % 8);
                let byte = &mut used[cluster as usize / 8];
                if *byte & bit != 0 {
                    return Err(Error::Corrupt("shared or cyclic cluster chain"));
                }
                *byte |= bit;
                let next = self.fat[cluster as usize];
                if link_index + 1 == needed {
                    if next != FAT_END {
                        return Err(Error::Corrupt("cluster chain has wrong length"));
                    }
                } else {
                    if next == 0 || next == FAT_END {
                        return Err(Error::Corrupt("cluster chain ended early"));
                    }
                    cluster = next;
                }
            }
        }
        for cluster in 1..=DATA_CLUSTERS {
            if self.fat[cluster] != 0 && !cluster_marked(&used, cluster) {
                return Err(Error::Corrupt("orphan allocated cluster"));
            }
        }
        Ok(())
    }

    fn payload_crc(&self) -> u32 {
        let mut crc = 0u32;
        let mut sector = [0u8; SECTOR_SIZE];
        for index in 0..FAT_SECTORS {
            self.fill_fat_sector(index, &mut sector);
            crc = crc32_update(crc, &sector);
        }
        for index in 0..ENTRY_SECTORS {
            self.fill_entry_sector(index, &mut sector);
            crc = crc32_update(crc, &sector);
        }
        sector.fill(0);
        for _ in 0..PADDING_SECTORS {
            crc = crc32_update(crc, &sector);
        }
        crc
    }

    fn fill_fat_sector(&self, sector_index: usize, out: &mut [u8; SECTOR_SIZE]) {
        out.fill(0);
        let first = sector_index * (SECTOR_SIZE / 2);
        for slot in 0..SECTOR_SIZE / 2 {
            let index = first + slot;
            if index < FAT_ENTRIES {
                out[slot * 2..slot * 2 + 2].copy_from_slice(&self.fat[index].to_le_bytes());
            }
        }
    }

    fn fill_entry_sector(&self, sector_index: usize, out: &mut [u8; SECTOR_SIZE]) {
        let base = sector_index * SECTOR_SIZE;
        for (position, byte) in out.iter_mut().enumerate() {
            let global = base + position;
            let entry_index = global / ENTRY_RECORD_SIZE;
            let byte_index = global % ENTRY_RECORD_SIZE;
            *byte = serialize_entry_byte(&self.entries[entry_index], byte_index);
        }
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

    fn find_free_cluster(&self, start: usize) -> Option<u16> {
        (start..=DATA_CLUSTERS)
            .find(|&cluster| self.fat[cluster] == 0)
            .map(|cluster| cluster as u16)
    }

    fn cluster_at(&self, first: u16, index: usize) -> Result<u16, Error> {
        if first == 0 || index >= DATA_CLUSTERS {
            return Err(Error::Corrupt("cluster index out of range"));
        }
        let mut cluster = first;
        for _ in 0..index {
            let next = self
                .fat
                .get(cluster as usize)
                .copied()
                .ok_or(Error::Corrupt("cluster index out of range"))?;
            if next == 0 || next == FAT_END {
                return Err(Error::Corrupt("cluster chain too short"));
            }
            cluster = next;
        }
        if cluster as usize > DATA_CLUSTERS {
            return Err(Error::Corrupt("cluster out of range"));
        }
        Ok(cluster)
    }

    fn find_tail(
        &mut self,
        index: usize,
        first: u16,
        expected_clusters: usize,
    ) -> Result<u16, Error> {
        let cached = self.append_tail[index];
        if cached != 0
            && cached as usize <= DATA_CLUSTERS
            && self.fat[cached as usize] == FAT_END
            && expected_clusters == clusters_for_size(self.entries[index].size as usize)
        {
            return Ok(cached);
        }
        if first == 0 || first as usize > DATA_CLUSTERS {
            return Err(Error::Corrupt("invalid first cluster"));
        }
        let mut cluster = first;
        let mut count = 1usize;
        loop {
            let next = self.fat[cluster as usize];
            if next == FAT_END {
                break;
            }
            if next == 0 || next as usize > DATA_CLUSTERS || count >= DATA_CLUSTERS {
                return Err(Error::Corrupt("invalid cluster chain"));
            }
            count += 1;
            cluster = next;
        }
        if count != expected_clusters {
            return Err(Error::Corrupt("cluster chain length mismatch"));
        }
        self.append_tail[index] = cluster;
        Ok(cluster)
    }

    fn free_chain(&mut self, first: u16) -> Result<(), Error> {
        if first == 0 {
            return Ok(());
        }
        let mut cluster = first;
        let mut steps = 0usize;
        loop {
            if cluster == 0 || cluster as usize > DATA_CLUSTERS {
                return Err(Error::Corrupt("invalid cluster in chain"));
            }
            steps += 1;
            if steps > DATA_CLUSTERS {
                return Err(Error::Corrupt("cyclic cluster chain"));
            }
            let next = self.fat[cluster as usize];
            self.fat[cluster as usize] = 0;
            self.free_clusters += 1;
            if next == FAT_END {
                return Ok(());
            }
            if next == 0 {
                return Err(Error::Corrupt("truncated cluster chain"));
            }
            cluster = next;
        }
    }
}

fn slot_lba(slot_index: u8) -> u64 {
    if slot_index == 0 {
        METADATA_LBA0
    } else {
        METADATA_LBA1
    }
}

fn clusters_for_size(size: usize) -> usize {
    size.div_ceil(CLUSTER_SIZE)
}

fn cluster_lba(cluster: u16) -> Result<u64, Error> {
    if cluster == 0 || cluster as usize > DATA_CLUSTERS {
        return Err(Error::Corrupt("cluster number out of range"));
    }
    Ok(DATA_START_LBA + (cluster as u64 - 1) * (CLUSTER_SIZE as u64 / SECTOR_SIZE as u64))
}

fn cluster_marked(bits: &[u8], cluster: usize) -> bool {
    bits[cluster / 8] & (1 << (cluster % 8)) != 0
}

fn is_protected(id: u16) -> bool {
    id == ROOT || id == DOWNLOADS || id == SHARED
}

fn serialize_entry_byte(slot: &Slot, byte_index: usize) -> u8 {
    match byte_index {
        0 => slot.parent as u8,
        1 => (slot.parent >> 8) as u8,
        2 => slot.kind,
        3 => slot.name_len,
        4 => slot.first_cluster as u8,
        5 => (slot.first_cluster >> 8) as u8,
        8 => slot.size as u8,
        9 => (slot.size >> 8) as u8,
        10 => (slot.size >> 16) as u8,
        11 => (slot.size >> 24) as u8,
        12 => slot.crc32 as u8,
        13 => (slot.crc32 >> 8) as u8,
        14 => (slot.crc32 >> 16) as u8,
        15 => (slot.crc32 >> 24) as u8,
        16..=111 => slot.name[byte_index - 16],
        _ => 0,
    }
}

fn read_header<D: BlockDevice>(disk: &mut D, lba: u64) -> Result<Option<Header>, Error> {
    let mut sector = [0u8; SECTOR_SIZE];
    disk.read_sector(lba, &mut sector)?;
    if sector.iter().all(|&byte| byte == 0) {
        return Ok(None);
    }
    if sector[..8] != MAGIC {
        return Err(Error::BadMagic);
    }
    let version = u16::from_le_bytes([sector[8], sector[9]]);
    if version != VERSION {
        return Err(Error::UnsupportedVersion(version));
    }
    if u16::from_le_bytes([sector[10], sector[11]]) != HEADER_SIZE as u16
        || get_u32(&sector, 16) as u64 != EXCHANGE_SECTORS
        || get_u32(&sector, 20) as usize != FAT_ENTRIES
        || get_u32(&sector, 24) as usize != MAX_OBJECTS
        || get_u32(&sector, 28) as usize != CLUSTER_SIZE / SECTOR_SIZE
        || get_u32(&sector, 32) as u64 != DATA_START_LBA
        || get_u32(&sector, 36) as usize != DATA_CLUSTERS
        || get_u32(&sector, 40) as usize != FAT_SECTORS
        || get_u32(&sector, 44) as usize != ENTRY_SECTORS
        || get_u32(&sector, 48) as u64 != METADATA_SECTORS
        || get_u32(&sector, 60) != 0
        || sector[64..].iter().any(|&byte| byte != 0)
    {
        return Err(Error::Corrupt("metadata header constants mismatch"));
    }
    let stored_header_crc = get_u32(&sector, 56);
    if crc32(&sector[..56]) != stored_header_crc {
        return Err(Error::Corrupt("metadata header CRC mismatch"));
    }
    let generation = get_u32(&sector, 12);
    if generation == 0 {
        return Err(Error::Corrupt("zero metadata generation"));
    }
    Ok(Some(Header {
        generation,
        payload_crc: get_u32(&sector, 52),
    }))
}

fn validate_payload_crc<D: BlockDevice>(
    disk: &mut D,
    lba: u64,
    expected: u32,
) -> Result<(), Error> {
    let mut sector = [0u8; SECTOR_SIZE];
    let mut crc = 0u32;
    for index in 0..PAYLOAD_SECTORS {
        disk.read_sector(lba + PAYLOAD_START_SECTOR + index as u64, &mut sector)?;
        crc = crc32_update(crc, &sector);
    }
    if crc != expected {
        return Err(Error::Corrupt("metadata payload CRC mismatch"));
    }
    Ok(())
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

fn slot_name_valid(slot: &Slot) -> bool {
    let len = slot.name_len as usize;
    if len == 0 || len > MAX_NAME_BYTES {
        return false;
    }
    let bytes = &slot.name[..len];
    core::str::from_utf8(bytes).is_ok() && validate_name_bytes(bytes).is_ok()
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
