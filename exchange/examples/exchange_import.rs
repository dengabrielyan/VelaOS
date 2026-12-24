//! Import a host share pack into the persistent exchange image.
//!
//! Usage: exchange_import <inbox.img> <exchange.img>
//!
//! This is the host-side fast path used by vm/exchange.sh before QEMU starts.
//! It performs the same structural, path and SHA-256 validation as the guest
//! importer, commits atomically, and flushes the backing file.

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::ExitCode;

use rustos_exchange::share::import_share;
use rustos_exchange::{BlockDevice, Error, Store, EXCHANGE_SECTORS, SECTOR_SIZE};

struct FileDisk {
    file: File,
    capacity: u64,
    writable: bool,
}

impl FileDisk {
    fn open(path: &str, writable: bool) -> std::io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        if writable {
            options.write(true).create(true);
        }
        let file = options.open(path)?;
        if writable && file.metadata()?.len() == 0 {
            file.set_len(EXCHANGE_SECTORS * SECTOR_SIZE as u64)?;
        }
        let capacity = file.metadata()?.len() / SECTOR_SIZE as u64;
        Ok(Self { file, capacity, writable })
    }
}

impl BlockDevice for FileDisk {
    fn capacity_sectors(&self) -> u64 { self.capacity }

    fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), Error> {
        if lba >= self.capacity { return Err(Error::Device); }
        self.file.seek(SeekFrom::Start(lba * SECTOR_SIZE as u64)).map_err(|_| Error::Device)?;
        self.file.read_exact(out).map_err(|_| Error::Device)
    }

    fn write_sector(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) -> Result<(), Error> {
        if !self.writable || lba >= self.capacity { return Err(Error::Device); }
        self.file.seek(SeekFrom::Start(lba * SECTOR_SIZE as u64)).map_err(|_| Error::Device)?;
        self.file.write_all(data).map_err(|_| Error::Device)
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.file.flush().map_err(|_| Error::Device)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: exchange_import <inbox.img> <exchange.img>");
        return ExitCode::from(2);
    }
    let mut share = match FileDisk::open(&args[1], false) {
        Ok(disk) => disk,
        Err(error) => { eprintln!("exchange_import: open share: {error}"); return ExitCode::from(1); }
    };
    let mut disk = match FileDisk::open(&args[2], true) {
        Ok(disk) => disk,
        Err(error) => { eprintln!("exchange_import: open exchange: {error}"); return ExitCode::from(1); }
    };
    let mut store = Store::new();
    match store.mount(&mut disk) {
        Ok(_) => {}
        Err(error) => { eprintln!("exchange_import: mount: {error}"); return ExitCode::from(1); }
    }
    let report = match import_share(&mut store, &mut disk, &mut share) {
        Ok(report) => report,
        Err(error) => { eprintln!("exchange_import: import: {error}"); return ExitCode::from(1); }
    };
    if report.imported_files != 0 || report.imported_dirs != 0 {
        if let Err(error) = store.commit(&mut disk) {
            eprintln!("exchange_import: commit: {error}");
            return ExitCode::from(1);
        }
        if let Err(error) = disk.flush() {
            eprintln!("exchange_import: flush: {error}");
            return ExitCode::from(1);
        }
    }
    println!(
        "exchange_import: files={} dirs={} skipped={} bytes={} generation={}",
        report.imported_files,
        report.imported_dirs,
        report.skipped_files,
        report.imported_bytes,
        store.generation()
    );
    ExitCode::SUCCESS
}
