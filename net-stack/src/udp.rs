use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::types::{Ipv4Addr, NetError};
use crate::util::{read_u16, transport_checksum, write_u16};

pub const UDP_HEADER_LEN: usize = 8;
pub(crate) const UDP_MAX_PAYLOAD: usize = 1472;
const UDP_SOCKET_RX_PACKETS: usize = 16;
const UDP_SOCKET_RX_BYTES: usize = 32 * 1024;
const UDP_MAX_SOCKETS: usize = 16;
const UDP_EPHEMERAL_START: u16 = 49152;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UdpHandle(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UdpRecvResult {
    Packet {
        from: Ipv4Addr,
        from_port: u16,
        len: usize,
    },
    BufferTooSmall {
        len: usize,
    },
    WouldBlock,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UdpParseError {
    Malformed,
    Checksum,
}

pub(crate) struct UdpPacket<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
}

pub(crate) fn parse_udp<'a>(
    ip_payload: &'a [u8],
    src: Ipv4Addr,
    dst: Ipv4Addr,
) -> Result<UdpPacket<'a>, UdpParseError> {
    if ip_payload.len() < UDP_HEADER_LEN {
        return Err(UdpParseError::Malformed);
    }
    let src_port = read_u16(ip_payload, 0).ok_or(UdpParseError::Malformed)?;
    let dst_port = read_u16(ip_payload, 2).ok_or(UdpParseError::Malformed)?;
    let len = read_u16(ip_payload, 4).ok_or(UdpParseError::Malformed)? as usize;
    let checksum = read_u16(ip_payload, 6).ok_or(UdpParseError::Malformed)?;
    if len < UDP_HEADER_LEN || len > ip_payload.len() {
        return Err(UdpParseError::Malformed);
    }
    let segment = &ip_payload[..len];
    if checksum != 0 && transport_checksum(src, dst, 17, segment) != 0 {
        return Err(UdpParseError::Checksum);
    }
    Ok(UdpPacket {
        src_port,
        dst_port,
        payload: &segment[UDP_HEADER_LEN..],
    })
}

pub(crate) fn build_udp(
    src_ip: Ipv4Addr,
    dst_ip: Ipv4Addr,
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Option<Vec<u8>> {
    if payload.len() > UDP_MAX_PAYLOAD {
        return None;
    }
    let len = UDP_HEADER_LEN + payload.len();
    let mut segment = Vec::with_capacity(len);
    segment.resize(len, 0);
    write_u16(&mut segment, 0, src_port);
    write_u16(&mut segment, 2, dst_port);
    write_u16(&mut segment, 4, len as u16);
    segment[UDP_HEADER_LEN..].copy_from_slice(payload);
    let mut checksum = transport_checksum(src_ip, dst_ip, 17, &segment);
    if checksum == 0 {
        checksum = 0xffff;
    }
    write_u16(&mut segment, 6, checksum);
    Some(segment)
}

#[derive(Debug)]
struct UdpSocket {
    handle: UdpHandle,
    local_port: u16,
    rx: VecDeque<(Ipv4Addr, u16, Vec<u8>)>,
    rx_bytes: usize,
    dropped: u64,
}

#[derive(Debug)]
pub(crate) struct UdpManager {
    sockets: Vec<UdpSocket>,
    next_handle: u32,
    next_ephemeral: u16,
}

impl UdpManager {
    pub(crate) fn new() -> Self {
        Self {
            sockets: Vec::new(),
            next_handle: 1,
            next_ephemeral: UDP_EPHEMERAL_START,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.sockets.clear();
    }

    pub(crate) fn bind(&mut self, requested_port: u16) -> Result<UdpHandle, NetError> {
        if self.sockets.len() >= UDP_MAX_SOCKETS {
            return Err(NetError::QueueFull);
        }
        let port = if requested_port != 0 {
            if self.sockets.iter().any(|s| s.local_port == requested_port) {
                return Err(NetError::InvalidArgument);
            }
            requested_port
        } else {
            self.allocate_ephemeral()?
        };
        let handle = UdpHandle(self.next_handle);
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        self.sockets.push(UdpSocket {
            handle,
            local_port: port,
            rx: VecDeque::new(),
            rx_bytes: 0,
            dropped: 0,
        });
        Ok(handle)
    }

    fn allocate_ephemeral(&mut self) -> Result<u16, NetError> {
        for _ in 0..16384 {
            let port = self.next_ephemeral;
            self.next_ephemeral = if self.next_ephemeral == 65535 {
                UDP_EPHEMERAL_START
            } else {
                self.next_ephemeral + 1
            };
            if !self.sockets.iter().any(|s| s.local_port == port) {
                return Ok(port);
            }
        }
        Err(NetError::QueueFull)
    }

    pub(crate) fn close(&mut self, handle: UdpHandle) -> bool {
        if let Some(index) = self.sockets.iter().position(|s| s.handle == handle) {
            self.sockets.remove(index);
            true
        } else {
            false
        }
    }

    pub(crate) fn local_port(&self, handle: UdpHandle) -> Option<u16> {
        self.sockets
            .iter()
            .find(|s| s.handle == handle)
            .map(|s| s.local_port)
    }

    pub(crate) fn deliver(
        &mut self,
        dst_port: u16,
        src: Ipv4Addr,
        src_port: u16,
        payload: &[u8],
    ) -> bool {
        let Some(socket) = self.sockets.iter_mut().find(|s| s.local_port == dst_port) else {
            return false;
        };
        if socket.rx.len() >= UDP_SOCKET_RX_PACKETS
            || socket.rx_bytes + payload.len() > UDP_SOCKET_RX_BYTES
        {
            socket.dropped = socket.dropped.saturating_add(1);
            return true;
        }
        socket.rx_bytes += payload.len();
        socket.rx.push_back((src, src_port, payload.to_vec()));
        true
    }

    pub(crate) fn recv(&mut self, handle: UdpHandle, out: &mut [u8]) -> UdpRecvResult {
        let Some(socket) = self.sockets.iter_mut().find(|s| s.handle == handle) else {
            return UdpRecvResult::Closed;
        };
        let Some((from, from_port, data)) = socket.rx.front() else {
            return UdpRecvResult::WouldBlock;
        };
        if data.len() > out.len() {
            return UdpRecvResult::BufferTooSmall {
                len: data.len(),
            };
        }
        let len = data.len();
        let from = *from;
        let from_port = *from_port;
        out[..len].copy_from_slice(data);
        socket.rx_bytes = socket.rx_bytes.saturating_sub(len);
        socket.rx.pop_front();
        UdpRecvResult::Packet {
            from,
            from_port,
            len,
        }
    }

    #[cfg(test)]
    pub(crate) fn socket_count(&self) -> usize {
        self.sockets.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_roundtrip_and_checksum() {
        let src = Ipv4Addr::new(10, 0, 2, 15);
        let dst = Ipv4Addr::new(10, 0, 2, 3);
        let packet = build_udp(src, dst, 51000, 53, b"hello").unwrap();
        let parsed = parse_udp(&packet, src, dst).unwrap();
        assert_eq!(parsed.src_port, 51000);
        assert_eq!(parsed.dst_port, 53);
        assert_eq!(parsed.payload, b"hello");
        let mut corrupt = packet.clone();
        corrupt[10] ^= 1;
        assert_eq!(
            parse_udp(&corrupt, src, dst).err(),
            Some(UdpParseError::Checksum)
        );
    }

    #[test]
    fn socket_receive_queues_and_bounds() {
        let mut udp = UdpManager::new();
        let handle = udp.bind(0).unwrap();
        let port = udp.local_port(handle).unwrap();
        assert!(udp.deliver(port, Ipv4Addr::new(1, 2, 3, 4), 53, b"abc"));
        let mut small = [0u8; 2];
        assert!(matches!(
            udp.recv(handle, &mut small),
            UdpRecvResult::BufferTooSmall { len: 3 }
        ));
        let mut out = [0u8; 8];
        assert_eq!(
            udp.recv(handle, &mut out),
            UdpRecvResult::Packet {
                from: Ipv4Addr::new(1, 2, 3, 4),
                from_port: 53,
                len: 3
            }
        );
        assert_eq!(udp.recv(handle, &mut out), UdpRecvResult::WouldBlock);
        assert!(udp.close(handle));
        assert_eq!(udp.recv(handle, &mut out), UdpRecvResult::Closed);
    }

    #[test]
    fn oversized_datagram_is_rejected() {
        assert!(build_udp(
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::BROADCAST,
            1,
            2,
            &[0u8; UDP_MAX_PAYLOAD + 1]
        )
        .is_none());
    }
}
