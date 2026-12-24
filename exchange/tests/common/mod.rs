#![allow(dead_code)]

use std::collections::HashMap;

use rustos_exchange::{
    crc32, sha256, BlockDevice, Error, SECTOR_SIZE,
};

pub struct MemDisk {
    pub sectors: HashMap<u64, Box<[u8; SECTOR_SIZE]>>,
    pub capacity: u64,
    pub fail_write_at: Option<u64>,
    pub writes: u64,
    pub reads: u64,
}

impl MemDisk {
    pub fn new(capacity: u64) -> Self {
        Self {
            sectors: HashMap::new(),
            capacity,
            fail_write_at: None,
            writes: 0,
            reads: 0,
        }
    }

    pub fn with_bytes(bytes: &[u8]) -> Self {
        let capacity = bytes.len().div_ceil(SECTOR_SIZE) as u64;
        let mut disk = Self::new(capacity);
        for (lba, sector) in bytes.chunks(SECTOR_SIZE).enumerate() {
            let mut block = Box::new([0u8; SECTOR_SIZE]);
            block[..sector.len()].copy_from_slice(sector);
            disk.sectors.insert(lba as u64, block);
        }
        disk
    }

    pub fn clone_sectors(&self) -> HashMap<u64, Box<[u8; SECTOR_SIZE]>> {
        self.sectors.clone()
    }

    pub fn write_sector_raw(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) {
        self.sectors.insert(lba, Box::new(*data));
    }
}

impl BlockDevice for MemDisk {
    fn capacity_sectors(&self) -> u64 {
        self.capacity
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), Error> {
        if lba >= self.capacity {
            return Err(Error::Device);
        }
        self.reads += 1;
        if let Some(sector) = self.sectors.get(&lba) {
            out.copy_from_slice(&**sector);
        } else {
            out.fill(0);
        }
        Ok(())
    }

    fn write_sector(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) -> Result<(), Error> {
        if lba >= self.capacity {
            return Err(Error::Device);
        }
        if self.fail_write_at.is_some_and(|limit| self.writes >= limit) {
            return Err(Error::Device);
        }
        self.writes += 1;
        self.sectors.insert(lba, Box::new(*data));
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

pub struct ShareSpec<'a> {
    pub path: &'a str,
    pub kind: u8,
    pub data: &'a [u8],
}

pub fn dir_spec<'a>(path: &'a str) -> ShareSpec<'a> {
    ShareSpec {
        path,
        kind: 1,
        data: &[],
    }
}

pub fn file_spec<'a>(path: &'a str, data: &'a [u8]) -> ShareSpec<'a> {
    ShareSpec {
        path,
        kind: 2,
        data,
    }
}

/// Build a canonical `RUSHARE1` image. `bad_hash_index` flips one byte of the
/// selected file's manifest SHA-256.
pub fn build_share(entries: &[ShareSpec<'_>], bad_hash_index: Option<usize>) -> MemDisk {
    let manifest_len: usize = entries
        .iter()
        .map(|entry| 48 + entry.path.len())
        .sum();
    let manifest_sectors = manifest_len.div_ceil(SECTOR_SIZE).max(1);
    let data_start = 1 + manifest_sectors;
    let mut data_lba = data_start;

    let mut manifest = Vec::with_capacity(manifest_len);
    for (index, entry) in entries.iter().enumerate() {
        let size = if entry.kind == 2 {
            entry.data.len()
        } else {
            0
        };
        let mut hash = if entry.kind == 2 {
            sha256(entry.data)
        } else {
            [0u8; 32]
        };
        if bad_hash_index == Some(index) {
            hash[0] ^= 0x80;
        }
        let path = entry.path.as_bytes();
        manifest.extend_from_slice(&(path.len() as u16).to_le_bytes());
        manifest.push(entry.kind);
        manifest.push(0);
        manifest.extend_from_slice(&(size as u64).to_le_bytes());
        manifest.extend_from_slice(
            &(if entry.kind == 2 { data_lba as u32 } else { 0 }).to_le_bytes(),
        );
        manifest.extend_from_slice(&hash);
        manifest.extend_from_slice(path);
        if entry.kind == 2 {
            data_lba += size.div_ceil(SECTOR_SIZE);
        }
    }
    let manifest_len = manifest.len();
    let image_sectors = data_lba;

    let mut header = [0u8; SECTOR_SIZE];
    header[..8].copy_from_slice(b"RUSHARE1");
    header[8..10].copy_from_slice(&1u16.to_le_bytes());
    header[10..12].copy_from_slice(&512u16.to_le_bytes());
    header[12..16].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    header[16..20].copy_from_slice(&1u32.to_le_bytes());
    header[20..24].copy_from_slice(&(manifest_sectors as u32).to_le_bytes());
    header[24..28].copy_from_slice(&(manifest_len as u32).to_le_bytes());
    header[28..32].copy_from_slice(&(data_start as u32).to_le_bytes());
    header[32..36].copy_from_slice(&(image_sectors as u32).to_le_bytes());
    header[36..40].copy_from_slice(&crc32(&manifest).to_le_bytes());
    let header_crc = crc32(&header[..508]);
    header[508..512].copy_from_slice(&header_crc.to_le_bytes());

    let mut final_image = vec![0u8; image_sectors * SECTOR_SIZE];
    final_image[..SECTOR_SIZE].copy_from_slice(&header);
    final_image[SECTOR_SIZE..SECTOR_SIZE + manifest.len()].copy_from_slice(&manifest);
    let mut file_lba = data_start;
    for entry in entries {
        if entry.kind == 2 {
            let start = file_lba * SECTOR_SIZE;
            final_image[start..start + entry.data.len()].copy_from_slice(entry.data);
            file_lba += entry.data.len().div_ceil(SECTOR_SIZE);
        }
    }
    MemDisk::with_bytes(&final_image)
}
