//! Read-only FAT32.
//!
//! Mounts a FAT32 volume from a bare (superfloppy) boot sector, an MBR
//! partition or a GPT partition, follows cluster chains through the FAT,
//! parses 8.3 and long-file-name directory entries, resolves paths
//! case-insensitively, lists directories and reads files into caller buffers.
//! Nothing here writes to the device.
//!
//! The reader never allocates: it caches one FAT sector and processes
//! directory and file data one sector at a time with stack buffers, so it
//! works on a kernel with no heap.

use crate::block::{BlockDevice, BlockError};

/// Largest logical sector size supported.
pub const MAX_SECTOR_SIZE: usize = 4096;
/// Longest FAT long file name in UTF-16 code units (13 units per entry * 20).
pub const MAX_LFN_UNITS: usize = 260;
/// Longest name in UTF-8 bytes (a 255-unit UTF-16 name can take 765 bytes).
pub const MAX_NAME: usize = 768;
/// Deepest path supported by [`Fat32::lookup`].
pub const MAX_PATH_DEPTH: usize = 32;

/// End-of-chain marker threshold: values `>= 0x0FFF_FFF8` end a chain.
pub const FAT_EOC_MIN: u32 = 0x0FFF_FFF8;
/// A bad cluster marker.
pub const FAT_BAD: u32 = 0x0FFF_FFF7;

const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_LFN: u8 = 0x0F;

/// Parsed BIOS Parameter Block of a FAT32 volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bpb {
    pub bytes_per_sector: u16,
    pub sectors_per_cluster: u8,
    pub reserved_sectors: u16,
    pub num_fats: u8,
    pub fat_size_sectors: u32,
    pub root_cluster: u32,
    pub total_sectors: u32,
    pub hidden_sectors: u32,
    pub media: u8,
    pub volume_label: [u8; 11],
    pub fs_type: [u8; 8],
}

impl Bpb {
    /// Parse a 512-byte boot sector.
    pub fn parse(sector: &[u8]) -> Result<Self, FatError> {
        if sector.len() < 512 || sector[510] != 0x55 || sector[511] != 0xAA {
            return Err(FatError::NotFat32);
        }
        // A FAT boot sector starts with a short jump (or a NOP for some
        // builders); anything else is not a filesystem boot sector.
        if !matches!(sector[0], 0xEB | 0xE9 | 0x90) {
            return Err(FatError::NotFat32);
        }

        let bytes_per_sector = u16::from_le_bytes([sector[11], sector[12]]);
        let sectors_per_cluster = sector[13];
        let reserved_sectors = u16::from_le_bytes([sector[14], sector[15]]);
        let num_fats = sector[16];
        let root_entries = u16::from_le_bytes([sector[17], sector[18]]);
        let total16 = u16::from_le_bytes([sector[19], sector[20]]);
        let media = sector[21];
        let fat_size16 = u16::from_le_bytes([sector[22], sector[23]]);
        let total32 = u32::from_le_bytes([sector[32], sector[33], sector[34], sector[35]]);
        let fat_size32 = u32::from_le_bytes([sector[36], sector[37], sector[38], sector[39]]);
        let root_cluster = u32::from_le_bytes([sector[44], sector[45], sector[46], sector[47]]);
        let hidden_sectors = u32::from_le_bytes([sector[28], sector[29], sector[30], sector[31]]);
        let mut volume_label = [0u8; 11];
        volume_label.copy_from_slice(&sector[71..82]);
        let mut fs_type = [0u8; 8];
        fs_type.copy_from_slice(&sector[82..90]);

        if fs_type.starts_with(b"FAT12") || fs_type.starts_with(b"FAT16") {
            return Err(FatError::NotFat32);
        }
        // FAT32 has no fixed root directory and a 32-bit FAT size.
        if root_entries != 0 || fat_size16 != 0 {
            return Err(FatError::NotFat32);
        }
        if !matches!(bytes_per_sector, 512 | 1024 | 2048 | 4096) {
            return Err(FatError::InvalidBpb {
                reason: "bytes per sector",
            });
        }
        if sectors_per_cluster == 0 || !sectors_per_cluster.is_power_of_two() {
            return Err(FatError::InvalidBpb {
                reason: "sectors per cluster",
            });
        }
        let cluster_size = bytes_per_sector as u32 * sectors_per_cluster as u32;
        if cluster_size > 65536 {
            return Err(FatError::InvalidBpb {
                reason: "cluster larger than 64 KiB",
            });
        }
        if reserved_sectors == 0 {
            return Err(FatError::InvalidBpb {
                reason: "no reserved sectors",
            });
        }
        if num_fats == 0 {
            return Err(FatError::InvalidBpb { reason: "no FATs" });
        }
        if fat_size32 == 0 {
            return Err(FatError::InvalidBpb {
                reason: "zero FAT size",
            });
        }
        if total32 == 0 {
            return Err(FatError::InvalidBpb {
                reason: "zero total sectors",
            });
        }
        let _ = total16; // FAT32 must use the 32-bit total; ignore the 16-bit one.
        if root_cluster < 2 {
            return Err(FatError::InvalidBpb {
                reason: "root cluster below 2",
            });
        }

        let data_start = (num_fats as u32)
            .checked_mul(fat_size32)
            .and_then(|fats| fats.checked_add(reserved_sectors as u32))
            .ok_or(FatError::InvalidBpb {
                reason: "layout overflows 32 bits",
            })?;
        if total32 <= data_start {
            return Err(FatError::InvalidBpb {
                reason: "no data region",
            });
        }
        let cluster_count = (total32 - data_start) / sectors_per_cluster as u32;
        if cluster_count == 0 {
            return Err(FatError::InvalidBpb {
                reason: "no clusters",
            });
        }
        let max_cluster = cluster_count + 1;
        if max_cluster >= 0x0fff_fff0 {
            return Err(FatError::InvalidBpb {
                reason: "too many data clusters",
            });
        }
        if root_cluster > max_cluster {
            return Err(FatError::InvalidBpb {
                reason: "root cluster out of range",
            });
        }
        // The FAT must be able to describe every cluster plus the two
        // reserved entries.
        let fat_entries = fat_size32 as u64 * bytes_per_sector as u64 / 4;
        if fat_entries < cluster_count as u64 + 2 {
            return Err(FatError::InvalidBpb {
                reason: "FAT too small for the data region",
            });
        }

        Ok(Self {
            bytes_per_sector,
            sectors_per_cluster,
            reserved_sectors,
            num_fats,
            fat_size_sectors: fat_size32,
            root_cluster,
            total_sectors: total32,
            hidden_sectors,
            media,
            volume_label,
            fs_type,
        })
    }

    /// Bytes per cluster.
    pub fn cluster_size(&self) -> u32 {
        self.bytes_per_sector as u32 * self.sectors_per_cluster as u32
    }

    /// First sector of the data region (relative to the volume).
    pub fn data_start_sector(&self) -> u32 {
        self.reserved_sectors as u32 + self.num_fats as u32 * self.fat_size_sectors
    }

    /// Number of data clusters.
    pub fn cluster_count(&self) -> u32 {
        (self.total_sectors - self.data_start_sector()) / self.sectors_per_cluster as u32
    }

    /// Highest valid cluster number.
    pub fn max_cluster(&self) -> u32 {
        self.cluster_count() + 1
    }

    /// Is `cluster` a data cluster of this volume?
    pub fn valid_cluster(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster <= self.max_cluster()
    }

    /// Volume label from the BPB, trailing spaces trimmed.
    pub fn volume_label(&self) -> &[u8] {
        let end = self
            .volume_label
            .iter()
            .rposition(|&b| b != b' ')
            .map(|i| i + 1)
            .unwrap_or(0);
        &self.volume_label[..end]
    }
}

/// One directory entry (LFN name when available, otherwise the 8.3 name).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DirEntry {
    /// UTF-8 name, `name_len` bytes valid.
    pub name: [u8; MAX_NAME],
    pub name_len: u16,
    /// Raw 8.3 name (11 bytes, space padded).
    pub short_name: [u8; 11],
    pub attr: u8,
    pub first_cluster: u32,
    pub size: u32,
}

impl DirEntry {
    /// The entry name as UTF-8.
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("?")
    }

    pub fn is_dir(&self) -> bool {
        self.attr & ATTR_DIRECTORY != 0
    }

    pub fn is_file(&self) -> bool {
        self.attr & (ATTR_DIRECTORY | ATTR_VOLUME_ID) == 0
    }

    pub fn is_volume_label(&self) -> bool {
        self.attr & ATTR_VOLUME_ID != 0
    }

    /// "." or ".." entries.
    pub fn is_dot(&self) -> bool {
        self.short_name[0] == b'.'
    }

    /// Entry with an empty name.
    pub fn empty() -> Self {
        Self {
            name: [0; MAX_NAME],
            name_len: 0,
            short_name: [b' '; 11],
            attr: 0,
            first_cluster: 0,
            size: 0,
        }
    }
}

impl core::fmt::Debug for DirEntry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "DirEntry {{ name: {:?}, attr: {:#04x}, cluster: {}, size: {} }}",
            self.name(),
            self.attr,
            self.first_cluster,
            self.size
        )
    }
}

/// Errors from the FAT32 layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatError {
    /// The block device failed.
    Block(BlockError),
    /// No FAT32 volume was found.
    NotFat32,
    /// A FAT32-looking boot sector with an impossible field.
    InvalidBpb { reason: &'static str },
    /// The device sector size is not a supported value.
    UnsupportedSectorSize { device: u32 },
    /// The filesystem and the device disagree about the sector size.
    SectorSizeMismatch { device: u32, filesystem: u16 },
    /// The caller's buffer is too small.
    BufferTooSmall { buffer: usize, needed: usize },
    /// A cluster number outside the volume was used.
    InvalidCluster { cluster: u32 },
    /// A chain points at a cluster marked bad.
    BadCluster { cluster: u32 },
    /// A chain points at a free cluster.
    FreeClusterInChain { cluster: u32 },
    /// A chain points at a reserved cluster (0 or 1).
    ReservedCluster { cluster: u32 },
    /// A chain points past the last cluster of the volume.
    ClusterOutOfRange { cluster: u32, max: u32 },
    /// A chain loops back on itself.
    ClusterLoop,
    /// The chain ended before the file size was satisfied.
    ChainTooShort { expected: u32, got: u32 },
    /// Path component not present.
    NotFound,
    /// A path component that should be a directory is a file.
    NotADirectory,
    /// A file operation was applied to a directory.
    IsADirectory,
    /// The path is deeper than [`MAX_PATH_DEPTH`].
    PathTooDeep,
    /// A directory entry has an empty name.
    InvalidName,
}

impl FatError {
    /// The underlying block error, when there is one.
    pub fn block_error(&self) -> Option<BlockError> {
        match self {
            FatError::Block(error) => Some(*error),
            _ => None,
        }
    }
}

impl From<BlockError> for FatError {
    fn from(error: BlockError) -> Self {
        FatError::Block(error)
    }
}

impl core::fmt::Display for FatError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            FatError::Block(error) => write!(f, "block device: {}", error),
            FatError::NotFat32 => write!(f, "no FAT32 volume found"),
            FatError::InvalidBpb { reason } => write!(f, "invalid FAT32 BPB: {}", reason),
            FatError::UnsupportedSectorSize { device } => {
                write!(f, "unsupported device sector size {}", device)
            }
            FatError::SectorSizeMismatch { device, filesystem } => write!(
                f,
                "sector size mismatch: device {}, filesystem {}",
                device, filesystem
            ),
            FatError::BufferTooSmall { buffer, needed } => {
                write!(
                    f,
                    "buffer too small: {} bytes for {} needed",
                    buffer, needed
                )
            }
            FatError::InvalidCluster { cluster } => write!(f, "invalid cluster {}", cluster),
            FatError::BadCluster { cluster } => write!(f, "chain reaches bad cluster {}", cluster),
            FatError::FreeClusterInChain { cluster } => {
                write!(f, "chain reaches free cluster {}", cluster)
            }
            FatError::ReservedCluster { cluster } => {
                write!(f, "chain reaches reserved cluster {}", cluster)
            }
            FatError::ClusterOutOfRange { cluster, max } => {
                write!(f, "cluster {} past the last cluster {}", cluster, max)
            }
            FatError::ClusterLoop => write!(f, "cluster chain loops"),
            FatError::ChainTooShort { expected, got } => {
                write!(
                    f,
                    "cluster chain too short: expected {} bytes, got {}",
                    expected, got
                )
            }
            FatError::NotFound => write!(f, "path not found"),
            FatError::NotADirectory => write!(f, "not a directory"),
            FatError::IsADirectory => write!(f, "is a directory"),
            FatError::PathTooDeep => write!(f, "path too deep"),
            FatError::InvalidName => write!(f, "invalid directory entry name"),
        }
    }
}

fn ascii_upper(byte: u8) -> u8 {
    if byte.is_ascii_lowercase() {
        byte - 32
    } else {
        byte
    }
}

/// ASCII case-insensitive name comparison (non-ASCII bytes compare exactly).
pub fn name_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(&x, &y)| ascii_upper(x) == ascii_upper(y))
}

/// The FAT short-name checksum (rotate right one bit, add the next byte).
pub fn sfn_checksum(name11: &[u8; 11]) -> u8 {
    let mut sum = 0u8;
    for &byte in name11 {
        sum = sum.rotate_right(1).wrapping_add(byte);
    }
    sum
}

/// Render an 8.3 name ("NAME    TXT" -> "NAME.TXT"), honouring the NT
/// lowercase flags. Returns the length written.
pub fn short_name(raw: &[u8; 11], nt_reserved: u8, out: &mut [u8; 12]) -> usize {
    let mut name = *raw;
    if name[0] == 0x05 {
        name[0] = 0xE5;
    }
    let mut len = 0usize;
    let last_base = name[..8]
        .iter()
        .rposition(|&b| b != b' ')
        .map(|i| i + 1)
        .unwrap_or(0);
    let last_ext = name[8..]
        .iter()
        .rposition(|&b| b != b' ')
        .map(|i| i + 1)
        .unwrap_or(0);
    for &byte in &name[..last_base] {
        out[len] = if nt_reserved & 0x08 != 0 {
            byte.to_ascii_lowercase()
        } else {
            byte
        };
        len += 1;
    }
    if last_ext > 0 {
        out[len] = b'.';
        len += 1;
        for &byte in &name[8..8 + last_ext] {
            out[len] = if nt_reserved & 0x10 != 0 {
                byte.to_ascii_lowercase()
            } else {
                byte
            };
            len += 1;
        }
    }
    len
}

// ---------------------------------------------------------------------------
// Directory entry parsing
// ---------------------------------------------------------------------------

/// What one 32-byte directory slot turned into.
#[derive(Clone, Copy, Debug)]
pub enum ParsedEntry {
    /// End-of-directory marker (0x00 in the first byte).
    End,
    /// Deleted entry, LFN fragment, volume label or dot entry to ignore.
    Skip,
    /// A real file or directory.
    Entry(DirEntry),
}

/// Long-file-name assembly state, carried across directory slots.
///
/// LFN entries precede their 8.3 entry in reverse order: the first slot seen
/// has sequence `N | 0x40`, followed by `N-1` ... `1`. A checksum in every LFN
/// slot must match the checksum of the following 8.3 name, otherwise the
/// whole fragment is discarded and the 8.3 name is used.
#[derive(Clone, Copy)]
pub struct LfnState {
    units: [u16; MAX_LFN_UNITS],
    expected: u8,
    count: u8,
    checksum: u8,
    active: bool,
}

impl LfnState {
    pub const fn new() -> Self {
        Self {
            units: [0; MAX_LFN_UNITS],
            expected: 0,
            count: 0,
            checksum: 0,
            active: false,
        }
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.expected = 0;
        self.count = 0;
        self.checksum = 0;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    fn push(&mut self, raw: &[u8; 32]) {
        if raw[0] & 0xa0 != 0 || raw[12] != 0 || raw[26..28] != [0, 0] {
            self.reset();
            return;
        }
        let sequence = raw[0] & 0x1F;
        let last = raw[0] & 0x40 != 0;
        let checksum = raw[13];
        if last {
            self.reset();
            self.active = true;
            self.count = sequence;
            self.expected = sequence;
            self.checksum = checksum;
        } else if !self.active || sequence != self.expected || checksum != self.checksum {
            self.reset();
            return;
        }
        if sequence == 0 || sequence as usize > MAX_LFN_UNITS / 13 {
            self.reset();
            return;
        }
        let base = (sequence as usize - 1) * 13;
        let mut chunk = [0u16; 13];
        for (i, unit) in chunk.iter_mut().take(5).enumerate() {
            *unit = u16::from_le_bytes([raw[1 + i * 2], raw[2 + i * 2]]);
        }
        for (i, unit) in chunk.iter_mut().skip(5).take(6).enumerate() {
            *unit = u16::from_le_bytes([raw[14 + i * 2], raw[15 + i * 2]]);
        }
        chunk[11] = u16::from_le_bytes([raw[28], raw[29]]);
        chunk[12] = u16::from_le_bytes([raw[30], raw[31]]);
        self.units[base..base + 13].copy_from_slice(&chunk);
        self.expected = sequence.saturating_sub(1);
    }

    /// The assembled name if the fragment is complete and valid for `sfn`.
    fn name(&self, sfn: &[u8; 11], out: &mut [u8; MAX_NAME]) -> Option<usize> {
        if !self.active || self.expected != 0 || self.checksum != sfn_checksum(sfn) {
            return None;
        }
        let slots = &self.units[..self.count as usize * 13];
        let end = slots
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(slots.len());
        if end == 0 || end > 255 || slots[end..].iter().any(|&u| u != 0 && u != 0xffff) {
            return None;
        }
        let units = &slots[..end];
        if units
            .iter()
            .any(|&u| u < 32 || u == 0xffff || u == b'/' as u16 || u == b'\\' as u16)
            || char::decode_utf16(units.iter().copied()).any(|ch| ch.is_err())
        {
            return None;
        }
        let len = utf16_to_utf8(units, out);
        match &out[..len] {
            b"." | b".." => None,
            _ => Some(len),
        }
    }
}

impl Default for LfnState {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse one 32-byte directory slot, updating the LFN state.
pub fn parse_dir_entry(raw: &[u8; 32], lfn: &mut LfnState) -> ParsedEntry {
    if raw[0] == 0x00 {
        lfn.reset();
        return ParsedEntry::End;
    }
    if raw[0] == 0xE5 {
        lfn.reset();
        return ParsedEntry::Skip;
    }
    let attr = raw[11];
    if attr == ATTR_LFN {
        lfn.push(raw);
        return ParsedEntry::Skip;
    }
    if attr & ATTR_VOLUME_ID != 0 {
        lfn.reset();
        return ParsedEntry::Skip;
    }

    let mut sfn = [0u8; 11];
    sfn.copy_from_slice(&raw[..11]);
    let nt_reserved = raw[12];
    let first_cluster = ((u16::from_le_bytes([raw[20], raw[21]]) as u32) << 16)
        | u16::from_le_bytes([raw[26], raw[27]]) as u32;
    let size = u32::from_le_bytes([raw[28], raw[29], raw[30], raw[31]]);

    let mut name = [0u8; MAX_NAME];
    let name_len = match lfn.name(&sfn, &mut name) {
        Some(len) => len,
        None => {
            let mut short = [0u8; 12];
            let len = short_name(&sfn, nt_reserved, &mut short);
            name[..len].copy_from_slice(&short[..len]);
            len
        }
    };
    lfn.reset();

    if name_len == 0 {
        return ParsedEntry::Skip;
    }
    ParsedEntry::Entry(DirEntry {
        name,
        name_len: name_len as u16,
        short_name: sfn,
        attr,
        first_cluster,
        size,
    })
}

// ---------------------------------------------------------------------------
// Filesystem
// ---------------------------------------------------------------------------

/// Brent's cycle detector: a constant-space checkpoint moved after
/// intervals of 1, 2, 4, ... links. This avoids a second disk traversal.
struct ChainGuard {
    checkpoint: u32,
    span: u32,
    distance: u32,
}

impl ChainGuard {
    fn new(first: u32) -> Self {
        Self {
            checkpoint: first,
            span: 1,
            distance: 0,
        }
    }

    fn advance(&mut self, next: u32) -> Result<(), FatError> {
        if next == self.checkpoint {
            return Err(FatError::ClusterLoop);
        }
        self.distance += 1;
        if self.distance == self.span {
            self.checkpoint = next;
            self.span *= 2;
            self.distance = 0;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct Partition {
    start: u64,
    sectors: u64,
}

/// A mounted read-only FAT32 volume.
pub struct Fat32<D: BlockDevice> {
    dev: D,
    bpb: Bpb,
    /// LBA of the volume's boot sector on the device.
    part_lba: u64,
    active_fat: u8,
    fat_cache: [u8; MAX_SECTOR_SIZE],
    fat_cache_sector: u32,
    fat_cache_valid: bool,
}

impl<D: BlockDevice> Fat32<D> {
    /// Mount the first FAT32 volume found on `dev`.
    ///
    /// The volume may be a bare "superfloppy" boot sector at LBA 0, an MBR
    /// partition or a GPT partition. The filesystem's sector size must match
    /// the device's logical sector size.
    pub fn new(dev: D) -> Result<Self, FatError> {
        let device_sector = dev.sector_size();
        if !(512..=4096).contains(&device_sector) || !device_sector.is_power_of_two() {
            return Err(FatError::UnsupportedSectorSize {
                device: device_sector,
            });
        }
        let mut fs = Self {
            dev,
            bpb: Bpb {
                bytes_per_sector: 512,
                sectors_per_cluster: 1,
                reserved_sectors: 1,
                num_fats: 1,
                fat_size_sectors: 1,
                root_cluster: 2,
                total_sectors: 1,
                hidden_sectors: 0,
                media: 0xF8,
                volume_label: [b' '; 11],
                fs_type: *b"FAT32   ",
            },
            part_lba: 0,
            active_fat: 0,
            fat_cache: [0; MAX_SECTOR_SIZE],
            fat_cache_sector: 0,
            fat_cache_valid: false,
        };

        let mut last_error: Option<FatError> = None;

        // 1. Bare FAT32 volume at LBA 0.
        match fs.try_boot_sector(Partition {
            start: 0,
            sectors: fs.dev.capacity_sectors(),
        }) {
            Ok(true) => return Ok(fs),
            Ok(false) => {}
            Err(error) => last_error = Some(error),
        }

        // 2. Consider all four primary partitions, including EFI system
        // partitions. A FAT12/16 volume can precede the FAT32 volume.
        let mut candidates = [Partition::default(); 128];
        let count = fs.mbr_partitions(&mut candidates)?;
        for &part in &candidates[..count] {
            match fs.try_boot_sector(part) {
                Ok(true) => return Ok(fs),
                Ok(false) => {}
                Err(error) => last_error = Some(error),
            }
        }

        // 3. GPT partitions.
        let count = fs.gpt_partitions(&mut candidates)?;
        for &part in &candidates[..count] {
            match fs.try_boot_sector(part) {
                Ok(true) => return Ok(fs),
                Ok(false) => {}
                Err(error) => last_error = Some(error),
            }
        }

        Err(last_error.unwrap_or(FatError::NotFat32))
    }

    /// The parsed BPB.
    pub fn bpb(&self) -> &Bpb {
        &self.bpb
    }

    /// LBA of the volume's boot sector.
    pub fn partition_lba(&self) -> u64 {
        self.part_lba
    }

    /// Number of data clusters.
    pub fn cluster_count(&self) -> u32 {
        self.bpb.cluster_count()
    }

    /// Volume label, trailing spaces trimmed.
    pub fn volume_label(&self) -> &[u8] {
        self.bpb.volume_label()
    }

    /// Give the block device back.
    pub fn into_inner(self) -> D {
        self.dev
    }

    fn read_raw_sector(&mut self, lba: u64) -> Result<[u8; MAX_SECTOR_SIZE], FatError> {
        let bps = self.dev.sector_size() as usize;
        let mut buf = [0u8; MAX_SECTOR_SIZE];
        self.dev.read_sectors(lba, 1, &mut buf[..bps])?;
        Ok(buf)
    }

    fn read_meta(&mut self, lba: u64) -> Result<[u8; 512], FatError> {
        let raw = self.read_raw_sector(lba)?;
        let mut out = [0u8; 512];
        out.copy_from_slice(&raw[..512]);
        Ok(out)
    }

    fn try_boot_sector(&mut self, part: Partition) -> Result<bool, FatError> {
        if part.start >= self.dev.capacity_sectors() {
            return Ok(false);
        }
        let sector = match self.read_meta(part.start) {
            Ok(sector) => sector,
            Err(FatError::Block(BlockError::OutOfRange { .. })) => return Ok(false),
            Err(error) => return Err(error),
        };
        match Bpb::parse(&sector) {
            Ok(bpb) => {
                if u32::from(bpb.bytes_per_sector) != self.dev.sector_size() {
                    return Err(FatError::SectorSizeMismatch {
                        device: self.dev.sector_size(),
                        filesystem: bpb.bytes_per_sector,
                    });
                }
                if part.sectors > self.dev.capacity_sectors() - part.start
                    || u64::from(bpb.total_sectors) > part.sectors
                {
                    return Err(FatError::InvalidBpb {
                        reason: "volume exceeds partition or device",
                    });
                }
                // BPB_ExtFlags selects one active FAT when mirroring is off.
                let active = if sector[40] & 0x80 == 0 {
                    0
                } else {
                    sector[40] & 0xf
                };
                if active >= bpb.num_fats {
                    return Err(FatError::InvalidBpb {
                        reason: "invalid active FAT",
                    });
                }
                self.active_fat = active;
                self.part_lba = part.start;
                self.bpb = bpb;
                Ok(true)
            }
            Err(FatError::NotFat32) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn mbr_partitions(&mut self, out: &mut [Partition]) -> Result<usize, FatError> {
        let sector = self.read_meta(0)?;
        if sector[510] != 0x55 || sector[511] != 0xAA {
            return Ok(0);
        }
        let mut written = 0;
        for index in 0..4 {
            let base = 446 + index * 16;
            let entry = &sector[base..base + 16];
            let status = entry[0];
            let ptype = entry[4];
            let lba = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);
            let count = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]);
            if status != 0x00 && status != 0x80 {
                continue;
            }
            if lba != 0
                && count != 0
                && matches!(ptype, 0x01 | 0x04 | 0x06 | 0x0B | 0x0C | 0x0E | 0xEF)
            {
                out[written] = Partition {
                    start: lba as u64,
                    sectors: count as u64,
                };
                written += 1;
            }
        }
        Ok(written)
    }

    fn gpt_partitions(&mut self, out: &mut [Partition]) -> Result<usize, FatError> {
        let header = match self.read_meta(1) {
            Ok(header) => header,
            Err(FatError::Block(BlockError::OutOfRange { .. })) => return Ok(0),
            Err(error) => return Err(error),
        };
        if &header[0..8] != b"EFI PART" {
            return Ok(0);
        }
        let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
        let num_entries = u32::from_le_bytes(header[80..84].try_into().unwrap());
        let entry_size = u32::from_le_bytes(header[84..88].try_into().unwrap());
        if entry_size < 128
            || !entry_size.is_power_of_two()
            || num_entries == 0
            || entry_size as usize > MAX_SECTOR_SIZE
        {
            return Ok(0);
        }

        let device_sector = self.dev.sector_size() as usize;
        let mut written = 0usize;
        let mut cached_sector: Option<(u64, [u8; MAX_SECTOR_SIZE])> = None;
        for index in 0..num_entries.min(128) {
            let offset = index as u64 * entry_size as u64;
            let sector_index = offset / device_sector as u64;
            let in_sector = (offset % device_sector as u64) as usize;
            if in_sector + 48 > device_sector {
                continue;
            }
            let Some(lba) = entries_lba.checked_add(sector_index) else {
                break;
            };
            if lba >= self.dev.capacity_sectors() {
                break;
            }
            let sector = match cached_sector {
                Some((cached_lba, cached)) if cached_lba == lba => cached,
                _ => {
                    let sector = match self.read_raw_sector(lba) {
                        Ok(sector) => sector,
                        Err(FatError::Block(BlockError::OutOfRange { .. })) => break,
                        Err(error) => return Err(error),
                    };
                    cached_sector = Some((lba, sector));
                    sector
                }
            };
            let entry = &sector[in_sector..in_sector + 48];
            if entry[0..16].iter().all(|&b| b == 0) {
                continue;
            }
            let first_lba = u64::from_le_bytes(entry[32..40].try_into().unwrap());
            let last_lba = u64::from_le_bytes(entry[40..48].try_into().unwrap());
            if first_lba != 0
                && last_lba >= first_lba
                && last_lba < self.dev.capacity_sectors()
                && written < out.len()
            {
                out[written] = Partition {
                    start: first_lba,
                    sectors: last_lba - first_lba + 1,
                };
                written += 1;
            }
        }
        Ok(written)
    }

    fn read_sector(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), FatError> {
        let bps = self.bpb.bytes_per_sector as usize;
        if buf.len() < bps {
            return Err(FatError::BufferTooSmall {
                buffer: buf.len(),
                needed: bps,
            });
        }
        self.dev.read_sectors(lba, 1, &mut buf[..bps])?;
        Ok(())
    }

    fn cluster_lba(&self, cluster: u32, sector_index: u32) -> u64 {
        self.part_lba
            + self.bpb.data_start_sector() as u64
            + (cluster as u64 - 2) * self.bpb.sectors_per_cluster as u64
            + sector_index as u64
    }

    /// Read one entry of the active FAT.
    fn fat_entry(&mut self, cluster: u32) -> Result<u32, FatError> {
        if !self.bpb.valid_cluster(cluster) {
            return Err(FatError::InvalidCluster { cluster });
        }
        let bps = self.bpb.bytes_per_sector as u32;
        let offset = cluster as u64 * 4;
        let sector_index =
            u32::try_from(offset / bps as u64).map_err(|_| FatError::InvalidCluster { cluster })?;
        let in_sector = (offset % bps as u64) as usize;
        if !self.fat_cache_valid || self.fat_cache_sector != sector_index {
            let lba = self.part_lba
                + self.bpb.reserved_sectors as u64
                + u64::from(self.active_fat) * u64::from(self.bpb.fat_size_sectors)
                + sector_index as u64;
            let mut sector = [0u8; MAX_SECTOR_SIZE];
            self.read_sector(lba, &mut sector[..bps as usize])?;
            self.fat_cache[..bps as usize].copy_from_slice(&sector[..bps as usize]);
            self.fat_cache_sector = sector_index;
            self.fat_cache_valid = true;
        }
        let raw = u32::from_le_bytes(self.fat_cache[in_sector..in_sector + 4].try_into().unwrap());
        Ok(raw & 0x0FFF_FFFF)
    }

    /// Next cluster in a chain, `None` at end of chain.
    pub fn next_cluster(&mut self, cluster: u32) -> Result<Option<u32>, FatError> {
        let value = self.fat_entry(cluster)?;
        if value >= FAT_EOC_MIN {
            Ok(None)
        } else if value == FAT_BAD {
            Err(FatError::BadCluster { cluster })
        } else if value == 0 {
            Err(FatError::FreeClusterInChain { cluster })
        } else if value == 1 || value >= 0x0fff_fff0 {
            Err(FatError::ReservedCluster { cluster })
        } else if !self.bpb.valid_cluster(value) {
            Err(FatError::ClusterOutOfRange {
                cluster: value,
                max: self.bpb.max_cluster(),
            })
        } else {
            Ok(Some(value))
        }
    }

    /// Walk every entry of a directory cluster chain.
    fn walk_dir<F>(&mut self, start: u32, mut callback: F) -> Result<(), FatError>
    where
        F: FnMut(&DirEntry) -> Result<bool, FatError>,
    {
        let bps = self.bpb.bytes_per_sector as usize;
        let spc = self.bpb.sectors_per_cluster as u32;
        let mut lfn = LfnState::new();
        let mut cluster = start;
        let mut chain = ChainGuard::new(cluster);
        loop {
            if !self.bpb.valid_cluster(cluster) {
                return Err(FatError::InvalidCluster { cluster });
            }
            for sector_index in 0..spc {
                let lba = self.cluster_lba(cluster, sector_index);
                let mut sector = [0u8; MAX_SECTOR_SIZE];
                self.read_sector(lba, &mut sector[..bps])?;
                for chunk in sector[..bps].chunks_exact(32) {
                    let raw: &[u8; 32] = chunk.try_into().unwrap();
                    match parse_dir_entry(raw, &mut lfn) {
                        ParsedEntry::End => return Ok(()),
                        ParsedEntry::Skip => {}
                        ParsedEntry::Entry(entry) => {
                            if !callback(&entry)? {
                                return Ok(());
                            }
                        }
                    }
                }
            }
            match self.next_cluster(cluster)? {
                Some(next) => {
                    chain.advance(next)?;
                    cluster = next;
                }
                None => return Ok(()),
            }
        }
    }

    /// Find a name in one directory (case-insensitive).
    pub fn find_in_dir(
        &mut self,
        dir_cluster: u32,
        name: &str,
    ) -> Result<Option<DirEntry>, FatError> {
        let mut found = None;
        self.walk_dir(dir_cluster, |entry| {
            if entry.is_dot() {
                return Ok(true);
            }
            let mut alias = [0; 12];
            let len = short_name(&entry.short_name, 0, &mut alias);
            if name_eq(&entry.name[..entry.name_len as usize], name.as_bytes())
                || name_eq(&alias[..len], name.as_bytes())
            {
                found = Some(*entry);
                return Ok(false);
            }
            Ok(true)
        })?;
        Ok(found)
    }

    /// Resolve an absolute path from the root. `/`, `\` and `.` are accepted;
    /// `..` walks back up. Matching is ASCII case-insensitive.
    pub fn lookup(&mut self, path: &str) -> Result<DirEntry, FatError> {
        // Normalize first so "dir/.." returns *all* parent metadata,
        // not a child entry with only the cluster number replaced.
        let mut components = [""; MAX_PATH_DEPTH];
        let mut depth = 0usize;
        for component in path.split(['/', '\\']) {
            match component {
                "" | "." => {}
                ".." => depth = depth.saturating_sub(1),
                _ if depth == components.len() => return Err(FatError::PathTooDeep),
                _ => {
                    components[depth] = component;
                    depth += 1;
                }
            }
        }
        let mut current = DirEntry {
            attr: ATTR_DIRECTORY,
            first_cluster: self.bpb.root_cluster,
            ..DirEntry::empty()
        };
        for component in &components[..depth] {
            if !current.is_dir() {
                return Err(FatError::NotADirectory);
            }
            current = self
                .find_in_dir(current.first_cluster, component)?
                .ok_or(FatError::NotFound)?;
            if current.is_dir() && !self.bpb.valid_cluster(current.first_cluster) {
                return Err(FatError::InvalidCluster {
                    cluster: current.first_cluster,
                });
            }
        }
        Ok(current)
    }

    /// List a directory, calling `callback` for every entry except `.`, `..`
    /// and volume labels. Returns the number of entries listed.
    pub fn list_dir<F>(&mut self, path: &str, mut callback: F) -> Result<usize, FatError>
    where
        F: FnMut(&DirEntry),
    {
        let dir = self.lookup(path)?;
        if !dir.is_dir() {
            return Err(FatError::NotADirectory);
        }
        let mut count = 0usize;
        self.walk_dir(dir.first_cluster, |entry| {
            if !entry.is_dot() && !entry.is_volume_label() {
                callback(entry);
                count += 1;
            }
            Ok(true)
        })?;
        Ok(count)
    }

    /// Read a whole file into `out`. Fails with
    /// [`FatError::BufferTooSmall`] when `out` cannot hold the file.
    pub fn read_file(&mut self, path: &str, out: &mut [u8]) -> Result<usize, FatError> {
        let entry = self.lookup(path)?;
        self.read_entry(&entry, out)
    }

    /// Read a file described by a directory entry.
    pub fn read_entry(&mut self, entry: &DirEntry, out: &mut [u8]) -> Result<usize, FatError> {
        if entry.is_dir() {
            return Err(FatError::IsADirectory);
        }
        let size = entry.size as usize;
        if out.len() < size {
            return Err(FatError::BufferTooSmall {
                buffer: out.len(),
                needed: size,
            });
        }
        if size == 0 {
            return Ok(0);
        }
        let bps = self.bpb.bytes_per_sector as usize;
        let spc = self.bpb.sectors_per_cluster as u32;
        let mut cluster = entry.first_cluster;
        let mut written = 0usize;
        let mut chain = ChainGuard::new(cluster);
        while written < size {
            if !self.bpb.valid_cluster(cluster) {
                return Err(FatError::InvalidCluster { cluster });
            }
            for sector_index in 0..spc {
                if written >= size {
                    break;
                }
                let lba = self.cluster_lba(cluster, sector_index);
                let mut sector = [0u8; MAX_SECTOR_SIZE];
                self.read_sector(lba, &mut sector[..bps])?;
                let take = core::cmp::min(bps, size - written);
                out[written..written + take].copy_from_slice(&sector[..take]);
                written += take;
            }
            if written >= size {
                // A file shorter than the volume can still end inside a
                // cycle. Inspect its last link even after filling the buffer.
                // If preallocated, verify that the next cluster is fresh.
                if let Some(next) = self.next_cluster(cluster)? {
                    let mut prior = entry.first_cluster;
                    for _ in 0..size.div_ceil(self.bpb.cluster_size() as usize) {
                        if prior == next {
                            return Err(FatError::ClusterLoop);
                        }
                        let Some(link) = self.next_cluster(prior)? else {
                            break;
                        };
                        prior = link;
                    }
                }
                break;
            }
            match self.next_cluster(cluster)? {
                Some(next) => {
                    chain.advance(next)?;
                    cluster = next;
                }
                None => break,
            }
        }
        if written < size {
            return Err(FatError::ChainTooShort {
                expected: size as u32,
                got: written as u32,
            });
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    const BPS: usize = 512;
    const RESERVED: u16 = 32;
    const NFATS: u8 = 2;
    const FAT_SECTORS: u32 = 16;
    const TOTAL_SECTORS: u32 = 2048;
    const ROOT: u32 = 2;

    fn data_start() -> u32 {
        RESERVED as u32 + NFATS as u32 * FAT_SECTORS
    }

    /// A synthetic FAT32 volume in memory.
    struct Image {
        data: Vec<u8>,
        sector_size: u32,
    }

    impl Image {
        fn new() -> Self {
            let mut image = Self {
                data: vec![0u8; TOTAL_SECTORS as usize * BPS],
                sector_size: BPS as u32,
            };
            image.write_boot_sector();
            image.set_fat(0, 0x0FFF_FFF8);
            image.set_fat(1, 0x0FFF_FFFF);
            image.set_fat(ROOT, 0x0FFF_FFFF);
            image
        }

        fn sector_mut(&mut self, lba: u32) -> &mut [u8] {
            let start = lba as usize * BPS;
            &mut self.data[start..start + BPS]
        }

        fn cluster_mut(&mut self, cluster: u32) -> &mut [u8] {
            let lba = data_start() + (cluster - 2);
            self.sector_mut(lba)
        }

        fn write_boot_sector(&mut self) {
            let bs = self.sector_mut(0);
            bs.fill(0);
            bs[0] = 0xEB;
            bs[1] = 0x58;
            bs[2] = 0x90;
            bs[3..11].copy_from_slice(b"RUSTOS  ");
            bs[11..13].copy_from_slice(&(BPS as u16).to_le_bytes());
            bs[13] = 1; // sectors per cluster
            bs[14..16].copy_from_slice(&RESERVED.to_le_bytes());
            bs[16] = NFATS;
            bs[21] = 0xF8;
            bs[24..26].copy_from_slice(&63u16.to_le_bytes());
            bs[26..28].copy_from_slice(&255u16.to_le_bytes());
            bs[32..36].copy_from_slice(&TOTAL_SECTORS.to_le_bytes());
            bs[36..40].copy_from_slice(&FAT_SECTORS.to_le_bytes());
            bs[44..48].copy_from_slice(&ROOT.to_le_bytes());
            bs[48..50].copy_from_slice(&1u16.to_le_bytes());
            bs[50..52].copy_from_slice(&6u16.to_le_bytes());
            bs[64] = 0x80;
            bs[66] = 0x29;
            bs[67..71].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            bs[71..82].copy_from_slice(b"TESTVOL    ");
            bs[82..90].copy_from_slice(b"FAT32   ");
            bs[510] = 0x55;
            bs[511] = 0xAA;
        }

        fn set_fat(&mut self, cluster: u32, value: u32) {
            for fat in 0..NFATS as u32 {
                let lba = RESERVED as u32 + fat * FAT_SECTORS + cluster * 4 / BPS as u32;
                let offset = (cluster * 4) as usize % BPS;
                self.sector_mut(lba)[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
        }

        fn write_cluster(&mut self, cluster: u32, bytes: &[u8]) {
            let target = self.cluster_mut(cluster);
            target[..bytes.len()].copy_from_slice(bytes);
        }

        fn write_root_dir(&mut self, bytes: &[u8]) {
            self.write_cluster(ROOT, bytes);
        }
    }

    impl BlockDevice for Image {
        fn sector_size(&self) -> u32 {
            self.sector_size
        }

        fn capacity_sectors(&self) -> u64 {
            (self.data.len() / self.sector_size as usize) as u64
        }

        fn read_sectors(&mut self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), BlockError> {
            let sector = self.sector_size as usize;
            let start = lba as usize * sector;
            let len = count as usize * sector;
            if start + len > self.data.len() {
                return Err(BlockError::OutOfRange {
                    lba,
                    count,
                    capacity: self.capacity_sectors(),
                });
            }
            if buf.len() < len {
                return Err(BlockError::BufferTooSmall {
                    buffer: buf.len(),
                    needed: len,
                });
            }
            buf[..len].copy_from_slice(&self.data[start..start + len]);
            Ok(())
        }
    }

    fn dir_entry(name11: &[u8; 11], attr: u8, cluster: u32, size: u32) -> [u8; 32] {
        let mut entry = [0u8; 32];
        entry[..11].copy_from_slice(name11);
        entry[11] = attr;
        entry[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        entry[28..32].copy_from_slice(&size.to_le_bytes());
        entry
    }

    fn lfn_entries(name: &str, sfn: &[u8; 11]) -> Vec<[u8; 32]> {
        let mut units: Vec<u16> = name.encode_utf16().collect();
        units.push(0);
        while units.len() % 13 != 0 {
            units.push(0xFFFF);
        }
        let count = units.len() / 13;
        let checksum = sfn_checksum(sfn);
        let mut out = Vec::new();
        for sequence in (1..=count).rev() {
            let mut entry = [0u8; 32];
            entry[0] = sequence as u8 | if sequence == count { 0x40 } else { 0 };
            entry[11] = 0x0F;
            entry[13] = checksum;
            let chunk = &units[(sequence - 1) * 13..sequence * 13];
            for i in 0..5 {
                entry[1 + i * 2..3 + i * 2].copy_from_slice(&chunk[i].to_le_bytes());
            }
            for i in 0..6 {
                entry[14 + i * 2..16 + i * 2].copy_from_slice(&chunk[5 + i].to_le_bytes());
            }
            entry[28..30].copy_from_slice(&chunk[11].to_le_bytes());
            entry[30..32].copy_from_slice(&chunk[12].to_le_bytes());
            out.push(entry);
        }
        out
    }

    /// The standard test volume:
    ///
    /// ```text
    /// /HELLO.TXT            "Hello from FAT32!\n"      cluster 3
    /// /LongFileName.txt     "long name data"            cluster 5
    /// /SUBDIR/INNER.DAT     "inner data"                cluster 4/6
    /// /EMPTY.BIN            0 bytes                    no cluster
    /// /CHAIN.BIN            1500 bytes                 clusters 8-10
    /// ```
    fn test_image() -> Image {
        let mut image = Image::new();

        let hello = b"Hello from FAT32!\n";
        let long = b"long name data";
        let inner = b"inner data";
        let chain: Vec<u8> = (0..1500u32).map(|i| (i % 251) as u8).collect();

        image.write_cluster(3, hello);
        image.write_cluster(5, long);
        image.write_cluster(6, inner);
        image.write_cluster(8, &chain[0..512]);
        image.write_cluster(9, &chain[512..1024]);
        image.write_cluster(10, &chain[1024..1500]);

        image.set_fat(3, 0x0FFF_FFFF);
        image.set_fat(5, 0x0FFF_FFFF);
        image.set_fat(6, 0x0FFF_FFFF);
        image.set_fat(8, 9);
        image.set_fat(9, 10);
        image.set_fat(10, 0x0FFF_FFFF);
        image.set_fat(4, 0x0FFF_FFFF);

        // Subdirectory.
        let mut sub = Vec::new();
        sub.extend_from_slice(&dir_entry(b".          ", 0x10, 4, 0));
        sub.extend_from_slice(&dir_entry(b"..         ", 0x10, 0, 0));
        sub.extend_from_slice(&dir_entry(b"INNER   DAT", 0x20, 6, inner.len() as u32));
        image.write_cluster(4, &sub);

        // Root directory.
        let mut root = Vec::new();
        root.extend_from_slice(&dir_entry(b"TESTVOL    ", 0x08, 0, 0));
        root.extend_from_slice(&dir_entry(b"HELLO   TXT", 0x20, 3, hello.len() as u32));
        let lfn_sfn = *b"LONGFI~1TXT";
        for entry in lfn_entries("LongFileName.txt", &lfn_sfn) {
            root.extend_from_slice(&entry);
        }
        root.extend_from_slice(&dir_entry(&lfn_sfn, 0x20, 5, long.len() as u32));
        root.extend_from_slice(&dir_entry(b"SUBDIR     ", 0x10, 4, 0));
        root.extend_from_slice(&dir_entry(b"EMPTY   BIN", 0x20, 0, 0));
        root.extend_from_slice(&dir_entry(b"CHAIN   BIN", 0x20, 8, chain.len() as u32));
        image.write_root_dir(&root);
        image
    }

    fn names(fs: &mut Fat32<Image>, path: &str) -> Vec<String> {
        let mut out = Vec::new();
        fs.list_dir(path, |entry| out.push(String::from(entry.name())))
            .unwrap();
        out
    }

    fn mount(image: Image) -> Fat32<Image> {
        Fat32::new(image).unwrap()
    }

    // -- BPB ---------------------------------------------------------------

    #[test]
    fn bpb_parse_valid() {
        let image = Image::new();
        let bpb = Bpb::parse(&image.data[..512]).unwrap();
        assert_eq!(bpb.bytes_per_sector, 512);
        assert_eq!(bpb.sectors_per_cluster, 1);
        assert_eq!(bpb.reserved_sectors, RESERVED);
        assert_eq!(bpb.num_fats, NFATS);
        assert_eq!(bpb.fat_size_sectors, FAT_SECTORS);
        assert_eq!(bpb.root_cluster, ROOT);
        assert_eq!(bpb.total_sectors, TOTAL_SECTORS);
        assert_eq!(bpb.cluster_size(), 512);
        assert_eq!(bpb.data_start_sector(), data_start());
        assert_eq!(bpb.cluster_count(), TOTAL_SECTORS - data_start());
        assert_eq!(bpb.max_cluster(), TOTAL_SECTORS - data_start() + 1);
        assert!(bpb.valid_cluster(2));
        assert!(bpb.valid_cluster(bpb.max_cluster()));
        assert!(!bpb.valid_cluster(1));
        assert!(!bpb.valid_cluster(bpb.max_cluster() + 1));
        assert_eq!(bpb.volume_label(), b"TESTVOL");
        assert_eq!(&bpb.fs_type, b"FAT32   ");
    }

    #[test]
    fn bpb_parse_rejects_non_fat32() {
        let image = Image::new();
        let mut sector = [0u8; 512];
        sector.copy_from_slice(&image.data[..512]);

        let mut bad = sector;
        bad[510] = 0;
        assert_eq!(Bpb::parse(&bad), Err(FatError::NotFat32));

        let mut bad = sector;
        bad[0] = 0x00;
        assert_eq!(Bpb::parse(&bad), Err(FatError::NotFat32));

        let mut bad = sector;
        bad[82..90].copy_from_slice(b"FAT16   ");
        assert_eq!(Bpb::parse(&bad), Err(FatError::NotFat32));

        let mut bad = sector;
        bad[17] = 1; // fixed root directory entries
        assert_eq!(Bpb::parse(&bad), Err(FatError::NotFat32));

        let mut bad = sector;
        bad[22] = 1; // FAT12/16 size
        assert_eq!(Bpb::parse(&bad), Err(FatError::NotFat32));
    }

    #[test]
    fn bpb_parse_rejects_bad_geometry() {
        let image = Image::new();
        let mut sector = [0u8; 512];
        sector.copy_from_slice(&image.data[..512]);

        let mut bad = sector;
        bad[11..13].copy_from_slice(&1234u16.to_le_bytes());
        assert_eq!(
            Bpb::parse(&bad),
            Err(FatError::InvalidBpb {
                reason: "bytes per sector"
            })
        );

        let mut bad = sector;
        bad[13] = 3; // not a power of two
        assert_eq!(
            Bpb::parse(&bad),
            Err(FatError::InvalidBpb {
                reason: "sectors per cluster"
            })
        );

        let mut bad = sector;
        bad[14..16].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(
            Bpb::parse(&bad),
            Err(FatError::InvalidBpb {
                reason: "no reserved sectors"
            })
        );

        let mut bad = sector;
        bad[32..36].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            Bpb::parse(&bad),
            Err(FatError::InvalidBpb {
                reason: "zero total sectors"
            })
        );
    }

    #[test]
    fn bpb_parse_rejects_fat_too_small() {
        let image = Image::new();
        let mut sector = [0u8; 512];
        sector.copy_from_slice(&image.data[..512]);
        sector[36..40].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            Bpb::parse(&sector),
            Err(FatError::InvalidBpb {
                reason: "FAT too small for the data region"
            })
        );
    }

    #[test]
    fn bpb_parse_rejects_overflowing_layout() {
        let image = Image::new();
        let mut sector = [0u8; 512];
        sector.copy_from_slice(&image.data[..512]);
        sector[16] = 0xFF; // 255 FATs
        sector[36..40].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert_eq!(
            Bpb::parse(&sector),
            Err(FatError::InvalidBpb {
                reason: "layout overflows 32 bits"
            })
        );
    }

    #[test]
    fn bpb_parse_accepts_4k_sectors() {
        let image = Image::new();
        let mut sector = [0u8; 512];
        sector.copy_from_slice(&image.data[..512]);
        sector[11..13].copy_from_slice(&4096u16.to_le_bytes());
        let bpb = Bpb::parse(&sector).unwrap();
        assert_eq!(bpb.bytes_per_sector, 4096);
        assert_eq!(bpb.cluster_size(), 4096);
    }

    // -- names -------------------------------------------------------------

    #[test]
    fn short_names() {
        let mut out = [0u8; 12];
        let len = short_name(b"README  TXT", 0, &mut out);
        assert_eq!(&out[..len], b"README.TXT");
        let len = short_name(b"README  TXT", 0x18, &mut out);
        assert_eq!(&out[..len], b"readme.txt");
        let len = short_name(b"NOEXT      ", 0, &mut out);
        assert_eq!(&out[..len], b"NOEXT");
        let len = short_name(b"\x05ANJI   TXT", 0, &mut out);
        assert_eq!(out[0], 0xE5);
        assert_eq!(len, 9);
    }

    #[test]
    fn case_insensitive_compare() {
        assert!(name_eq(b"Hello.TXT", b"hello.txt"));
        assert!(!name_eq(b"Hello.TXT", b"hello.bin"));
        assert!(!name_eq(b"short", b"longer"));
        assert!(name_eq("ДАННЫЕ".as_bytes(), "ДАННЫЕ".as_bytes()));
        assert!(!name_eq("ДАННЫЕ".as_bytes(), "данные".as_bytes()));
    }

    #[test]
    fn utf16_conversion() {
        let mut out = [0u8; 32];
        let len = utf16_to_utf8(&[b'H' as u16, b'i' as u16, 0], &mut out);
        assert_eq!(&out[..len], b"Hi");
        // U+1F600, a surrogate pair.
        let len = utf16_to_utf8(&[0xD83D, 0xDE00], &mut out);
        assert_eq!(&out[..len], "\u{1F600}".as_bytes());
        // Lone surrogate -> replacement character.
        let len = utf16_to_utf8(&[0xD800], &mut out);
        assert_eq!(&out[..len], "\u{FFFD}".as_bytes());
        // Truncation stops instead of overflowing.
        let mut small = [0u8; 2];
        let len = utf16_to_utf8(&[b'A' as u16, b'B' as u16], &mut small);
        assert_eq!(len, 2);
    }

    #[test]
    fn lfn_checksum_matches_reference() {
        // Cross-checked against outputs/rustos/tools/mkdisk.py's sfn_checksum.
        assert_eq!(sfn_checksum(b"FOO     TXT"), 0x65);
        assert_eq!(sfn_checksum(b"HELLO   TXT"), 0xF1);
    }

    // -- directory entry parsing ------------------------------------------

    #[test]
    fn lfn_entry_assembling() {
        let sfn = *b"LONGFI~1TXT";
        let entries = lfn_entries("LongFileName.txt", &sfn);
        assert!(entries.len() > 1);
        let mut state = LfnState::new();
        for entry in &entries {
            assert!(matches!(
                parse_dir_entry(entry, &mut state),
                ParsedEntry::Skip
            ));
        }
        match parse_dir_entry(&dir_entry(&sfn, 0x20, 5, 14), &mut state) {
            ParsedEntry::Entry(entry) => {
                assert_eq!(entry.name(), "LongFileName.txt");
                assert_eq!(entry.first_cluster, 5);
                assert_eq!(entry.size, 14);
            }
            other => panic!("expected an entry, got {:?}", other),
        }
    }

    #[test]
    fn lfn_bad_checksum_falls_back_to_short_name() {
        let sfn = *b"BROKEN~1TXT";
        let mut entries = lfn_entries("Broken.txt", &sfn);
        entries[0][13] ^= 0xFF;
        let mut state = LfnState::new();
        for entry in &entries {
            let _ = parse_dir_entry(entry, &mut state);
        }
        match parse_dir_entry(&dir_entry(&sfn, 0x20, 7, 3), &mut state) {
            ParsedEntry::Entry(entry) => assert_eq!(entry.name(), "BROKEN~1.TXT"),
            other => panic!("expected an entry, got {:?}", other),
        }
    }

    #[test]
    fn orphan_lfn_is_ignored() {
        let sfn = *b"ORPHAN  TXT";
        let entries = lfn_entries("OrphanLongName.txt", &sfn);
        let mut state = LfnState::new();
        // Start in the middle of a fragment: no 0x40 terminator seen.
        let _ = parse_dir_entry(&entries[1], &mut state);
        match parse_dir_entry(&dir_entry(&sfn, 0x20, 9, 1), &mut state) {
            ParsedEntry::Entry(entry) => assert_eq!(entry.name(), "ORPHAN.TXT"),
            other => panic!("expected an entry, got {:?}", other),
        }
    }

    #[test]
    fn deleted_and_end_markers() {
        let mut state = LfnState::new();
        let mut deleted = dir_entry(b"GONE    TXT", 0x20, 3, 1);
        deleted[0] = 0xE5;
        assert!(matches!(
            parse_dir_entry(&deleted, &mut state),
            ParsedEntry::Skip
        ));
        assert!(matches!(
            parse_dir_entry(&[0u8; 32], &mut state),
            ParsedEntry::End
        ));
    }

    // -- mounting and traversal -------------------------------------------

    #[test]
    fn mount_and_list_root() {
        let mut fs = mount(test_image());
        assert_eq!(fs.partition_lba(), 0);
        assert_eq!(fs.volume_label(), b"TESTVOL");
        assert_eq!(fs.cluster_count(), TOTAL_SECTORS - data_start());
        assert_eq!(
            names(&mut fs, "/"),
            vec![
                "HELLO.TXT",
                "LongFileName.txt",
                "SUBDIR",
                "EMPTY.BIN",
                "CHAIN.BIN"
            ]
        );
    }

    #[test]
    fn list_subdirectory() {
        let mut fs = mount(test_image());
        assert_eq!(names(&mut fs, "/subdir"), vec!["INNER.DAT"]);
    }

    #[test]
    fn lookup_case_insensitive() {
        let mut fs = mount(test_image());
        assert_eq!(fs.lookup("hello.txt").unwrap().first_cluster, 3);
        assert_eq!(fs.lookup("/Hello.Txt").unwrap().size, 18);
        assert_eq!(fs.lookup("SubDir/Inner.Dat").unwrap().first_cluster, 6);
        assert_eq!(fs.lookup("LONGFILENAME.TXT").unwrap().first_cluster, 5);
        assert_eq!(fs.lookup("SUBDIR/../HELLO.TXT").unwrap().first_cluster, 3);
        let root = fs.lookup("/").unwrap();
        assert!(root.is_dir());
        assert_eq!(root.first_cluster, ROOT);
    }

    #[test]
    fn lookup_errors() {
        let mut fs = mount(test_image());
        assert_eq!(fs.lookup("MISSING.TXT"), Err(FatError::NotFound));
        assert_eq!(fs.lookup("HELLO.TXT/SUB"), Err(FatError::NotADirectory));
        assert_eq!(fs.lookup("SUBDIR/NOPE"), Err(FatError::NotFound));
    }

    // -- file reads --------------------------------------------------------

    #[test]
    fn lookup_handles_parent_metadata_and_all_32_directory_levels() {
        let mut image = test_image();
        for cluster in 4..36 {
            image.write_cluster(
                cluster,
                &dir_entry(b"SUBDIR     ", ATTR_DIRECTORY, cluster + 1, 0),
            );
        }
        let mut fs = mount(image);
        assert_eq!(fs.lookup("SUBDIR/..").unwrap(), fs.lookup("/").unwrap());
        let deepest = "/SUBDIR".repeat(MAX_PATH_DEPTH);
        assert_eq!(fs.lookup(&deepest).unwrap().first_cluster, 35);
        assert_eq!(
            fs.lookup(&(deepest + "/SUBDIR")),
            Err(FatError::PathTooDeep)
        );
    }

    #[test]
    fn long_names_and_aliases_resolve_the_same_entry_across_a_cluster_boundary() {
        let mut image = test_image();
        let alias = *b"SHARED~1TXT";
        let name = "Shared notes with spaces.txt";
        let slots = lfn_entries(name, &alias);
        image.cluster_mut(ROOT).fill(0xe5);
        image.cluster_mut(ROOT)[BPS - 32..].copy_from_slice(&slots[0]);
        image.set_fat(ROOT, 11);
        image.set_fat(11, FAT_EOC_MIN);
        let mut rest = slots[1..].concat();
        rest.extend_from_slice(&dir_entry(&alias, 0x20, 5, 14));
        image.write_cluster(11, &rest);
        let mut fs = mount(image);
        assert_eq!(names(&mut fs, "/"), [name]);
        assert_eq!(fs.lookup(name).unwrap(), fs.lookup("shared~1.txt").unwrap());
        let mut buf = [0; 14];
        assert_eq!(
            fs.read_file("SHARED NOTES WITH SPACES.TXT", &mut buf),
            Ok(14)
        );
        assert_eq!(&buf, b"long name data");
    }

    #[test]
    fn malformed_long_names_fall_back_to_alias() {
        for name in ["../invalid", "..", "bad\\name", &"a".repeat(256)] {
            let alias = *b"VALID   TXT";
            let mut state = LfnState::new();
            for slot in lfn_entries(name, &alias) {
                parse_dir_entry(&slot, &mut state);
            }
            let ParsedEntry::Entry(entry) =
                parse_dir_entry(&dir_entry(&alias, 0x20, 5, 14), &mut state)
            else {
                panic!("lost short name");
            };
            assert_eq!(entry.name(), "VALID.TXT");
        }
    }

    #[test]
    fn read_small_file() {
        let mut fs = mount(test_image());
        let mut buf = [0u8; 64];
        let len = fs.read_file("hello.txt", &mut buf).unwrap();
        assert_eq!(len, 18);
        assert_eq!(&buf[..len], b"Hello from FAT32!\n");
    }

    #[test]
    fn read_multicluster_file() {
        let mut fs = mount(test_image());
        let mut buf = [0u8; 1500];
        let len = fs.read_file("CHAIN.BIN", &mut buf).unwrap();
        assert_eq!(len, 1500);
        for (i, byte) in buf.iter().enumerate() {
            assert_eq!(*byte, (i % 251) as u8, "byte {}", i);
        }
    }

    #[test]
    fn read_lfn_file() {
        let mut fs = mount(test_image());
        let mut buf = [0u8; 32];
        let len = fs.read_file("LongFileName.txt", &mut buf).unwrap();
        assert_eq!(&buf[..len], b"long name data");
    }

    #[test]
    fn read_empty_file() {
        let mut fs = mount(test_image());
        let mut buf = [0u8; 8];
        assert_eq!(fs.read_file("EMPTY.BIN", &mut buf), Ok(0));
    }

    #[test]
    fn read_errors() {
        let mut fs = mount(test_image());
        let mut small = [0u8; 10];
        assert_eq!(
            fs.read_file("CHAIN.BIN", &mut small),
            Err(FatError::BufferTooSmall {
                buffer: 10,
                needed: 1500
            })
        );
        let mut buf = [0u8; 16];
        assert_eq!(
            fs.read_file("SUBDIR", &mut buf),
            Err(FatError::IsADirectory)
        );
        let mut none = [0u8; 16];
        assert_eq!(fs.read_file("NOPE.BIN", &mut none), Err(FatError::NotFound));
        assert_eq!(
            fs.list_dir("HELLO.TXT", |_| {}),
            Err(FatError::NotADirectory)
        );
    }

    #[test]
    fn read_entry_rejects_out_of_range_cluster() {
        let mut fs = mount(test_image());
        let mut entry = DirEntry::empty();
        entry.attr = 0x20;
        entry.first_cluster = 5000;
        entry.size = 1;
        let mut buf = [0u8; 1];
        assert_eq!(
            fs.read_entry(&entry, &mut buf),
            Err(FatError::InvalidCluster { cluster: 5000 })
        );
    }

    // -- malformed cluster chains -----------------------------------------

    #[test]
    fn chain_loop_detected() {
        let mut image = test_image();
        // A directory whose single cluster points at itself and that has no
        // end marker must be stopped by the loop guard, not by a hang.
        for byte in image.cluster_mut(4).iter_mut() {
            *byte = 0xE5; // deleted entries: never an end marker
        }
        image.set_fat(4, 4);
        let mut fs = mount(image);
        assert_eq!(fs.list_dir("SUBDIR", |_| {}), Err(FatError::ClusterLoop));
    }

    #[test]
    fn file_chain_ending_on_a_loop_or_invalid_marker_is_not_successful() {
        for (cluster, link) in [(8, 8), (9, 8), (10, 8), (10, 9), (10, 10)] {
            let mut image = test_image();
            image.set_fat(cluster, link);
            assert_eq!(
                mount(image).read_file("CHAIN.BIN", &mut [0; 1500]),
                Err(FatError::ClusterLoop)
            );
        }
        let mut image = test_image();
        image.set_fat(3, FAT_BAD);
        assert_eq!(
            mount(image).read_file("HELLO.TXT", &mut [0; 18]),
            Err(FatError::BadCluster { cluster: 3 })
        );
    }

    #[test]
    fn active_fat_is_used_when_mirroring_is_disabled() {
        let mut image = test_image();
        image.sector_mut(0)[40] = 0x81;
        image.sector_mut(RESERVED as u32)[32..36].fill(0);
        assert_eq!(
            mount(image).read_file("CHAIN.BIN", &mut [0; 1500]),
            Ok(1500)
        );
        let mut image = test_image();
        image.sector_mut(0)[40] = 0x82;
        assert!(matches!(
            Fat32::new(image),
            Err(FatError::InvalidBpb { .. })
        ));
    }

    #[test]
    fn chain_too_short() {
        let mut image = test_image();
        image.set_fat(8, 0x0FFF_FFFF);
        let mut fs = mount(image);
        let mut buf = [0u8; 1500];
        assert_eq!(
            fs.read_file("CHAIN.BIN", &mut buf),
            Err(FatError::ChainTooShort {
                expected: 1500,
                got: 512
            })
        );
    }

    #[test]
    fn chain_markers() {
        let mut image = test_image();
        image.set_fat(8, 0x0FFF_FFF7);
        let mut fs = mount(image);
        let mut buf = [0u8; 1500];
        assert_eq!(
            fs.read_file("CHAIN.BIN", &mut buf),
            Err(FatError::BadCluster { cluster: 8 })
        );

        let mut image = test_image();
        image.set_fat(8, 0);
        let mut fs = mount(image);
        assert_eq!(
            fs.read_file("CHAIN.BIN", &mut buf),
            Err(FatError::FreeClusterInChain { cluster: 8 })
        );

        let mut image = test_image();
        image.set_fat(8, 1);
        let mut fs = mount(image);
        assert_eq!(
            fs.read_file("CHAIN.BIN", &mut buf),
            Err(FatError::ReservedCluster { cluster: 8 })
        );

        let mut image = test_image();
        image.set_fat(8, 100_000);
        let mut fs = mount(image);
        assert_eq!(
            fs.read_file("CHAIN.BIN", &mut buf),
            Err(FatError::ClusterOutOfRange {
                cluster: 100_000,
                max: TOTAL_SECTORS - data_start() + 1
            })
        );
    }

    // -- partitioning ------------------------------------------------------

    #[test]
    fn mounts_mbr_partition() {
        let fat = test_image();
        let mut disk = Image {
            data: vec![0u8; 4096 * BPS],
            sector_size: BPS as u32,
        };
        {
            let mbr = disk.sector_mut(0);
            mbr[446] = 0x80;
            mbr[450] = 0x0C; // FAT32 LBA
            mbr[454..458].copy_from_slice(&63u32.to_le_bytes());
            mbr[458..462].copy_from_slice(&2048u32.to_le_bytes());
            mbr[510] = 0x55;
            mbr[511] = 0xAA;
        }
        disk.data[63 * BPS..63 * BPS + fat.data.len()].copy_from_slice(&fat.data);
        let mut fs = mount(disk);
        assert_eq!(fs.partition_lba(), 63);
        assert_eq!(fs.lookup("HELLO.TXT").unwrap().first_cluster, 3);
    }

    #[test]
    fn mbr_skips_an_undersized_partition_and_accepts_a_later_esp() {
        let fat = test_image();
        let mut disk = Image {
            data: vec![0; 4096 * BPS],
            sector_size: BPS as u32,
        };
        let mbr = disk.sector_mut(0);
        mbr[450] = 0x0c;
        mbr[454..458].copy_from_slice(&10u32.to_le_bytes());
        mbr[458..462].copy_from_slice(&12u32.to_le_bytes());
        mbr[466] = 0xef;
        mbr[470..474].copy_from_slice(&63u32.to_le_bytes());
        mbr[474..478].copy_from_slice(&TOTAL_SECTORS.to_le_bytes());
        mbr[510..512].copy_from_slice(&[0x55, 0xaa]);
        disk.sector_mut(10).copy_from_slice(&fat.data[..BPS]);
        disk.data[63 * BPS..63 * BPS + fat.data.len()].copy_from_slice(&fat.data);
        assert_eq!(mount(disk).partition_lba(), 63);
    }

    #[test]
    fn truncated_device_and_out_of_range_gpt_are_rejected() {
        let mut image = test_image();
        image.data.truncate(image.data.len() - BPS);
        assert!(matches!(
            Fat32::new(image),
            Err(FatError::InvalidBpb { .. })
        ));
        let mut disk = Image {
            data: vec![0; 64 * BPS],
            sector_size: BPS as u32,
        };
        let header = disk.sector_mut(1);
        header[0..8].copy_from_slice(b"EFI PART");
        header[72..80].copy_from_slice(&u64::MAX.to_le_bytes());
        header[80..84].copy_from_slice(&128u32.to_le_bytes());
        header[84..88].copy_from_slice(&128u32.to_le_bytes());
        assert_eq!(Fat32::new(disk).err(), Some(FatError::NotFat32));
    }

    #[test]
    fn mounts_gpt_partition() {
        let fat = test_image();
        let mut disk = Image {
            data: vec![0u8; 4096 * BPS],
            sector_size: BPS as u32,
        };
        {
            let header = disk.sector_mut(1);
            header[0..8].copy_from_slice(b"EFI PART");
            header[72..80].copy_from_slice(&2u64.to_le_bytes());
            header[80..84].copy_from_slice(&128u32.to_le_bytes());
            header[84..88].copy_from_slice(&128u32.to_le_bytes());
        }
        {
            let entries = disk.sector_mut(2);
            entries[0..16].copy_from_slice(&[0x28u8; 16]); // non-empty type GUID
            entries[32..40].copy_from_slice(&100u64.to_le_bytes());
            entries[40..48].copy_from_slice(&(99 + TOTAL_SECTORS as u64).to_le_bytes());
        }
        disk.data[100 * BPS..100 * BPS + fat.data.len()].copy_from_slice(&fat.data);
        let mut fs = mount(disk);
        assert_eq!(fs.partition_lba(), 100);
        assert_eq!(fs.lookup("SUBDIR/INNER.DAT").unwrap().first_cluster, 6);
    }

    #[test]
    fn mount_errors() {
        let blank = Image {
            data: vec![0u8; 64 * BPS],
            sector_size: BPS as u32,
        };
        assert_eq!(Fat32::new(blank).err(), Some(FatError::NotFat32));

        let fat = test_image();
        let mismatched = Image {
            data: fat.data.clone(),
            sector_size: 1024,
        };
        assert_eq!(
            Fat32::new(mismatched).err(),
            Some(FatError::SectorSizeMismatch {
                device: 1024,
                filesystem: 512
            })
        );

        let odd = Image {
            data: vec![0u8; 8 * BPS],
            sector_size: 123,
        };
        assert_eq!(
            Fat32::new(odd).err(),
            Some(FatError::UnsupportedSectorSize { device: 123 })
        );
    }
}

/// Convert UTF-16 to UTF-8, stopping at a NUL unit. Invalid surrogates become
/// U+FFFD. Returns the number of bytes written.
pub fn utf16_to_utf8(units: &[u16], out: &mut [u8]) -> usize {
    let mut len = 0usize;
    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];
        if unit == 0 {
            break;
        }
        let ch = if (0xD800..0xDC00).contains(&unit) {
            if index + 1 < units.len() && (0xDC00..0xE000).contains(&units[index + 1]) {
                let code = 0x1_0000
                    + (((unit as u32 - 0xD800) << 10) | (units[index + 1] as u32 - 0xDC00));
                index += 1;
                char::from_u32(code).unwrap_or('\u{FFFD}')
            } else {
                '\u{FFFD}'
            }
        } else if (0xDC00..0xE000).contains(&unit) {
            '\u{FFFD}'
        } else {
            char::from_u32(unit as u32).unwrap_or('\u{FFFD}')
        };
        let mut encoded = [0u8; 4];
        let text = ch.encode_utf8(&mut encoded);
        if len + text.len() > out.len() {
            break;
        }
        out[len..len + text.len()].copy_from_slice(text.as_bytes());
        len += text.len();
        index += 1;
    }
    len
}
