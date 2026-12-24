use rustos_home_fs::{
    Error, Home, IMAGE_SIZE, MAX_DATA_BYTES, MAX_NAME_BYTES, MAX_OBJECTS, ROOT, ROOT_NAME,
};

#[derive(Clone, Debug)]
struct Node {
    parent: u16,
    name: String,
    dir: bool,
    data: Vec<u8>,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 ^ (self.0 >> 32)
    }

    fn pick(&mut self, len: usize) -> usize {
        (self.next() as usize) % len
    }
}

fn valid_name(name: &str) -> Result<(), Error> {
    let bytes = name.as_bytes();
    if bytes.len() > MAX_NAME_BYTES {
        return Err(Error::NameTooLong);
    }
    if bytes.is_empty() || bytes == b"." || bytes == b".." {
        return Err(Error::InvalidName);
    }
    if bytes
        .iter()
        .any(|&byte| byte == b'/' || byte == b'\\' || byte == 0)
    {
        return Err(Error::InvalidName);
    }
    Ok(())
}

fn active_ids(model: &[Option<Node>]) -> Vec<u16> {
    (0..MAX_OBJECTS)
        .filter(|&id| model[id].is_some())
        .map(|id| id as u16)
        .collect()
}

fn dir_ids(model: &[Option<Node>]) -> Vec<u16> {
    (0..MAX_OBJECTS)
        .filter(|&id| model[id].as_ref().is_some_and(|node| node.dir))
        .map(|id| id as u16)
        .collect()
}

fn data_used(model: &[Option<Node>]) -> usize {
    model
        .iter()
        .flatten()
        .filter(|node| !node.dir)
        .map(|node| node.data.len())
        .sum()
}

fn require_dir(model: &[Option<Node>], id: u16) -> Result<(), Error> {
    match model.get(id as usize).and_then(|slot| slot.as_ref()) {
        Some(node) if node.dir => Ok(()),
        Some(_) => Err(Error::NotDirectory),
        None => Err(Error::NotFound),
    }
}

fn conflict(model: &[Option<Node>], parent: u16, name: &str, skip: Option<u16>) -> bool {
    model.iter().enumerate().skip(1).any(|(id, slot)| {
        slot.as_ref().is_some_and(|node| {
            node.parent == parent && Some(id as u16) != skip && node.name == name
        })
    })
}

fn free_slot(model: &[Option<Node>]) -> Result<usize, Error> {
    (1..MAX_OBJECTS)
        .find(|&id| model[id].is_none())
        .ok_or(Error::TooManyEntries)
}

fn expected_copy(
    model: &[Option<Node>],
    id: u16,
    dest_parent: u16,
    new_name: &str,
) -> Result<(Vec<Option<Node>>, u16), Error> {
    let source = model
        .get(id as usize)
        .and_then(|slot| slot.as_ref())
        .ok_or(Error::NotFound)?;
    require_dir(model, dest_parent)?;
    valid_name(new_name)?;

    if source.dir {
        let mut cursor = dest_parent;
        loop {
            if cursor == id {
                return Err(Error::Cycle);
            }
            if cursor == ROOT {
                break;
            }
            cursor = model
                .get(cursor as usize)
                .and_then(|slot| slot.as_ref())
                .filter(|node| node.dir)
                .ok_or(Error::NotFound)?
                .parent;
        }
    }
    if conflict(model, dest_parent, new_name, None) {
        return Err(Error::NameConflict);
    }

    let mut order = vec![id];
    let mut head = 0usize;
    while head < order.len() {
        let current = order[head];
        head += 1;
        for (index, slot) in model.iter().enumerate().skip(1) {
            if slot.as_ref().is_some_and(|child| child.parent == current) {
                order.push(index as u16);
            }
        }
    }

    let free: Vec<u16> = (1..MAX_OBJECTS)
        .filter(|&index| model[index].is_none())
        .map(|index| index as u16)
        .collect();
    if order.len() > free.len() {
        return Err(Error::TooManyEntries);
    }
    let added: usize = order
        .iter()
        .filter_map(|&source_id| model[source_id as usize].as_ref())
        .filter(|node| !node.dir)
        .map(|node| node.data.len())
        .sum();
    if added > MAX_DATA_BYTES - data_used(model) {
        return Err(Error::NoSpace);
    }

    let mut old_to_new = vec![u16::MAX; MAX_OBJECTS];
    for (position, &source_id) in order.iter().enumerate() {
        old_to_new[source_id as usize] = free[position];
    }

    let mut next = model.to_vec();
    for (position, &source_id) in order.iter().enumerate() {
        let node = model[source_id as usize].as_ref().unwrap();
        let target_id = free[position] as usize;
        let parent = if position == 0 {
            dest_parent
        } else {
            old_to_new[node.parent as usize]
        };
        let name = if position == 0 {
            new_name.to_string()
        } else {
            node.name.clone()
        };
        next[target_id] = Some(Node {
            parent,
            name,
            dir: node.dir,
            data: node.data.clone(),
        });
    }
    Ok((next, free[0]))
}

fn random_name(rng: &mut Rng, model: &[Option<Node>], parent: u16, seq: u64) -> String {
    match rng.pick(14) {
        0 => String::new(),
        1 => ".".to_string(),
        2 => "..".to_string(),
        3 => "bad/name".to_string(),
        4 => "bad\\name".to_string(),
        5 => "nul\0name".to_string(),
        6 => "я".repeat((MAX_NAME_BYTES / 2) + 1),
        7 => model
            .iter()
            .flatten()
            .find(|node| node.parent == parent)
            .map(|node| node.name.clone())
            .unwrap_or_else(|| format!("duplicate {seq}")),
        8 => format!("Отчёт за март {seq}.txt"),
        9 => format!("  spaced {seq}  "),
        10 => format!("Фото 🚀 {seq}"),
        _ => format!("object {seq}"),
    }
}

fn random_parent(rng: &mut Rng, model: &[Option<Node>]) -> u16 {
    let dirs = dir_ids(model);
    let active = active_ids(model);
    match rng.pick(16) {
        0 => 999,
        1 => active[rng.pick(active.len())],
        _ => dirs[rng.pick(dirs.len())],
    }
}

fn random_id(rng: &mut Rng, model: &[Option<Node>]) -> u16 {
    let active = active_ids(model);
    match rng.pick(16) {
        0 => 999,
        1 => rng.pick(MAX_OBJECTS) as u16,
        _ => active[rng.pick(active.len())],
    }
}

fn random_bytes(rng: &mut Rng) -> Vec<u8> {
    let len = match rng.pick(50) {
        0 => MAX_DATA_BYTES + 1,
        1 => 0,
        _ => rng.pick(4096),
    };
    let mut bytes = Vec::with_capacity(len.min(MAX_DATA_BYTES));
    for _ in 0..len {
        bytes.push(rng.next() as u8);
    }
    bytes
}

fn assert_matches(home: &Home, model: &[Option<Node>]) {
    for (id, model_node) in model.iter().enumerate() {
        let id16 = id as u16;
        match (model_node, home.entry(id16)) {
            (None, None) => assert_eq!(home.file(id16), None),
            (Some(node), Some(entry)) => {
                assert_eq!(entry.id, id16);
                assert_eq!(entry.parent, node.parent, "parent of id {id}");
                assert_eq!(entry.name, node.name, "name of id {id}");
                assert_eq!(entry.dir, node.dir, "kind of id {id}");
                if node.dir {
                    assert_eq!(entry.size, 0);
                    assert_eq!(home.file(id16), None);
                } else {
                    assert_eq!(entry.size, node.data.len());
                    assert_eq!(home.file(id16), Some(node.data.as_slice()));
                }
                if id16 != ROOT {
                    assert_eq!(home.lookup(node.parent, &node.name), Some(id16));
                }
            }
            (expected, actual) => panic!("state mismatch at id {id}: {expected:?} vs {actual:?}"),
        }
    }

    for parent in 0..MAX_OBJECTS {
        let parent16 = parent as u16;
        let expected: Vec<u16> = (1..MAX_OBJECTS)
            .filter(|&id| {
                model[id]
                    .as_ref()
                    .is_some_and(|node| node.parent == parent16)
            })
            .map(|id| id as u16)
            .collect();
        let actual: Vec<u16> = home.children(parent16).map(|entry| entry.id).collect();
        assert_eq!(actual, expected, "children of id {parent}");
    }
    assert_eq!(home.children(999).count(), 0);
}

#[test]
fn deterministic_model_stress_and_roundtrips() {
    let mut rng = Rng(0x5eed_cafe_1234_5678);
    let mut home = Box::new(Home::new());
    let mut model: Vec<Option<Node>> = vec![None; MAX_OBJECTS];
    model[ROOT as usize] = Some(Node {
        parent: ROOT,
        name: ROOT_NAME.to_string(),
        dir: true,
        data: Vec::new(),
    });
    let mut successful_copies = 0usize;

    for seq in 0..650u64 {
        match rng.pick(7) {
            0 => {
                let parent = random_parent(&mut rng, &model);
                let name = random_name(&mut rng, &model, parent, seq);
                let expected = (|| {
                    valid_name(&name)?;
                    require_dir(&model, parent)?;
                    if conflict(&model, parent, &name, None) {
                        return Err(Error::NameConflict);
                    }
                    Ok(free_slot(&model)? as u16)
                })();
                let actual = home.mkdir(parent, &name);
                assert_eq!(actual, expected);
                if let Ok(id) = expected {
                    model[id as usize] = Some(Node {
                        parent,
                        name,
                        dir: true,
                        data: Vec::new(),
                    });
                }
            }
            1 => {
                let parent = random_parent(&mut rng, &model);
                let name = random_name(&mut rng, &model, parent, seq);
                let bytes = random_bytes(&mut rng);
                let expected = (|| {
                    valid_name(&name)?;
                    require_dir(&model, parent)?;
                    if conflict(&model, parent, &name, None) {
                        return Err(Error::NameConflict);
                    }
                    let id = free_slot(&model)?;
                    if bytes.len() > MAX_DATA_BYTES - data_used(&model) {
                        return Err(Error::NoSpace);
                    }
                    Ok(id as u16)
                })();
                let actual = home.create(parent, &name, &bytes);
                assert_eq!(actual, expected);
                if let Ok(id) = expected {
                    model[id as usize] = Some(Node {
                        parent,
                        name,
                        dir: false,
                        data: bytes,
                    });
                }
            }
            2 => {
                let id = random_id(&mut rng, &model);
                let bytes = random_bytes(&mut rng);
                let expected = match model.get(id as usize).and_then(|slot| slot.as_ref()) {
                    Some(node) if !node.dir => {
                        let others = data_used(&model) - node.data.len();
                        if bytes.len() > MAX_DATA_BYTES - others {
                            Err(Error::NoSpace)
                        } else {
                            Ok(())
                        }
                    }
                    Some(_) => Err(Error::IsDirectory),
                    None => Err(Error::NotFound),
                };
                let actual = home.write(id, &bytes);
                assert_eq!(actual, expected);
                if expected.is_ok() {
                    model[id as usize].as_mut().unwrap().data = bytes;
                }
            }
            3 => {
                let id = random_id(&mut rng, &model);
                let name = random_name(
                    &mut rng,
                    &model,
                    model
                        .get(id as usize)
                        .and_then(|slot| slot.as_ref())
                        .map_or(ROOT, |node| node.parent),
                    seq,
                );
                let expected = (|| {
                    if id == ROOT {
                        return Err(Error::RootProtected);
                    }
                    let node = model
                        .get(id as usize)
                        .and_then(|slot| slot.as_ref())
                        .ok_or(Error::NotFound)?;
                    valid_name(&name)?;
                    if conflict(&model, node.parent, &name, Some(id)) {
                        return Err(Error::NameConflict);
                    }
                    Ok(())
                })();
                let actual = home.rename(id, &name);
                assert_eq!(actual, expected);
                if expected.is_ok() {
                    model[id as usize].as_mut().unwrap().name = name;
                }
            }
            4 => {
                let id = random_id(&mut rng, &model);
                let expected = (|| {
                    if id == ROOT {
                        return Err(Error::RootProtected);
                    }
                    let node = model
                        .get(id as usize)
                        .and_then(|slot| slot.as_ref())
                        .ok_or(Error::NotFound)?;
                    if node.dir
                        && model
                            .iter()
                            .skip(1)
                            .flatten()
                            .any(|child| child.parent == id)
                    {
                        return Err(Error::DirectoryNotEmpty);
                    }
                    Ok(())
                })();
                let actual = home.remove(id);
                assert_eq!(actual, expected);
                if expected.is_ok() {
                    model[id as usize] = None;
                }
            }
            5 => {
                let id = random_id(&mut rng, &model);
                let parent = random_parent(&mut rng, &model);
                let expected = (|| {
                    if id == ROOT {
                        return Err(Error::RootProtected);
                    }
                    let node = model
                        .get(id as usize)
                        .and_then(|slot| slot.as_ref())
                        .ok_or(Error::NotFound)?;
                    require_dir(&model, parent)?;
                    if node.parent == parent {
                        return Ok(());
                    }
                    let mut ancestor = parent;
                    let mut steps = 0usize;
                    while ancestor != ROOT {
                        if ancestor == id {
                            return Err(Error::Cycle);
                        }
                        steps += 1;
                        if steps > MAX_OBJECTS {
                            return Err(Error::Cycle);
                        }
                        ancestor = model[ancestor as usize].as_ref().unwrap().parent;
                    }
                    if conflict(&model, parent, &node.name, Some(id)) {
                        return Err(Error::NameConflict);
                    }
                    Ok(())
                })();
                let actual = home.move_to(id, parent);
                assert_eq!(actual, expected);
                if expected.is_ok() {
                    model[id as usize].as_mut().unwrap().parent = parent;
                }
            }
            _ => {
                let id = random_id(&mut rng, &model);
                let parent = random_parent(&mut rng, &model);
                let name = random_name(&mut rng, &model, parent, seq);
                let expected = expected_copy(&model, id, parent, &name);
                let actual = home.copy_to(id, parent, &name);
                match expected {
                    Ok((next, new_id)) => {
                        assert_eq!(actual, Ok(new_id));
                        model = next;
                        successful_copies += 1;
                    }
                    Err(error) => assert_eq!(actual, Err(error)),
                }
            }
        }

        assert_matches(&home, &model);

        if seq % 17 == 0 {
            let mut image = vec![0u8; IMAGE_SIZE];
            home.encode(&mut image).unwrap();
            let mut decoded = Box::new(Home::new());
            decoded.decode(&image).unwrap();
            let mut reencoded = vec![0u8; IMAGE_SIZE];
            decoded.encode(&mut reencoded).unwrap();
            assert_eq!(reencoded, image);
            assert_matches(&decoded, &model);
        }
    }
    assert!(
        successful_copies > 0,
        "stress run must exercise successful copy_to calls"
    );
}
