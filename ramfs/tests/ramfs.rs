// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

use rustos_ramfs::{Error, NodeKind, OpenMode, RamFs, BLOCK_SIZE, MAX_NAME_BYTES, MAX_PATH_BYTES};

fn names<const D: usize, const N: usize, const H: usize>(
    fs: &RamFs<D, N, H>,
    path: &str,
) -> Vec<String> {
    let mut result = Vec::new();
    let count = fs
        .list_dir(path, |entry| result.push(String::from(entry.name)))
        .unwrap();
    assert_eq!(count, result.len());
    result
}

#[test]
fn directories_files_listing_and_utf8_names() {
    let mut fs = RamFs::<16, 32, 8>::new();
    assert_eq!(fs.stat("/").unwrap().kind, NodeKind::Directory);
    assert_eq!(fs.stat("/").unwrap().size, 0);
    assert_eq!(fs.mkdir("/").unwrap_err(), Error::AlreadyExists);
    assert_eq!(fs.mkdir("/missing/child").unwrap_err(), Error::NotFound);

    fs.mkdir("/docs").unwrap();
    fs.mkdir("/docs/empty").unwrap();
    fs.mkdir("/документы").unwrap();
    fs.create_file("/docs/readme.txt").unwrap();
    let long = fs
        .create_new("/документы/привет мир.txt", OpenMode::ReadWrite)
        .unwrap();
    assert_eq!(fs.write(long, "данные".as_bytes()).unwrap(), "данные".len());
    fs.close(long).unwrap();

    assert_eq!(names(&fs, "/docs"), vec!["empty", "readme.txt"]);
    assert_eq!(names(&fs, "/документы"), vec!["привет мир.txt"]);
    assert!(fs.lookup("/документы/привет мир.txt").is_ok());

    let mut seen = Vec::new();
    let count = fs
        .list_dir("/", |entry| {
            seen.push((String::from(entry.name), entry.kind, entry.size));
        })
        .unwrap();
    assert_eq!(count, 2);
    assert_eq!(
        seen,
        vec![
            (String::from("docs"), NodeKind::Directory, 0),
            (String::from("документы"), NodeKind::Directory, 0),
        ]
    );
    assert_eq!(
        fs.list_dir("/docs/readme.txt", |_| {}).unwrap_err(),
        Error::NotDirectory
    );
    assert_eq!(
        fs.list_dir("/missing", |_| {}).unwrap_err(),
        Error::NotFound
    );
}

#[test]
fn path_normalization_and_validation() {
    let mut fs = RamFs::<16, 32, 8>::new();
    fs.mkdir("/one").unwrap();
    fs.mkdir("/one/two").unwrap();
    fs.mkdir("/one//two/./three").unwrap();
    assert!(fs.exists("/one/two/three"));
    assert!(fs.exists("\\one\\two\\three"));
    assert!(fs.exists("/one/two/three/.."));
    assert!(fs.exists("/../../../"));
    fs.mkdir("/one/x/../four").unwrap();
    assert!(fs.exists("/one/four"));

    assert_eq!(fs.create_file("/bad:name").unwrap_err(), Error::InvalidName);
    assert_eq!(
        fs.create_file("/bad\u{7f}name").unwrap_err(),
        Error::InvalidName
    );
    assert_eq!(
        fs.create_file("/bad\u{1}name").unwrap_err(),
        Error::InvalidName
    );
    assert_eq!(fs.mkdir("/").unwrap_err(), Error::AlreadyExists);

    let too_long = format!("/{}", "a".repeat(MAX_NAME_BYTES + 1));
    assert_eq!(fs.create_file(&too_long).unwrap_err(), Error::NameTooLong);
    let too_deep = format!("/{}", "d/".repeat(33));
    assert_eq!(fs.mkdir(&too_deep).unwrap_err(), Error::TooManyComponents);
    let too_big = format!("/{}", "p".repeat(MAX_PATH_BYTES + 1));
    assert_eq!(fs.mkdir(&too_big).unwrap_err(), Error::PathTooLong);

    // Empty and dot-only paths address the root.
    assert_eq!(fs.lookup("").unwrap(), rustos_ramfs::NodeId::ROOT);
    assert_eq!(fs.lookup(".").unwrap(), rustos_ramfs::NodeId::ROOT);
}

#[test]
fn create_open_read_write_seek_and_modes() {
    let mut fs = RamFs::<16, 32, 8>::new();
    let handle = fs.create("/file").unwrap();
    assert_eq!(fs.write(handle, b"hello").unwrap(), 5);
    assert_eq!(fs.tell(handle).unwrap(), 5);
    assert_eq!(fs.seek(handle, 0).unwrap(), 0);
    let mut buf = [0u8; 16];
    assert_eq!(fs.read(handle, &mut buf).unwrap(), 5);
    assert_eq!(&buf[..5], b"hello");
    assert_eq!(fs.read(handle, &mut buf).unwrap(), 0);
    assert_eq!(fs.seek(handle, 1).unwrap(), 1);
    let mut part = [0u8; 4];
    assert_eq!(fs.read(handle, &mut part).unwrap(), 4);
    assert_eq!(&part, b"ello");

    // read_at does not move the cursor.
    let before = fs.tell(handle).unwrap();
    let mut at = [0u8; 2];
    assert_eq!(fs.read_at(handle, 2, &mut at).unwrap(), 2);
    assert_eq!(&at, b"ll");
    assert_eq!(fs.tell(handle).unwrap(), before);

    // Writing at an explicit offset does not move the cursor.
    assert_eq!(fs.write_at(handle, 1, b"EY").unwrap(), 2);
    assert_eq!(fs.tell(handle).unwrap(), before);
    let mut all = [0u8; 5];
    assert_eq!(fs.read_at(handle, 0, &mut all).unwrap(), 5);
    assert_eq!(&all, b"hEYlo");

    // Empty write is a no-op, an over-capacity offset is rejected.
    assert_eq!(fs.write_at(handle, 0, b"").unwrap(), 0);
    assert_eq!(
        fs.write_at(handle, fs.data_capacity() + 1, b"x"),
        Err(Error::InvalidOffset)
    );
    fs.close(handle).unwrap();
    assert_eq!(fs.read_at(handle, 0, &mut buf), Err(Error::StaleHandle));

    let read_only = fs.open("/file", OpenMode::ReadOnly).unwrap();
    assert_eq!(fs.write(read_only, b"no"), Err(Error::AccessDenied));
    assert_eq!(fs.truncate_handle(read_only, 0), Err(Error::AccessDenied));
    assert_eq!(fs.read(read_only, &mut buf).unwrap(), 5);
    fs.close(read_only).unwrap();

    let write_only = fs.open("/file", OpenMode::WriteOnly).unwrap();
    assert_eq!(fs.read(write_only, &mut buf), Err(Error::AccessDenied));
    assert_eq!(
        fs.read_at(write_only, 0, &mut buf),
        Err(Error::AccessDenied)
    );
    assert_eq!(fs.write(write_only, b"!").unwrap(), 1);
    fs.close(write_only).unwrap();

    let reopened = fs.open("/file", OpenMode::ReadOnly).unwrap();
    assert_eq!(fs.read(reopened, &mut buf).unwrap(), 5);
    assert_eq!(&buf[..5], b"!EYlo");
    fs.close(reopened).unwrap();
    assert_eq!(fs.stat("/file").unwrap().size, 5);
}

#[test]
fn open_or_create_existing_and_new() {
    let mut fs = RamFs::<8, 16, 4>::new();
    let first = fs.open_or_create("/a", OpenMode::ReadWrite).unwrap();
    fs.write(first, b"abc").unwrap();
    fs.close(first).unwrap();
    let second = fs.open_or_create("/a", OpenMode::ReadOnly).unwrap();
    let mut buf = [0u8; 3];
    assert_eq!(fs.read(second, &mut buf).unwrap(), 3);
    assert_eq!(&buf, b"abc");
    fs.close(second).unwrap();

    let reopened = fs.open("/a", OpenMode::ReadWrite).unwrap();
    fs.close(reopened).unwrap();
    assert_eq!(
        fs.open("/missing", OpenMode::ReadOnly).unwrap_err(),
        Error::NotFound
    );
    assert_eq!(
        fs.create_new("/a", OpenMode::ReadWrite).unwrap_err(),
        Error::AlreadyExists
    );
}

#[test]
fn write_past_eof_creates_zero_gap_and_crosses_blocks() {
    let mut fs = RamFs::<8, 16, 4>::new();
    let handle = fs.create("/sparse").unwrap();
    fs.write_at(handle, 0, b"X").unwrap();
    let offset = BLOCK_SIZE * 2 + 5;
    fs.write_at(handle, offset, b"YZ").unwrap();
    assert_eq!(fs.stat("/sparse").unwrap().size, offset + 2);

    let mut head = [0u8; 1];
    fs.read_at(handle, 0, &mut head).unwrap();
    assert_eq!(head[0], b'X');
    let mut gap = [0u8; 32];
    fs.read_at(handle, 1, &mut gap).unwrap();
    assert_eq!(gap, [0u8; 32]);
    let mut middle = [0u8; 64];
    fs.read_at(handle, BLOCK_SIZE, &mut middle).unwrap();
    assert_eq!(middle, [0u8; 64]);
    let mut tail = [0u8; 2];
    fs.read_at(handle, offset, &mut tail).unwrap();
    assert_eq!(&tail, b"YZ");
    assert_eq!(fs.used_blocks(), 3);

    // A write beyond the capacity must not alter size or data.
    let before = fs.stat("/sparse").unwrap();
    let capacity = fs.data_capacity();
    assert_eq!(
        fs.write_at(handle, capacity - 1, b"too long"),
        Err(Error::NoSpace)
    );
    assert_eq!(fs.stat("/sparse").unwrap(), before);
    let mut tail_again = [0u8; 2];
    fs.read_at(handle, offset, &mut tail_again).unwrap();
    assert_eq!(&tail_again, b"YZ");
    fs.close(handle).unwrap();
}

#[test]
fn truncate_shrinks_extend_zeroes_and_recycles_blocks() {
    let mut fs = RamFs::<6, 16, 4>::new();
    let handle = fs.create("/large").unwrap();
    let data = vec![0xA5u8; BLOCK_SIZE * 3 + 17];
    fs.write(handle, &data).unwrap();
    assert_eq!(fs.used_blocks(), 4);

    fs.truncate("/large", BLOCK_SIZE + 10).unwrap();
    assert_eq!(fs.stat("/large").unwrap().size, BLOCK_SIZE + 10);
    assert_eq!(fs.used_blocks(), 2);

    // Extending through the public path zeroes bytes after the new old EOF.
    fs.truncate("/large", BLOCK_SIZE + 40).unwrap();
    let mut tail = [0u8; 30];
    fs.read_at(handle, BLOCK_SIZE + 10, &mut tail).unwrap();
    assert_eq!(tail, [0u8; 30]);
    let mut kept = [0u8; 4];
    fs.read_at(handle, BLOCK_SIZE + 6, &mut kept).unwrap();
    assert_eq!(kept, [0xA5; 4]);

    fs.truncate_handle(handle, 0).unwrap();
    assert_eq!(fs.stat("/large").unwrap().size, 0);
    assert_eq!(fs.used_blocks(), 0);
    assert_eq!(fs.free_bytes(), fs.data_capacity());
    assert_eq!(fs.tell(handle).unwrap(), 0);

    // Freed blocks are immediately reusable.
    fs.write(handle, &data).unwrap();
    assert_eq!(fs.used_blocks(), 4);
    fs.close(handle).unwrap();
}

#[test]
fn capacity_and_node_exhaustion_are_transactional() {
    let mut fs = RamFs::<2, 4, 4>::new();
    let handle = fs.create("/data").unwrap();
    let payload = vec![0x5Au8; BLOCK_SIZE * 2];
    fs.write(handle, &payload).unwrap();
    assert_eq!(fs.free_bytes(), 0);
    let before = fs.stat("/data").unwrap();
    assert_eq!(fs.write(handle, b"x"), Err(Error::NoSpace));
    assert_eq!(fs.stat("/data").unwrap(), before);

    fs.truncate_handle(handle, 0).unwrap();
    assert_eq!(fs.free_bytes(), fs.data_capacity());
    fs.write(handle, &payload).unwrap();
    fs.close(handle).unwrap();

    // Three child slots are available with MAX_NODES=4 (root included).
    fs.mkdir("/a").unwrap();
    fs.mkdir("/b").unwrap();
    assert_eq!(fs.mkdir("/c").unwrap_err(), Error::NoSpace);
    fs.unlink("/a").unwrap();
    assert!(fs.mkdir("/c").is_ok());

    let zero = RamFs::<0, 1, 1>::new();
    assert_eq!(zero.data_capacity(), 0);
    assert_eq!(zero.lookup("/"), Ok(rustos_ramfs::NodeId::ROOT));
    assert_eq!(zero.lookup("/missing").unwrap_err(), Error::NotFound);

    let mut no_nodes = RamFs::<1, 0, 1>::new();
    assert_eq!(no_nodes.lookup("/").unwrap_err(), Error::NotFound);
    assert_eq!(no_nodes.mkdir("/x").unwrap_err(), Error::NoSpace);
}

#[test]
fn handle_limit_close_and_stale_slot_reuse() {
    let mut fs = RamFs::<4, 16, 2>::new();
    let first = fs.create("/a").unwrap();
    let second = fs.create("/b").unwrap();
    assert_eq!(
        fs.create_new("/c", OpenMode::ReadWrite).unwrap_err(),
        Error::TooManyOpenFiles
    );
    assert!(!fs.exists("/c"));

    fs.close(first).unwrap();
    let third = fs.create_new("/c", OpenMode::ReadWrite).unwrap();
    assert_ne!(first, third);
    assert_eq!(fs.read_at(first, 0, &mut [0u8; 1]), Err(Error::StaleHandle));
    assert_eq!(fs.tell(first), Err(Error::StaleHandle));
    assert_eq!(fs.close(first), Err(Error::StaleHandle));

    fs.close(second).unwrap();
    fs.close(third).unwrap();

    // Unlinking an open file invalidates its handle too.
    let open = fs.open("/a", OpenMode::ReadWrite).unwrap();
    fs.unlink("/a").unwrap();
    assert_eq!(fs.write(open, b"x"), Err(Error::StaleHandle));
    assert_eq!(fs.close(open), Err(Error::StaleHandle));
    assert_eq!(fs.handle_stat(open), Err(Error::StaleHandle));
    assert_eq!(fs.open_handle_count(), 0);
}

#[test]
fn rename_moves_nodes_preserves_handles_and_rejects_cycles() {
    let mut fs = RamFs::<8, 32, 8>::new();
    fs.mkdir("/a").unwrap();
    fs.mkdir("/a/sub").unwrap();
    fs.mkdir("/b").unwrap();
    let handle = fs.create("/a/file").unwrap();
    fs.write(handle, b"hello").unwrap();

    fs.rename("/a/file", "/b/moved").unwrap();
    assert!(!fs.exists("/a/file"));
    let stat = fs.stat("/b/moved").unwrap();
    assert_eq!(stat.kind, NodeKind::File);
    assert_eq!(stat.size, 5);
    assert_eq!(fs.handle_stat(handle).unwrap().id, stat.id);
    assert_eq!(fs.seek(handle, 0).unwrap(), 0);
    let mut buf = [0u8; 5];
    assert_eq!(fs.read(handle, &mut buf).unwrap(), 5);
    assert_eq!(&buf, b"hello");

    fs.rename("/a", "/c").unwrap();
    assert!(fs.exists("/c/sub"));
    assert_eq!(fs.rename("/c", "/c/sub/nested").unwrap_err(), Error::Cycle);
    assert!(fs.rename("/c", "/c").is_ok());
    assert_eq!(fs.rename("/", "/root2").unwrap_err(), Error::RootProtected);
    assert_eq!(fs.rename("/c", "/").unwrap_err(), Error::RootProtected);
    assert_eq!(fs.rename("/c", "/b").unwrap_err(), Error::AlreadyExists);
    assert_eq!(fs.rename("/missing", "/x").unwrap_err(), Error::NotFound);
    assert_eq!(fs.rename("/c", "/missing/x").unwrap_err(), Error::NotFound);
    assert_eq!(fs.rename("/missing", "/c").unwrap_err(), Error::NotFound);
    assert_eq!(fs.rename("/missing", "/missing2"), Err(Error::NotFound));
    fs.close(handle).unwrap();
}

#[test]
fn unlink_remove_and_directory_rules() {
    let mut fs = RamFs::<8, 16, 4>::new();
    fs.mkdir("/dir").unwrap();
    fs.create_file("/dir/file").unwrap();
    fs.create_file("/root-file").unwrap();
    assert_eq!(fs.remove_dir("/dir").unwrap_err(), Error::NotEmpty);
    assert_eq!(fs.remove_file("/dir").unwrap_err(), Error::IsDirectory);
    assert_eq!(
        fs.remove_dir("/root-file").unwrap_err(),
        Error::NotDirectory
    );
    assert_eq!(fs.unlink("/").unwrap_err(), Error::RootProtected);
    assert_eq!(fs.remove_dir("/").unwrap_err(), Error::RootProtected);

    fs.remove_file("/dir/file").unwrap();
    assert!(fs.remove_dir("/dir").is_ok());
    fs.unlink("/root-file").unwrap();
    assert_eq!(fs.unlink("/root-file").unwrap_err(), Error::NotFound);
}

#[test]
fn metadata_versions_and_storage_accounting() {
    let mut fs = RamFs::<8, 16, 4>::new();
    let root_before = fs.stat("/").unwrap();
    let id = fs.mkdir("/dir").unwrap();
    assert_eq!(fs.lookup("/dir").unwrap(), id);
    let dir_after = fs.stat("/dir").unwrap();
    assert!(dir_after.version > root_before.version);
    assert_eq!(dir_after.kind, NodeKind::Directory);
    assert_eq!(fs.node_count(), 2);

    let handle = fs.create("/dir/f").unwrap();
    let before = fs.stat("/dir/f").unwrap();
    fs.write(handle, b"abc").unwrap();
    let after = fs.stat("/dir/f").unwrap();
    assert_eq!(after.size, 3);
    assert!(after.version > before.version);
    assert!(fs.generation() >= after.version);
    assert_eq!(fs.handle_stat(handle).unwrap().id, after.id);
    fs.close(handle).unwrap();
    assert_eq!(fs.used_blocks(), 1);
    assert_eq!(fs.free_bytes(), fs.data_capacity() - BLOCK_SIZE);
}
