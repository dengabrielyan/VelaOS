use alloc::vec::Vec;

use crate::types::MacAddr;
use crate::util::read_u16;

pub(crate) const ETH_HEADER_LEN: usize = 14;
pub(crate) const ETH_TYPE_IPV4: u16 = 0x0800;
pub(crate) const ETH_TYPE_ARP: u16 = 0x0806;
pub(crate) const MAX_FRAME_LEN: usize = 1514;
pub(crate) const MIN_FRAME_LEN: usize = 60;

pub(crate) struct EthernetFrame<'a> {
    pub dst: MacAddr,
    pub ether_type: u16,
    pub payload: &'a [u8],
}

pub(crate) fn parse_ethernet(frame: &[u8]) -> Option<EthernetFrame<'_>> {
    if frame.len() < ETH_HEADER_LEN || frame.len() > MAX_FRAME_LEN + 4 {
        return None;
    }
    let dst = MacAddr([
        frame[0], frame[1], frame[2], frame[3], frame[4], frame[5],
    ]);
    let ether_type = read_u16(frame, 12)?;
    Some(EthernetFrame {
        dst,
        ether_type,
        payload: &frame[ETH_HEADER_LEN..],
    })
}

/// Build an Ethernet II frame padded to the 60-byte minimum (without FCS).
pub(crate) fn build_ethernet(
    dst: MacAddr,
    src: MacAddr,
    ether_type: u16,
    payload: &[u8],
) -> Vec<u8> {
    use alloc::vec;
    let total = (ETH_HEADER_LEN + payload.len()).max(MIN_FRAME_LEN);
    let mut frame = vec![0u8; total];
    frame[0..6].copy_from_slice(&dst.0);
    frame[6..12].copy_from_slice(&src.0);
    frame[12..14].copy_from_slice(&ether_type.to_be_bytes());
    frame[ETH_HEADER_LEN..ETH_HEADER_LEN + payload.len()].copy_from_slice(payload);
    frame
}

