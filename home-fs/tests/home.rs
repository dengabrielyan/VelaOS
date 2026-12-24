use rustos_home_fs::{
    Entry, Error, Home, IMAGE_SIZE, MAX_DATA_BYTES, MAX_NAME_BYTES, MAX_OBJECTS, ROOT, ROOT_NAME,
};

static CONST_HOME: Home = Home::new();
const _: () = assert!(IMAGE_SIZE == 65_536);
const _: () = assert!(MAX_OBJECTS > 64);
const _: () = assert!(MAX_DATA_BYTES >= 512);

fn new_home() -> Box<Home> {
    Box::new(Home::new())
}

fn text_of_len_at_least_512() -> Vec<u8> {
    let mut text = String::new();
    let mut line = 0usize;
    while text.len() < 640 {
        text.push_str(&format!(
            "Строка {line:03}: RustOS home file with UTF-8 text and spaces.\n"
        ));
        line += 1;
    }
    assert!(text.len() >= 512);
    text.into_bytes()
}

#[test]
fn empty_home_has_desktop_root_and_contract_constants() {
    let home = new_home();

    assert_eq!(ROOT, 0);
    assert_eq!(ROOT_NAME, "Desktop");
    assert!(core::mem::size_of::<Home>() <= IMAGE_SIZE);

    assert_eq!(
        home.entry(ROOT),
        Some(Entry {
            id: ROOT,
            parent: ROOT,
            name: "Desktop",
            dir: true,
            size: 0,
        })
    );
    assert_eq!(home.children(ROOT).count(), 0);
    assert_eq!(home.lookup(ROOT, "Desktop"), None);
    assert_eq!(home.file(ROOT), None);
    assert_eq!(home.entry(1), None);
    assert_eq!(home.children(1).count(), 0);
    assert_eq!(home.file(1), None);

    let mut home = home;
    assert_eq!(home.rename(ROOT, "Other"), Err(Error::RootProtected));
    assert_eq!(home.remove(ROOT), Err(Error::RootProtected));
    assert_eq!(home.move_to(ROOT, ROOT), Err(Error::RootProtected));
    assert_eq!(home.write(ROOT, b"x"), Err(Error::IsDirectory));
    assert_eq!(home.mkdir(999, "x"), Err(Error::NotFound));
    assert_eq!(home.create(999, "x", b"x"), Err(Error::NotFound));
    assert_eq!(home.write(999, b"x"), Err(Error::NotFound));
    assert_eq!(home.rename(999, "x"), Err(Error::NotFound));
    assert_eq!(home.remove(999), Err(Error::NotFound));
    assert_eq!(home.move_to(999, ROOT), Err(Error::NotFound));
    assert_eq!(CONST_HOME.entry(ROOT).unwrap().name, "Desktop");
    assert_eq!(CONST_HOME.children(ROOT).count(), 0);
}

#[test]
fn utf8_names_spaces_conflicts_and_name_validation() {
    let mut home = new_home();

    let docs = home.mkdir(ROOT, "Мои документы").unwrap();
    let project = home.mkdir(ROOT, "  Project Files  ").unwrap();
    let photo = home.mkdir(docs, "Фото 🚀").unwrap();
    let report_text = text_of_len_at_least_512();
    let report = home
        .create(docs, "Отчёт за март.txt", &report_text)
        .unwrap();
    let nested_report = home
        .create(
            project,
            "Отчёт за март.txt",
            "same name in another directory is allowed".as_bytes(),
        )
        .unwrap();
    let exact_96 = "я".repeat(48);
    assert_eq!(exact_96.len(), MAX_NAME_BYTES);
    let exact = home.mkdir(ROOT, &exact_96).unwrap();

    assert_eq!(home.entry(docs).unwrap().name, "Мои документы");
    assert_eq!(home.entry(project).unwrap().name, "  Project Files  ");
    assert_eq!(home.entry(photo).unwrap().name, "Фото 🚀");
    assert_eq!(home.entry(report).unwrap().name, "Отчёт за март.txt");
    assert_eq!(home.entry(report).unwrap().size, report_text.len());
    assert_eq!(home.entry(report).unwrap().parent, docs);
    assert!(!home.entry(report).unwrap().dir);
    assert_eq!(home.entry(exact).unwrap().name, exact_96);
    assert_eq!(home.file(report), Some(report_text.as_slice()));
    assert_eq!(home.lookup(docs, "Отчёт за март.txt"), Some(report));
    assert_eq!(
        home.lookup(project, "Отчёт за март.txt"),
        Some(nested_report)
    );
    assert_eq!(home.lookup(ROOT, "мои документы"), None);
    assert_eq!(home.lookup(ROOT, "Мои документы"), Some(docs));
    assert_eq!(home.lookup(ROOT, "  Project Files  "), Some(project));
    assert_eq!(home.lookup(project, "  Project Files  "), None);
    assert_eq!(home.lookup(docs, "Фото 🚀"), Some(photo));

    let root_names: Vec<_> = home.children(ROOT).map(|entry| entry.name).collect();
    assert_eq!(
        root_names,
        vec!["Мои документы", "  Project Files  ", exact_96.as_str()]
    );
    let docs_names: Vec<_> = home.children(docs).map(|entry| entry.name).collect();
    assert_eq!(docs_names, vec!["Фото 🚀", "Отчёт за март.txt"]);
    assert_eq!(home.children(report).count(), 0);
    assert_eq!(home.children(999).count(), 0);

    assert_eq!(
        home.mkdir(docs, "Отчёт за март.txt"),
        Err(Error::NameConflict)
    );
    assert_eq!(
        home.create(docs, "Отчёт за март.txt", b"x"),
        Err(Error::NameConflict)
    );
    assert_eq!(home.create(docs, "Фото 🚀", b"x"), Err(Error::NameConflict));

    for invalid in ["", ".", "..", "a/b", "a\\b", "bad\0name"] {
        assert_eq!(
            home.mkdir(ROOT, invalid),
            Err(Error::InvalidName),
            "{invalid:?}"
        );
        assert_eq!(
            home.create(ROOT, invalid, b"x"),
            Err(Error::InvalidName),
            "{invalid:?}"
        );
        assert_eq!(
            home.rename(report, invalid),
            Err(Error::InvalidName),
            "{invalid:?}"
        );
    }
    let too_long_ascii = "a".repeat(MAX_NAME_BYTES + 1);
    let too_long_utf8 = "🚀".repeat(25);
    assert!(too_long_utf8.len() > MAX_NAME_BYTES);
    for long in [too_long_ascii.as_str(), too_long_utf8.as_str()] {
        assert_eq!(home.mkdir(ROOT, long), Err(Error::NameTooLong));
        assert_eq!(home.create(ROOT, long, b"x"), Err(Error::NameTooLong));
        assert_eq!(home.rename(report, long), Err(Error::NameTooLong));
    }

    assert_eq!(home.rename(report, "Фото 🚀"), Err(Error::NameConflict));
    assert_eq!(home.lookup(docs, "Отчёт за март.txt"), Some(report));
    assert_eq!(home.rename(report, "Итоги года.txt"), Ok(()));
    assert_eq!(home.lookup(docs, "Отчёт за март.txt"), None);
    assert_eq!(home.lookup(docs, "Итоги года.txt"), Some(report));
    assert_eq!(home.entry(report).unwrap().name, "Итоги года.txt");
    assert_eq!(home.file(report), Some(report_text.as_slice()));
    assert_eq!(home.rename(999, "x"), Err(Error::NotFound));
}

#[test]
fn file_write_resize_slot_reuse_and_512_byte_text() {
    let mut home = new_home();
    let text = text_of_len_at_least_512();
    assert!(text.len() >= 512);
    let pattern_a: Vec<u8> = (0..700).map(|i| (i % 251) as u8).collect();
    let pattern_b: Vec<u8> = (0..900).map(|i| (255 - i % 251) as u8).collect();

    let a = home.create(ROOT, "a.txt", &text).unwrap();
    let b = home.create(ROOT, "b.bin", &pattern_a).unwrap();
    let empty = home.create(ROOT, "empty.txt", b"").unwrap();

    assert_eq!(home.file(a), Some(text.as_slice()));
    assert_eq!(home.file(b), Some(pattern_a.as_slice()));
    assert_eq!(home.file(empty), Some(&[][..]));
    assert_eq!(home.entry(a).unwrap().size, text.len());
    assert_eq!(home.entry(empty).unwrap().size, 0);

    home.write(a, &pattern_b).unwrap();
    assert_eq!(home.file(a), Some(pattern_b.as_slice()));
    assert_eq!(home.file(b), Some(pattern_a.as_slice()));
    assert_eq!(home.file(empty), Some(&[][..]));

    home.write(b, b"short").unwrap();
    assert_eq!(home.file(a), Some(pattern_b.as_slice()));
    assert_eq!(home.file(b), Some(&b"short"[..]));
    assert_eq!(home.file(empty), Some(&[][..]));

    home.write(empty, &text).unwrap();
    assert_eq!(home.file(empty), Some(text.as_slice()));
    assert_eq!(home.file(a), Some(pattern_b.as_slice()));
    assert_eq!(home.file(b), Some(&b"short"[..]));

    home.remove(a).unwrap();
    let c = home
        .create(ROOT, "c.txt", &text_of_len_at_least_512())
        .unwrap();
    assert_eq!(c, a, "the freed slot is reused");
    let c_bytes = home.file(c).unwrap().to_vec();
    assert!(c_bytes.len() >= 512);
    assert_eq!(home.file(b), Some(&b"short"[..]));
    assert_eq!(home.file(empty), Some(text.as_slice()));
    assert_eq!(home.file(c), Some(c_bytes.as_slice()));

    let write_pattern: Vec<u8> = (0..1300).map(|i| (i % 239) as u8).collect();
    home.write(c, &write_pattern).unwrap();
    assert_eq!(home.file(c), Some(write_pattern.as_slice()));
    assert_eq!(home.file(b), Some(&b"short"[..]));
    assert_eq!(home.file(empty), Some(text.as_slice()));

    home.write(empty, b"").unwrap();
    assert_eq!(home.file(empty), Some(&[][..]));
    assert_eq!(home.entry(empty).unwrap().size, 0);
    assert_eq!(home.entry(a).unwrap().name, "c.txt");
    assert_eq!(home.file(a), Some(write_pattern.as_slice()));
}

#[test]
fn no_space_errors_are_atomic() {
    let mut home = new_home();
    let first = home.create(ROOT, "first", b"keep").unwrap();
    let before = home.file(first).unwrap().to_vec();

    let too_large = vec![0x55; MAX_DATA_BYTES + 1];
    assert_eq!(
        home.create(ROOT, "too-big", &too_large),
        Err(Error::NoSpace)
    );
    assert_eq!(home.lookup(ROOT, "too-big"), None);
    assert_eq!(home.file(first), Some(before.as_slice()));

    let exact_remaining = MAX_DATA_BYTES - before.len();
    let filling = vec![0x2a; exact_remaining];
    let second = home.create(ROOT, "fills-rest", &filling).unwrap();
    assert_eq!(home.file(second), Some(filling.as_slice()));
    assert_eq!(home.create(ROOT, "one-more", b"x"), Err(Error::NoSpace));
    assert_eq!(home.lookup(ROOT, "one-more"), None);

    let grow = vec![0x33; before.len() + 1];
    assert_eq!(home.write(first, &grow), Err(Error::NoSpace));
    assert_eq!(home.file(first), Some(before.as_slice()));

    let same_size = vec![0x77; before.len()];
    home.write(first, &same_size).unwrap();
    assert_eq!(home.file(first), Some(same_size.as_slice()));

    let dir = home.mkdir(ROOT, "dir").unwrap();
    assert_eq!(home.write(dir, b"x"), Err(Error::IsDirectory));
    assert_eq!(home.remove(ROOT), Err(Error::RootProtected));
}

#[test]
fn remove_rules_and_missing_objects() {
    let mut home = new_home();
    let dir = home.mkdir(ROOT, "folder").unwrap();
    let child_dir = home.mkdir(dir, "child").unwrap();
    let file = home.create(child_dir, "note.txt", b"hello").unwrap();

    assert_eq!(home.remove(dir), Err(Error::DirectoryNotEmpty));
    assert!(home.entry(dir).is_some());
    assert!(home.entry(child_dir).is_some());
    assert_eq!(home.remove(child_dir), Err(Error::DirectoryNotEmpty));
    assert_eq!(home.remove(file), Ok(()));
    assert_eq!(home.file(file), None);
    assert_eq!(home.entry(file), None);
    assert_eq!(home.remove(file), Err(Error::NotFound));
    assert_eq!(home.remove(child_dir), Ok(()));
    assert_eq!(home.entry(child_dir), None);
    assert_eq!(home.remove(dir), Ok(()));
    assert_eq!(home.entry(dir), None);

    let replacement = home.create(ROOT, "replacement", b"new").unwrap();
    assert_eq!(
        replacement, dir,
        "lowest free slot is reused deterministically"
    );
    assert_eq!(home.children(ROOT).count(), 1);
}

#[test]
fn move_rename_cycles_and_destination_conflicts() {
    let mut home = new_home();
    let a = home.mkdir(ROOT, "A").unwrap();
    let b = home.mkdir(ROOT, "B").unwrap();
    let child = home.mkdir(a, "Child").unwrap();
    let grandchild = home.mkdir(child, "Grandchild").unwrap();
    let a_file = home.create(a, "same.txt", b"A contents").unwrap();
    let b_file = home.create(b, "same.txt", b"B contents").unwrap();

    assert_eq!(home.move_to(a, a), Err(Error::Cycle));
    assert_eq!(home.move_to(a, child), Err(Error::Cycle));
    assert_eq!(home.move_to(child, grandchild), Err(Error::Cycle));
    assert_eq!(home.move_to(a_file, a_file), Err(Error::NotDirectory));
    assert_eq!(home.move_to(a_file, b), Err(Error::NameConflict));
    assert_eq!(home.entry(a_file).unwrap().parent, a);
    assert_eq!(home.file(a_file), Some(&b"A contents"[..]));
    assert_eq!(home.file(b_file), Some(&b"B contents"[..]));

    assert_eq!(home.move_to(b, b_file), Err(Error::NotDirectory));
    assert_eq!(home.move_to(a, 999), Err(Error::NotFound));
    assert_eq!(home.move_to(999, b), Err(Error::NotFound));
    assert_eq!(home.move_to(ROOT, b), Err(Error::RootProtected));
    assert_eq!(home.move_to(a, a), Err(Error::Cycle));

    assert_eq!(home.rename(a_file, "unique.txt"), Ok(()));
    assert_eq!(home.move_to(a_file, b), Ok(()));
    assert_eq!(home.entry(a_file).unwrap().parent, b);
    assert_eq!(home.lookup(a, "unique.txt"), None);
    assert_eq!(home.lookup(b, "unique.txt"), Some(a_file));
    assert_eq!(home.lookup(b, "same.txt"), Some(b_file));
    assert_eq!(home.file(a_file), Some(&b"A contents"[..]));
    assert_eq!(
        home.move_to(a_file, b),
        Ok(()),
        "moving to the same parent is a no-op"
    );

    home.remove(b_file).unwrap();
    assert_eq!(home.move_to(a_file, a), Ok(()));
    assert_eq!(home.lookup(a, "unique.txt"), Some(a_file));
    assert_eq!(home.move_to(child, b), Ok(()));
    assert_eq!(home.lookup(b, "Child"), Some(child));
    assert_eq!(home.entry(grandchild).unwrap().parent, child);

    home.rename(child, "Moved Child").unwrap();
    let names: Vec<_> = home
        .children(b)
        .filter(|entry| entry.dir)
        .map(|entry| entry.name)
        .collect();
    assert_eq!(names, vec!["Moved Child"]);
}

#[test]
fn supports_more_than_64_objects_and_enforces_slot_limit() {
    let mut home = new_home();
    let mut ids = Vec::new();

    for index in 0..(MAX_OBJECTS - 1) {
        let name = format!("object {index:03}");
        let id = if index % 5 == 0 {
            home.mkdir(ROOT, &name).unwrap()
        } else {
            home.create(ROOT, &name, b"").unwrap()
        };
        ids.push(id);
    }

    assert!(ids.len() > 64);
    assert_eq!(ids.len(), MAX_OBJECTS - 1);
    assert_eq!(home.children(ROOT).count(), MAX_OBJECTS - 1);
    assert_eq!(home.mkdir(ROOT, "one-too-many"), Err(Error::TooManyEntries));
    assert_eq!(
        home.create(ROOT, "one-too-many", b"x"),
        Err(Error::TooManyEntries)
    );

    let victim = ids
        .iter()
        .copied()
        .find(|&id| !home.entry(id).unwrap().dir)
        .unwrap();
    home.remove(victim).unwrap();
    let reused = home.mkdir(ROOT, "reused").unwrap();
    assert_eq!(reused, victim);
    assert_eq!(home.children(ROOT).count(), MAX_OBJECTS - 1);
    assert_eq!(
        home.create(ROOT, "still-full", b""),
        Err(Error::TooManyEntries)
    );
}

#[test]
fn full_data_capacity_can_be_reached_and_reused() {
    let mut home = new_home();
    let chunk = 6 * 1024;
    assert_eq!(MAX_DATA_BYTES / chunk, 8);
    let mut ids = Vec::new();

    for index in 0..8 {
        let bytes: Vec<u8> = (0..chunk)
            .map(|offset| ((index * 37 + offset * 13) % 251) as u8)
            .collect();
        let id = home
            .create(ROOT, &format!("part-{index}.bin"), &bytes)
            .unwrap();
        assert_eq!(home.file(id).unwrap(), bytes.as_slice());
        ids.push(id);
    }

    assert_eq!(home.create(ROOT, "overflow", b"x"), Err(Error::NoSpace));
    let first_before = home.file(ids[0]).unwrap().to_vec();
    let mut one_more = first_before.clone();
    one_more.push(0xff);
    assert_eq!(home.write(ids[0], &one_more), Err(Error::NoSpace));
    assert_eq!(home.file(ids[0]), Some(first_before.as_slice()));

    let replacement: Vec<u8> = first_before.iter().map(|byte| byte ^ 0x5a).collect();
    home.write(ids[0], &replacement).unwrap();
    assert_eq!(home.file(ids[0]), Some(replacement.as_slice()));

    home.remove(ids[3]).unwrap();
    let reused = home.create(ROOT, "reused.bin", &vec![0x44; chunk]).unwrap();
    assert_eq!(reused, ids[3]);
    assert_eq!(home.file(reused), Some(&vec![0x44; chunk][..]));
    let empty = home.create(ROOT, "zero-byte file", b"").unwrap();
    assert_eq!(home.file(empty), Some(&[][..]));
}
