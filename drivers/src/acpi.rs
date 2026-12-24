//! Pure ACPI table and AML helpers.
//!
//! The kernel adapter owns volatile physical-memory reads and supplies bytes
//! through [`AmlSource`] / table slices. Everything here is safe, bounded and
//! host-testable.
//!
//! Scope is intentionally explicit: RSDP, RSDT and XSDT are fully checksummed;
//! AML scanning extracts constant `_HID` values (EISA integers and short
//! strings) from DSDT/SSDT byte streams. It is not a full AML interpreter and
//! does not resolve namespace references, `_CID`, `_UID`, `_CRS` or `_STA`.

use crate::ids::AcpiHid;

pub const RSDP_SIGNATURE: &[u8; 8] = b"RSD PTR ";
pub const RSDP_V1_LEN: usize = 20;
pub const RSDP_V2_LEN: usize = 36;
pub const SDT_HEADER_LEN: usize = 36;
pub const MAX_AML_STRING_HID: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpiError {
    TooSmall,
    BadSignature,
    BadChecksum,
    BadLength,
    BufferTooSmall,
}

/// Validate an ACPI byte checksum (sum of all bytes modulo 256 is zero).
pub fn checksum_ok(bytes: &[u8]) -> bool {
    let mut sum = 0u8;
    for byte in bytes {
        sum = sum.wrapping_add(*byte);
    }
    sum == 0
}

/// Parsed root system description pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rsdp {
    pub revision: u8,
    pub rsdt_address: Option<u32>,
    pub xsdt_address: Option<u64>,
}

/// Validate and parse an RSDP from at least 20 (ACPI 1.0) or 36 (ACPI 2.0+)
/// bytes. Extended checksum and non-zero XSDT are required for revision >= 2.
pub fn parse_rsdp(bytes: &[u8]) -> Option<Rsdp> {
    if bytes.len() < RSDP_V1_LEN || &bytes[..8] != RSDP_SIGNATURE {
        return None;
    }
    if !checksum_ok(&bytes[..RSDP_V1_LEN]) {
        return None;
    }
    let revision = bytes[15];
    let rsdt = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    if revision < 2 {
        return Some(Rsdp {
            revision,
            rsdt_address: (rsdt != 0).then_some(rsdt),
            xsdt_address: None,
        });
    }
    if bytes.len() < RSDP_V2_LEN || !checksum_ok(&bytes[..RSDP_V2_LEN]) {
        return None;
    }
    let extended_length = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if extended_length < RSDP_V2_LEN as u32 {
        return None;
    }
    let xsdt = u64::from_le_bytes([
        bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31],
    ]);
    if xsdt == 0 {
        return None;
    }
    Some(Rsdp {
        revision,
        rsdt_address: (rsdt != 0).then_some(rsdt),
        xsdt_address: Some(xsdt),
    })
}

/// Fixed-size prefix of an ACPI system description table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdtHeader {
    pub signature: [u8; 4],
    pub length: u32,
    pub revision: u8,
    pub checksum: u8,
}

impl SdtHeader {
    pub fn from_prefix(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < SDT_HEADER_LEN {
            return None;
        }
        let length = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if (length as usize) < SDT_HEADER_LEN {
            return None;
        }
        Some(Self {
            signature: [bytes[0], bytes[1], bytes[2], bytes[3]],
            length,
            revision: bytes[8],
            checksum: bytes[9],
        })
    }

    pub const fn signature_is(self, expected: &[u8; 4]) -> bool {
        self.signature[0] == expected[0]
            && self.signature[1] == expected[1]
            && self.signature[2] == expected[2]
            && self.signature[3] == expected[3]
    }
}

/// Validate signature/length/checksum of a complete SDT slice.
pub fn validate_sdt_table(bytes: &[u8]) -> Option<SdtHeader> {
    let header = SdtHeader::from_prefix(bytes)?;
    let length = header.length as usize;
    if bytes.len() < length || !checksum_ok(&bytes[..length]) {
        return None;
    }
    Some(header)
}

/// Read root-table pointers from a complete, checksummed RSDT or XSDT slice.
///
/// Returns `(total_entries, stored_entries)`. `stored_entries` is capped by
/// `out.len()`; callers can detect truncation when `total > stored`.
pub fn enumerate_root_entries(table: &[u8], out: &mut [u64]) -> Result<(usize, usize), AcpiError> {
    let header = SdtHeader::from_prefix(table).ok_or(AcpiError::TooSmall)?;
    let length = header.length as usize;
    if table.len() < length {
        return Err(AcpiError::TooSmall);
    }
    if !checksum_ok(&table[..length]) {
        return Err(AcpiError::BadChecksum);
    }
    let entry_size = if header.signature_is(b"RSDT") {
        4usize
    } else if header.signature_is(b"XSDT") {
        8usize
    } else {
        return Err(AcpiError::BadSignature);
    };
    let payload = length - SDT_HEADER_LEN;
    if payload % entry_size != 0 {
        return Err(AcpiError::BadLength);
    }
    let total = payload / entry_size;
    let stored = total.min(out.len());
    for (index, slot) in out.iter_mut().enumerate().take(stored) {
        let offset = SDT_HEADER_LEN + index * entry_size;
        let value = if entry_size == 4 {
            u32::from_le_bytes([
                table[offset],
                table[offset + 1],
                table[offset + 2],
                table[offset + 3],
            ]) as u64
        } else {
            u64::from_le_bytes([
                table[offset],
                table[offset + 1],
                table[offset + 2],
                table[offset + 3],
                table[offset + 4],
                table[offset + 5],
                table[offset + 6],
                table[offset + 7],
            ])
        };
        *slot = value;
    }
    Ok((total, stored))
}

/// Byte source for an AML table stream (physical memory in the kernel, a
/// slice in tests).
pub trait AmlSource {
    fn len(&self) -> usize;
    fn byte(&self, offset: usize) -> Option<u8>;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Slice-backed AML source for host tests and stored tables.
pub struct SliceSource<'a>(pub &'a [u8]);

impl AmlSource for SliceSource<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn byte(&self, offset: usize) -> Option<u8> {
        self.0.get(offset).copied()
    }
}

impl AmlSource for [u8] {
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }

    fn byte(&self, offset: usize) -> Option<u8> {
        self.get(offset).copied()
    }
}

fn read_u32_be(source: &(impl AmlSource + ?Sized), offset: usize) -> Option<u32> {
    let b0 = source.byte(offset)?;
    let b1 = source.byte(offset.checked_add(1)?)?;
    let b2 = source.byte(offset.checked_add(2)?)?;
    let b3 = source.byte(offset.checked_add(3)?)?;
    Some(u32::from_be_bytes([b0, b1, b2, b3]))
}

/// Decode an AML PkgLength starting at `offset`; returns `(length, byte_count)`.
fn read_pkg_length(source: &(impl AmlSource + ?Sized), offset: usize) -> Option<(usize, usize)> {
    let lead = source.byte(offset)?;
    let count = ((lead >> 6) as usize) + 1;
    // The first byte only encodes six length bits; the two high bits are the
    // follow-byte count. A four-byte PkgLength can represent more than the
    // table sizes this scanner accepts, so reject values that cannot fit.
    let mut length = (lead & 0x3f) as usize;
    for index in 1..count {
        let byte = source.byte(offset.checked_add(index)?)? as usize;
        length |= byte << (4 + 8 * (index - 1));
    }
    Some((length, count))
}

fn valid_hid_byte(byte: u8) -> bool {
    byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'
}

fn parse_hid_value(source: &(impl AmlSource + ?Sized), offset: usize) -> Option<AcpiHid> {
    match source.byte(offset)? {
        // DWordConst: EISA-compressed hardware ID. Firmware AML tables store
        // the four ID bytes in network/EISA order (for example 41 d0 0c 0f
        // for PNP0C0F), even though ordinary AML integers are little-endian.
        0x0c => {
            let value = read_u32_be(source, offset.checked_add(1)?)?;
            AcpiHid::from_eisa(value)
        }
        // StringPrefix + PkgLength + ASCII identifier.
        0x0d => {
            let (package_length, length_bytes) = read_pkg_length(source, offset.checked_add(1)?)?;
            if package_length <= length_bytes {
                return None;
            }
            let string_length = package_length - length_bytes;
            if string_length == 0 || string_length > MAX_AML_STRING_HID {
                return None;
            }
            let start = offset
                .checked_add(1)?
                .checked_add(length_bytes)?;
            let mut bytes = [0u8; 8];
            for (index, slot) in bytes.iter_mut().enumerate().take(string_length) {
                let byte = source.byte(start.checked_add(index)?)?;
                if !valid_hid_byte(byte) {
                    return None;
                }
                *slot = byte;
            }
            Some(AcpiHid::new(bytes))
        }
        _ => None,
    }
}

/// Scan an AML stream for constant `Name(_HID, ...)` definitions.
///
/// Returns the number of unique HIDs stored in `out`. This is a bounded
/// pattern scanner for `08 5F 48 49 44` (`NameOp "_HID"`) followed by a
/// DWordConst EISA ID or a StringPrefix ASCII HID. It does not walk device
/// scopes and therefore does not assign `_UID`, `_STA` or `_CRS`; callers
/// must treat results as "HIDs present in this table".
pub fn scan_aml_hids<S: AmlSource + ?Sized>(source: &S, out: &mut [AcpiHid]) -> usize {
    let len = source.len();
    let mut stored = 0usize;
    if out.is_empty() || len < 6 {
        return 0;
    }
    let mut offset = 0usize;
    while offset + 6 <= len && stored < out.len() {
        if source.byte(offset) == Some(0x08)
            && source.byte(offset + 1) == Some(b'_')
            && source.byte(offset + 2) == Some(b'H')
            && source.byte(offset + 3) == Some(b'I')
            && source.byte(offset + 4) == Some(b'D')
        {
            if let Some(hid) = parse_hid_value(source, offset + 5) {
                if !out[..stored].contains(&hid) {
                    out[stored] = hid;
                    stored += 1;
                }
            }
        }
        offset += 1;
    }
    stored
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rsdp(revision: u8, rsdt: u32, xsdt: u64) -> [u8; RSDP_V2_LEN] {
        let mut bytes = [0u8; RSDP_V2_LEN];
        bytes[..8].copy_from_slice(RSDP_SIGNATURE);
        bytes[15] = revision;
        bytes[16..20].copy_from_slice(&rsdt.to_le_bytes());
        bytes[20..24].copy_from_slice(&36u32.to_le_bytes());
        bytes[24..32].copy_from_slice(&xsdt.to_le_bytes());
        let mut sum = 0u8;
        for byte in &bytes[..RSDP_V1_LEN] {
            sum = sum.wrapping_add(*byte);
        }
        bytes[8] = 0u8.wrapping_sub(sum);
        let mut sum_ext = 0u8;
        for byte in &bytes[..RSDP_V2_LEN] {
            sum_ext = sum_ext.wrapping_add(*byte);
        }
        bytes[32] = 0u8.wrapping_sub(sum_ext);
        bytes
    }

    #[test]
    fn rsdp_v2_valid_and_corrupt() {
        let bytes = make_rsdp(2, 0x1234_5000, 0x1_0000_0000);
        let parsed = parse_rsdp(&bytes).unwrap();
        assert_eq!(parsed.revision, 2);
        assert_eq!(parsed.rsdt_address, Some(0x1234_5000));
        assert_eq!(parsed.xsdt_address, Some(0x1_0000_0000));
        let mut corrupt = bytes;
        corrupt[17] ^= 0x01;
        assert!(parse_rsdp(&corrupt).is_none());
    }

    #[test]
    fn rsdp_v1_and_zero_xsdt() {
        let mut v1 = [0u8; RSDP_V1_LEN];
        v1[..8].copy_from_slice(RSDP_SIGNATURE);
        v1[15] = 0;
        v1[16..20].copy_from_slice(&0x1000u32.to_le_bytes());
        let mut sum = 0u8;
        for byte in &v1[..RSDP_V1_LEN] {
            sum = sum.wrapping_add(*byte);
        }
        v1[8] = 0u8.wrapping_sub(sum);
        assert!(parse_rsdp(&v1).is_some());
        let bad_v2 = make_rsdp(2, 0x1000, 0);
        assert!(parse_rsdp(&bad_v2).is_none());
    }

    fn make_root(signature: &[u8; 4], entries: &[u64], x64: bool) -> std::vec::Vec<u8> {
        let entry_size = if x64 { 8 } else { 4 };
        let len = SDT_HEADER_LEN + entries.len() * entry_size;
        let mut table = std::vec![0u8; len];
        table[..4].copy_from_slice(signature);
        table[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        table[8] = 2;
        for (index, entry) in entries.iter().enumerate() {
            let offset = SDT_HEADER_LEN + index * entry_size;
            if x64 {
                table[offset..offset + 8].copy_from_slice(&entry.to_le_bytes());
            } else {
                table[offset..offset + 4].copy_from_slice(&(*entry as u32).to_le_bytes());
            }
        }
        let sum = table.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        table[9] = 0u8.wrapping_sub(sum);
        table
    }

    #[test]
    fn root_tables_validate_and_enumerate() {
        let rsdt = make_root(b"RSDT", &[0x1000, 0x2000], false);
        let mut out = [0u64; 8];
        assert_eq!(enumerate_root_entries(&rsdt, &mut out), Ok((2, 2)));
        assert_eq!(&out[..2], &[0x1000, 0x2000]);
        let xsdt = make_root(b"XSDT", &[0x1_0000_0000, 0x2000], true);
        assert_eq!(enumerate_root_entries(&xsdt, &mut out), Ok((2, 2)));
        assert_eq!(&out[..2], &[0x1_0000_0000, 0x2000]);
        let mut short = [0u64; 1];
        assert_eq!(enumerate_root_entries(&xsdt, &mut short), Ok((2, 1)));
        let mut corrupt = xsdt;
        corrupt[40] ^= 0x80;
        assert_eq!(
            enumerate_root_entries(&corrupt, &mut out),
            Err(AcpiError::BadChecksum)
        );
    }

    fn append_hid_dword(aml: &mut std::vec::Vec<u8>, value: u32) {
        aml.extend_from_slice(&[0x08, b'_', b'H', b'I', b'D', 0x0c]);
        aml.extend_from_slice(&value.to_be_bytes());
    }

    fn append_hid_string(aml: &mut std::vec::Vec<u8>, text: &[u8]) {
        aml.extend_from_slice(&[0x08, b'_', b'H', b'I', b'D', 0x0d]);
        // PkgLength includes the PkgLength bytes themselves.
        aml.push((text.len() + 1) as u8);
        aml.extend_from_slice(text);
    }

    #[test]
    fn eisa_hid_decoding() {
        assert_eq!(
            AcpiHid::from_eisa(0x41d0_0303).unwrap().as_str(),
            "PNP0303"
        );
        assert_eq!(
            AcpiHid::from_eisa(0x41d0_0f13).unwrap().as_str(),
            "PNP0F13"
        );
        assert!(AcpiHid::from_eisa(0).is_none());
    }

    #[test]
    fn aml_scanner_extracts_dword_and_string_hids() {
        let mut aml = std::vec![0u8; 4];
        append_hid_dword(&mut aml, 0x41d0_0303); // PNP0303
        aml.extend_from_slice(&[0x08, b'S', b'T', b'A', 0x00]);
        append_hid_string(&mut aml, b"ACPI0007");
        append_hid_dword(&mut aml, 0x41d0_0303); // duplicate
        aml.extend_from_slice(&[0x08, b'_', b'H', b'I', b'D', 0x00]); // ZeroOp: ignored
        let mut out = [AcpiHid::new([0; 8]); 8];
        let stored = scan_aml_hids(&aml[..], &mut out);
        assert_eq!(stored, 2);
        assert_eq!(out[0].as_str(), "PNP0303");
        assert_eq!(out[1].as_str(), "ACPI0007");
    }

    #[test]
    fn aml_scanner_bounded_and_rejects_garbage() {
        let mut aml = std::vec::Vec::new();
        aml.extend_from_slice(&[0x08, b'_', b'H', b'I', b'D', 0x0c, 0, 0, 0, 0]);
        aml.extend_from_slice(&[0x08, b'_', b'H', b'I', b'D', 0x0d, 0xff]);
        let mut out = [AcpiHid::new([0; 8]); 1];
        assert_eq!(scan_aml_hids(&aml[..], &mut out), 0);
        let empty: [u8; 0] = [];
        assert_eq!(scan_aml_hids(&empty[..], &mut out), 0);
    }
}
