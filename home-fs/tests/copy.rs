use rustos_home_fs::{Error, Home, IMAGE_SIZE, MAX_DATA_BYTES, MAX_NAME_BYTES, MAX_OBJECTS, ROOT};

fn new_home() -> Box<Home> {
    Box::new(Home::new())
}

fn encode(home: &Home) -> Vec<u8> {
    let mut image = vec![0u8; IMAGE_SIZE];
    home.encode(&mut image).unwrap();
    image
}

fn long_text() -> Vec<u8> {
    let mut text = String::new();
    let mut line = 0usize;
    while text.len() < 700 {
        text.push_str(&format!(
            "Строка {line:03}: копирование файла и дерева папок в RustOS.\n"
        ));
        line += 1;
    }
    text.into_bytes()
}

fn assert_copy_error(
    home: &mut Home,
    before: &[u8],
    id: u16,
    dest: u16,
    name: &str,
    expected: Error,
) {
    assert_eq!(home.copy_to(id, dest, name), Err(expected));
    assert_eq!(
        encode(home),
        before,
        "failed copy_to must leave serialization byte-identical"
    );
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SnapshotEntry {
    path: String,
    dir: bool,
    data: Vec<u8>,
}

fn tree_snapshot(home: &Home, root: u16) -> Vec<SnapshotEntry> {
    let mut entries = Vec::new();
    let mut stack = vec![(root, String::new())];
    while let Some((id, path)) = stack.pop() {
        let entry = home.entry(id).unwrap();
        entries.push(SnapshotEntry {
            path: path.clone(),
            dir: entry.dir,
            data: if entry.dir {
                Vec::new()
            } else {
                home.file(id).unwrap().to_vec()
            },
        });
        let mut children: Vec<_> = home.children(id).collect();
        children.reverse();
        for child in children {
            let child_path = if path.is_empty() {
                child.name.to_string()
            } else {
                format!("{path}/{}", child.name)
            };
            stack.push((child.id, child_path));
        }
    }
    entries.sort();
    entries
}

fn subtree_ids(home: &Home, root: u16) -> Vec<u16> {
    let mut ids = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        ids.push(id);
        for child in home.children(id) {
            stack.push(child.id);
        }
    }
    ids.sort_unstable();
    ids
}

#[test]
fn copy_file_is_independent_and_allows_same_parent_with_new_name() {
    let mut home = new_home();
    let docs = home.mkdir(ROOT, "Документы").unwrap();
    let backup = home.mkdir(ROOT, "Резервные копии").unwrap();
    let bytes = long_text();
    assert!(bytes.len() >= 512);
    let original = home.create(docs, "Отчёт за год.txt", &bytes).unwrap();

    let copied = home.copy_to(original, backup, "Копия отчёта.txt").unwrap();
    assert_ne!(copied, original);
    assert_eq!(home.entry(copied).unwrap().parent, backup);
    assert_eq!(home.entry(copied).unwrap().name, "Копия отчёта.txt");
    assert!(!home.entry(copied).unwrap().dir);
    assert_eq!(home.entry(copied).unwrap().size, bytes.len());
    assert_eq!(home.file(copied), Some(bytes.as_slice()));
    assert_eq!(home.lookup(backup, "Копия отчёта.txt"), Some(copied));

    let same_parent_copy = home.copy_to(original, docs, "Вторая копия.txt").unwrap();
    assert_ne!(same_parent_copy, original);
    assert_ne!(same_parent_copy, copied);
    assert_eq!(home.entry(same_parent_copy).unwrap().parent, docs);
    assert_eq!(home.file(same_parent_copy), Some(bytes.as_slice()));

    let changed: Vec<u8> = (0..800).map(|i| (i % 251) as u8).collect();
    home.write(copied, &changed).unwrap();
    home.write(same_parent_copy, b"").unwrap();
    assert_eq!(home.file(original), Some(bytes.as_slice()));
    assert_eq!(home.file(copied), Some(changed.as_slice()));
    assert_eq!(home.file(same_parent_copy), Some(&[][..]));

    let before_conflict = encode(&home);
    assert_copy_error(
        &mut home,
        &before_conflict,
        original,
        docs,
        "Вторая копия.txt",
        Error::NameConflict,
    );

    let image = encode(&home);
    let mut decoded = new_home();
    decoded.decode(&image).unwrap();
    assert_eq!(encode(&decoded), image);
    assert_eq!(decoded.file(original), Some(bytes.as_slice()));
    assert_eq!(decoded.file(copied), Some(changed.as_slice()));
    assert_eq!(decoded.file(same_parent_copy), Some(&[][..]));
}

#[test]
fn copy_directory_tree_preserves_structure_and_is_independent() {
    let mut home = new_home();
    let backup = home.mkdir(ROOT, "Backup").unwrap();
    let source = home.mkdir(ROOT, "Проекты").unwrap();
    let year = home.mkdir(source, "2026").unwrap();
    let photos = home.mkdir(source, "Фото 🚀").unwrap();
    let plan = long_text();
    let photo: Vec<u8> = (0..640).map(|i| ((i * 7) % 251) as u8).collect();
    home.create(year, "план на год.txt", &plan).unwrap();
    home.create(year, "пустой файл", b"").unwrap();
    home.create(photos, "кадр 01.bin", &photo).unwrap();
    home.create(source, "readme.txt", &plan[..512]).unwrap();

    let source_snapshot = tree_snapshot(&home, source);
    let source_ids = subtree_ids(&home, source);
    assert_eq!(source_ids.len(), 7);

    let copied = home.copy_to(source, backup, "Проекты — копия").unwrap();
    assert_eq!(home.entry(copied).unwrap().parent, backup);
    assert_eq!(home.entry(copied).unwrap().name, "Проекты — копия");
    assert!(home.entry(copied).unwrap().dir);
    assert_eq!(tree_snapshot(&home, copied), source_snapshot);

    let copied_ids = subtree_ids(&home, copied);
    assert_eq!(copied_ids.len(), source_ids.len());
    assert!(copied_ids.iter().all(|id| !source_ids.contains(id)));
    assert!(home.lookup(copied, "2026").is_some());
    assert!(home.lookup(copied, "Фото 🚀").is_some());

    let image = encode(&home);
    let mut decoded = new_home();
    decoded.decode(&image).unwrap();
    assert_eq!(encode(&decoded), image);
    let decoded_copied = decoded.lookup(backup, "Проекты — копия").unwrap();
    assert_eq!(tree_snapshot(&decoded, decoded_copied), source_snapshot);

    // Mutating the copy, its children and its files must not affect the source.
    let copied_year = home.lookup(copied, "2026").unwrap();
    let copied_photos = home.lookup(copied, "Фото 🚀").unwrap();
    let copied_plan = home.lookup(copied_year, "план на год.txt").unwrap();
    home.write(copied_plan, &photo).unwrap();
    home.rename(copied_photos, "Новые фото").unwrap();
    home.create(copied_year, "добавлено.txt", b"only in copy")
        .unwrap();
    let copied_readme = home.lookup(copied, "readme.txt").unwrap();
    home.remove(copied_readme).unwrap();

    assert_eq!(tree_snapshot(&home, source), source_snapshot);
    assert_eq!(
        home.file(home.lookup(year, "план на год.txt").unwrap()),
        Some(plan.as_slice())
    );
    assert!(home.lookup(source, "Фото 🚀").is_some());
    assert!(home.lookup(copied, "Фото 🚀").is_none());
    assert!(home.lookup(copied, "Новые фото").is_some());
    assert!(home.lookup(copied, "readme.txt").is_none());
    assert_eq!(home.lookup(copied, "2026"), Some(copied_year));
    assert!(home.lookup(source, "2026").is_some());
}

#[test]
fn copy_fills_slot_holes_and_keeps_all_file_data_intact() {
    let mut home = new_home();
    let keep1 = home.create(ROOT, "keep1.bin", &vec![0x11; 600]).unwrap();
    let drop2 = home.create(ROOT, "drop2.bin", &vec![0x22; 430]).unwrap();
    let keep3 = home.create(ROOT, "keep3.bin", &vec![0x33; 700]).unwrap();
    let drop4 = home.create(ROOT, "drop4.bin", &vec![0x44; 510]).unwrap();
    let source = home.mkdir(ROOT, "source").unwrap();
    let source_a = home.create(source, "a.bin", &vec![0xa1; 512]).unwrap();
    let source_sub = home.mkdir(source, "sub").unwrap();
    let source_b = home.create(source_sub, "b.bin", &vec![0xb2; 640]).unwrap();
    assert_eq!((drop2, drop4), (2, 4));
    home.remove(drop2).unwrap();
    home.remove(drop4).unwrap();

    let copied = home.copy_to(source, ROOT, "copy with holes").unwrap();
    assert_eq!(
        copied, drop2,
        "lowest free slot is used for the copied root"
    );
    assert_eq!(home.file(keep1), Some(&vec![0x11; 600][..]));
    assert_eq!(home.file(keep3), Some(&vec![0x33; 700][..]));
    assert_eq!(home.file(source_a), Some(&vec![0xa1; 512][..]));
    assert_eq!(home.file(source_b), Some(&vec![0xb2; 640][..]));
    assert_eq!(tree_snapshot(&home, copied), tree_snapshot(&home, source));
    assert_eq!(
        home.file(home.lookup(copied, "a.bin").unwrap()),
        Some(&vec![0xa1; 512][..])
    );
    let copied_sub = home.lookup(copied, "sub").unwrap();
    assert_eq!(
        home.file(home.lookup(copied_sub, "b.bin").unwrap()),
        Some(&vec![0xb2; 640][..])
    );

    let image = encode(&home);
    let mut decoded = new_home();
    decoded.decode(&image).unwrap();
    assert_eq!(encode(&decoded), image);
    let decoded_copy = decoded.lookup(ROOT, "copy with holes").unwrap();
    assert_eq!(
        tree_snapshot(&decoded, decoded_copy),
        tree_snapshot(&decoded, source)
    );
}

#[test]
fn copy_rejects_cycles_conflicts_and_invalid_arguments_atomically() {
    let mut home = new_home();
    let a = home.mkdir(ROOT, "A").unwrap();
    let b = home.mkdir(a, "B").unwrap();
    let c = home.mkdir(b, "C").unwrap();
    let file = home.create(c, "file.txt", b"inside the tree").unwrap();
    let before = encode(&home);

    assert_copy_error(&mut home, &before, a, a, "self", Error::Cycle);
    assert_copy_error(&mut home, &before, a, b, "into child", Error::Cycle);
    assert_copy_error(&mut home, &before, a, c, "into grandchild", Error::Cycle);
    assert_copy_error(&mut home, &before, b, c, "subtree self", Error::Cycle);
    assert_copy_error(&mut home, &before, c, c, "empty child", Error::Cycle);
    assert_copy_error(&mut home, &before, ROOT, ROOT, "root copy", Error::Cycle);
    assert_copy_error(&mut home, &before, ROOT, c, "root subtree", Error::Cycle);

    assert_copy_error(&mut home, &before, 999, ROOT, "x", Error::NotFound);
    assert_copy_error(&mut home, &before, a, 999, "x", Error::NotFound);
    assert_copy_error(&mut home, &before, a, file, "x", Error::NotDirectory);
    assert_copy_error(&mut home, &before, file, file, "x", Error::NotDirectory);
    assert_copy_error(&mut home, &before, a, ROOT, "A", Error::NameConflict);

    for invalid in ["", ".", "..", "a/b", "a\\b", "bad\0name"] {
        assert_copy_error(&mut home, &before, file, ROOT, invalid, Error::InvalidName);
    }
    let too_long = "я".repeat((MAX_NAME_BYTES / 2) + 1);
    assert_copy_error(
        &mut home,
        &before,
        file,
        ROOT,
        &too_long,
        Error::NameTooLong,
    );

    // The original tree is still exactly as it was, and a valid copy works.
    assert_eq!(encode(&home), before);
    assert_eq!(home.lookup(ROOT, "A"), Some(a));
    assert_eq!(home.lookup(c, "file.txt"), Some(file));
    let copied = home.copy_to(file, ROOT, "file copy.txt").unwrap();
    assert_eq!(home.file(copied), Some(&b"inside the tree"[..]));
    assert_eq!(home.file(file), Some(&b"inside the tree"[..]));
}

#[test]
fn copy_preflights_slot_and_data_capacity_atomically() {
    // Object capacity: the source subtree has 3 objects, only 2 slots are free.
    let mut home = new_home();
    let source = home.mkdir(ROOT, "src").unwrap();
    let nested = home.mkdir(source, "nested").unwrap();
    home.create(nested, "leaf", b"").unwrap();
    let mut fillers = Vec::new();
    for index in 0..(MAX_OBJECTS - 2 - 4) {
        fillers.push(home.create(ROOT, &format!("filler {index}"), b"").unwrap());
    }
    let source_snapshot = tree_snapshot(&home, source);
    let before = encode(&home);
    assert_copy_error(
        &mut home,
        &before,
        source,
        ROOT,
        "src copy",
        Error::TooManyEntries,
    );
    assert_eq!(tree_snapshot(&home, source), source_snapshot);

    home.remove(fillers[0]).unwrap();
    let copied = home.copy_to(source, ROOT, "src copy").unwrap();
    assert_eq!(tree_snapshot(&home, copied), tree_snapshot(&home, source));

    // Data capacity: source files need 800 bytes, only 100 bytes remain.
    let mut home = new_home();
    let source = home.mkdir(ROOT, "files").unwrap();
    let first = home.create(source, "one.bin", &vec![0x11; 400]).unwrap();
    let second = home.create(source, "two.bin", &vec![0x22; 400]).unwrap();
    let filler_len = MAX_DATA_BYTES - 800 - 100;
    let filler = home
        .create(ROOT, "filler.bin", &vec![0x33; filler_len])
        .unwrap();
    let before = encode(&home);
    assert_copy_error(
        &mut home,
        &before,
        source,
        ROOT,
        "files copy",
        Error::NoSpace,
    );
    assert_eq!(home.file(first), Some(&vec![0x11; 400][..]));
    assert_eq!(home.file(second), Some(&vec![0x22; 400][..]));
    assert_eq!(home.lookup(ROOT, "files copy"), None);

    home.remove(filler).unwrap();
    let copied = home.copy_to(source, ROOT, "files copy").unwrap();
    assert_eq!(tree_snapshot(&home, copied), tree_snapshot(&home, source));
    assert_eq!(
        home.file(home.lookup(copied, "one.bin").unwrap()),
        Some(&vec![0x11; 400][..])
    );
    assert_eq!(
        home.file(home.lookup(copied, "two.bin").unwrap()),
        Some(&vec![0x22; 400][..])
    );
}

#[test]
fn copy_deep_chain_iteratively_and_roundtrips_near_object_limit() {
    let mut home = new_home();
    let mut parent = ROOT;
    let mut source_ids = Vec::new();
    for depth in 0..63 {
        let id = home.mkdir(parent, &format!("d{depth:02}")).unwrap();
        source_ids.push(id);
        parent = id;
    }
    let source = source_ids[0];

    let copied = home.copy_to(source, ROOT, "deep copy").unwrap();
    assert_ne!(copied, source);
    let copied_ids = subtree_ids(&home, copied);
    assert_eq!(copied_ids.len(), 63);
    assert!(copied_ids.iter().all(|id| !source_ids.contains(id)));

    let mut original_cursor = source;
    let mut copied_cursor = copied;
    for depth in 1..63 {
        let name = format!("d{depth:02}");
        let original_child = home.lookup(original_cursor, &name).unwrap();
        let copied_child = home.lookup(copied_cursor, &name).unwrap();
        assert_ne!(original_child, copied_child);
        original_cursor = original_child;
        copied_cursor = copied_child;
    }

    let image = encode(&home);
    let mut decoded = new_home();
    decoded.decode(&image).unwrap();
    assert_eq!(encode(&decoded), image);
    let mut decoded_cursor = decoded.lookup(ROOT, "deep copy").unwrap();
    for depth in 1..63 {
        decoded_cursor = decoded
            .lookup(decoded_cursor, &format!("d{depth:02}"))
            .unwrap();
    }

    let before = encode(&home);
    assert_copy_error(
        &mut home,
        &before,
        source,
        ROOT,
        "another deep copy",
        Error::TooManyEntries,
    );
}
