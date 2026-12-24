//! End-to-end host test: build the FAT32 test image with the Python writer,
//! then read it back through the real `rustos-storage` FAT32 reader.
//!
//! The test is skipped (with a message) when `python3` is not available.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::Command;

use rustos_storage::block::{BlockDevice, BlockError};
use rustos_storage::fat32::Fat32;
use rustos_storage::fnv::fnv1a64;

struct FileDisk {
    file: File,
    capacity: u64,
}

impl BlockDevice for FileDisk {
    fn sector_size(&self) -> u32 {
        512
    }

    fn capacity_sectors(&self) -> u64 {
        self.capacity
    }

    fn read_sectors(&mut self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), BlockError> {
        let len = count as usize * 512;
        if buf.len() < len {
            return Err(BlockError::BufferTooSmall {
                buffer: buf.len(),
                needed: len,
            });
        }
        if lba
            .checked_add(count as u64)
            .map_or(true, |end| end > self.capacity)
        {
            return Err(BlockError::OutOfRange {
                lba,
                count,
                capacity: self.capacity,
            });
        }
        self.file
            .seek(SeekFrom::Start(lba * 512))
            .map_err(|_| BlockError::Io { lba, count })?;
        self.file
            .read_exact(&mut buf[..len])
            .map_err(|_| BlockError::Io { lba, count })
    }
}

fn manifest_value(manifest: &str, key: &str) -> Option<String> {
    manifest
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{}=", key)))
        .map(|value| value.trim().to_string())
}

#[test]
fn parses_python_generated_image() {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("mktestdisk.py");
    if !script.is_file() {
        eprintln!("skipping: {} not found", script.display());
        return;
    }
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipping: python3 not available");
        return;
    }

    let dir = std::env::temp_dir().join(format!("rustos-storage-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let image_path = dir.join("test.img");
    let manifest_path = dir.join("testdisk.env");
    let status = Command::new("python3")
        .arg(&script)
        .arg("--image")
        .arg(&image_path)
        .arg("--manifest")
        .arg(&manifest_path)
        .status()
        .unwrap();
    assert!(status.success());

    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    let expected_fnv: u64 = manifest_value(&manifest, "TEST_KERNEL_FNV")
        .unwrap()
        .parse()
        .unwrap();
    let expected_size: usize = manifest_value(&manifest, "TEST_KERNEL_SIZE")
        .unwrap()
        .parse()
        .unwrap();

    let file = File::open(&image_path).unwrap();
    let capacity = file.metadata().unwrap().len() / 512;
    let mut fs = Fat32::new(FileDisk { file, capacity }).unwrap();
    assert_eq!(fs.volume_label(), b"RUSTOSTEST");

    let mut root = Vec::new();
    fs.list_dir("/", |entry| root.push(entry.name().to_string()))
        .unwrap();
    assert_eq!(
        root,
        vec![
            "SENTINEL.TXT",
            "EFI",
            "DATA",
            "LongFileNameForLfnTest.txt",
            "EMPTY.BIN",
            "BIG.BIN"
        ]
    );

    let mut sub = Vec::new();
    fs.list_dir("DATA/SUB", |entry| sub.push(entry.name().to_string()))
        .unwrap();
    assert_eq!(sub, vec!["NESTED.BIN"]);

    let mut buffer = vec![0u8; 70000];
    let size = fs.read_file("EFI/RustOS/kernel.efi", &mut buffer).unwrap();
    assert_eq!(size, expected_size);
    assert_eq!(fnv1a64(&buffer[..size]), expected_fnv);

    let size = fs.read_file("BIG.BIN", &mut buffer).unwrap();
    assert_eq!(size, 70000);
    for (i, byte) in buffer[..size].iter().enumerate() {
        assert_eq!(*byte, ((i * 7 + 1) & 0xFF) as u8, "BIG.BIN byte {}", i);
    }

    let mut small = [0u8; 5000];
    assert_eq!(
        fs.read_file("DATA/SUB/NESTED.BIN", &mut small).unwrap(),
        5000
    );
    for (i, byte) in small.iter().enumerate() {
        assert_eq!(*byte, ((i * 13 + 5) & 0xFF) as u8, "NESTED.BIN byte {}", i);
    }

    // Long file name and case-insensitive lookups.
    let mut name_buffer = [0u8; 64];
    assert_eq!(
        fs.read_file("longfilenameforlfntest.TXT", &mut name_buffer)
            .unwrap(),
        b"long file name payload\n".len()
    );
    assert!(fs.lookup("efi/rustos/mixedcase.txt").is_ok());

    let empty = fs.lookup("EMPTY.BIN").unwrap();
    assert_eq!(empty.size, 0);
    assert_eq!(fs.read_entry(&empty, &mut [0u8; 0]), Ok(0));

    std::fs::remove_dir_all(&dir).ok();
}
