// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Two alternating checkpoints. Flush data before publishing a generation.
//! Sector zero belongs to the RUSTHOME device marker and is never written.
use rustos_console::serial_println;
use rustos_data_disk::DataDisk;
use rustos_gui::workspace::{Home, IMAGE_SIZE};
const SLOT: u64 = 1 + (IMAGE_SIZE / 512) as u64;
const MAGIC: &[u8; 8] = b"TIDEFS01";
pub struct Store {
    disk: DataDisk,
    sequence: u64,
}
fn header(seq: u64) -> [u8; 512] {
    let mut b = [0; 512];
    b[..8].copy_from_slice(MAGIC);
    b[8..16].copy_from_slice(&seq.to_le_bytes());
    b[16..24].copy_from_slice(&(!seq).to_le_bytes());
    b
}
pub fn mount(mut disk: DataDisk, home: &mut Home) -> Option<Store> {
    let mut seq = [0u64; 2];
    let mut empty = true;
    for i in 0..2 {
        let mut b = [0; 512];
        disk.read(1 + i as u64 * SLOT, &mut b).ok()?;
        empty &= b == [0; 512];
        let n = u64::from_le_bytes(b[8..16].try_into().ok()?);
        if b == header(n) && n % 2 == i as u64 {
            seq[i] = n;
        }
    }
    if empty {
        return Some(Store { disk, sequence: 0 });
    }
    let mut data = [0u8; IMAGE_SIZE];
    seq.sort_unstable();
    for &n in seq.iter().rev().filter(|&&n| n > 0) {
        if data
            .chunks_exact_mut(512)
            .enumerate()
            .all(|(i, sector)| disk.read(2 + n % 2 * SLOT + i as u64, sector).is_ok())
            && home.decode(&data).is_ok()
        {
            serial_println!("[home] restored generation {}", n);
            return Some(Store { disk, sequence: n });
        }
    }
    serial_println!("[home] corrupt checkpoints, disk left untouched");
    None
}
impl Store {
    pub fn commit(&mut self, home: &Home) -> bool {
        let Some(n) = self.sequence.checked_add(1) else {
            return false;
        };
        let base = 1 + n % 2 * SLOT;
        let mut data = [0; IMAGE_SIZE];
        if home.encode(&mut data).is_err() {
            return false;
        }
        let d = &mut self.disk;
        if let Err(e) = data
            .chunks_exact(512)
            .enumerate()
            .try_for_each(|(i, sector)| d.write(base + 1 + i as u64, sector))
            .and_then(|_| d.flush())
            .and_then(|_| d.write(base, &header(n)))
            .and_then(|_| d.flush())
        {
            serial_println!("[home] write failed {:?}", e);
            return false;
        }
        self.sequence = n;
        true
    }
}
