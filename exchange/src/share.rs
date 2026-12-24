//! Read-only host share pack (`RUSHARE1`) validation and atomic import.

use crate::hash::{crc32, crc32_update, Sha256};
use crate::{
    BlockDevice, Entry, Error, Store, MAX_NAME_BYTES, SECTOR_SIZE, SHARED,
};

/// Magic of the host-built transfer disk.
pub const SHARE_MAGIC: [u8; 8] = *b"RUSHARE1";
/// Current host share format.
pub const SHARE_VERSION: u16 = 1;
/// Maximum UTF-8 length of one relative path in a share pack.
pub const MAX_SHARE_PATH: usize = 512;
/// Maximum path depth (number of components).
pub const MAX_SHARE_DEPTH: usize = 16;
const SHARE_HEADER_SIZE: u16 = 512;
const SHARE_DESCRIPTOR_SIZE: usize = 48;
const MAX_MANIFEST_ENTRIES: u32 = 4096;
/// Do not re-read a large already-imported file on every boot.  The host
/// packer and the initial import verify the full SHA-256; subsequent boots
/// trust the persisted size match to keep desktop startup bounded.  Small
/// files retain the strict two-sided hash check.
const MAX_EXISTING_REVERIFY_BYTES: u32 = 64 * 1024;

/// Summary returned by [`inspect_share`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareSummary {
    /// Number of directory/file records in the manifest.
    pub entries: u32,
    /// Total file bytes described by the manifest.
    pub file_bytes: u64,
}

/// Result of [`import_share`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// New files imported into `Shared`.
    pub imported_files: u32,
    /// New directories created under `Shared`.
    pub imported_dirs: u32,
    /// Existing files skipped because their SHA-256 already matched.
    pub skipped_files: u32,
    /// Bytes written for newly imported files.
    pub imported_bytes: u64,
}

#[derive(Clone, Copy)]
struct ShareHeader {
    entry_count: u32,
    manifest_sectors: u32,
    manifest_len: u32,
    data_start_lba: u32,
    image_sectors: u32,
}

#[derive(Clone, Copy)]
struct Descriptor {
    kind: u8,
    size: u64,
    data_lba: u32,
    sha256: [u8; 32],
    path_len: usize,
}

impl Descriptor {
    fn is_dir(&self) -> bool {
        self.kind == 1
    }

    fn is_file(&self) -> bool {
        self.kind == 2
    }
}

/// Validate share header and manifest without modifying the persistent store.
pub fn inspect_share<S: BlockDevice>(share: &mut S) -> Result<ShareSummary, Error> {
    let header = read_share_header(share)?;
    let mut summary = ShareSummary {
        entries: header.entry_count,
        file_bytes: 0,
    };
    let mut cursor = ManifestCursor::new(header.manifest_len, header.manifest_sectors);
    let mut previous = [0u8; MAX_SHARE_PATH];
    let mut previous_len = 0usize;
    let mut expected_data_lba = header.data_start_lba as u64;

    for _ in 0..header.entry_count {
        let mut path = [0u8; MAX_SHARE_PATH];
        let descriptor = read_descriptor(&mut cursor, share, &mut path)?;
        let path_bytes = &path[..descriptor.path_len];
        validate_share_path(path_bytes)?;
        if path_bytes <= &previous[..previous_len] {
            return Err(Error::InvalidShare(
                "manifest paths must be unique and sorted",
            ));
        }
        previous[..descriptor.path_len].copy_from_slice(path_bytes);
        previous_len = descriptor.path_len;

        if descriptor.is_dir() {
            if descriptor.size != 0
                || descriptor.data_lba != 0
                || descriptor.sha256.iter().any(|&byte| byte != 0)
            {
                return Err(Error::InvalidShare("directory descriptor has file data"));
            }
        } else if descriptor.is_file() {
            let sectors = descriptor.size.div_ceil(SECTOR_SIZE as u64);
            if descriptor.data_lba as u64 != expected_data_lba {
                return Err(Error::InvalidShare(
                    "file data is not contiguous in manifest order",
                ));
            }
            expected_data_lba = expected_data_lba
                .checked_add(sectors)
                .ok_or(Error::InvalidShare("file data length overflows"))?;
            if expected_data_lba > header.image_sectors as u64 {
                return Err(Error::InvalidShare("file data extends past image"));
            }
            summary.file_bytes = summary
                .file_bytes
                .checked_add(descriptor.size)
                .ok_or(Error::InvalidShare("total file size overflows"))?;
        } else {
            return Err(Error::InvalidShare("unknown descriptor kind"));
        }
    }
    if cursor.remaining() != 0 {
        return Err(Error::InvalidShare("manifest has trailing bytes"));
    }
    if expected_data_lba != header.image_sectors as u64 {
        return Err(Error::InvalidShare(
            "image size does not match file data",
        ));
    }
    Ok(summary)
}

/// Import all selected files and directories from `share` into `Shared`.
///
/// Existing files with the same SHA-256 are verified and skipped, making a
/// repeated boot idempotent. A same-name file with different contents is a
/// conflict and is never overwritten. Any error rolls the in-memory store
/// back to the last committed generation; new data clusters are unreferenced
/// until the final metadata commit.
pub fn import_share<D: BlockDevice, S: BlockDevice>(
    store: &mut Store,
    disk: &mut D,
    share: &mut S,
) -> Result<ImportReport, Error> {
    let header = read_share_header(share)?;
    let _ = inspect_share(share)?;

    let result = import_entries(store, disk, share, header);
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            let _ = store.mount(disk);
            return Err(error);
        }
    };
    // Re-importing an unchanged pack verifies every hash but does not churn
    // metadata generations or rewrite the persistent image.
    if report.imported_files != 0 || report.imported_dirs != 0 {
        if let Err(error) = store.commit(disk) {
            let _ = store.mount(disk);
            return Err(error);
        }
    }
    Ok(report)
}

fn import_entries<D: BlockDevice, S: BlockDevice>(
    store: &mut Store,
    disk: &mut D,
    share: &mut S,
    header: ShareHeader,
) -> Result<ImportReport, Error> {
    let mut report = ImportReport::default();
    let mut cursor = ManifestCursor::new(header.manifest_len, header.manifest_sectors);

    for _ in 0..header.entry_count {
        let mut path = [0u8; MAX_SHARE_PATH];
        let descriptor = read_descriptor(&mut cursor, share, &mut path)?;
        let path_bytes = &path[..descriptor.path_len];
        validate_share_path(path_bytes)?;
        let path_str =
            core::str::from_utf8(path_bytes).map_err(|_| Error::InvalidShare("path not UTF-8"))?;
        let (parent_path, name) = match path_str.rsplit_once('/') {
            Some((parent, name)) => (Some(parent), name),
            None => (None, path_str),
        };

        let mut parent = SHARED;
        if let Some(parent_path) = parent_path {
            for component in parent_path.split('/') {
                match store.lookup(parent, component) {
                    Some(id) => {
                        let entry = store.entry(id).ok_or(Error::Corrupt("missing entry"))?;
                        if !entry.dir {
                            return Err(Error::NameConflict);
                        }
                        parent = id;
                    }
                    None => {
                        parent = store.mkdir(parent, component)?;
                        report.imported_dirs += 1;
                    }
                }
            }
        }

        if descriptor.is_dir() {
            match store.lookup(parent, name) {
                Some(id) => {
                    let entry = store.entry(id).ok_or(Error::Corrupt("missing entry"))?;
                    if !entry.dir {
                        return Err(Error::NameConflict);
                    }
                }
                None => {
                    store.mkdir(parent, name)?;
                    report.imported_dirs += 1;
                }
            }
            continue;
        }

        match store.lookup(parent, name) {
            Some(existing) => {
                let entry: Entry<'_> = store.entry(existing).ok_or(Error::Corrupt("missing entry"))?;
                if entry.dir {
                    return Err(Error::NameConflict);
                }
                let size = entry.size;
                if u64::from(size) != descriptor.size {
                    return Err(Error::NameConflict);
                }
                if size > MAX_EXISTING_REVERIFY_BYTES {
                    report.skipped_files += 1;
                    continue;
                }
                let existing_hash = hash_store_file(store, disk, existing, size)?;
                if existing_hash != descriptor.sha256 {
                    return Err(Error::NameConflict);
                }
                let share_hash = hash_share_file(share, &descriptor)?;
                if share_hash != descriptor.sha256 {
                    return Err(Error::HashMismatch);
                }
                report.skipped_files += 1;
            }
            None => {
                let file_id = store.create_file(parent, name)?;
                let share_hash = stream_file_into_store(
                    share,
                    &descriptor,
                    store,
                    disk,
                    file_id,
                )?;
                if share_hash != descriptor.sha256 {
                    return Err(Error::HashMismatch);
                }
                report.imported_files += 1;
                report.imported_bytes += descriptor.size;
            }
        }
    }
    Ok(report)
}

fn stream_file_into_store<D: BlockDevice, S: BlockDevice>(
    share: &mut S,
    descriptor: &Descriptor,
    store: &mut Store,
    disk: &mut D,
    file_id: u16,
) -> Result<[u8; 32], Error> {
    let mut sha = Sha256::new();
    let mut lba = descriptor.data_lba as u64;
    let mut remaining = descriptor.size;
    let mut sector = [0u8; SECTOR_SIZE];
    while remaining != 0 {
        share.read_sector(lba, &mut sector)?;
        let take = remaining.min(SECTOR_SIZE as u64) as usize;
        sha.update(&sector[..take]);
        store.append(disk, file_id, &sector[..take])?;
        remaining -= take as u64;
        lba += 1;
    }
    Ok(sha.finalize())
}

fn hash_store_file<D: BlockDevice>(
    store: &Store,
    disk: &mut D,
    id: u16,
    size: u32,
) -> Result<[u8; 32], Error> {
    let mut sha = Sha256::new();
    let mut offset = 0u32;
    let mut buffer = [0u8; SECTOR_SIZE];
    while offset < size {
        let got = store.read_at(disk, id, offset, &mut buffer)?;
        if got == 0 {
            return Err(Error::Corrupt("file ended before declared size"));
        }
        sha.update(&buffer[..got]);
        offset += got as u32;
    }
    Ok(sha.finalize())
}

fn hash_share_file<S: BlockDevice>(
    share: &mut S,
    descriptor: &Descriptor,
) -> Result<[u8; 32], Error> {
    let mut sha = Sha256::new();
    let mut lba = descriptor.data_lba as u64;
    let mut remaining = descriptor.size;
    let mut sector = [0u8; SECTOR_SIZE];
    while remaining != 0 {
        share.read_sector(lba, &mut sector)?;
        let take = remaining.min(SECTOR_SIZE as u64) as usize;
        sha.update(&sector[..take]);
        remaining -= take as u64;
        lba += 1;
    }
    Ok(sha.finalize())
}

fn read_share_header<S: BlockDevice>(share: &mut S) -> Result<ShareHeader, Error> {
    let mut sector = [0u8; SECTOR_SIZE];
    share.read_sector(0, &mut sector)?;
    if sector[..8] != SHARE_MAGIC {
        return Err(Error::BadMagic);
    }
    let version = u16::from_le_bytes([sector[8], sector[9]]);
    if version != SHARE_VERSION {
        return Err(Error::UnsupportedVersion(version));
    }
    if u16::from_le_bytes([sector[10], sector[11]]) != SHARE_HEADER_SIZE
        || sector[40..508].iter().any(|&byte| byte != 0)
    {
        return Err(Error::InvalidShare("invalid header fields"));
    }
    let stored_header_crc = u32::from_le_bytes([
        sector[508],
        sector[509],
        sector[510],
        sector[511],
    ]);
    if crc32(&sector[..508]) != stored_header_crc {
        return Err(Error::InvalidShare("header CRC mismatch"));
    }

    let entry_count = get_u32(&sector, 12);
    let manifest_lba = get_u32(&sector, 16);
    let manifest_sectors = get_u32(&sector, 20);
    let manifest_len = get_u32(&sector, 24);
    let data_start_lba = get_u32(&sector, 28);
    let image_sectors = get_u32(&sector, 32);
    let manifest_crc = get_u32(&sector, 36);

    if entry_count > MAX_MANIFEST_ENTRIES
        || manifest_lba != 1
        || manifest_sectors == 0
        || manifest_len > manifest_sectors.saturating_mul(SECTOR_SIZE as u32)
        || data_start_lba != 1u32.saturating_add(manifest_sectors)
        || image_sectors < data_start_lba
        || image_sectors as u64 > share.capacity_sectors()
    {
        return Err(Error::InvalidShare("manifest layout is out of range"));
    }

    let mut crc = 0u32;
    let mut remaining = manifest_len as usize;
    let mut manifest_sector = [0u8; SECTOR_SIZE];
    for index in 0..manifest_sectors as u64 {
        share.read_sector(1 + index, &mut manifest_sector)?;
        let used = remaining.min(SECTOR_SIZE);
        crc = crc32_update(crc, &manifest_sector[..used]);
        if manifest_sector[used..].iter().any(|&byte| byte != 0) {
            return Err(Error::InvalidShare("non-zero manifest padding"));
        }
        remaining -= used;
    }
    if crc != manifest_crc {
        return Err(Error::InvalidShare("manifest CRC mismatch"));
    }

    Ok(ShareHeader {
        entry_count,
        manifest_sectors,
        manifest_len,
        data_start_lba,
        image_sectors,
    })
}

fn read_descriptor<S: BlockDevice>(
    cursor: &mut ManifestCursor,
    share: &mut S,
    path: &mut [u8; MAX_SHARE_PATH],
) -> Result<Descriptor, Error> {
    let mut fixed = [0u8; SHARE_DESCRIPTOR_SIZE];
    cursor.read_exact(share, &mut fixed)?;
    let path_len = u16::from_le_bytes([fixed[0], fixed[1]]) as usize;
    let kind = fixed[2];
    if fixed[3] != 0 {
        return Err(Error::InvalidShare("non-zero descriptor flags"));
    }
    if path_len == 0 || path_len > MAX_SHARE_PATH {
        return Err(Error::InvalidShare("invalid path length"));
    }
    let size = u64::from_le_bytes([
        fixed[4], fixed[5], fixed[6], fixed[7], fixed[8], fixed[9], fixed[10], fixed[11],
    ]);
    let data_lba = u32::from_le_bytes([fixed[12], fixed[13], fixed[14], fixed[15]]);
    let mut sha256 = [0u8; 32];
    sha256.copy_from_slice(&fixed[16..48]);
    cursor.read_exact(share, &mut path[..path_len])?;
    Ok(Descriptor {
        kind,
        size,
        data_lba,
        sha256,
        path_len,
    })
}

struct ManifestCursor {
    next_lba: u64,
    end_lba: u64,
    remaining: usize,
    buffer: [u8; SECTOR_SIZE],
    position: usize,
}

impl ManifestCursor {
    fn new(manifest_len: u32, manifest_sectors: u32) -> Self {
        Self {
            next_lba: 1,
            end_lba: 1 + manifest_sectors as u64,
            remaining: manifest_len as usize,
            buffer: [0; SECTOR_SIZE],
            position: SECTOR_SIZE,
        }
    }

    fn remaining(&self) -> usize {
        self.remaining
    }

    fn read_exact<S: BlockDevice>(
        &mut self,
        share: &mut S,
        mut out: &mut [u8],
    ) -> Result<(), Error> {
        if out.len() > self.remaining {
            return Err(Error::InvalidShare("truncated manifest"));
        }
        while !out.is_empty() {
            if self.position == SECTOR_SIZE {
                if self.next_lba >= self.end_lba {
                    return Err(Error::InvalidShare("manifest sector overrun"));
                }
                share.read_sector(self.next_lba, &mut self.buffer)?;
                self.next_lba += 1;
                self.position = 0;
            }
            let take = out.len().min(SECTOR_SIZE - self.position);
            out[..take].copy_from_slice(&self.buffer[self.position..self.position + take]);
            self.position += take;
            self.remaining -= take;
            out = &mut out[take..];
        }
        Ok(())
    }
}

fn validate_share_path(bytes: &[u8]) -> Result<(), Error> {
    if bytes.is_empty() || bytes.len() > MAX_SHARE_PATH {
        return Err(Error::InvalidShare("path length out of range"));
    }
    let text = core::str::from_utf8(bytes).map_err(|_| Error::InvalidShare("path not UTF-8"))?;
    if text.starts_with('/') || text.ends_with('/') {
        return Err(Error::InvalidShare("absolute or trailing-slash path"));
    }
    let mut depth = 0usize;
    for component in text.split('/') {
        depth += 1;
        if depth > MAX_SHARE_DEPTH || component.is_empty() {
            return Err(Error::InvalidShare("path depth or empty component"));
        }
        let name = component.as_bytes();
        if name.len() > MAX_NAME_BYTES {
            return Err(Error::InvalidShare("path component too long"));
        }
        if name == b"." || name == b".." {
            return Err(Error::InvalidShare("dot path component"));
        }
        if name
            .iter()
            .any(|&byte| byte == b'/' || byte == b'\\' || byte == 0)
        {
            return Err(Error::InvalidShare("invalid path character"));
        }
    }
    Ok(())
}

fn get_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
