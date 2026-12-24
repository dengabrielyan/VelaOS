//! Host-side verification helper for a `RUSHARE1` pack and exchange image.
//!
//! Usage:
//!   share_check <inbox.img> [--import <exchange.img>]
//!
//! With `--import`, the pack is imported into a 32 MiB `RUSTXFER` image,
//! reopened from disk, and imported again to prove persistence/idempotence.

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::ExitCode;

use rustos_exchange::share::{import_share, inspect_share};
use rustos_exchange::{
    BlockDevice, Error, Store, EXCHANGE_SECTORS, SECTOR_SIZE,
};

struct FileDisk {
    file: File,
    capacity: u64,
    writable: bool,
}

impl FileDisk {
    fn open(path: &str, writable: bool) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(writable)
            .create(writable)
            .open(path)?;
        if writable {
            file.set_len(EXCHANGE_SECTORS * SECTOR_SIZE as u64)?;
        }
        let capacity = file.metadata()?.len() / SECTOR_SIZE as u64;
        Ok(Self {
            file,
            capacity,
            writable,
        })
    }
}

impl BlockDevice for FileDisk {
    fn capacity_sectors(&self) -> u64 {
        self.capacity
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), Error> {
        if lba >= self.capacity {
            return Err(Error::Device);
        }
        self.file
            .seek(SeekFrom::Start(lba * SECTOR_SIZE as u64))
            .map_err(|_| Error::Device)?;
        self.file.read_exact(out).map_err(|_| Error::Device)
    }

    fn write_sector(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) -> Result<(), Error> {
        if !self.writable || lba >= self.capacity {
            return Err(Error::Device);
        }
        self.file
            .seek(SeekFrom::Start(lba * SECTOR_SIZE as u64))
            .map_err(|_| Error::Device)?;
        self.file.write_all(data).map_err(|_| Error::Device)
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.file.flush().map_err(|_| Error::Device)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 && args.len() != 4 {
        eprintln!("usage: share_check <inbox.img> [--import <exchange.img>]");
        return ExitCode::from(2);
    }
    let mut share = match FileDisk::open(&args[1], false) {
        Ok(disk) => disk,
        Err(error) => {
            eprintln!("open share: {error}");
            return ExitCode::from(1);
        }
    };
    match inspect_share(&mut share) {
        Ok(summary) => println!(
            "share entries={} file_bytes={}",
            summary.entries, summary.file_bytes
        ),
        Err(error) => {
            eprintln!("inspect share: {error}");
            return ExitCode::from(1);
        }
    }
    if args.len() != 4 || args[2] != "--import" {
        return ExitCode::SUCCESS;
    }

    let mut disk = match FileDisk::open(&args[3], true) {
        Ok(disk) => disk,
        Err(error) => {
            eprintln!("open exchange image: {error}");
            return ExitCode::from(1);
        }
    };
    let mut store = Store::new();
    if let Err(error) = store.mount(&mut disk) {
        eprintln!("mount exchange: {error}");
        return ExitCode::from(1);
    }
    let report = match import_share(&mut store, &mut disk, &mut share) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("import: {error}");
            return ExitCode::from(1);
        }
    };
    println!(
        "import files={} dirs={} skipped={} bytes={} generation={}",
        report.imported_files,
        report.imported_dirs,
        report.skipped_files,
        report.imported_bytes,
        store.generation()
    );

    let mut reopened = Store::new();
    if let Err(error) = reopened.mount(&mut disk) {
        eprintln!("remount: {error}");
        return ExitCode::from(1);
    }
    let second = match import_share(&mut reopened, &mut disk, &mut share) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("reimport: {error}");
            return ExitCode::from(1);
        }
    };
    println!(
        "reimport files={} dirs={} skipped={} bytes={} generation={}",
        second.imported_files,
        second.imported_dirs,
        second.skipped_files,
        second.imported_bytes,
        reopened.generation()
    );
    if second.imported_files != 0 || second.skipped_files != report.imported_files {
        eprintln!("persistence/idempotence mismatch");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
