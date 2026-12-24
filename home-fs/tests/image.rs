use rustos_home_fs::{Error, Home, IMAGE_SIZE, MAX_DATA_BYTES, MAX_NAME_BYTES, MAX_OBJECTS, ROOT};

const HEADER_SIZE: usize = 16;
const RECORD_HEADER_SIZE: usize = 8;
const BODY_LIMIT: usize = IMAGE_SIZE - 4;

fn new_home() -> Box<Home> {
    Box::new(Home::new())
}

fn encode(home: &Home) -> Vec<u8> {
    let mut image = vec![0u8; IMAGE_SIZE];
    home.encode(&mut image).unwrap();
    image
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn fix_checksum(image: &mut [u8]) {
    let checksum = crc32(&image[..BODY_LIMIT]);
    image[BODY_LIMIT..].copy_from_slice(&checksum.to_le_bytes());
}

fn u16_at(image: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([image[at], image[at + 1]])
}

fn u32_at(image: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([image[at], image[at + 1], image[at + 2], image[at + 3]])
}

fn put_u16(image: &mut [u8], at: usize, value: u16) {
    image[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

#[derive(Clone, Debug)]
struct Record {
    id: usize,
    start: usize,
    kind: u8,
    name_len: usize,
    name_at: usize,
}

fn records(image: &[u8]) -> (Vec<Record>, usize) {
    let count = u16_at(image, 10) as usize;
    let mut at = HEADER_SIZE;
    let mut result = Vec::new();
    for id in 0..count {
        let kind = image[at + 2];
        let name_len = image[at + 3] as usize;
        let name_at = at + RECORD_HEADER_SIZE;
        result.push(Record {
            id,
            start: at,
            kind,
            name_len,
            name_at,
        });
        at = name_at + name_len;
    }
    (result, at)
}

fn assert_rejected(victim: &mut Home, victim_before: &[u8], image: &[u8], expected: Error) {
    assert_eq!(victim.decode(image), Err(expected));
    assert_eq!(
        encode(victim),
        victim_before,
        "a rejected decode must not mutate the destination"
    );
}

fn rich_source() -> Box<Home> {
    let mut home = new_home();
    let work = home.mkdir(ROOT, "Работа").unwrap();
    let photos = home.mkdir(ROOT, "Фото 🚀").unwrap();
    let year = home.mkdir(work, "2026").unwrap();
    let plan_text: Vec<u8> = b"Plan line with spaces and UTF-8: \xd0\xbf\xd0\xbb\xd0\xb0\xd0\xbd\n"
        .iter()
        .copied()
        .cycle()
        .take(701)
        .collect();
    home.create(work, "план на год.txt", &plan_text).unwrap();
    home.create(year, "empty", b"").unwrap();
    let photo_bytes: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
    home.create(photos, "кадр 01.bin", &photo_bytes).unwrap();
    home
}

#[test]
fn encode_decode_roundtrip_and_exact_buffer_lengths() {
    let source = rich_source();
    let mut image = vec![0u8; IMAGE_SIZE];
    source.encode(&mut image).unwrap();
    assert_eq!(u32_at(&image, BODY_LIMIT), crc32(&image[..BODY_LIMIT]));

    for bad_len in [0usize, 1, IMAGE_SIZE - 1, IMAGE_SIZE + 1] {
        let mut short_or_long = vec![0xa5u8; bad_len];
        let snapshot = short_or_long.clone();
        assert_eq!(
            source.encode(&mut short_or_long),
            Err(Error::InvalidLength {
                expected: IMAGE_SIZE,
                actual: bad_len,
            })
        );
        assert_eq!(short_or_long, snapshot);
    }

    let mut decoded = new_home();
    decoded.decode(&image).unwrap();
    assert_eq!(encode(&decoded), image);
    assert_eq!(decoded.entry(ROOT).unwrap().name, "Desktop");
    assert_eq!(decoded.children(ROOT).count(), 2);
    let work = decoded.lookup(ROOT, "Работа").unwrap();
    let photos = decoded.lookup(ROOT, "Фото 🚀").unwrap();
    let year = decoded.lookup(work, "2026").unwrap();
    let plan = decoded.lookup(work, "план на год.txt").unwrap();
    let empty = decoded.lookup(year, "empty").unwrap();
    let photo = decoded.lookup(photos, "кадр 01.bin").unwrap();
    assert!(decoded.file(plan).unwrap().len() >= 512);
    assert_eq!(decoded.file(plan), source.file(plan));
    assert_eq!(decoded.file(empty), Some(&[][..]));
    assert_eq!(decoded.file(photo), source.file(photo));
    assert_eq!(decoded.entry(plan).unwrap().size, 701);
    assert_eq!(decoded.entry(year).unwrap().parent, work);

    let mut populated_destination = new_home();
    populated_destination
        .create(ROOT, "old file.txt", b"old contents")
        .unwrap();
    populated_destination.mkdir(ROOT, "old dir").unwrap();
    populated_destination.decode(&image).unwrap();
    assert_eq!(populated_destination.lookup(ROOT, "old file.txt"), None);
    assert_eq!(populated_destination.lookup(ROOT, "old dir"), None);
    assert_eq!(encode(&populated_destination), image);

    let before = encode(&decoded);
    for bad_len in [IMAGE_SIZE - 1, IMAGE_SIZE + 1] {
        let bad_input = vec![0u8; bad_len];
        assert_eq!(
            decoded.decode(&bad_input),
            Err(Error::InvalidLength {
                expected: IMAGE_SIZE,
                actual: bad_len,
            })
        );
        assert_eq!(encode(&decoded), before);
    }
}

#[test]
fn maximum_object_and_data_image_roundtrips() {
    let mut home = new_home();
    let mut ids = Vec::new();
    let mut last_bytes = Vec::new();

    for index in 0..(MAX_OBJECTS - 1) {
        let name = format!("{index:03}{}", "x".repeat(MAX_NAME_BYTES - 3));
        assert_eq!(name.len(), MAX_NAME_BYTES);
        let bytes = if index == MAX_OBJECTS - 2 {
            last_bytes = (0..MAX_DATA_BYTES)
                .map(|offset| ((offset * 17 + index) % 251) as u8)
                .collect();
            last_bytes.as_slice()
        } else {
            &[][..]
        };
        ids.push(home.create(ROOT, &name, bytes).unwrap());
    }
    assert_eq!(ids.len(), MAX_OBJECTS - 1);
    assert_eq!(home.children(ROOT).count(), MAX_OBJECTS - 1);
    assert_eq!(home.file(*ids.last().unwrap()), Some(last_bytes.as_slice()));

    let image = encode(&home);
    let mut decoded = new_home();
    decoded.decode(&image).unwrap();
    assert_eq!(encode(&decoded), image);
    assert_eq!(decoded.children(ROOT).count(), MAX_OBJECTS - 1);
    assert_eq!(
        decoded.file(*ids.last().unwrap()),
        Some(last_bytes.as_slice())
    );
    assert_eq!(
        decoded.entry(*ids.first().unwrap()).unwrap().name.len(),
        MAX_NAME_BYTES
    );
}

#[test]
fn transactional_decode_rejects_checksum_header_and_tree_corruption() {
    let source = rich_source();
    let source_image = encode(&source);
    let (source_records, source_data_at) = records(&source_image);
    let source_data_len = u32_at(&source_image, 12) as usize;
    let padding_at = source_data_at + source_data_len;
    assert!(padding_at < BODY_LIMIT);

    let mut victim = new_home();
    victim.mkdir(ROOT, "keep").unwrap();
    let keep = victim.create(ROOT, "keep.txt", &vec![b'k'; 640]).unwrap();
    assert!(victim.file(keep).unwrap().len() >= 512);
    let victim_before = encode(&victim);

    // Raw checksum failures.
    let mut corrupt = source_image.clone();
    corrupt[source_data_at] ^= 0x01;
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::ChecksumMismatch,
    );

    let mut corrupt = source_image.clone();
    corrupt[padding_at] = 1;
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::ChecksumMismatch,
    );

    let mut corrupt = source_image.clone();
    corrupt[BODY_LIMIT] ^= 0x80;
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::ChecksumMismatch,
    );

    // Magic and version are diagnosed before the checksum.
    let mut corrupt = source_image.clone();
    corrupt[0] = b'X';
    assert_rejected(&mut victim, &victim_before, &corrupt, Error::BadMagic);

    let mut corrupt = source_image.clone();
    put_u16(&mut corrupt, 8, 99);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::UnsupportedVersion(99),
    );

    // Header corruption with a freshly recomputed valid checksum.
    let mut corrupt = source_image.clone();
    put_u16(&mut corrupt, 10, 0);
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("slot count is out of range"),
    );

    let mut corrupt = source_image.clone();
    put_u16(&mut corrupt, 10, (MAX_OBJECTS + 1) as u16);
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("slot count is out of range"),
    );

    let mut corrupt = source_image.clone();
    let old_data_len = u32_at(&corrupt, 12);
    corrupt[12..16].copy_from_slice(&(old_data_len + 1).to_le_bytes());
    fix_checksum(&mut corrupt);
    assert!(matches!(
        victim.decode(&corrupt),
        Err(Error::CorruptImage(_))
    ));
    assert_eq!(encode(&victim), victim_before);

    let mut corrupt = source_image.clone();
    corrupt[padding_at] = 7;
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("non-zero image padding"),
    );

    // Root record invariants.
    let root = &source_records[0];
    let mut corrupt = source_image.clone();
    put_u16(&mut corrupt, root.start, 1);
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("invalid root directory"),
    );

    let mut corrupt = source_image.clone();
    corrupt[root.name_at] = b'X';
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("invalid root directory"),
    );

    // Child corruption: bad parent, bad kind, invalid UTF-8 and forbidden name.
    let child = source_records.iter().find(|record| record.id == 1).unwrap();
    let mut corrupt = source_image.clone();
    put_u16(&mut corrupt, child.start, 999);
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("invalid parent reference"),
    );

    let mut corrupt = source_image.clone();
    corrupt[child.start + 2] = 9;
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("unknown slot kind"),
    );

    let mut corrupt = source_image.clone();
    corrupt[child.name_at] = 0xff;
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("name is not valid UTF-8"),
    );

    let mut corrupt = source_image.clone();
    corrupt[child.name_at..child.name_at + child.name_len].fill(b'a');
    corrupt[child.name_at] = b'/';
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("invalid name"),
    );

    // A directory record cannot carry a file data length.
    let mut corrupt = source_image.clone();
    corrupt[child.start + 4..child.start + 8].copy_from_slice(&1u32.to_le_bytes());
    fix_checksum(&mut corrupt);
    assert_rejected(
        &mut victim,
        &victim_before,
        &corrupt,
        Error::CorruptImage("directory has file data"),
    );

    // Duplicate siblings.
    let mut duplicate = new_home();
    duplicate.create(ROOT, "a", b"1").unwrap();
    duplicate.create(ROOT, "b", b"2").unwrap();
    let mut duplicate_image = encode(&duplicate);
    let (dup_records, _) = records(&duplicate_image);
    let second = &dup_records[2];
    assert_eq!(second.name_len, 1);
    duplicate_image[second.name_at] = b'a';
    fix_checksum(&mut duplicate_image);
    assert_rejected(
        &mut victim,
        &victim_before,
        &duplicate_image,
        Error::CorruptImage("duplicate sibling name"),
    );

    // Parent cycle with every other field and checksum valid.
    let mut cycle = new_home();
    let a = cycle.mkdir(ROOT, "a").unwrap();
    let b = cycle.mkdir(a, "b").unwrap();
    assert_eq!((a, b), (1, 2));
    let mut cycle_image = encode(&cycle);
    let (cycle_records, _) = records(&cycle_image);
    put_u16(&mut cycle_image, cycle_records[a as usize].start, b);
    fix_checksum(&mut cycle_image);
    assert_rejected(
        &mut victim,
        &victim_before,
        &cycle_image,
        Error::CorruptImage("parent cycle"),
    );

    // A free slot must be empty in all fields.
    let mut with_hole = new_home();
    with_hole.mkdir(ROOT, "one").unwrap();
    let hole = with_hole.mkdir(ROOT, "two").unwrap();
    with_hole.mkdir(ROOT, "three").unwrap();
    with_hole.remove(hole).unwrap();
    let mut hole_image = encode(&with_hole);
    let (hole_records, _) = records(&hole_image);
    let hole_record = &hole_records[hole as usize];
    assert_eq!(hole_record.kind, 0);
    put_u16(&mut hole_image, hole_record.start, 1);
    fix_checksum(&mut hole_image);
    assert_rejected(
        &mut victim,
        &victim_before,
        &hole_image,
        Error::CorruptImage("invalid free slot"),
    );

    // Sanity check that the untouched image still decodes into the victim.
    victim.decode(&source_image).unwrap();
    assert_eq!(encode(&victim), source_image);
}
