use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::types::{IpMode, Ipv4Addr, MacAddr, NetConfig, StackConfig};
use crate::util::{read_u32, write_u16, write_u32};

pub const DHCP_CLIENT_PORT: u16 = 68;
pub const DHCP_SERVER_PORT: u16 = 67;

const DHCP_COOKIE: [u8; 4] = [99, 130, 83, 99];
const DHCP_MSG_DISCOVER: u8 = 1;
const DHCP_MSG_OFFER: u8 = 2;
const DHCP_MSG_REQUEST: u8 = 3;
const DHCP_MSG_ACK: u8 = 5;
const DHCP_MSG_NAK: u8 = 6;
const DHCP_MIN_LEN: usize = 300;
const DHCP_MAX_OPTIONS_LEN: usize = 1200;
const DHCP_RETRY_BASE_MS: u64 = 2_000;
const DHCP_RETRY_MAX_MS: u64 = 8_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DhcpState {
    Disabled,
    Init,
    Selecting,
    Requesting,
    Bound,
    Renewing,
    Rebinding,
}

impl DhcpState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Init => "init",
            Self::Selecting => "discover",
            Self::Requesting => "request",
            Self::Bound => "bound",
            Self::Renewing => "renewing",
            Self::Rebinding => "rebinding",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DhcpLease {
    pub ip: Ipv4Addr,
    pub netmask: Ipv4Addr,
    pub prefix_len: u8,
    pub gateway: Option<Ipv4Addr>,
    pub dns: [Option<Ipv4Addr>; 2],
    pub server: Option<Ipv4Addr>,
    pub obtained_ms: u64,
    pub lease_ms: u64,
    pub t1_ms: u64,
    pub t2_ms: u64,
    pub renew_at_ms: u64,
    pub rebind_at_ms: u64,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct DhcpDatagram {
    pub destination: Ipv4Addr,
    pub ciaddr: Ipv4Addr,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DhcpEvent {
    None,
    Acquired(NetConfig, DhcpLease),
    Renewed(NetConfig, DhcpLease),
    Lost,
}

#[derive(Debug)]
pub(crate) struct DhcpClient {
    enabled: bool,
    state: DhcpState,
    link_up: bool,
    mac: MacAddr,
    hostname: String,
    xid: u32,
    rng: u32,
    attempts: u8,
    next_action_at: u64,
    offered_ip: Ipv4Addr,
    offered_config: Option<NetConfig>,
    server_id: Option<Ipv4Addr>,
    lease: Option<DhcpLease>,
    outbox: VecDeque<DhcpDatagram>,
    last_error: Option<&'static str>,
}

impl DhcpClient {
    pub(crate) fn new(config: &StackConfig, mac: MacAddr, seed: u32) -> Self {
        let enabled = matches!(config.mode, IpMode::Dhcp);
        let rng = seed ^ 0x9e37_79b9;
        Self {
            enabled,
            state: if enabled {
                DhcpState::Init
            } else {
                DhcpState::Disabled
            },
            link_up: false,
            mac,
            hostname: config.hostname.clone(),
            xid: 0,
            rng: if rng == 0 { 0x6d2b_79f5 } else { rng },
            attempts: 0,
            next_action_at: 0,
            offered_ip: Ipv4Addr::UNSPECIFIED,
            offered_config: None,
            server_id: None,
            lease: None,
            outbox: VecDeque::new(),
            last_error: None,
        }
    }

    pub(crate) fn state(&self) -> DhcpState {
        self.state
    }

    pub(crate) fn lease(&self) -> Option<DhcpLease> {
        self.lease
    }

    pub(crate) fn last_error(&self) -> Option<&'static str> {
        self.last_error
    }

    pub(crate) fn set_mac(&mut self, mac: MacAddr) {
        self.mac = mac;
    }

    pub(crate) fn take_outbox(&mut self) -> Option<DhcpDatagram> {
        self.outbox.pop_front()
    }

    fn next_xid(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = if x == 0 { 0xa5a5_5a5a } else { x };
        self.rng
    }

    pub(crate) fn on_link_up(&mut self, now_ms: u64) {
        if !self.enabled {
            return;
        }
        self.link_up = true;
        self.outbox.clear();
        self.last_error = None;
        if let Some(lease) = self.lease {
            if lease.expires_at_ms > now_ms {
                // Resume from the existing lease and renew immediately.
                self.state = DhcpState::Renewing;
                self.attempts = 1;
                self.push_request(now_ms, false);
                let retry = now_ms.saturating_add(DHCP_RETRY_BASE_MS);
                self.next_action_at = retry.min(lease.expires_at_ms);
                return;
            }
        }
        self.lease = None;
        self.offered_ip = Ipv4Addr::UNSPECIFIED;
        self.offered_config = None;
        self.server_id = None;
        self.begin_discover(now_ms);
    }

    pub(crate) fn on_link_down(&mut self) {
        self.link_up = false;
        self.outbox.clear();
        if !self.enabled {
            return;
        }
        if self.state != DhcpState::Bound {
            self.state = DhcpState::Init;
            self.attempts = 0;
            self.next_action_at = 0;
        }
    }

    fn begin_discover(&mut self, now_ms: u64) {
        self.xid = self.next_xid();
        self.state = DhcpState::Selecting;
        self.attempts = 1;
        self.offered_ip = Ipv4Addr::UNSPECIFIED;
        self.offered_config = None;
        self.server_id = None;
        self.next_action_at = now_ms.saturating_add(DHCP_RETRY_BASE_MS);
        let payload = self.build_message(DHCP_MSG_DISCOVER, now_ms, Ipv4Addr::UNSPECIFIED, None, None);
        self.outbox.push_back(DhcpDatagram {
            destination: Ipv4Addr::BROADCAST,
            ciaddr: Ipv4Addr::UNSPECIFIED,
            payload,
        });
    }

    fn push_request(&mut self, now_ms: u64, rebinding: bool) {
        if let Some(lease) = self.lease {
            let payload = self.build_message(
                DHCP_MSG_REQUEST,
                now_ms,
                lease.ip,
                None,
                None,
            );
            let destination = if rebinding {
                Ipv4Addr::BROADCAST
            } else if let Some(server) = lease.server.or(self.server_id) {
                server
            } else {
                Ipv4Addr::BROADCAST
            };
            self.outbox.push_back(DhcpDatagram {
                destination,
                ciaddr: lease.ip,
                payload,
            });
        }
    }

    /// Advance DHCP timers and retransmissions. Never sleeps.
    pub(crate) fn poll(&mut self, now_ms: u64) -> DhcpEvent {
        if !self.enabled || !self.link_up {
            return DhcpEvent::None;
        }
        match self.state {
            DhcpState::Disabled | DhcpState::Bound | DhcpState::Init => {}
            _ => {}
        }
        if self.state == DhcpState::Init {
            self.begin_discover(now_ms);
            return DhcpEvent::None;
        }

        match self.state {
            DhcpState::Selecting => {
                if now_ms >= self.next_action_at {
                    self.attempts = self.attempts.saturating_add(1);
                    self.next_action_at = now_ms.saturating_add(retry_delay(self.attempts));
                    let payload = self.build_message(
                        DHCP_MSG_DISCOVER,
                        now_ms,
                        Ipv4Addr::UNSPECIFIED,
                        None,
                        None,
                    );
                    self.outbox.push_back(DhcpDatagram {
                        destination: Ipv4Addr::BROADCAST,
                        ciaddr: Ipv4Addr::UNSPECIFIED,
                        payload,
                    });
                }
            }
            DhcpState::Requesting => {
                if now_ms >= self.next_action_at {
                    if self.attempts >= 4 {
                        self.last_error = Some("request timeout");
                        self.begin_discover(now_ms);
                    } else {
                        self.attempts = self.attempts.saturating_add(1);
                        self.next_action_at = now_ms.saturating_add(retry_delay(self.attempts));
                        let payload = self.build_message(
                            DHCP_MSG_REQUEST,
                            now_ms,
                            Ipv4Addr::UNSPECIFIED,
                            (!self.offered_ip.is_unspecified()).then_some(self.offered_ip),
                            self.server_id,
                        );
                        self.outbox.push_back(DhcpDatagram {
                            destination: Ipv4Addr::BROADCAST,
                            ciaddr: Ipv4Addr::UNSPECIFIED,
                            payload,
                        });
                    }
                }
            }
            DhcpState::Bound => {
                let Some(lease) = self.lease else {
                    self.state = DhcpState::Init;
                    return DhcpEvent::None;
                };
                if now_ms >= lease.expires_at_ms {
                    self.lease = None;
                    self.state = DhcpState::Init;
                    self.last_error = Some("lease expired");
                    return DhcpEvent::Lost;
                }
                if now_ms >= lease.rebind_at_ms {
                    self.state = DhcpState::Rebinding;
                    self.attempts = 1;
                    self.push_request(now_ms, true);
                    self.next_action_at =
                        now_ms.saturating_add(DHCP_RETRY_BASE_MS).min(lease.expires_at_ms);
                } else if now_ms >= lease.renew_at_ms {
                    self.state = DhcpState::Renewing;
                    self.attempts = 1;
                    self.push_request(now_ms, false);
                    self.next_action_at =
                        now_ms.saturating_add(DHCP_RETRY_BASE_MS).min(lease.rebind_at_ms);
                }
            }
            DhcpState::Renewing => {
                let Some(lease) = self.lease else {
                    self.state = DhcpState::Init;
                    return DhcpEvent::None;
                };
                if now_ms >= lease.expires_at_ms {
                    self.lease = None;
                    self.state = DhcpState::Init;
                    self.last_error = Some("lease expired");
                    return DhcpEvent::Lost;
                }
                if now_ms >= lease.rebind_at_ms {
                    self.state = DhcpState::Rebinding;
                    self.attempts = 1;
                    self.push_request(now_ms, true);
                    self.next_action_at =
                        now_ms.saturating_add(DHCP_RETRY_BASE_MS).min(lease.expires_at_ms);
                } else if now_ms >= self.next_action_at {
                    self.attempts = self.attempts.saturating_add(1);
                    self.push_request(now_ms, false);
                    self.next_action_at = now_ms
                        .saturating_add(retry_delay(self.attempts))
                        .min(lease.rebind_at_ms);
                }
            }
            DhcpState::Rebinding => {
                let Some(lease) = self.lease else {
                    self.state = DhcpState::Init;
                    return DhcpEvent::None;
                };
                if now_ms >= lease.expires_at_ms {
                    self.lease = None;
                    self.state = DhcpState::Init;
                    self.last_error = Some("lease expired");
                    return DhcpEvent::Lost;
                }
                if now_ms >= self.next_action_at {
                    self.attempts = self.attempts.saturating_add(1);
                    self.push_request(now_ms, true);
                    self.next_action_at = now_ms
                        .saturating_add(retry_delay(self.attempts))
                        .min(lease.expires_at_ms);
                }
            }
            _ => {}
        }
        DhcpEvent::None
    }

    pub(crate) fn handle_packet(&mut self, payload: &[u8], now_ms: u64) -> DhcpEvent {
        if !self.enabled || !self.link_up {
            return DhcpEvent::None;
        }
        // RFC 2131 replies carry the client hardware address in `chaddr`.
        // Reject stray replies for other clients before changing lease state.
        if payload.len() < 34 || payload[28..34] != self.mac.0 {
            return DhcpEvent::None;
        }
        let Some(parsed) = parse_reply(payload) else {
            return DhcpEvent::None;
        };
        if parsed.xid != self.xid {
            return DhcpEvent::None;
        }
        match parsed.message_type {
            DHCP_MSG_OFFER => {
                if self.state != DhcpState::Selecting
                    || parsed.yiaddr.is_unspecified()
                    || parsed.yiaddr.is_broadcast()
                    || parsed.yiaddr.is_multicast()
                {
                    return DhcpEvent::None;
                }
                let Some(server) = parsed.server_id else {
                    return DhcpEvent::None;
                };
                let config = config_from_reply(parsed.yiaddr, &parsed, None);
                self.offered_ip = parsed.yiaddr;
                self.offered_config = Some(config);
                self.server_id = Some(server);
                self.state = DhcpState::Requesting;
                self.attempts = 1;
                self.next_action_at = now_ms.saturating_add(DHCP_RETRY_BASE_MS);
                self.last_error = None;
                let request = self.build_message(
                    DHCP_MSG_REQUEST,
                    now_ms,
                    Ipv4Addr::UNSPECIFIED,
                    Some(self.offered_ip),
                    Some(server),
                );
                self.outbox.push_back(DhcpDatagram {
                    destination: Ipv4Addr::BROADCAST,
                    ciaddr: Ipv4Addr::UNSPECIFIED,
                    payload: request,
                });
                DhcpEvent::None
            }
            DHCP_MSG_ACK => {
                if !matches!(
                    self.state,
                    DhcpState::Requesting | DhcpState::Renewing | DhcpState::Rebinding
                ) {
                    return DhcpEvent::None;
                }
                let previous = self.lease;
                let fallback_config = self.offered_config.or_else(|| {
                    previous.map(|lease| NetConfig {
                        ip: lease.ip,
                        prefix_len: lease.prefix_len,
                        gateway: lease.gateway,
                        dns: lease.dns,
                    })
                });
                let ip = if parsed.yiaddr.is_unspecified() {
                    previous.map(|lease| lease.ip).unwrap_or(self.offered_ip)
                } else {
                    parsed.yiaddr
                };
                if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
                    return DhcpEvent::None;
                }
                let config = config_from_reply(ip, &parsed, fallback_config);
                if config.prefix_len > 32 {
                    return DhcpEvent::None;
                }
                let Some(lease_secs) = parsed.lease_secs else {
                    self.last_error = Some("ACK without lease time");
                    return DhcpEvent::None;
                };
                if lease_secs == 0 || lease_secs > 31_536_000 {
                    self.last_error = Some("invalid lease time");
                    return DhcpEvent::None;
                }
                let lease_ms = (lease_secs as u64).saturating_mul(1000);
                let default_t1 = lease_ms / 2;
                let default_t2 = lease_ms.saturating_mul(7) / 8;
                let mut t1_ms = parsed
                    .t1_secs
                    .map(|value| (value as u64).saturating_mul(1000))
                    .unwrap_or(default_t1);
                let mut t2_ms = parsed
                    .t2_secs
                    .map(|value| (value as u64).saturating_mul(1000))
                    .unwrap_or(default_t2);
                if t1_ms == 0 || t1_ms >= lease_ms {
                    t1_ms = default_t1.max(1);
                }
                if t2_ms <= t1_ms || t2_ms >= lease_ms {
                    t2_ms = default_t2.max(t1_ms.saturating_add(1));
                }
                if t2_ms >= lease_ms {
                    t2_ms = lease_ms.saturating_sub(1);
                }
                let server = parsed
                    .server_id
                    .or(self.server_id)
                    .or(previous.and_then(|lease| lease.server));
                let lease = DhcpLease {
                    ip: config.ip,
                    netmask: config.netmask(),
                    prefix_len: config.prefix_len,
                    gateway: config.gateway,
                    dns: config.dns,
                    server,
                    obtained_ms: now_ms,
                    lease_ms,
                    t1_ms,
                    t2_ms,
                    renew_at_ms: now_ms.saturating_add(t1_ms),
                    rebind_at_ms: now_ms.saturating_add(t2_ms),
                    expires_at_ms: now_ms.saturating_add(lease_ms),
                };
                let was_bound = previous.is_some();
                self.lease = Some(lease);
                self.state = DhcpState::Bound;
                self.attempts = 0;
                self.offered_ip = Ipv4Addr::UNSPECIFIED;
                self.offered_config = None;
                self.last_error = None;
                if was_bound {
                    DhcpEvent::Renewed(config, lease)
                } else {
                    DhcpEvent::Acquired(config, lease)
                }
            }
            DHCP_MSG_NAK => {
                if !matches!(
                    self.state,
                    DhcpState::Requesting | DhcpState::Renewing | DhcpState::Rebinding
                ) {
                    return DhcpEvent::None;
                }
                let had_lease = self.lease.is_some();
                self.lease = None;
                self.offered_ip = Ipv4Addr::UNSPECIFIED;
                self.offered_config = None;
                self.server_id = None;
                self.state = DhcpState::Init;
                self.attempts = 0;
                self.next_action_at = now_ms;
                self.last_error = Some("server NAK");
                if had_lease {
                    DhcpEvent::Lost
                } else {
                    DhcpEvent::None
                }
            }
            _ => DhcpEvent::None,
        }
    }

    fn build_message(
        &self,
        message_type: u8,
        now_ms: u64,
        ciaddr: Ipv4Addr,
        requested_ip: Option<Ipv4Addr>,
        server_id: Option<Ipv4Addr>,
    ) -> Vec<u8> {
        let mut packet = vec![0u8; DHCP_MIN_LEN];
        packet[0] = 1; // BOOTREQUEST
        packet[1] = 1; // Ethernet
        packet[2] = 6; // MAC length
        packet[3] = 0; // hops
        write_u32(&mut packet, 4, self.xid);
        let secs = ((now_ms / 1000) & 0xffff) as u16;
        write_u16(&mut packet, 8, secs);
        // Broadcast until the client has a bound address.
        write_u16(
            &mut packet,
            10,
            if ciaddr.is_unspecified() { 0x8000 } else { 0 },
        );
        packet[12..16].copy_from_slice(&ciaddr.0);
        packet[28..34].copy_from_slice(&self.mac.0);
        packet[236..240].copy_from_slice(&DHCP_COOKIE);

        let mut cursor = 240usize;
        let mut push_option = |kind: u8, data: &[u8]| {
            if cursor + 2 + data.len() <= packet.len().saturating_sub(1) {
                packet[cursor] = kind;
                packet[cursor + 1] = data.len() as u8;
                packet[cursor + 2..cursor + 2 + data.len()].copy_from_slice(data);
                cursor += 2 + data.len();
            }
        };
        push_option(53, &[message_type]);
        let mut client_id = [0u8; 7];
        client_id[0] = 1;
        client_id[1..].copy_from_slice(&self.mac.0);
        push_option(61, &client_id);
        if let Some(ip) = requested_ip {
            push_option(50, &ip.0);
        }
        if let Some(server) = server_id {
            push_option(54, &server.0);
        }
        let host = self.hostname.as_bytes();
        if !host.is_empty() {
            push_option(12, &host[..host.len().min(63)]);
        }
        // Subnet mask, router, DNS, lease, T1, T2, server identifier.
        push_option(55, &[1, 3, 6, 51, 58, 59]);
        push_option(57, &576u16.to_be_bytes());
        packet[cursor] = 255;
        packet
    }
}

pub(crate) fn build_lease_config(lease: DhcpLease) -> NetConfig {
    NetConfig {
        ip: lease.ip,
        prefix_len: lease.prefix_len,
        gateway: lease.gateway,
        dns: lease.dns,
    }
}

fn retry_delay(attempts: u8) -> u64 {
    let shift = attempts.saturating_sub(1).min(3) as u32;
    DHCP_RETRY_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(DHCP_RETRY_MAX_MS)
}

fn prefix_from_mask(mask: Ipv4Addr) -> Option<u8> {
    let bits = u32::from_be_bytes(mask.0);
    let ones = bits.leading_ones() as u8;
    let expected = if ones == 0 {
        0
    } else if ones >= 32 {
        u32::MAX
    } else {
        !0u32 << (32 - ones)
    };
    if bits == expected {
        Some(ones)
    } else {
        None
    }
}

fn config_from_reply(ip: Ipv4Addr, reply: &ParsedReply, fallback: Option<NetConfig>) -> NetConfig {
    let fallback_prefix = fallback.map(|config| config.prefix_len).unwrap_or(24);
    let prefix_len = reply
        .netmask
        .and_then(prefix_from_mask)
        .or_else(|| reply.netmask.map(|_| fallback_prefix))
        .unwrap_or(fallback_prefix);
    let gateway = reply.router.or_else(|| fallback.and_then(|config| config.gateway));
    let dns = if reply.dns.iter().any(Option::is_some) {
        reply.dns
    } else {
        fallback.map(|config| config.dns).unwrap_or([None, None])
    };
    NetConfig {
        ip,
        prefix_len,
        gateway,
        dns,
    }
}

struct ParsedReply {
    xid: u32,
    yiaddr: Ipv4Addr,
    message_type: u8,
    server_id: Option<Ipv4Addr>,
    netmask: Option<Ipv4Addr>,
    router: Option<Ipv4Addr>,
    dns: [Option<Ipv4Addr>; 2],
    lease_secs: Option<u32>,
    t1_secs: Option<u32>,
    t2_secs: Option<u32>,
}

fn parse_reply(payload: &[u8]) -> Option<ParsedReply> {
    if payload.len() < 240 || payload.len() > DHCP_MAX_OPTIONS_LEN {
        return None;
    }
    if payload[0] != 2 || payload[1] != 1 || payload[2] != 6 || payload[236..240] != DHCP_COOKIE {
        return None;
    }
    let xid = read_u32(payload, 4)?;
    let yiaddr = Ipv4Addr([payload[16], payload[17], payload[18], payload[19]]);
    let mut message_type = 0u8;
    let mut server_id = None;
    let mut netmask = None;
    let mut router = None;
    let mut dns = [None, None];
    let mut dns_count = 0usize;
    let mut lease_secs = None;
    let mut t1_secs = None;
    let mut t2_secs = None;
    let mut cursor = 240usize;
    while cursor < payload.len() {
        let kind = payload[cursor];
        cursor += 1;
        match kind {
            0 => continue,
            255 => break,
            _ => {
                if cursor >= payload.len() {
                    return None;
                }
                let len = payload[cursor] as usize;
                cursor += 1;
                let end = cursor.checked_add(len)?;
                if end > payload.len() {
                    return None;
                }
                let data = &payload[cursor..end];
                cursor = end;
                match kind {
                    1 if len == 4 => netmask = Some(Ipv4Addr([data[0], data[1], data[2], data[3]])),
                    3 if len >= 4 => {
                        router = Some(Ipv4Addr([data[0], data[1], data[2], data[3]]));
                    }
                    6 if len >= 4 => {
                        for chunk in data.chunks_exact(4) {
                            let ip = Ipv4Addr([chunk[0], chunk[1], chunk[2], chunk[3]]);
                            if !ip.is_unspecified() && dns_count < 2 {
                                dns[dns_count] = Some(ip);
                                dns_count += 1;
                            }
                        }
                    }
                    51 if len == 4 => lease_secs = read_u32(data, 0),
                    53 if len == 1 => message_type = data[0],
                    54 if len == 4 => {
                        server_id = Some(Ipv4Addr([data[0], data[1], data[2], data[3]]));
                    }
                    58 if len == 4 => t1_secs = read_u32(data, 0),
                    59 if len == 4 => t2_secs = read_u32(data, 0),
                    _ => {}
                }
            }
        }
    }
    if message_type == 0 {
        return None;
    }
    Some(ParsedReply {
        xid,
        yiaddr,
        message_type,
        server_id,
        netmask,
        router,
        dns,
        lease_secs,
        t1_secs,
        t2_secs,
    })
}

/// Build a server OFFER/ACK packet for tests and deterministic VM harnesses.
/// Kept public only under `cfg(test)` by the stack crate; integration tests
/// may build their own wire bytes.
#[cfg(test)]
pub(crate) fn test_server_reply(
    request: &[u8],
    message_type: u8,
    yiaddr: Ipv4Addr,
    server: Ipv4Addr,
    lease_secs: u32,
) -> Vec<u8> {
    let mut reply = vec![0u8; DHCP_MIN_LEN];
    reply[0] = 2;
    reply[1] = 1;
    reply[2] = 6;
    reply[4..8].copy_from_slice(&request[4..8]);
    reply[16..20].copy_from_slice(&yiaddr.0);
    reply[28..34].copy_from_slice(&request[28..34]);
    reply[236..240].copy_from_slice(&DHCP_COOKIE);
    let mut cursor = 240usize;
    let mut option = |kind: u8, data: &[u8]| {
        reply[cursor] = kind;
        reply[cursor + 1] = data.len() as u8;
        reply[cursor + 2..cursor + 2 + data.len()].copy_from_slice(data);
        cursor += 2 + data.len();
    };
    if message_type == DHCP_MSG_NAK {
        option(53, &[DHCP_MSG_NAK]);
        option(54, &server.0);
    } else {
        option(53, &[message_type]);
        option(54, &server.0);
        option(1, &[255, 255, 255, 0]);
        option(3, &[10, 0, 2, 2]);
        option(6, &[10, 0, 2, 3]);
        option(51, &lease_secs.to_be_bytes());
    }
    reply[cursor] = 255;
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> StackConfig {
        StackConfig::dhcp().with_hostname("rustos")
    }

    #[test]
    fn discover_offer_request_ack_and_lease() {
        let mac = MacAddr([0x52, 0x54, 0, 1, 2, 3]);
        let mut client = DhcpClient::new(&config(), mac, 7);
        client.on_link_up(100);
        assert_eq!(client.state(), DhcpState::Selecting);
        let discover = client.take_outbox().expect("discover");
        assert_eq!(discover.destination, Ipv4Addr::BROADCAST);
        assert_eq!(discover.payload[240], 53);
        assert_eq!(discover.payload[242], DHCP_MSG_DISCOVER);

        let offer = test_server_reply(
            &discover.payload,
            DHCP_MSG_OFFER,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            600,
        );
        assert_eq!(client.handle_packet(&offer, 200), DhcpEvent::None);
        assert_eq!(client.state(), DhcpState::Requesting);
        let request = client.take_outbox().expect("request");
        assert_eq!(request.payload[242], DHCP_MSG_REQUEST);
        assert!(request.payload[240..]
            .windows(6)
            .any(|window| window[0] == 50 && window[1] == 4 && window[2..] == [10, 0, 2, 15]));

        let ack = test_server_reply(
            &request.payload,
            DHCP_MSG_ACK,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            600,
        );
        let event = client.handle_packet(&ack, 300);
        let DhcpEvent::Acquired(config, lease) = event else {
            panic!("expected ACK");
        };
        assert_eq!(config.ip, Ipv4Addr::new(10, 0, 2, 15));
        assert_eq!(config.prefix_len, 24);
        assert_eq!(config.gateway, Some(Ipv4Addr::new(10, 0, 2, 2)));
        assert_eq!(config.dns[0], Some(Ipv4Addr::new(10, 0, 2, 3)));
        assert_eq!(lease.renew_at_ms, 300_000 + 300);
        assert_eq!(lease.rebind_at_ms, 300 + 525_000);
        assert_eq!(lease.expires_at_ms, 300 + 600_000);
        assert_eq!(client.state(), DhcpState::Bound);
    }

    #[test]
    fn renew_and_rebind_timers_use_ciaddr() {
        let mac = MacAddr([0x52, 0x54, 0, 1, 2, 3]);
        let mut client = DhcpClient::new(&config(), mac, 9);
        client.on_link_up(0);
        let discover = client.take_outbox().unwrap();
        let offer = test_server_reply(
            &discover.payload,
            DHCP_MSG_OFFER,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            100,
        );
        client.handle_packet(&offer, 10);
        let request = client.take_outbox().unwrap();
        let ack = test_server_reply(
            &request.payload,
            DHCP_MSG_ACK,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            100,
        );
        client.handle_packet(&ack, 20);
        // T1 = 50 s, T2 = 87.5 s.
        assert_eq!(client.poll(49_000), DhcpEvent::None);
        assert!(client.take_outbox().is_none());
        assert_eq!(client.poll(50_020), DhcpEvent::None);
        let renew = client.take_outbox().expect("renew");
        assert_eq!(renew.destination, Ipv4Addr::new(10, 0, 2, 2));
        assert_eq!(renew.ciaddr, Ipv4Addr::new(10, 0, 2, 15));
        assert_eq!(renew.destination, Ipv4Addr::new(10, 0, 2, 2));
        assert_eq!(renew.payload[242], DHCP_MSG_REQUEST);
        assert_eq!(client.state(), DhcpState::Renewing);
        // No ACK: at T2 rebind goes to broadcast with ciaddr set.
        assert_eq!(client.poll(87_520), DhcpEvent::None);
        let rebind = client.take_outbox().expect("rebind");
        assert_eq!(rebind.destination, Ipv4Addr::BROADCAST);
        assert_eq!(rebind.destination, Ipv4Addr::BROADCAST);
        assert_eq!(rebind.ciaddr, Ipv4Addr::new(10, 0, 2, 15));
        assert_eq!(client.state(), DhcpState::Rebinding);
        // Expiry at 100.02 s clears the lease.
        assert_eq!(client.poll(100_020), DhcpEvent::Lost);
        assert!(client.lease().is_none());
        assert_eq!(client.state(), DhcpState::Init);
    }

    #[test]
    fn renew_ack_reschedules_from_now() {
        let mac = MacAddr([0x52, 0x54, 0, 1, 2, 3]);
        let mut client = DhcpClient::new(&config(), mac, 11);
        client.on_link_up(0);
        let discover = client.take_outbox().unwrap();
        let offer = test_server_reply(
            &discover.payload,
            DHCP_MSG_OFFER,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            100,
        );
        client.handle_packet(&offer, 0);
        let request = client.take_outbox().unwrap();
        let ack = test_server_reply(
            &request.payload,
            DHCP_MSG_ACK,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            100,
        );
        client.handle_packet(&ack, 0);
        client.poll(50_000);
        let renew = client.take_outbox().unwrap();
        let ack2 = test_server_reply(
            &renew.payload,
            DHCP_MSG_ACK,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            200,
        );
        let event = client.handle_packet(&ack2, 51_000);
        assert!(matches!(event, DhcpEvent::Renewed(_, lease) if lease.expires_at_ms == 251_000));
        assert_eq!(client.state(), DhcpState::Bound);
    }

    #[test]
    fn nak_drops_lease_and_restarts() {
        let mac = MacAddr([0x52, 0x54, 0, 1, 2, 3]);
        let mut client = DhcpClient::new(&config(), mac, 13);
        client.on_link_up(0);
        let discover = client.take_outbox().unwrap();
        let offer = test_server_reply(
            &discover.payload,
            DHCP_MSG_OFFER,
            Ipv4Addr::new(10, 0, 2, 15),
            Ipv4Addr::new(10, 0, 2, 2),
            100,
        );
        client.handle_packet(&offer, 0);
        let request = client.take_outbox().unwrap();
        let nak = test_server_reply(
            &request.payload,
            DHCP_MSG_NAK,
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::new(10, 0, 2, 2),
            0,
        );
        assert_eq!(client.handle_packet(&nak, 10), DhcpEvent::None);
        assert_eq!(client.state(), DhcpState::Init);
        client.poll(10);
        assert_eq!(client.state(), DhcpState::Selecting);
        assert!(client.take_outbox().is_some());
    }

    #[test]
    fn mask_validation() {
        assert_eq!(prefix_from_mask(Ipv4Addr::new(255, 255, 255, 0)), Some(24));
        assert_eq!(prefix_from_mask(Ipv4Addr::new(255, 255, 0, 0)), Some(16));
        assert_eq!(prefix_from_mask(Ipv4Addr::new(255, 0, 255, 0)), None);
    }
}
