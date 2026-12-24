//! QEMU `fw_cfg` file-directory parsing.
//!
//! `vm/capture.sh` passes the capture configuration as a QEMU `fw_cfg` file
//! named `opt/rustos/capture`. The kernel adapter reads the directory through
//! I/O ports 0x510/0x511 and hands the raw bytes to this module, which is
//! pure and host-testable. Non-QEMU machines simply have no such file.

/// Selector of the `fw_cfg` file directory.
pub const FW_CFG_FILE_DIR: u16 = 0x0019;
/// Length of a file name inside a directory entry.
pub const FW_CFG_FILE_NAME_LEN: usize = 56;
/// Size of one directory entry (4 + 2 + 2 + 56).
pub const FW_CFG_FILE_ENTRY_LEN: usize = 64;
/// Upper bound on entries we are willing to walk (guards against garbage I/O).
pub const FW_CFG_MAX_FILES: u32 = 256;

/// One entry of the fw_cfg file directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FwCfgFile {
    /// File size in bytes (big-endian on the wire).
    pub size: u32,
    /// fw_cfg selector that reads this file's data.
    pub select: u16,
    /// NUL-padded ASCII name.
    pub name: [u8; FW_CFG_FILE_NAME_LEN],
}

impl FwCfgFile {
    /// Decode one 64-byte big-endian directory entry.
    pub fn from_entry(entry: &[u8]) -> Result<Self, FwCfgError> {
        if entry.len() < FW_CFG_FILE_ENTRY_LEN {
            return Err(FwCfgError::Truncated);
        }
        let size = u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]);
        let select = u16::from_be_bytes([entry[4], entry[5]]);
        let mut name = [0u8; FW_CFG_FILE_NAME_LEN];
        name.copy_from_slice(&entry[8..64]);
        Ok(FwCfgFile { size, select, name })
    }

    /// Whether the NUL-terminated entry name equals `name` exactly.
    pub fn matches_name(&self, name: &str) -> bool {
        let wanted = name.as_bytes();
        !wanted.is_empty() && wanted.len() < FW_CFG_FILE_NAME_LEN && self.name_bytes() == wanted
    }

    /// Name bytes up to the first NUL.
    pub fn name_bytes(&self) -> &[u8] {
        let len = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(FW_CFG_FILE_NAME_LEN);
        &self.name[..len]
    }
}

/// Error while decoding the file directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FwCfgError {
    /// Directory shorter than its declared count requires.
    Truncated,
    /// Declared file count is implausible (non-QEMU hardware returns garbage).
    ImplausibleCount,
}

/// Decode up to `out.len()` directory entries from raw big-endian directory
/// bytes (`__be32 count`, then `count` 64-byte entries). Returns the number of
/// entries stored and the total declared count.
pub fn parse_file_dir(dir: &[u8], out: &mut [FwCfgFile]) -> Result<(usize, u32), FwCfgError> {
    if dir.len() < 4 {
        return Err(FwCfgError::Truncated);
    }
    let count = u32::from_be_bytes([dir[0], dir[1], dir[2], dir[3]]);
    if count > FW_CFG_MAX_FILES {
        return Err(FwCfgError::ImplausibleCount);
    }
    let needed = 4usize + count as usize * FW_CFG_FILE_ENTRY_LEN;
    if dir.len() < needed {
        return Err(FwCfgError::Truncated);
    }
    let stored = (count as usize).min(out.len());
    for (i, slot) in out.iter_mut().take(stored).enumerate() {
        let base = 4 + i * FW_CFG_FILE_ENTRY_LEN;
        let entry = &dir[base..base + FW_CFG_FILE_ENTRY_LEN];
        *slot = FwCfgFile::from_entry(entry)?;
    }
    Ok((stored, count))
}

/// Find a named file in raw directory bytes; returns `(selector, size)`.
pub fn find_file(dir: &[u8], name: &str) -> Result<Option<(u16, u32)>, FwCfgError> {
    if dir.len() < 4 {
        return Err(FwCfgError::Truncated);
    }
    let count = u32::from_be_bytes([dir[0], dir[1], dir[2], dir[3]]);
    if count > FW_CFG_MAX_FILES {
        return Err(FwCfgError::ImplausibleCount);
    }
    let needed = 4usize + count as usize * FW_CFG_FILE_ENTRY_LEN;
    if dir.len() < needed {
        return Err(FwCfgError::Truncated);
    }
    let wanted = name.as_bytes();
    if wanted.is_empty() || wanted.len() >= FW_CFG_FILE_NAME_LEN {
        return Ok(None);
    }
    for i in 0..count as usize {
        let base = 4 + i * FW_CFG_FILE_ENTRY_LEN;
        let entry = &dir[base..base + FW_CFG_FILE_ENTRY_LEN];
        let parsed = FwCfgFile::from_entry(entry)?;
        if parsed.matches_name(name) {
            return Ok(Some((parsed.select, parsed.size)));
        }
    }
    Ok(None)
}

/// Build a synthetic directory for tests and tools.
#[cfg(test)]
fn build_dir(entries: &[(&str, u16, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (name, select, data) in entries {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&select.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        let mut name_buf = [0u8; 56];
        name_buf[..name.len()].copy_from_slice(name.as_bytes());
        out.extend_from_slice(&name_buf);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_named_files_and_skips_others() {
        let dir = build_dir(&[
            ("etc/boot-menu-wait", 0x20, b"5"),
            ("opt/rustos/capture", 0x21, b"audio=virtual,video=virtual,selftest=1"),
            ("opt/other", 0x22, b"zzz"),
        ]);
        assert_eq!(
            find_file(&dir, "opt/rustos/capture").unwrap(),
            Some((0x21, 38))
        );
        assert_eq!(find_file(&dir, "opt/other").unwrap(), Some((0x22, 3)));
        assert_eq!(find_file(&dir, "opt/missing").unwrap(), None);
        assert_eq!(find_file(&dir, "opt/rustos/captur").unwrap(), None);
        let mut entries = [FwCfgFile {
            size: 0,
            select: 0,
            name: [0; 56],
        }; 4];
        let (stored, total) = parse_file_dir(&dir, &mut entries).unwrap();
        assert_eq!((stored, total), (3, 3));
        assert_eq!(entries[1].name_bytes(), b"opt/rustos/capture");
        assert_eq!(entries[1].select, 0x21);
        assert_eq!(entries[1].size, 38);
        assert!(entries[1].matches_name("opt/rustos/capture"));
        assert!(!entries[1].matches_name("opt/rustos/captur"));
        assert!(!entries[1].matches_name(""));
        assert_eq!(
            FwCfgFile::from_entry(&[0u8; 63]).unwrap_err(),
            FwCfgError::Truncated
        );
    }

    #[test]
    fn empty_directory_and_truncated_or_garbage_inputs() {
        let empty = 0u32.to_be_bytes();
        assert_eq!(find_file(&empty, "opt/rustos/capture").unwrap(), None);
        assert_eq!(find_file(&[1, 2], "x").unwrap_err(), FwCfgError::Truncated);
        let garbage = [0xFFu8; 8];
        assert_eq!(
            find_file(&garbage, "opt/rustos/capture").unwrap_err(),
            FwCfgError::ImplausibleCount
        );
        let dir = build_dir(&[("a", 1, b"1")]);
        assert_eq!(
            find_file(&dir[..dir.len() - 1], "a").unwrap_err(),
            FwCfgError::Truncated
        );
        let mut none = [];
        assert_eq!(parse_file_dir(&dir, &mut none).unwrap(), (0, 1));
    }
}
