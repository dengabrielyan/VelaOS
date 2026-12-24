use crate::types::Ipv4Addr;

pub(crate) fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

pub(crate) fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

pub(crate) fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    let raw = value.to_be_bytes();
    bytes[offset] = raw[0];
    bytes[offset + 1] = raw[1];
}

pub(crate) fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    let raw = value.to_be_bytes();
    bytes[offset..offset + 4].copy_from_slice(&raw);
}

/// Fold a one's-complement sum into the internet checksum.
pub(crate) fn checksum_finish(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

pub(crate) fn checksum_bytes(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut chunks = bytes.chunks_exact(2);
    for chunk in &mut chunks {
        sum += u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
    }
    if let Some(&last) = chunks.remainder().first() {
        sum += (last as u32) << 8;
    }
    checksum_finish(sum)
}

/// Validate an IPv4 header checksum.
pub(crate) fn checksum_valid(bytes: &[u8]) -> bool {
    let mut sum = 0u32;
    let mut chunks = bytes.chunks_exact(2);
    for chunk in &mut chunks {
        sum += u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
    }
    if let Some(&last) = chunks.remainder().first() {
        sum += (last as u32) << 8;
    }
    checksum_finish(sum) == 0
}

/// TCP/UDP checksum over the IPv4 pseudo-header and transport segment.
pub(crate) fn transport_checksum(
    src: Ipv4Addr,
    dst: Ipv4Addr,
    protocol: u8,
    segment: &[u8],
) -> u16 {
    let mut sum = 0u32;
    for chunk in [src.0, dst.0].concat().chunks_exact(2) {
        sum += u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
    }
    sum += protocol as u32;
    sum += segment.len() as u32;
    let mut chunks = segment.chunks_exact(2);
    for chunk in &mut chunks {
        sum += u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
    }
    if let Some(&last) = chunks.remainder().first() {
        sum += (last as u32) << 8;
    }
    checksum_finish(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_ipv4_header_checksum() {
        let header = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        assert_eq!(checksum_bytes(&header), 0xb861);
        let mut with_sum = header;
        write_u16(&mut with_sum, 10, 0xb861);
        assert!(checksum_valid(&with_sum));
    }

    #[test]
    fn odd_length_checksum() {
        assert_eq!(checksum_bytes(&[1, 2, 3]), checksum_bytes(&[1, 2, 3, 0]));
    }
}
