use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::types::{Ipv4Addr, MacAddr};
use crate::util::{read_u16, write_u16};

pub(crate) const ARP_PACKET_LEN: usize = 28;
pub(crate) const ARP_REQUEST: u16 = 1;
pub(crate) const ARP_REPLY: u16 = 2;
const ARP_CACHE_TTL_MS: u64 = 300_000;
const ARP_MAX_ENTRIES: usize = 32;
const ARP_PACKET_RETRY_MS: u64 = 1_000;
const ARP_MAX_RETRIES: u8 = 3;
const ARP_PENDING_PACKETS_PER_IP: usize = 4;
const ARP_PENDING_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpOp {
    Request,
    Reply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ArpPacket {
    pub op: ArpOp,
    pub sender_mac: MacAddr,
    pub sender_ip: Ipv4Addr,
    pub target_mac: MacAddr,
    pub target_ip: Ipv4Addr,
}

pub(crate) fn parse_arp(payload: &[u8]) -> Option<ArpPacket> {
    if payload.len() < ARP_PACKET_LEN {
        return None;
    }
    if read_u16(payload, 0)? != 1 || read_u16(payload, 2)? != 0x0800 {
        return None;
    }
    if payload[4] != 6 || payload[5] != 4 {
        return None;
    }
    let op = match read_u16(payload, 6)? {
        1 => ArpOp::Request,
        2 => ArpOp::Reply,
        _ => return None,
    };
    Some(ArpPacket {
        op,
        sender_mac: MacAddr([
            payload[8], payload[9], payload[10], payload[11], payload[12], payload[13],
        ]),
        sender_ip: Ipv4Addr([payload[14], payload[15], payload[16], payload[17]]),
        target_mac: MacAddr([
            payload[18], payload[19], payload[20], payload[21], payload[22], payload[23],
        ]),
        target_ip: Ipv4Addr([payload[24], payload[25], payload[26], payload[27]]),
    })
}

pub(crate) fn build_arp(packet: ArpPacket) -> [u8; ARP_PACKET_LEN] {
    let mut out = [0u8; ARP_PACKET_LEN];
    write_u16(&mut out, 0, 1);
    write_u16(&mut out, 2, 0x0800);
    out[4] = 6;
    out[5] = 4;
    write_u16(
        &mut out,
        6,
        match packet.op {
            ArpOp::Request => ARP_REQUEST,
            ArpOp::Reply => ARP_REPLY,
        },
    );
    out[8..14].copy_from_slice(&packet.sender_mac.0);
    out[14..18].copy_from_slice(&packet.sender_ip.0);
    out[18..24].copy_from_slice(&packet.target_mac.0);
    out[24..28].copy_from_slice(&packet.target_ip.0);
    out
}

/// Public snapshot of one ARP table row for diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArpView {
    pub ip: Ipv4Addr,
    pub mac: Option<MacAddr>,
    pub pending_packets: usize,
    pub expires_at_ms: Option<u64>,
}

#[derive(Debug)]
struct ArpEntry {
    ip: Ipv4Addr,
    mac: Option<MacAddr>,
    updated_ms: u64,
    expires_ms: u64,
    retry_at_ms: u64,
    retries: u8,
    pending: VecDeque<Vec<u8>>,
    pending_bytes: usize,
}

impl ArpEntry {
    fn is_resolved(&self, now: u64) -> bool {
        self.mac.is_some() && self.expires_ms > now
    }
}

#[derive(Debug)]
pub(crate) struct ArpTable {
    entries: Vec<ArpEntry>,
}

impl ArpTable {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn cleanup(&mut self, now: u64) {
        self.entries.retain(|entry| {
            entry.mac.is_some() && entry.expires_ms > now
                || entry.mac.is_none() && !entry.pending.is_empty()
        });
    }

    pub(crate) fn lookup(&mut self, ip: Ipv4Addr, now: u64) -> Option<MacAddr> {
        let index = self.entries.iter().position(|entry| entry.ip == ip)?;
        if self.entries[index].is_resolved(now) {
            self.entries[index].mac
        } else {
            if self.entries[index].mac.is_some() {
                self.entries.remove(index);
            }
            None
        }
    }

    /// Queue an IPv4 packet awaiting ARP resolution. Returns false when the
    /// bounded per-IP or whole-cache queue is full.
    pub(crate) fn queue_packet(&mut self, ip: Ipv4Addr, packet: Vec<u8>, now: u64) -> bool {
        self.cleanup(now);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.ip == ip) {
            if entry.is_resolved(now) {
                return false;
            }
            if entry.pending.len() >= ARP_PENDING_PACKETS_PER_IP
                || entry.pending_bytes + packet.len() > ARP_PENDING_BYTES
            {
                return false;
            }
            entry.pending_bytes += packet.len();
            entry.pending.push_back(packet);
            return true;
        }
        if self.entries.len() >= ARP_MAX_ENTRIES {
            // Prefer evicting an old resolved entry; never evict a pending one
            // with queued traffic unless there is no alternative.
            if let Some(index) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.mac.is_some())
                .min_by_key(|(_, entry)| entry.expires_ms)
                .map(|(index, _)| index)
            {
                self.entries.remove(index);
            } else {
                return false;
            }
        }
        let mut pending = VecDeque::new();
        let bytes = packet.len();
        pending.push_back(packet);
        self.entries.push(ArpEntry {
            ip,
            mac: None,
            updated_ms: now,
            expires_ms: 0,
            retry_at_ms: now,
            retries: 0,
            pending,
            pending_bytes: bytes,
        });
        true
    }

    /// Learn an address from an ARP request/reply. Returns `(was_pending,
    /// old_or_new_mac)` so the caller can flush queued packets.
    pub(crate) fn learn(
        &mut self,
        ip: Ipv4Addr,
        mac: MacAddr,
        now: u64,
    ) -> Option<(bool, MacAddr)> {
        if ip.is_unspecified() || mac.0 == [0; 6] || mac.is_broadcast() || mac.is_group() {
            return None;
        }
        self.cleanup(now);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.ip == ip) {
            let was_pending = entry.mac.is_none();
            entry.mac = Some(mac);
            entry.updated_ms = now;
            entry.expires_ms = now.saturating_add(ARP_CACHE_TTL_MS);
            return Some((was_pending, mac));
        }
        if self.entries.len() >= ARP_MAX_ENTRIES {
            if let Some(index) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.mac.is_some())
                .min_by_key(|(_, entry)| entry.expires_ms)
                .map(|(index, _)| index)
            {
                self.entries.remove(index);
            } else {
                return None;
            }
        }
        self.entries.push(ArpEntry {
            ip,
            mac: Some(mac),
            updated_ms: now,
            expires_ms: now.saturating_add(ARP_CACHE_TTL_MS),
            retry_at_ms: 0,
            retries: 0,
            pending: VecDeque::new(),
            pending_bytes: 0,
        });
        Some((false, mac))
    }

    pub(crate) fn take_pending(&mut self, ip: Ipv4Addr) -> Vec<Vec<u8>> {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.ip == ip) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(entry.pending.len());
        while let Some(packet) = entry.pending.pop_front() {
            entry.pending_bytes = entry.pending_bytes.saturating_sub(packet.len());
            out.push(packet);
        }
        out
    }

    /// Return IPs that should get an ARP request now, and drop pending
    /// entries whose retry budget is exhausted. The dropped packet count is
    /// returned separately.
    pub(crate) fn due_requests(&mut self, now: u64) -> (Vec<Ipv4Addr>, usize) {
        let mut requests = Vec::new();
        let mut dropped = 0usize;
        let mut index = 0usize;
        while index < self.entries.len() {
            let entry = &mut self.entries[index];
            if entry.mac.is_none() {
                if now >= entry.retry_at_ms {
                    if entry.retries >= ARP_MAX_RETRIES {
                        dropped += entry.pending.len();
                        self.entries.remove(index);
                        continue;
                    }
                    entry.retries = entry.retries.saturating_add(1);
                    let backoff = ARP_PACKET_RETRY_MS
                        .saturating_mul(1u64 << (entry.retries.saturating_sub(1) as u32));
                    entry.retry_at_ms = now.saturating_add(backoff);
                    requests.push(entry.ip);
                }
            }
            index += 1;
        }
        (requests, dropped)
    }

    pub(crate) fn views(&self) -> Vec<ArpView> {
        self.entries
            .iter()
            .map(|entry| ArpView {
                ip: entry.ip,
                mac: entry.mac,
                pending_packets: entry.pending.len(),
                expires_at_ms: entry.mac.map(|_| entry.expires_ms),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn arp_roundtrip() {
        let packet = ArpPacket {
            op: ArpOp::Request,
            sender_mac: MacAddr([0x52, 0x54, 0, 0x12, 0x34, 0x56]),
            sender_ip: Ipv4Addr::new(10, 0, 2, 15),
            target_mac: MacAddr::ZERO,
            target_ip: Ipv4Addr::new(10, 0, 2, 2),
        };
        let raw = build_arp(packet);
        assert_eq!(parse_arp(&raw), Some(packet));
        assert_eq!(parse_arp(&raw[..27]), None);
    }

    #[test]
    fn pending_packets_survive_until_learn() {
        let mut table = ArpTable::new();
        let ip = Ipv4Addr::new(10, 0, 2, 2);
        assert!(table.queue_packet(ip, vec![1, 2, 3], 100));
        let (requests, dropped) = table.due_requests(100);
        assert_eq!(requests, vec![ip]);
        assert_eq!(dropped, 0);
        let mac = MacAddr([2, 0, 0, 0, 0, 2]);
        assert!(table.learn(ip, mac, 150).is_some());
        assert_eq!(table.lookup(ip, 150), Some(mac));
        assert_eq!(table.take_pending(ip), vec![vec![1, 2, 3]]);
        assert_eq!(table.lookup(ip, 150 + ARP_CACHE_TTL_MS), None);
    }

    #[test]
    fn pending_retries_are_bounded() {
        let mut table = ArpTable::new();
        let ip = Ipv4Addr::new(10, 0, 2, 99);
        assert!(table.queue_packet(ip, vec![7; 60], 0));
        let mut now = 0u64;
        let mut requests = 0;
        let mut dropped = 0;
        for _ in 0..8 {
            let (req, drop) = table.due_requests(now);
            requests += req.len();
            dropped += drop;
            now += 10_000;
        }
        assert_eq!(requests, ARP_MAX_RETRIES as usize);
        assert_eq!(dropped, 1);
    }
}
