//! Host-side inspection of a persistent `RUSTXFER` exchange image.
//!
//! Usage:
//!   exchange_inspect <exchange.img> list
//!   exchange_inspect <exchange.img> sha256 <path>
//!   exchange_inspect <exchange.img> extract <path> <host-output>
//!
//! Paths are relative to Exchange, for example `Downloads/report.bin` or
//! `Shared/файл.txt`. Reading uses bounded chunks through `Store::read_at`
//! with explicit seek offsets and checks exact EOF behavior.

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::ExitCode;

use rustos_exchange::{BlockDevice, Error, Sha256, Store, ROOT, SECTOR_SIZE};

struct FileDisk {
    file: File,
    capacity: u64,
}

impl FileDisk {
    fn open(path: &str) -> std::io::Result<Self> {
        let file = OpenOptions::new().read(true).open(path)?;
        let capacity = file.metadata()?.len() / SECTOR_SIZE as u64;
        Ok(Self { file, capacity })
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

    fn write_sector(&mut self, _lba: u64, _data: &[u8; SECTOR_SIZE]) -> Result<(), Error> {
        Err(Error::Device)
    }

    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

fn path_of(store: &Store, id: u16) -> String {
    let mut components: Vec<&str> = Vec::new();
    let mut cursor = id;
    while cursor != ROOT {
        let Some(entry) = store.entry(cursor) else {
            break;
        };
        components.push(entry.name);
        cursor = entry.parent;
    }
    components.reverse();
    components.join("/")
}

fn resolve(store: &Store, path: &str) -> Option<u16> {
    let mut current = ROOT;
    for component in path.split('/').filter(|part| !part.is_empty()) {
        current = store.lookup(current, component)?;
    }
    (current != ROOT).then_some(current)
}

fn read_chunks(
    store: &Store,
    disk: &mut FileDisk,
    id: u16,
    mut consume: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> Result<(u32, [u8; 32]), String> {
    let entry = store.entry(id).ok_or_else(|| "missing object".to_string())?;
    if entry.dir {
        return Err("path is a directory".to_string());
    }
    let size = entry.size;
    let mut offset = size / 3;
    let mut skipped = 0u32;
    let mut seek_buf = [0u8; 777];
    while skipped < offset {
        let want = (offset - skipped).min(seek_buf.len() as u32) as usize;
        let got = store
            .read_at(disk, id, skipped, &mut seek_buf[..want])
            .map_err(|error| error.to_string())?;
        if got == 0 {
            return Err("short seek read".to_string());
        }
        skipped += got as u32;
    }

    let mut sha = Sha256::new();
    let mut buffer = [0u8; 4096];
    offset = 0;
    while offset < size {
        let want = (size - offset).min(buffer.len() as u32) as usize;
        let got = store
            .read_at(disk, id, offset, &mut buffer[..want])
            .map_err(|error| error.to_string())?;
        if got == 0 {
            return Err("unexpected EOF before declared size".to_string());
        }
        sha.update(&buffer[..got]);
        consume(&buffer[..got]).map_err(|error| error.to_string())?;
        offset += got as u32;
    }
    let mut eof = [0u8; 1];
    if store
        .read_at(disk, id, size, &mut eof)
        .map_err(|error| error.to_string())?
        != 0
    {
        return Err("read at exact EOF returned data".to_string());
    }
    if store
        .read_at(disk, id, size.saturating_add(1), &mut eof)
        .map_err(|error| error.to_string())?
        != 0
    {
        return Err("read past EOF returned data".to_string());
    }
    Ok((size, sha.finalize()))
}

fn hex(hash: &[u8; 32]) -> String {
    let mut text = String::with_capacity(64);
    for byte in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!(
            "usage: exchange_inspect <exchange.img> list | sha256 <path> | extract <path> <output>"
        );
        return ExitCode::from(2);
    }
    let mut disk = match FileDisk::open(&args[1]) {
        Ok(disk) => disk,
        Err(error) => {
            eprintln!("open exchange image: {error}");
            return ExitCode::from(1);
        }
    };
    let mut store = Store::new();
    let state = match store.mount(&mut disk) {
        Ok(state) => state,
        Err(error) => {
            eprintln!("mount exchange: {error}");
            return ExitCode::from(1);
        }
    };
    match args[2].as_str() {
        "list" => {
            println!("state={state:?} generation={}", store.generation());
            let mut count = 0usize;
            for id in 0..rustos_exchange::MAX_OBJECTS as u16 {
                let Some(entry) = store.entry(id) else {
                    continue;
                };
                if entry.dir {
                    continue;
                }
                count += 1;
                println!(
                    "{} bytes={} id={} path={}",
                    if id == 0 { "dir" } else { "file" },
                    entry.size,
                    id,
                    path_of(&store, id)
                );
            }
            println!("files={count} free_bytes={}", store.free_clusters() * rustos_exchange::CLUSTER_SIZE);
            ExitCode::SUCCESS
        }
        "sha256" if args.len() == 4 => {
            let Some(id) = resolve(&store, &args[3]) else {
                eprintln!("not found: {}", args[3]);
                return ExitCode::from(1);
            };
            match read_chunks(&store, &mut disk, id, |_| Ok(())) {
                Ok((size, hash)) => {
                    println!("{} {} {}", hex(&hash), size, args[3]);
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("read: {error}");
                    ExitCode::from(1)
                }
            }
        }
        "extract" if args.len() == 5 => {
            let Some(id) = resolve(&store, &args[3]) else {
                eprintln!("not found: {}", args[3]);
                return ExitCode::from(1);
            };
            let mut out = match File::create(&args[4]) {
                Ok(file) => file,
                Err(error) => {
                    eprintln!("create output: {error}");
                    return ExitCode::from(1);
                }
            };
            match read_chunks(&store, &mut disk, id, |bytes| out.write_all(bytes)) {
                Ok((size, hash)) => {
                    println!("{} {} {} -> {}", hex(&hash), size, args[3], args[4]);
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("extract: {error}");
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            eprintln!("invalid arguments");
            ExitCode::from(2)
        }
    }
}
