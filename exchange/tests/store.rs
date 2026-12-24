mod common;

use common::MemDisk;
use rustos_exchange::{
    sha256, Error, MountState, Sha256, Store, CLUSTER_SIZE, DATA_CLUSTERS, DATA_START_LBA,
    DOWNLOADS, EXCHANGE_SECTORS, MAX_OBJECTS, METADATA_LBA0, METADATA_LBA1, ROOT, SHARED,
};

fn mounted() -> (Store, MemDisk) {
    let mut disk = MemDisk::new(EXCHANGE_SECTORS);
    let mut store = Store::new();
    assert_eq!(store.mount(&mut disk), Ok(MountState::Fresh));
    (store, disk)
}

fn hash_file(store: &Store, disk: &mut MemDisk, id: u16, size: u32) -> [u8; 32] {
    let mut hash = Sha256::new();
    let mut offset = 0u32;
    let mut chunk = [0u8; 333];
    while offset < size {
        let got = store.read_at(disk, id, offset, &mut chunk).unwrap();
        assert!(got > 0);
        hash.update(&chunk[..got]);
        offset += got as u32;
    }
    hash.finalize()
}

#[test]
fn fresh_store_tree_commit_and_remount_preserve_basics() {
    let (mut store, mut disk) = mounted();
    assert_eq!(store.generation(), 0);
    assert_eq!(store.entry(ROOT).unwrap().name, "Exchange");
    assert_eq!(store.entry(DOWNLOADS).unwrap().name, "Downloads");
    assert_eq!(store.entry(SHARED).unwrap().name, "Shared");
    assert_eq!(store.children(ROOT).count(), 2);
    assert_eq!(disk.writes, 0, "fresh mount must not format or write");

    store.commit(&mut disk).unwrap();
    assert_eq!(store.generation(), 1);
    let mut reloaded = Store::new();
    assert_eq!(reloaded.mount(&mut disk), Ok(MountState::Loaded(1)));
    assert_eq!(reloaded.children(ROOT).count(), 2);
}

#[test]
fn large_file_chunked_append_partial_read_unicode_names_and_restart() {
    let (mut store, mut disk) = mounted();
    let folder = store
        .mkdir(DOWNLOADS, "Отчёты и файлы 2026")
        .unwrap();
    let text = "Кириллица, пробелы и UTF-8: строка для проверки обмена.\n".repeat(20);
    let mut data: Vec<u8> = text.into_bytes();
    while data.len() < 170_000 {
        data.push(((data.len() * 37 + 11) % 251) as u8);
    }
    assert!(data.len() > 48 * 1024);

    let file = store
        .create_file(folder, "большой файл с пробелами.bin")
        .unwrap();
    for chunk in data.chunks(733) {
        store.append(&mut disk, file, chunk).unwrap();
    }
    let entry = store.entry(file).unwrap();
    assert_eq!(entry.size as usize, data.len());
    assert!(!entry.dir);
    assert_eq!(hash_file(&store, &mut disk, file, entry.size), sha256(&data));

    for &(offset, len) in &[
        (0usize, 1usize),
        (1, 511),
        (511, 2),
        (4095, 4098),
        (65_500, 2000),
        (data.len() - 17, 100),
    ] {
        let mut part = vec![0u8; len];
        let got = store.read_at(&mut disk, file, offset as u32, &mut part).unwrap();
        let expected_len = len.min(data.len() - offset);
        assert_eq!(got, expected_len);
        assert_eq!(&part[..got], &data[offset..offset + got]);
    }
    let mut past = [0u8; 16];
    assert_eq!(
        store
            .read_at(&mut disk, file, data.len() as u32 + 1, &mut past)
            .unwrap(),
        0
    );

    // Persist, reload from disk and verify both partial reads and directory names.
    store.commit(&mut disk).unwrap();
    let mut reloaded = Store::new();
    assert_eq!(reloaded.mount(&mut disk), Ok(MountState::Loaded(1)));
    let reloaded_folder = reloaded.lookup(DOWNLOADS, "Отчёты и файлы 2026").unwrap();
    let reloaded_file = reloaded
        .lookup(reloaded_folder, "большой файл с пробелами.bin")
        .unwrap();
    assert_eq!(reloaded.entry(reloaded_file).unwrap().size as usize, data.len());
    let mut tail = vec![0u8; 9000];
    let offset = data.len() - tail.len();
    let got = reloaded
        .read_at(&mut disk, reloaded_file, offset as u32, &mut tail)
        .unwrap();
    assert_eq!(got, tail.len());
    assert_eq!(&tail[..], &data[offset..]);
    assert_eq!(
        hash_file(&reloaded, &mut disk, reloaded_file, data.len() as u32),
        sha256(&data)
    );
}

#[test]
fn directory_rules_rename_remove_truncate_and_limits() {
    let (mut store, mut disk) = mounted();
    assert_eq!(store.remove(ROOT), Err(Error::Protected));
    assert_eq!(store.remove(DOWNLOADS), Err(Error::Protected));
    assert_eq!(store.remove(SHARED), Err(Error::Protected));
    assert_eq!(store.rename(SHARED, "Other"), Err(Error::Protected));

    let dir = store.mkdir(SHARED, "папка").unwrap();
    let other = store.mkdir(SHARED, "вторая").unwrap();
    assert_eq!(store.mkdir(SHARED, "папка"), Err(Error::NameConflict));
    assert_eq!(store.create_file(SHARED, "вторая"), Err(Error::NameConflict));
    assert_eq!(store.mkdir(SHARED, ""), Err(Error::InvalidName));
    assert_eq!(store.mkdir(SHARED, "a/b"), Err(Error::InvalidName));
    assert_eq!(store.mkdir(SHARED, ".."), Err(Error::InvalidName));
    let long = "я".repeat(49);
    assert_eq!(store.mkdir(SHARED, &long), Err(Error::NameTooLong));

    let file = store.create_file(dir, "note.txt").unwrap();
    store.append(&mut disk, file, b"first content").unwrap();
    assert_eq!(store.remove(dir), Err(Error::DirectoryNotEmpty));
    store.rename(file, "renamed note.txt").unwrap();
    assert_eq!(store.lookup(dir, "renamed note.txt"), Some(file));
    assert_eq!(store.remove(other), Ok(()));
    store.truncate_file(file).unwrap();
    assert_eq!(store.entry(file).unwrap().size, 0);
    assert_eq!(store.free_clusters(), DATA_CLUSTERS);
    store.append(&mut disk, file, b"second").unwrap();
    store.remove(file).unwrap();
    assert_eq!(store.remove(dir), Ok(()));
    assert_eq!(store.free_clusters(), DATA_CLUSTERS);
    store.commit(&mut disk).unwrap();
}

#[test]
fn disk_full_is_atomic_and_space_is_reclaimed() {
    let (mut store, mut disk) = mounted();
    let file = store.create_file(DOWNLOADS, "full.bin").unwrap();
    let capacity_bytes = DATA_CLUSTERS * CLUSTER_SIZE;
    let payload: Vec<u8> = (0..capacity_bytes)
        .map(|index| ((index * 13 + 7) % 251) as u8)
        .collect();
    store.append(&mut disk, file, &payload).unwrap();
    assert_eq!(store.free_clusters(), 0);
    let size_before = store.entry(file).unwrap().size;

    assert_eq!(store.append(&mut disk, file, b"x"), Err(Error::NoSpace));
    assert_eq!(store.entry(file).unwrap().size, size_before);
    let extra = store.create_file(DOWNLOADS, "another.bin").unwrap();
    assert_eq!(store.append(&mut disk, extra, &[0u8; 5000]), Err(Error::NoSpace));
    assert_eq!(store.entry(extra).unwrap().size, 0);
    store.commit(&mut disk).unwrap();

    // The full file content survives a remount; its CRC matches the payload.
    let mut reloaded = Store::new();
    assert_eq!(reloaded.mount(&mut disk), Ok(MountState::Loaded(1)));
    assert_eq!(reloaded.entry(file).unwrap().size as usize, capacity_bytes);
    assert_eq!(
        hash_file(&reloaded, &mut disk, file, capacity_bytes as u32),
        sha256(&payload)
    );
    let mut store = reloaded;
    store.truncate_file(file).unwrap();
    assert_eq!(store.free_clusters(), DATA_CLUSTERS);
    store.append(&mut disk, file, b"reclaimed").unwrap();
    store.commit(&mut disk).unwrap();
    assert_eq!(store.entry(file).unwrap().size, 9);
}

#[test]
fn metadata_generation_fallback_and_failed_commit_keep_previous_state() {
    let (mut store, mut disk) = mounted();
    let first = store.create_file(DOWNLOADS, "first.txt").unwrap();
    store.append(&mut disk, first, b"generation one").unwrap();
    store.commit(&mut disk).unwrap();

    let second = store.create_file(DOWNLOADS, "second.txt").unwrap();
    store.append(&mut disk, second, b"generation two").unwrap();
    store.commit(&mut disk).unwrap();
    assert_eq!(store.generation(), 2);

    // Corrupt the newest generation (gen 2 lives in slot 0).
    let slot0 = disk.sectors.get_mut(&METADATA_LBA0).unwrap();
    slot0[100] ^= 0x55;
    let writes_before = disk.writes;
    let mut recovered = Store::new();
    assert_eq!(recovered.mount(&mut disk), Ok(MountState::Loaded(1)));
    assert_eq!(disk.writes, writes_before, "mount never rewrites metadata");
    assert!(recovered.lookup(DOWNLOADS, "first.txt").is_some());
    assert!(recovered.lookup(DOWNLOADS, "second.txt").is_none());

    // A failed write of gen 3 must leave gen 1 intact.
    let third = recovered.create_file(DOWNLOADS, "third.txt").unwrap();
    recovered.append(&mut disk, third, b"should not persist").unwrap();
    disk.fail_write_at = Some(disk.writes + 5);
    assert_eq!(recovered.commit(&mut disk), Err(Error::Device));
    disk.fail_write_at = None;
    let mut after_failure = Store::new();
    assert_eq!(after_failure.mount(&mut disk), Ok(MountState::Loaded(1)));
    assert!(after_failure.lookup(DOWNLOADS, "first.txt").is_some());
    assert!(after_failure.lookup(DOWNLOADS, "third.txt").is_none());

    // Corrupting both slots is reported without rewriting the disk.
    for lba in [METADATA_LBA0, METADATA_LBA1] {
        if let Some(sector) = disk.sectors.get_mut(&lba) {
            sector[8] ^= 0x7f;
        }
    }
    let snapshot = disk.clone_sectors();
    let writes_before = disk.writes;
    let mut broken = Store::new();
    assert!(matches!(broken.mount(&mut disk), Err(Error::Corrupt(_))));
    assert_eq!(disk.writes, writes_before);
    assert_eq!(
        disk.sectors.len(),
        snapshot.len(),
        "failed mount must not rewrite metadata"
    );
}

#[test]
fn failed_first_commit_keeps_blank_disk_mountable_as_fresh() {
    let (mut store, mut disk) = mounted();
    let file = store.create_file(DOWNLOADS, "first.txt").unwrap();
    store.append(&mut disk, file, b"partial write").unwrap();
    disk.fail_write_at = Some(disk.writes + 5);
    assert_eq!(store.commit(&mut disk), Err(Error::Device));
    disk.fail_write_at = None;

    // The header was not published, so the image has no half-valid slot.
    let mut retry = Store::new();
    assert_eq!(retry.mount(&mut disk), Ok(MountState::Fresh));
    let first = retry.create_file(DOWNLOADS, "first.txt").unwrap();
    retry.append(&mut disk, first, b"complete write").unwrap();
    assert_eq!(retry.commit(&mut disk), Ok(()));
    assert_eq!(retry.generation(), 1);

    let mut reopened = Store::new();
    assert_eq!(reopened.mount(&mut disk), Ok(MountState::Loaded(1)));
    let id = reopened.lookup(DOWNLOADS, "first.txt").unwrap();
    let mut bytes = [0u8; 14];
    assert_eq!(reopened.read_at(&mut disk, id, 0, &mut bytes).unwrap(), 14);
    assert_eq!(&bytes, b"complete write");
}

#[test]
fn object_capacity_and_invalid_device_capacity() {
    let (mut store, mut disk) = mounted();
    for index in 0..(MAX_OBJECTS - 3) {
        store
            .create_file(SHARED, &format!("f{index:03}"))
            .unwrap();
    }
    assert_eq!(store.free_entries(), 0);
    assert_eq!(
        store.create_file(SHARED, "overflow"),
        Err(Error::TooManyEntries)
    );
    store.commit(&mut disk).unwrap();
    let mut reloaded = Store::new();
    assert_eq!(
        reloaded.mount(&mut disk),
        Ok(MountState::Loaded(1))
    );

    let mut tiny = MemDisk::new(EXCHANGE_SECTORS - 1);
    assert!(matches!(Store::new().mount(&mut tiny), Err(Error::Corrupt(_))));
    assert_eq!(DATA_START_LBA, 1024);
}

#[test]
fn staged_download_is_invisible_until_publish_and_abort_reclaims_clusters() {
    let (mut store, mut disk) = mounted();
    let free_before = store.free_clusters();
    let staged = store.stage_file("download.bin").unwrap();
    assert!(store.is_staged(staged));
    assert!(store.staged_name_exists("download.bin"));
    assert_eq!(store.stage_file("download.bin"), Err(Error::NameConflict));
    store.append(&mut disk, staged, &vec![0x5a; 12_345]).unwrap();
    assert_eq!(store.children(DOWNLOADS).count(), 0, "partial file must stay hidden");
    assert_eq!(store.lookup(DOWNLOADS, "download.bin"), None);
    assert_eq!(store.free_clusters(), free_before - 4);
    store.publish_file(staged, DOWNLOADS).unwrap();
    store.commit(&mut disk).unwrap();
    assert_eq!(store.children(DOWNLOADS).count(), 1);
    assert_eq!(store.entry(staged).unwrap().size, 12_345);

    let aborted = store.stage_file("cancel.bin").unwrap();
    store.append(&mut disk, aborted, &vec![0x33; 20_000]).unwrap();
    assert_eq!(store.free_clusters(), free_before - 4 - 5);
    store.discard_staged(aborted).unwrap();
    assert_eq!(store.free_clusters(), free_before - 4);
    assert!(!store.is_staged(aborted));
    store.commit(&mut disk).unwrap();

    let mut reloaded = Store::new();
    assert_eq!(reloaded.mount(&mut disk), Ok(MountState::Loaded(2)));
    assert_eq!(reloaded.children(DOWNLOADS).count(), 1);
    assert_eq!(reloaded.entry(staged).unwrap().size, 12_345);
    assert_eq!(reloaded.free_clusters(), free_before - 4);
}
