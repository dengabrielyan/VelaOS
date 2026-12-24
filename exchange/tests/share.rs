mod common;

use common::{build_share, dir_spec, file_spec};
use rustos_exchange::share::{import_share, inspect_share, ImportReport};
use rustos_exchange::{
    sha256, Error, MountState, Sha256, Store, DOWNLOADS, EXCHANGE_SECTORS, ROOT, SHARED,
};

fn mounted_store() -> (Store, common::MemDisk) {
    let mut disk = common::MemDisk::new(EXCHANGE_SECTORS);
    let mut store = Store::new();
    assert_eq!(store.mount(&mut disk), Ok(MountState::Fresh));
    (store, disk)
}

fn read_all(
    store: &Store,
    disk: &mut common::MemDisk,
    id: u16,
) -> Vec<u8> {
    let size = store.entry(id).unwrap().size as usize;
    let mut out = vec![0u8; size];
    let mut offset = 0usize;
    while offset < size {
        let got = store
            .read_at(disk, id, offset as u32, &mut out[offset..])
            .unwrap();
        assert!(got > 0);
        offset += got;
    }
    out
}

#[test]
fn inspect_import_hashes_unicode_spaces_large_files_and_idempotent_restart() {
    let text = "Текстовый файл с кириллицей и пробелами.\n".repeat(24).into_bytes();
    let image: Vec<u8> = (0..180_000)
        .map(|index| ((index * 29 + 17) % 251) as u8)
        .collect();
    let exe: Vec<u8> = (0..96_000)
        .map(|index| ((index * 7 + 3) % 253) as u8)
        .collect();
    let entries = [
        dir_spec("docs"),
        file_spec("docs/план на год.txt", &text),
        file_spec("image.bin", &image),
        dir_spec("photos"),
        file_spec("program.exe", &exe),
    ];
    let mut share = build_share(&entries, None);
    let summary = inspect_share(&mut share).unwrap();
    assert_eq!(summary.entries, 5);
    assert_eq!(
        summary.file_bytes,
        (text.len() + image.len() + exe.len()) as u64
    );

    let (mut store, mut disk) = mounted_store();
    let report = import_share(&mut store, &mut disk, &mut share).unwrap();
    assert_eq!(
        report,
        ImportReport {
            imported_files: 3,
            imported_dirs: 2,
            skipped_files: 0,
            imported_bytes: (text.len() + image.len() + exe.len()) as u64,
        }
    );
    assert_eq!(store.generation(), 1);
    let docs = store.lookup(SHARED, "docs").unwrap();
    let text_file = store.lookup(docs, "план на год.txt").unwrap();
    assert_eq!(read_all(&store, &mut disk, text_file), text);
    let image_file = store.lookup(SHARED, "image.bin").unwrap();
    assert_eq!(read_all(&store, &mut disk, image_file), image);
    let exe_file = store.lookup(SHARED, "program.exe").unwrap();
    assert_eq!(read_all(&store, &mut disk, exe_file), exe);
    assert_eq!(store.lookup(SHARED, "photos").map(|id| store.entry(id).unwrap().dir), Some(true));
    assert_eq!(store.lookup(DOWNLOADS, "image.bin"), None);

    // Partial read from the large persisted file after a fresh mount.
    let mut reloaded = Store::new();
    assert_eq!(reloaded.mount(&mut disk), Ok(MountState::Loaded(1)));
    let image_file = reloaded.lookup(SHARED, "image.bin").unwrap();
    let mut part = [0u8; 5000];
    let offset = 60_000usize;
    let got = reloaded
        .read_at(&mut disk, image_file, offset as u32, &mut part)
        .unwrap();
    assert_eq!(got, part.len());
    assert_eq!(&part[..], &image[offset..offset + got]);
    let mut hash = Sha256::new();
    hash.update(&read_all(&reloaded, &mut disk, image_file));
    assert_eq!(hash.finalize(), sha256(&image));

    // A second boot with the same selected host files verifies and skips them.
    let mut store = reloaded;
    let second = import_share(&mut store, &mut disk, &mut share).unwrap();
    assert_eq!(second.imported_files, 0);
    assert_eq!(second.imported_dirs, 0);
    assert_eq!(second.skipped_files, 3);
    assert_eq!(second.imported_bytes, 0);
    assert_eq!(
        store.generation(),
        1,
        "unchanged re-import verifies hashes without rewriting metadata"
    );
    let shared_names: Vec<String> = store
        .children(SHARED)
        .map(|entry| entry.name.to_string())
        .collect();
    assert_eq!(shared_names, vec!["docs", "image.bin", "photos", "program.exe"]);
}

#[test]
fn hash_mismatch_rolls_back_all_imported_objects_and_preserves_previous_data() {
    let (mut store, mut disk) = mounted_store();
    let keep = store.create_file(DOWNLOADS, "keep.txt").unwrap();
    store.append(&mut disk, keep, b"existing important data").unwrap();
    store.commit(&mut disk).unwrap();
    let generation = store.generation();

    let large = vec![0x5a; 100_000];
    let bad = b"corrupt me";
    let entries = [
        dir_spec("incoming"),
        file_spec("incoming/bad.bin", bad),
        file_spec("incoming/big.bin", &large),
    ];
    let mut share = build_share(&entries, Some(1));
    let result = import_share(&mut store, &mut disk, &mut share);
    assert_eq!(result, Err(Error::HashMismatch));
    assert_eq!(store.generation(), generation);
    assert!(store.lookup(SHARED, "incoming").is_none());
    assert_eq!(store.lookup(DOWNLOADS, "keep.txt"), Some(keep));
    assert_eq!(
        store.read_at(&mut disk, keep, 0, &mut [0u8; 64]).unwrap(),
        b"existing important data".len()
    );

    // The committed metadata is still the old, valid generation.
    let mut reloaded = Store::new();
    assert_eq!(reloaded.mount(&mut disk), Ok(MountState::Loaded(generation)));
    assert!(reloaded.lookup(SHARED, "incoming").is_none());
    let keep = reloaded.lookup(DOWNLOADS, "keep.txt").unwrap();
    let mut bytes = vec![0u8; 23];
    assert_eq!(
        reloaded.read_at(&mut disk, keep, 0, &mut bytes).unwrap(),
        23
    );
    assert_eq!(&bytes, b"existing important data");
}

#[test]
fn destination_conflict_never_overwrites_previous_file() {
    let (mut store, mut disk) = mounted_store();
    let old = store.create_file(SHARED, "existing.txt").unwrap();
    store.append(&mut disk, old, b"old contents").unwrap();
    store.commit(&mut disk).unwrap();

    let new_contents = b"new contents from host";
    let extra = b"extra file";
    let entries = [
        file_spec("existing.txt", new_contents),
        file_spec("new-file.txt", extra),
    ];
    let mut share = build_share(&entries, None);
    assert_eq!(
        import_share(&mut store, &mut disk, &mut share),
        Err(Error::NameConflict)
    );
    let mut bytes = [0u8; 12];
    assert_eq!(store.read_at(&mut disk, old, 0, &mut bytes).unwrap(), 12);
    assert_eq!(&bytes, b"old contents");
    assert!(store.lookup(SHARED, "new-file.txt").is_none());
}

#[test]
fn invalid_share_headers_paths_and_order_are_rejected_without_import() {
    let text = b"hello";
    let valid_entries = [file_spec("ok.txt", text)];

    // Bad header CRC.
    let mut share = build_share(&valid_entries, None);
    let mut header = **share.sectors.get(&0).unwrap();
    header[20] ^= 0x01;
    share.write_sector_raw(0, &header);
    assert!(matches!(inspect_share(&mut share), Err(Error::InvalidShare(_))));

    // Path traversal.
    let entries = [file_spec("../escape.txt", text)];
    let mut share = build_share(&entries, None);
    assert!(matches!(inspect_share(&mut share), Err(Error::InvalidShare(_))));

    // Wrong order (not lexicographically sorted).
    let entries = [file_spec("z.txt", text), file_spec("a.txt", text)];
    let mut share = build_share(&entries, None);
    assert!(matches!(inspect_share(&mut share), Err(Error::InvalidShare(_))));

    // Duplicate path.
    let entries = [file_spec("same.txt", text), file_spec("same.txt", text)];
    let mut share = build_share(&entries, None);
    assert!(matches!(inspect_share(&mut share), Err(Error::InvalidShare(_))));

    // Wrong magic.
    let mut share = build_share(&valid_entries, None);
    let mut header = **share.sectors.get(&0).unwrap();
    header[0] = b'X';
    share.write_sector_raw(0, &header);
    assert_eq!(inspect_share(&mut share), Err(Error::BadMagic));

    let (mut store, mut disk) = mounted_store();
    let bad_entries = [file_spec("../escape.txt", text)];
    let mut bad_share = build_share(&bad_entries, None);
    assert!(matches!(
        import_share(&mut store, &mut disk, &mut bad_share),
        Err(Error::InvalidShare(_))
    ));
    assert_eq!(store.children(ROOT).count(), 2);
    assert_eq!(store.children(SHARED).count(), 0);
}
