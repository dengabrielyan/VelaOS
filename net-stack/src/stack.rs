use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::arp::{
    build_arp, parse_arp, ArpOp, ArpPacket, ArpTable, ArpView,
};
use crate::dhcp::{
    build_lease_config, DhcpClient, DhcpDatagram, DhcpEvent, DhcpLease, DhcpState,
    DHCP_CLIENT_PORT, DHCP_SERVER_PORT,
};
use crate::dns::{
    build_query, encode_name, parse_response, DnsResponseError, EncodedName,
};
use crate::ether::{
    build_ethernet, parse_ethernet, ETH_TYPE_ARP, ETH_TYPE_IPV4, MAX_FRAME_LEN,
};
use crate::link::{FrameQueue, Link, TxResult};
use crate::tcp::{
    build_tcp_segment, TcpCounters, TcpHandle, TcpManager, TcpReadResult, TcpState,
    TcpTuning, TcpView, TcpWriteResult,
};
use crate::types::{
    DnsError, IpMode, Ipv4Addr, MacAddr, NetConfig, NetError, NetStats, StackConfig,
};
use crate::udp::{
    build_udp, parse_udp, UdpHandle, UdpManager, UdpParseError, UdpRecvResult,
    UDP_MAX_PAYLOAD,
};
use crate::util::{
    checksum_bytes, checksum_valid, read_u16, transport_checksum, write_u16,
};

const RX_BUDGET: usize = 32;
const TX_BUDGET: usize = 64;
const TCP_TX_BUDGET: usize = 64;
const DNS_ATTEMPT_TIMEOUT_MS: u64 = 2_000;
const DNS_ATTEMPTS_PER_SERVER: u8 = 2;
const DNS_QUERY_RETENTION_MS: u64 = 60_000;
const DNS_CACHE_MAX: usize = 64;
const DNS_CACHE_TTL_CAP_SECS: u32 = 7 * 24 * 60 * 60;
const DNS_MAX_QUERIES: usize = 16;
const IPV4_MIN_HEADER: usize = 20;
const IPV4_MAX_PAYLOAD: usize = 1480;
const IPV4_TTL: u8 = 64;
const IP_PROTO_ICMP: u8 = 1;
const IP_PROTO_TCP: u8 = 6;
const IP_PROTO_UDP: u8 = 17;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkState {
    #[default]
    NoInterface,
    Down,
    Up,
}

impl LinkState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoInterface => "no-interface",
            Self::Down => "down",
            Self::Up => "up",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteInfo {
    pub destination: Ipv4Addr,
    pub prefix_len: u8,
    pub gateway: Option<Ipv4Addr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResolveId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsQueryState {
    Pending,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvePoll {
    Pending,
    Ready(Ipv4Addr),
    Failed(DnsError),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DnsView {
    pub id: ResolveId,
    pub host: String,
    pub state: DnsQueryState,
    pub ip: Option<Ipv4Addr>,
    pub error: Option<DnsError>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetStatus {
    pub link: LinkState,
    pub mac: MacAddr,
    pub configured: bool,
    pub config: Option<NetConfig>,
    pub mode: IpMode,
    pub dhcp: DhcpState,
    pub dhcp_lease: Option<DhcpLease>,
    pub dhcp_error: Option<&'static str>,
    pub routes: Vec<RouteInfo>,
    pub arp: Vec<ArpView>,
    pub stats: NetStats,
    pub tcp: Vec<TcpView>,
    pub dns_queries: Vec<DnsView>,
    pub dns_cache_entries: usize,
    pub dns_last_error: Option<DnsError>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollReport {
    pub link_changed: bool,
    pub link: LinkState,
    pub rx_frames: usize,
    pub tx_frames: usize,
    pub rx_bytes: usize,
    pub tx_bytes: usize,
    pub pending_tx: usize,
    pub tcp_active: usize,
}

#[derive(Clone, Debug)]
struct DnsCacheEntry {
    host: String,
    ip: Ipv4Addr,
    expires_at_ms: u64,
    stored_at_ms: u64,
}

#[derive(Clone, Debug)]
struct DnsQuery {
    id: ResolveId,
    host: String,
    canonical: String,
    encoded: EncodedName,
    txid: u16,
    state: DnsQueryState,
    result: Option<Ipv4Addr>,
    error: Option<DnsError>,
    servers: Vec<Ipv4Addr>,
    server_index: usize,
    udp_handle: Option<UdpHandle>,
    udp_port: Option<u16>,
    attempts: u8,
    deadline_ms: u64,
    updated_ms: u64,
}

#[derive(Default)]
struct DnsState {
    next_id: u32,
    queries: Vec<DnsQuery>,
    cache: Vec<DnsCacheEntry>,
    last_error: Option<DnsError>,
}

pub struct NetStack {
    config: StackConfig,
    link_state: LinkState,
    mac: MacAddr,
    observed_interface: bool,
    configured: Option<NetConfig>,
    dhcp: DhcpClient,
    arp: ArpTable,
    udp: UdpManager,
    tcp: TcpManager,
    dns: DnsState,
    txq: FrameQueue,
    stats: NetStats,
    rng: u32,
    next_ip_id: u16,
    now_ms: u64,
}

impl NetStack {
    pub fn new(config: StackConfig) -> Self {
        Self::with_seed(config, 0x52c7_19e3)
    }

    /// Construct with caller-provided entropy for DHCP XIDs, DNS TXIDs and
    /// TCP initial sequence numbers. The kernel adapter mixes RTC/TSC here.
    pub fn with_seed(config: StackConfig, seed: u32) -> Self {
        let seed = if seed == 0 { 0x1357_9bdf } else { seed };
        let configured = match config.mode {
            IpMode::Static(net) => Some(net),
            IpMode::Dhcp => None,
        };
        Self {
            dhcp: DhcpClient::new(&config, MacAddr::ZERO, seed ^ 0x91e1_0da5),
            tcp: TcpManager::new(seed ^ 0x7f4a_7c15, TcpTuning::default()),
            config,
            link_state: LinkState::NoInterface,
            mac: MacAddr::ZERO,
            observed_interface: false,
            configured,
            arp: ArpTable::new(),
            udp: UdpManager::new(),
            dns: DnsState::default(),
            txq: FrameQueue::new(128, 256 * 1024),
            stats: NetStats::default(),
            rng: seed,
            next_ip_id: 1,
            now_ms: 0,
        }
    }

    pub fn config(&self) -> &StackConfig {
        &self.config
    }

    pub fn link_state(&self) -> LinkState {
        self.link_state
    }

    pub fn mac(&self) -> MacAddr {
        self.mac
    }

    pub fn ipv4_config(&self) -> Option<NetConfig> {
        self.configured
    }

    pub fn dhcp_state(&self) -> DhcpState {
        self.dhcp.state()
    }

    pub fn dhcp_lease(&self) -> Option<DhcpLease> {
        self.dhcp.lease()
    }

    pub fn dhcp_error(&self) -> Option<&'static str> {
        self.dhcp.last_error()
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn status(&self) -> NetStatus {
        let mut stats = self.stats;
        let counters: TcpCounters = self.tcp.counters;
        stats.tcp_retransmits = counters.retransmits;
        stats.tcp_resets = counters.resets;
        stats.tcp_timeouts = counters.timeouts;
        let mut routes = Vec::new();
        if let Some(config) = self.configured {
            if let Some(gateway) = config.gateway {
                routes.push(RouteInfo {
                    destination: Ipv4Addr::UNSPECIFIED,
                    prefix_len: 0,
                    gateway: Some(gateway),
                });
            }
            let mask = config.netmask();
            routes.push(RouteInfo {
                destination: Ipv4Addr::from_u32(config.ip.to_u32() & mask.to_u32()),
                prefix_len: config.prefix_len,
                gateway: None,
            });
        }
        let dns_queries = self
            .dns
            .queries
            .iter()
            .map(|query| DnsView {
                id: query.id,
                host: query.host.clone(),
                state: query.state,
                ip: query.result,
                error: query.error,
            })
            .collect();
        NetStatus {
            link: self.link_state,
            mac: self.mac,
            configured: self.configured.is_some(),
            config: self.configured,
            mode: self.config.mode,
            dhcp: self.dhcp.state(),
            dhcp_lease: self.dhcp.lease(),
            dhcp_error: self.dhcp.last_error(),
            routes,
            arp: self.arp.views(),
            stats,
            tcp: self.tcp.views(),
            dns_queries,
            dns_cache_entries: self
                .dns
                .cache
                .iter()
                .filter(|entry| entry.expires_at_ms > self.now_ms)
                .count(),
            dns_last_error: self.dns.last_error,
        }
    }

    /// Stable multi-line status used by the shell/GUI and serial QA markers.
    pub fn format_status(&self) -> String {
        let status = self.status();
        let mut out = String::new();
        let _ = writeln!(
            out,
            "network: link={} mac={}",
            status.link.as_str(),
            status.mac
        );
        match status.config {
            Some(config) => {
                let mode = match status.mode {
                    IpMode::Static(_) => "static",
                    IpMode::Dhcp => "dhcp",
                };
                let gateway = match config.gateway {
                    Some(gateway) => format!("{}", gateway),
                    None => "none".to_string(),
                };
                let _ = writeln!(
                    out,
                    "network: ipv4={}/{} netmask={} gateway={} mode={}",
                    config.ip,
                    config.prefix_len,
                    config.netmask(),
                    gateway,
                    mode
                );
            }
            None => {
                let mode = match status.mode {
                    IpMode::Static(_) => "static",
                    IpMode::Dhcp => "dhcp",
                };
                let _ = writeln!(out, "network: ipv4=none mode={}", mode);
            }
        }
        let dns_list = match status.config {
            Some(config) => config
                .dns_servers()
                .map(|ip| ip.to_string())
                .collect::<Vec<_>>()
                .join(","),
            None => String::new(),
        };
        let pending_dns = status
            .dns_queries
            .iter()
            .filter(|query| query.state == DnsQueryState::Pending)
            .count();
        let _ = writeln!(
            out,
            "network: dns={} cache={} pending={}",
            if dns_list.is_empty() {
                "none"
            } else {
                dns_list.as_str()
            },
            status.dns_cache_entries,
            pending_dns
        );
        match status.dhcp {
            DhcpState::Disabled => {
                let _ = writeln!(out, "network: dhcp disabled");
            }
            state => {
                if let Some(lease) = status.dhcp_lease {
                    let _ = writeln!(
                        out,
                        "network: dhcp {} lease_ms={} renew_in_ms={} rebind_in_ms={} expires_in_ms={}",
                        state.as_str(),
                        lease.lease_ms,
                        lease.renew_at_ms.saturating_sub(self.now_ms),
                        lease.rebind_at_ms.saturating_sub(self.now_ms),
                        lease.expires_at_ms.saturating_sub(self.now_ms)
                    );
                } else {
                    let _ = writeln!(out, "network: dhcp {}", state.as_str());
                }
            }
        }
        if status.routes.is_empty() {
            let _ = writeln!(out, "network: route none");
        }
        for route in &status.routes {
            if let Some(gateway) = route.gateway {
                let _ = writeln!(
                    out,
                    "network: route {}/{} via {}",
                    route.destination, route.prefix_len, gateway
                );
            } else {
                let _ = writeln!(
                    out,
                    "network: route {}/{} direct",
                    route.destination, route.prefix_len
                );
            }
        }
        if status.arp.is_empty() {
            let _ = writeln!(out, "network: arp none");
        }
        for entry in &status.arp {
            let mac = match entry.mac {
                Some(mac) => mac.to_string(),
                None => "pending".to_string(),
            };
            let state = if entry.mac.is_some() {
                "resolved"
            } else {
                "pending"
            };
            let _ = writeln!(
                out,
                "network: arp {} {} state={} queued={}",
                entry.ip, mac, state, entry.pending_packets
            );
        }
        if status.tcp.is_empty() {
            let _ = writeln!(out, "network: tcp none");
        }
        for conn in &status.tcp {
            let _ = writeln!(
                out,
                "network: tcp handle={} state={} local_port={} remote={}:{} txq={} rxq={} retrans={}",
                conn.handle.0,
                conn.state.as_str(),
                conn.local_port,
                conn.remote_ip,
                conn.remote_port,
                conn.send_queued,
                conn.recv_queued,
                conn.retransmits
            );
        }
        let stats = &status.stats;
        let _ = writeln!(
            out,
            "network: stats rx_frames={} tx_frames={} rx_bytes={} tx_bytes={} rx_errors={} tx_errors={} drops={} arp_tx={} ip_rx={} ip_tx={} udp_rx={} udp_tx={} tcp_rx={} tcp_tx={} tcp_retrans={} tcp_reset={} tcp_timeout={} dns_q={} dns_r={} dns_err={} dhcp_tx={} dhcp_rx={}",
            stats.rx_frames,
            stats.tx_frames,
            stats.rx_bytes,
            stats.tx_bytes,
            stats.rx_errors,
            stats.tx_errors,
            stats.tx_dropped,
            stats.arp_requests,
            stats.ip_rx,
            stats.ip_tx,
            stats.udp_rx,
            stats.udp_tx,
            stats.tcp_rx,
            stats.tcp_tx,
            stats.tcp_retransmits,
            stats.tcp_resets,
            stats.tcp_timeouts,
            stats.dns_queries,
            stats.dns_responses,
            stats.dns_errors,
            stats.dhcp_tx,
            stats.dhcp_rx
        );
        if let Some(error) = status.dns_last_error {
            let _ = writeln!(out, "network: dns_error={}", error.as_str());
        }
        out
    }

    fn next_random(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = if x == 0 { 0x5bd1_e995 } else { x };
        x
    }

    /// Non-blocking stack pump. Reads at most [`RX_BUDGET`] frames, advances
    /// every timer and attempts at most [`TX_BUDGET`] hardware sends. It
    /// never waits for a peer or for link state.
    pub fn poll(&mut self, link: &mut dyn Link, now_ms: u64) -> PollReport {
        self.now_ms = now_ms;
        let link_mac = link.mac();
        if !self.observed_interface {
            self.observed_interface = true;
            self.mac = link_mac;
            self.dhcp.set_mac(link_mac);
            if link_mac == MacAddr::ZERO {
                self.link_state = LinkState::NoInterface;
            }
        } else if link_mac != MacAddr::ZERO && link_mac != self.mac {
            self.mac = link_mac;
            self.dhcp.set_mac(link_mac);
            self.arp.clear();
            self.txq.clear();
        }

        let link_up = link.link_up() && self.mac != MacAddr::ZERO;
        let desired = if self.mac == MacAddr::ZERO {
            LinkState::NoInterface
        } else if link_up {
            LinkState::Up
        } else {
            LinkState::Down
        };
        let previous = self.link_state;
        let link_changed = previous != LinkState::Up && desired == LinkState::Up
            || previous == LinkState::Up && desired != LinkState::Up
            || (previous == LinkState::NoInterface && desired == LinkState::Down);
        self.link_state = desired;
        if previous != LinkState::Up && desired == LinkState::Up {
            self.handle_link_up(now_ms);
        } else if previous == LinkState::Up && desired != LinkState::Up {
            self.handle_link_down(now_ms);
        }

        let mut report = PollReport {
            link_changed,
            link: desired,
            ..PollReport::default()
        };
        if desired != LinkState::Up {
            report.pending_tx = self.txq.len();
            report.tcp_active = self.tcp.active_count();
            return report;
        }

        let mut rx_buf = [0u8; MAX_FRAME_LEN + 4];
        while report.rx_frames < RX_BUDGET {
            match link.recv(&mut rx_buf) {
                Ok(Some(len)) => {
                    if len < 14 || len > MAX_FRAME_LEN + 4 {
                        self.stats.rx_errors += 1;
                        continue;
                    }
                    self.stats.rx_frames += 1;
                    self.stats.rx_bytes += len as u64;
                    report.rx_frames += 1;
                    report.rx_bytes += len;
                    self.handle_ethernet(&rx_buf[..len], now_ms);
                }
                Ok(None) => break,
                Err(_) => {
                    self.stats.rx_errors += 1;
                    break;
                }
            }
        }

        let dhcp_event = self.dhcp.poll(now_ms);
        self.apply_dhcp_event(dhcp_event, now_ms);
        self.drain_dhcp_outbox(now_ms);
        self.poll_dns_timers(now_ms);
        self.tcp.poll(now_ms);
        self.flush_tcp_outbox(now_ms);
        self.emit_arp_due(now_ms);
        self.flush_tx(link, &mut report);
        report.pending_tx = self.txq.len();
        report.tcp_active = self.tcp.active_count();
        report
    }

    /// Abort all in-flight network work when the dedicated worker thread is
    /// shutting down. Pending DNS queries fail with `Cancelled`, TCP sockets
    /// emit RST/enter `Reset`, UDP sockets and queued frames are dropped.
    /// Safe to call repeatedly from the single NetStack worker thread.
    pub fn shutdown(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
        self.txq.clear();
        self.arp.clear();
        self.udp.clear();
        self.tcp.reset_all();
        self.fail_pending_dns(now_ms, DnsError::Cancelled);
        self.link_state = LinkState::NoInterface;
    }

    fn handle_link_up(&mut self, now_ms: u64) {
        self.txq.clear();
        self.arp.clear();
        match self.config.mode {
            IpMode::Static(config) => {
                self.configured = Some(config);
                self.tcp.reset_all();
            }
            IpMode::Dhcp => {
                self.dhcp.on_link_up(now_ms);
                if let Some(lease) = self.dhcp.lease() {
                    self.configured = Some(build_lease_config(lease));
                } else {
                    self.configured = None;
                }
            }
        }
    }

    fn handle_link_down(&mut self, now_ms: u64) {
        self.txq.clear();
        self.arp.clear();
        self.tcp.reset_all();
        self.fail_pending_dns(now_ms, DnsError::NetworkDown);
        self.dhcp.on_link_down();
        if matches!(self.config.mode, IpMode::Dhcp) && self.dhcp.lease().is_none() {
            self.configured = None;
        }
    }

    fn queue_frame(&mut self, frame: Vec<u8>) -> bool {
        if self.txq.push(frame) {
            true
        } else {
            self.stats.tx_dropped += 1;
            self.stats.queue_drops += 1;
            false
        }
    }

    fn queue_ipv4_frame(&mut self, dst_mac: MacAddr, ip_packet: &[u8]) -> bool {
        let frame = build_ethernet(dst_mac, self.mac, ETH_TYPE_IPV4, ip_packet);
        self.queue_frame(frame)
    }

    fn emit_arp(&mut self, dst_mac: MacAddr, packet: ArpPacket) -> bool {
        let payload = build_arp(packet);
        let frame = build_ethernet(dst_mac, self.mac, ETH_TYPE_ARP, &payload);
        self.queue_frame(frame)
    }

    fn send_arp_request(&mut self, target: Ipv4Addr, now_ms: u64) {
        let sender_ip = self
            .configured
            .map(|config| config.ip)
            .unwrap_or(Ipv4Addr::UNSPECIFIED);
        let _ = now_ms;
        if self.emit_arp(
            MacAddr::BROADCAST,
            ArpPacket {
                op: ArpOp::Request,
                sender_mac: self.mac,
                sender_ip,
                target_mac: MacAddr::ZERO,
                target_ip: target,
            },
        ) {
            self.stats.arp_requests += 1;
        }
    }

    fn emit_arp_due(&mut self, now_ms: u64) {
        let (requests, dropped) = self.arp.due_requests(now_ms);
        if dropped > 0 {
            self.stats.tx_dropped += dropped as u64;
            self.stats.queue_drops += dropped as u64;
        }
        for ip in requests {
            self.send_arp_request(ip, now_ms);
        }
    }

    fn handle_ethernet(&mut self, frame: &[u8], now_ms: u64) {
        let Some(eth) = parse_ethernet(frame) else {
            self.stats.rx_errors += 1;
            return;
        };
        if eth.dst != self.mac && !eth.dst.is_broadcast() {
            return;
        }
        match eth.ether_type {
            ETH_TYPE_ARP => self.handle_arp(eth.payload, now_ms),
            ETH_TYPE_IPV4 => self.handle_ipv4(eth.payload, now_ms),
            _ => {}
        }
    }

    fn handle_arp(&mut self, payload: &[u8], now_ms: u64) {
        let Some(packet) = parse_arp(payload) else {
            self.stats.rx_errors += 1;
            return;
        };
        if !packet.sender_ip.is_unspecified() {
            if let Some((was_pending, _)) =
                self.arp.learn(packet.sender_ip, packet.sender_mac, now_ms)
            {
                if was_pending {
                    self.flush_arp_pending(packet.sender_ip, now_ms);
                }
            }
        }
        if packet.op == ArpOp::Request {
            let Some(config) = self.configured else {
                return;
            };
            if packet.target_ip != config.ip {
                return;
            }
            let dst = if packet.sender_ip.is_unspecified()
                || packet.sender_mac.0 == [0; 6]
                || packet.sender_mac.is_group()
            {
                MacAddr::BROADCAST
            } else {
                packet.sender_mac
            };
            if self.emit_arp(
                dst,
                ArpPacket {
                    op: ArpOp::Reply,
                    sender_mac: self.mac,
                    sender_ip: config.ip,
                    target_mac: packet.sender_mac,
                    target_ip: packet.sender_ip,
                },
            ) {
                self.stats.arp_replies += 1;
            }
        }
    }

    fn flush_arp_pending(&mut self, ip: Ipv4Addr, now_ms: u64) {
        let Some(mac) = self.arp.lookup(ip, now_ms) else {
            return;
        };
        let packets = self.arp.take_pending(ip);
        for packet in packets {
            if !self.queue_ipv4_frame(mac, &packet) {
                // queue_ipv4_frame already accounted the drop.
            }
        }
    }

    fn send_ipv4_packet(
        &mut self,
        src: Ipv4Addr,
        dst: Ipv4Addr,
        protocol: u8,
        payload: &[u8],
        now_ms: u64,
    ) -> bool {
        if payload.len() > IPV4_MAX_PAYLOAD {
            self.stats.ip_dropped += 1;
            return false;
        }
        let total_len = IPV4_MIN_HEADER + payload.len();
        let mut packet = vec![0u8; total_len];
        packet[0] = 0x45;
        packet[1] = 0;
        write_u16(&mut packet, 2, total_len as u16);
        let id = self.next_ip_id;
        self.next_ip_id = self.next_ip_id.wrapping_add(1);
        write_u16(&mut packet, 4, id);
        write_u16(&mut packet, 6, 0x4000); // DF, no fragmentation
        packet[8] = IPV4_TTL;
        packet[9] = protocol;
        write_u16(&mut packet, 10, 0);
        packet[12..16].copy_from_slice(&src.0);
        packet[16..20].copy_from_slice(&dst.0);
        let header_sum = checksum_bytes(&packet[..IPV4_MIN_HEADER]);
        write_u16(&mut packet, 10, header_sum);
        packet[IPV4_MIN_HEADER..].copy_from_slice(payload);

        let config = self.configured;
        let is_broadcast = dst.is_broadcast()
            || config.is_some_and(|cfg| {
                cfg.prefix_len <= 30 && dst == cfg.subnet_broadcast()
            });
        if is_broadcast {
            if !self.queue_ipv4_frame(MacAddr::BROADCAST, &packet) {
                self.stats.ip_dropped += 1;
                return false;
            }
            self.stats.ip_tx += 1;
            return true;
        }
        let Some(config) = config else {
            self.stats.ip_dropped += 1;
            return false;
        };
        let next_hop = if config.contains(dst) {
            dst
        } else if let Some(gateway) = config.gateway {
            gateway
        } else {
            self.stats.ip_dropped += 1;
            return false;
        };
        if let Some(mac) = self.arp.lookup(next_hop, now_ms) {
            if !self.queue_ipv4_frame(mac, &packet) {
                self.stats.ip_dropped += 1;
                return false;
            }
            self.stats.ip_tx += 1;
            true
        } else if self.arp.queue_packet(next_hop, packet, now_ms) {
            self.stats.ip_tx += 1;
            true
        } else {
            self.stats.ip_dropped += 1;
            self.stats.queue_drops += 1;
            false
        }
    }

    fn handle_ipv4(&mut self, packet: &[u8], now_ms: u64) {
        if packet.len() < IPV4_MIN_HEADER {
            self.stats.ip_dropped += 1;
            return;
        }
        if packet[0] >> 4 != 4 {
            self.stats.ip_dropped += 1;
            return;
        }
        let header_len = ((packet[0] & 0x0f) as usize) * 4;
        if header_len < IPV4_MIN_HEADER || header_len > packet.len() {
            self.stats.ip_dropped += 1;
            return;
        }
        let total_len = match read_u16(packet, 2) {
            Some(len) if len as usize >= header_len && len as usize <= packet.len() => len as usize,
            _ => {
                self.stats.ip_dropped += 1;
                return;
            }
        };
        if !checksum_valid(&packet[..header_len]) {
            self.stats.ip_dropped += 1;
            return;
        }
        let flags_frag = read_u16(packet, 6).unwrap_or(0);
        if flags_frag & 0x3fff != 0 {
            // Fragmentation/reassembly is intentionally unsupported and
            // counted rather than silently mis-parsed.
            self.stats.ip_dropped += 1;
            return;
        }
        let protocol = packet[9];
        let src = Ipv4Addr([packet[12], packet[13], packet[14], packet[15]]);
        let dst = Ipv4Addr([packet[16], packet[17], packet[18], packet[19]]);
        if src.is_broadcast() || src.is_multicast() || src.is_unspecified() && protocol == IP_PROTO_TCP {
            self.stats.ip_dropped += 1;
            return;
        }
        let payload = &packet[header_len..total_len];

        let unicast_to_us = self
            .configured
            .is_some_and(|config| dst == config.ip);
        let dhcp_datagram = protocol == IP_PROTO_UDP
            && payload.len() >= 8
            && read_u16(payload, 2) == Some(DHCP_CLIENT_PORT);
        let broadcast_ok = if let Some(config) = self.configured {
            dst.is_broadcast() || (config.prefix_len <= 30 && dst == config.subnet_broadcast())
        } else {
            dst.is_broadcast()
        };
        if !unicast_to_us && !(dhcp_datagram && broadcast_ok) {
            // Before DHCP binds, also accept a unicast server reply addressed
            // to the offered address, but only for the DHCP client port.
            if !(self.configured.is_none()
                && dhcp_datagram
                && payload.len() >= 8
                && read_u16(payload, 0) == Some(DHCP_SERVER_PORT))
            {
                return;
            }
        }
        self.stats.ip_rx += 1;
        match protocol {
            IP_PROTO_UDP => self.handle_udp(src, dst, payload, now_ms),
            IP_PROTO_TCP => {
                if !unicast_to_us {
                    self.stats.ip_dropped += 1;
                    return;
                }
                if payload.len() < 20 || transport_checksum(src, dst, IP_PROTO_TCP, payload) != 0 {
                    self.stats.ip_dropped += 1;
                    return;
                }
                self.stats.tcp_rx += 1;
                self.tcp.on_segment(src, dst, payload, now_ms);
            }
            IP_PROTO_ICMP => {
                if unicast_to_us {
                    self.handle_icmp(src, dst, payload, now_ms);
                }
            }
            _ => {}
        }
    }

    fn handle_icmp(
        &mut self,
        src: Ipv4Addr,
        dst: Ipv4Addr,
        payload: &[u8],
        now_ms: u64,
    ) {
        if payload.len() < 8 || payload[0] != 8 || payload[1] != 0 {
            return;
        }
        if checksum_bytes(payload) != 0 {
            return;
        }
        let mut reply = payload.to_vec();
        reply[0] = 0;
        reply[1] = 0;
        reply[2] = 0;
        reply[3] = 0;
        let sum = checksum_bytes(&reply);
        write_u16(&mut reply, 2, sum);
        if self.send_ipv4_packet(dst, src, IP_PROTO_ICMP, &reply, now_ms) {
            self.stats.icmp_echo_replies += 1;
        }
    }

    fn handle_udp(
        &mut self,
        src: Ipv4Addr,
        dst: Ipv4Addr,
        segment: &[u8],
        now_ms: u64,
    ) {
        let parsed = match parse_udp(segment, src, dst) {
            Ok(packet) => packet,
            Err(UdpParseError::Checksum) => {
                self.stats.udp_checksum_errors += 1;
                self.stats.udp_dropped += 1;
                return;
            }
            Err(UdpParseError::Malformed) => {
                self.stats.udp_dropped += 1;
                return;
            }
        };
        self.stats.udp_rx += 1;
        let src_port = parsed.src_port;
        let dst_port = parsed.dst_port;
        let payload = parsed.payload;
        if dst_port == DHCP_CLIENT_PORT && src_port == DHCP_SERVER_PORT {
            self.stats.dhcp_rx += 1;
            let event = self.dhcp.handle_packet(payload, now_ms);
            self.apply_dhcp_event(event, now_ms);
            self.drain_dhcp_outbox(now_ms);
            return;
        }
        if src_port == 53 && self.handle_dns_response(src, dst_port, payload, now_ms) {
            return;
        }
        if !self.udp.deliver(dst_port, src, src_port, payload) {
            self.stats.udp_dropped += 1;
        }
    }

    fn apply_dhcp_event(&mut self, event: DhcpEvent, now_ms: u64) {
        match event {
            DhcpEvent::None => {}
            DhcpEvent::Acquired(config, _) | DhcpEvent::Renewed(config, _) => {
                let old = self.configured;
                self.configured = Some(config);
                if old != Some(config) {
                    self.on_config_changed(now_ms);
                }
            }
            DhcpEvent::Lost => {
                let had_config = self.configured.is_some();
                self.configured = None;
                if had_config {
                    self.on_config_lost(now_ms);
                }
            }
        }
    }

    fn on_config_changed(&mut self, now_ms: u64) {
        self.txq.clear();
        self.arp.clear();
        self.tcp.reset_all();
        self.fail_pending_dns(now_ms, DnsError::NetworkDown);
        if let Some(config) = self.configured {
            if let Some(gateway) = config.gateway {
                if config.contains(gateway) {
                    self.send_arp_request(gateway, now_ms);
                }
            }
        }
    }

    fn on_config_lost(&mut self, now_ms: u64) {
        self.txq.clear();
        self.arp.clear();
        self.tcp.reset_all();
        self.fail_pending_dns(now_ms, DnsError::NetworkDown);
    }

    fn drain_dhcp_outbox(&mut self, now_ms: u64) {
        while let Some(datagram) = self.dhcp.take_outbox() {
            let DhcpDatagram {
                destination,
                ciaddr,
                payload,
                ..
            } = datagram;
            let Some(segment) = build_udp(
                ciaddr,
                destination,
                DHCP_CLIENT_PORT,
                DHCP_SERVER_PORT,
                &payload,
            ) else {
                continue;
            };
            if self.send_ipv4_packet(ciaddr, destination, IP_PROTO_UDP, &segment, now_ms) {
                self.stats.udp_tx += 1;
                self.stats.dhcp_tx += 1;
            }
        }
    }

    fn send_udp_from_local_port(
        &mut self,
        local_port: u16,
        dst_ip: Ipv4Addr,
        dst_port: u16,
        payload: &[u8],
        now_ms: u64,
    ) -> bool {
        let Some(config) = self.configured else {
            return false;
        };
        let Some(segment) = build_udp(config.ip, dst_ip, local_port, dst_port, payload) else {
            return false;
        };
        if self.send_ipv4_packet(config.ip, dst_ip, IP_PROTO_UDP, &segment, now_ms) {
            self.stats.udp_tx += 1;
            true
        } else {
            false
        }
    }

    fn flush_tcp_outbox(&mut self, now_ms: u64) {
        for _ in 0..TCP_TX_BUDGET {
            let Some(datagram) = self.tcp.pop_outbound() else {
                break;
            };
            let Some(config) = self.configured else {
                continue;
            };
            let mut segment = build_tcp_segment(
                datagram.local_port,
                datagram.remote_port,
                datagram.seq,
                datagram.ack,
                datagram.flags,
                datagram.window,
                datagram.mss_option,
                &datagram.payload,
            );
            let sum = transport_checksum(config.ip, datagram.remote_ip, IP_PROTO_TCP, &segment);
            write_u16(&mut segment, 16, sum);
            if self.send_ipv4_packet(
                config.ip,
                datagram.remote_ip,
                IP_PROTO_TCP,
                &segment,
                now_ms,
            ) {
                self.stats.tcp_tx += 1;
            }
        }
    }

    fn flush_tx(&mut self, link: &mut dyn Link, report: &mut PollReport) {
        for _ in 0..TX_BUDGET {
            let Some(frame) = self.txq.front() else {
                break;
            };
            let len = frame.len();
            match link.send(frame) {
                Ok(TxResult::Sent) => {
                    let _ = self.txq.pop();
                    self.stats.tx_frames += 1;
                    self.stats.tx_bytes += len as u64;
                    report.tx_frames += 1;
                    report.tx_bytes += len;
                }
                Ok(TxResult::WouldBlock) => break,
                Err(_) => {
                    let _ = self.txq.pop();
                    self.stats.tx_errors += 1;
                    self.stats.tx_dropped += 1;
                    break;
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Public UDP API
    // ------------------------------------------------------------------

    pub fn udp_bind(&mut self, local_port: u16) -> Result<UdpHandle, NetError> {
        self.udp.bind(local_port)
    }

    pub fn udp_local_port(&self, handle: UdpHandle) -> Option<u16> {
        self.udp.local_port(handle)
    }

    pub fn udp_send(
        &mut self,
        handle: UdpHandle,
        dst_ip: Ipv4Addr,
        dst_port: u16,
        payload: &[u8],
    ) -> Result<(), NetError> {
        let Some(local_port) = self.udp.local_port(handle) else {
            return Err(NetError::UnknownHandle);
        };
        if dst_port == 0 {
            return Err(NetError::InvalidArgument);
        }
        if payload.len() > UDP_MAX_PAYLOAD {
            return Err(NetError::BufferTooSmall);
        }
        if self.link_state != LinkState::Up {
            return Err(NetError::NoLink);
        }
        let Some(config) = self.configured else {
            return Err(NetError::NetworkDown);
        };
        let Some(segment) = build_udp(config.ip, dst_ip, local_port, dst_port, payload) else {
            return Err(NetError::BufferTooSmall);
        };
        if self.send_ipv4_packet(config.ip, dst_ip, IP_PROTO_UDP, &segment, self.now_ms) {
            self.stats.udp_tx += 1;
            Ok(())
        } else {
            Err(NetError::QueueFull)
        }
    }

    pub fn udp_recv(&mut self, handle: UdpHandle, out: &mut [u8]) -> UdpRecvResult {
        self.udp.recv(handle, out)
    }

    pub fn udp_close(&mut self, handle: UdpHandle) -> bool {
        self.udp.close(handle)
    }

    // ------------------------------------------------------------------
    // Public TCP API (poll-driven streams)
    // ------------------------------------------------------------------

    pub fn tcp_connect_start(
        &mut self,
        remote_ip: Ipv4Addr,
        remote_port: u16,
        now_ms: u64,
    ) -> Result<TcpHandle, NetError> {
        if self.link_state != LinkState::Up {
            return Err(NetError::NoLink);
        }
        let Some(config) = self.configured else {
            return Err(NetError::NetworkDown);
        };
        self.now_ms = now_ms;
        self.tcp.connect(config.ip, remote_ip, remote_port, now_ms)
    }

    pub fn tcp_write(&mut self, handle: TcpHandle, data: &[u8]) -> TcpWriteResult {
        self.tcp.write(handle, data)
    }

    pub fn tcp_read(&mut self, handle: TcpHandle, out: &mut [u8]) -> TcpReadResult {
        self.tcp.read(handle, out)
    }

    pub fn tcp_state(&self, handle: TcpHandle) -> Option<TcpState> {
        self.tcp.state(handle)
    }

    pub fn tcp_close(&mut self, handle: TcpHandle) -> bool {
        self.tcp.close(handle)
    }

    pub fn tcp_abort(&mut self, handle: TcpHandle) -> bool {
        self.tcp.abort(handle)
    }

    pub fn tcp_release(&mut self, handle: TcpHandle) -> bool {
        self.tcp.release(handle)
    }

    // ------------------------------------------------------------------
    // Public DNS resolver API
    // ------------------------------------------------------------------

    fn prune_dns_cache(&mut self, now_ms: u64) {
        self.dns
            .cache
            .retain(|entry| entry.expires_at_ms > now_ms);
    }

    pub fn resolve_cached(&mut self, host: &str, now_ms: u64) -> Option<Ipv4Addr> {
        let trimmed = host.strip_suffix('.').unwrap_or(host);
        if let Some(ip) = Ipv4Addr::parse(trimmed) {
            return Some(ip);
        }
        let encoded = encode_name(host).ok()?;
        self.prune_dns_cache(now_ms);
        self.dns
            .cache
            .iter()
            .find(|entry| entry.host == encoded.canonical)
            .map(|entry| entry.ip)
    }

    pub fn resolve_start(
        &mut self,
        host: &str,
        now_ms: u64,
    ) -> Result<ResolveId, NetError> {
        self.now_ms = now_ms;
        let trimmed = host.strip_suffix('.').unwrap_or(host);
        let literal = Ipv4Addr::parse(trimmed);
        let encoded = match literal {
            Some(_) => EncodedName {
                canonical: trimmed.to_string(),
                wire: Vec::new(),
            },
            None => encode_name(host).map_err(NetError::Dns)?,
        };

        self.dns.queries.retain(|query| {
            query.state == DnsQueryState::Pending
                || now_ms.saturating_sub(query.updated_ms) < DNS_QUERY_RETENTION_MS
        });
        if self.dns.queries.len() >= DNS_MAX_QUERIES {
            if let Some(index) = self
                .dns
                .queries
                .iter()
                .position(|query| query.state != DnsQueryState::Pending)
            {
                let old = self.dns.queries.remove(index);
                if let Some(handle) = old.udp_handle {
                    self.udp.close(handle);
                }
            } else {
                return Err(NetError::QueueFull);
            }
        }
        let id = ResolveId(self.dns.next_id);
        self.dns.next_id = self.dns.next_id.wrapping_add(1).max(1);

        if let Some(ip) = literal {
            self.dns.queries.push(DnsQuery {
                id,
                host: host.to_string(),
                canonical: encoded.canonical.clone(),
                encoded,
                txid: 0,
                state: DnsQueryState::Ready,
                result: Some(ip),
                error: None,
                servers: Vec::new(),
                server_index: 0,
                udp_handle: None,
                udp_port: None,
                attempts: 0,
                deadline_ms: 0,
                updated_ms: now_ms,
            });
            return Ok(id);
        }

        self.prune_dns_cache(now_ms);
        if let Some(entry) = self
            .dns
            .cache
            .iter()
            .find(|entry| entry.host == encoded.canonical)
        {
            let ip = entry.ip;
            self.dns.queries.push(DnsQuery {
                id,
                host: host.to_string(),
                canonical: encoded.canonical.clone(),
                encoded,
                txid: 0,
                state: DnsQueryState::Ready,
                result: Some(ip),
                error: None,
                servers: Vec::new(),
                server_index: 0,
                udp_handle: None,
                udp_port: None,
                attempts: 0,
                deadline_ms: 0,
                updated_ms: now_ms,
            });
            return Ok(id);
        }

        if self.link_state != LinkState::Up {
            return Err(NetError::Dns(DnsError::NetworkDown));
        }
        let Some(config) = self.configured else {
            return Err(NetError::Dns(DnsError::NetworkDown));
        };
        let mut servers = Vec::new();
        for server in config.dns_servers() {
            if !servers.contains(&server) {
                servers.push(server);
            }
        }
        if servers.is_empty() {
            return Err(NetError::Dns(DnsError::NoDns));
        }
        let udp_handle = self.udp.bind(0)?;
        let udp_port = self.udp.local_port(udp_handle).unwrap_or(0);
        let mut txid = (self.next_random() & 0xffff) as u16;
        if txid == 0 {
            txid = 1;
        }
        self.dns.queries.push(DnsQuery {
            id,
            host: host.to_string(),
            canonical: encoded.canonical.clone(),
            encoded,
            txid,
            state: DnsQueryState::Pending,
            result: None,
            error: None,
            servers,
            server_index: 0,
            udp_handle: Some(udp_handle),
            udp_port: Some(udp_port),
            attempts: 1,
            deadline_ms: now_ms.saturating_add(DNS_ATTEMPT_TIMEOUT_MS),
            updated_ms: now_ms,
        });
        let index = self.dns.queries.len() - 1;
        let _ = self.dns_send_query(index, now_ms);
        Ok(id)
    }

    pub fn resolve_poll(&self, id: ResolveId) -> ResolvePoll {
        let Some(query) = self.dns.queries.iter().find(|query| query.id == id) else {
            return ResolvePoll::Unknown;
        };
        match query.state {
            DnsQueryState::Pending => ResolvePoll::Pending,
            DnsQueryState::Ready => ResolvePoll::Ready(
                query.result.unwrap_or(Ipv4Addr::UNSPECIFIED),
            ),
            DnsQueryState::Failed => ResolvePoll::Failed(
                query.error.unwrap_or(DnsError::BadResponse),
            ),
        }
    }

    pub fn resolve_cancel(&mut self, id: ResolveId) -> bool {
        let Some(index) = self.dns.queries.iter().position(|query| query.id == id) else {
            return false;
        };
        let query = self.dns.queries.remove(index);
        if let Some(handle) = query.udp_handle {
            self.udp.close(handle);
        }
        true
    }

    fn dns_send_query(&mut self, index: usize, now_ms: u64) -> bool {
        let Some(query) = self.dns.queries.get(index) else {
            return false;
        };
        if query.state != DnsQueryState::Pending {
            return false;
        }
        let Some(server) = query.servers.get(query.server_index).copied() else {
            return false;
        };
        let Some(port) = query.udp_port else {
            return false;
        };
        let packet = build_query(query.txid, &query.encoded);
        if self.send_udp_from_local_port(port, server, 53, &packet, now_ms) {
            self.stats.dns_queries += 1;
            true
        } else {
            false
        }
    }

    fn finish_dns_query(
        &mut self,
        index: usize,
        result: Result<(Ipv4Addr, u32), DnsError>,
        now_ms: u64,
    ) {
        let Some(query) = self.dns.queries.get(index) else {
            return;
        };
        let handle = query.udp_handle;
        let canonical = query.canonical.clone();
        if let Some(handle) = handle {
            self.udp.close(handle);
        }
        let query = &mut self.dns.queries[index];
        query.udp_handle = None;
        query.udp_port = None;
        query.updated_ms = now_ms;
        match result {
            Ok((ip, ttl_secs)) => {
                query.state = DnsQueryState::Ready;
                query.result = Some(ip);
                query.error = None;
                self.stats.dns_responses = self.stats.dns_responses.saturating_add(0);
                self.dns.last_error = None;
                if ttl_secs > 0 {
                    self.prune_dns_cache(now_ms);
                    if self.dns.cache.len() >= DNS_CACHE_MAX {
                        if let Some(oldest) = self
                            .dns
                            .cache
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, entry)| entry.stored_at_ms)
                            .map(|(index, _)| index)
                        {
                            self.dns.cache.remove(oldest);
                        }
                    }
                    let ttl_ms = (ttl_secs.min(DNS_CACHE_TTL_CAP_SECS) as u64)
                        .saturating_mul(1000);
                    self.dns.cache.retain(|entry| entry.host != canonical);
                    self.dns.cache.push(DnsCacheEntry {
                        host: canonical,
                        ip,
                        expires_at_ms: now_ms.saturating_add(ttl_ms),
                        stored_at_ms: now_ms,
                    });
                }
            }
            Err(error) => {
                query.state = DnsQueryState::Failed;
                query.error = Some(error);
                query.result = None;
                self.dns.last_error = Some(error);
                self.stats.dns_errors += 1;
            }
        }
    }

    fn dns_fail_or_next(&mut self, index: usize, error: DnsError, now_ms: u64) {
        let next_server = {
            let Some(query) = self.dns.queries.get(index) else {
                return;
            };
            if query.server_index + 1 < query.servers.len() {
                Some(query.server_index + 1)
            } else {
                None
            }
        };
        if let Some(next) = next_server {
            let query = &mut self.dns.queries[index];
            query.server_index = next;
            query.attempts = 1;
            query.deadline_ms = now_ms.saturating_add(DNS_ATTEMPT_TIMEOUT_MS);
            query.updated_ms = now_ms;
            let _ = self.dns_send_query(index, now_ms);
        } else {
            self.finish_dns_query(index, Err(error), now_ms);
        }
    }

    fn handle_dns_response(
        &mut self,
        src: Ipv4Addr,
        dst_port: u16,
        payload: &[u8],
        now_ms: u64,
    ) -> bool {
        let Some(index) = self.dns.queries.iter().position(|query| {
            query.state == DnsQueryState::Pending && query.udp_port == Some(dst_port)
        }) else {
            return false;
        };
        if payload.len() < 12 {
            return true;
        }
        let query = &self.dns.queries[index];
        if read_u16(payload, 0) != Some(query.txid) {
            return true;
        }
        let current_server = query.servers.get(query.server_index).copied();
        if current_server != Some(src) {
            return true;
        }
        self.stats.dns_responses += 1;
        let parsed = parse_response(payload, query.txid, &query.encoded);
        match parsed {
            Ok(answer) => {
                self.finish_dns_query(index, Ok((answer.ip, answer.ttl_secs)), now_ms);
            }
            Err(DnsResponseError::Error(error)) => {
                self.finish_dns_query(index, Err(error), now_ms);
            }
            Err(DnsResponseError::Retry(error)) => {
                self.dns.last_error = Some(error);
                self.dns_fail_or_next(index, error, now_ms);
            }
        }
        true
    }

    fn poll_dns_timers(&mut self, now_ms: u64) {
        let mut index = 0usize;
        while index < self.dns.queries.len() {
            let query = &self.dns.queries[index];
            if query.state != DnsQueryState::Pending || now_ms < query.deadline_ms {
                index += 1;
                continue;
            }
            if query.attempts < DNS_ATTEMPTS_PER_SERVER {
                self.dns.queries[index].attempts += 1;
                self.dns.queries[index].deadline_ms =
                    now_ms.saturating_add(DNS_ATTEMPT_TIMEOUT_MS);
                self.dns.queries[index].updated_ms = now_ms;
                let _ = self.dns_send_query(index, now_ms);
            } else if query.server_index + 1 < query.servers.len() {
                let next = query.server_index + 1;
                self.dns.queries[index].server_index = next;
                self.dns.queries[index].attempts = 1;
                self.dns.queries[index].deadline_ms =
                    now_ms.saturating_add(DNS_ATTEMPT_TIMEOUT_MS);
                self.dns.queries[index].updated_ms = now_ms;
                let _ = self.dns_send_query(index, now_ms);
            } else {
                self.finish_dns_query(index, Err(DnsError::Timeout), now_ms);
            }
            index += 1;
        }
    }

    fn fail_pending_dns(&mut self, now_ms: u64, error: DnsError) {
        let mut index = 0usize;
        while index < self.dns.queries.len() {
            if self.dns.queries[index].state == DnsQueryState::Pending {
                self.finish_dns_query(index, Err(error), now_ms);
            }
            index += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ether::ETH_HEADER_LEN;
    use crate::util::read_u32;
    use alloc::collections::VecDeque;

    struct MockLink {
        mac: MacAddr,
        up: bool,
        rx: VecDeque<Vec<u8>>,
        tx: Vec<Vec<u8>>,
        block_tx: bool,
    }

    impl MockLink {
        fn new(mac: MacAddr) -> Self {
            Self {
                mac,
                up: true,
                rx: VecDeque::new(),
                tx: Vec::new(),
                block_tx: false,
            }
        }

        fn inject(&mut self, frame: Vec<u8>) {
            self.rx.push_back(frame);
        }

        fn pop_tx(&mut self) -> Option<Vec<u8>> {
            if self.tx.is_empty() {
                None
            } else {
                Some(self.tx.remove(0))
            }
        }
    }

    impl Link for MockLink {
        fn mac(&self) -> MacAddr {
            self.mac
        }

        fn link_up(&self) -> bool {
            self.up
        }

        fn recv(&mut self, out: &mut [u8]) -> Result<Option<usize>, NetError> {
            let Some(frame) = self.rx.pop_front() else {
                return Ok(None);
            };
            if frame.len() > out.len() {
                return Err(NetError::BufferTooSmall);
            }
            out[..frame.len()].copy_from_slice(&frame);
            Ok(Some(frame.len()))
        }

        fn send(&mut self, frame: &[u8]) -> Result<TxResult, NetError> {
            if !self.up {
                return Ok(TxResult::WouldBlock);
            }
            if self.block_tx {
                return Ok(TxResult::WouldBlock);
            }
            self.tx.push(frame.to_vec());
            Ok(TxResult::Sent)
        }
    }

    const HOST_MAC: MacAddr = MacAddr([0x52, 0x55, 0x0a, 0x00, 0x02, 0x02]);
    const GUEST_MAC: MacAddr = MacAddr([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    const GUEST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
    const HOST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
    const DNS_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);

    fn static_config() -> NetConfig {
        NetConfig::new(GUEST_IP, 24, Some(HOST_IP)).with_dns(DNS_IP, None)
    }

    fn inject_arp(link: &mut MockLink, op: ArpOp, sender_mac: MacAddr, sender_ip: Ipv4Addr, target_ip: Ipv4Addr) {
        let payload = build_arp(ArpPacket {
            op,
            sender_mac,
            sender_ip,
            target_mac: MacAddr::ZERO,
            target_ip,
        });
        link.inject(build_ethernet(GUEST_MAC, sender_mac, ETH_TYPE_ARP, &payload));
    }

    fn inject_ipv4(
        link: &mut MockLink,
        src_mac: MacAddr,
        src: Ipv4Addr,
        dst: Ipv4Addr,
        protocol: u8,
        payload: &[u8],
    ) {
        let mut packet = vec![0u8; 20 + payload.len()];
        packet[0] = 0x45;
        let total = packet.len() as u16;
        write_u16(&mut packet, 2, total);
        write_u16(&mut packet, 6, 0x4000);
        packet[8] = 64;
        packet[9] = protocol;
        packet[12..16].copy_from_slice(&src.0);
        packet[16..20].copy_from_slice(&dst.0);
        let sum = checksum_bytes(&packet[..20]);
        write_u16(&mut packet, 10, sum);
        packet[20..].copy_from_slice(payload);
        link.inject(build_ethernet(GUEST_MAC, src_mac, ETH_TYPE_IPV4, &packet));
    }

    fn setup_static_arp(link: &mut MockLink, stack: &mut NetStack) {
        inject_arp(link, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        stack.poll(link, 0);
        let _ = link.pop_tx();
    }

    #[test]
    fn link_absent_and_down_do_not_block_or_panic() {
        let mut stack = NetStack::new(StackConfig::dhcp());
        struct Absent;
        impl Link for Absent {
            fn mac(&self) -> MacAddr {
                MacAddr::ZERO
            }
            fn link_up(&self) -> bool {
                false
            }
            fn recv(&mut self, _out: &mut [u8]) -> Result<Option<usize>, NetError> {
                Ok(None)
            }
            fn send(&mut self, _frame: &[u8]) -> Result<TxResult, NetError> {
                Ok(TxResult::WouldBlock)
            }
        }
        let mut absent = Absent;
        let report = stack.poll(&mut absent, 0);
        assert_eq!(report.link, LinkState::NoInterface);
        assert_eq!(stack.resolve_start("example.com", 0), Err(NetError::Dns(DnsError::NetworkDown)));
        assert_eq!(stack.udp_bind(0).is_ok(), true);
        assert_eq!(stack.tcp_connect_start(HOST_IP, 80, 0), Err(NetError::NoLink));

        let mut link = MockLink::new(GUEST_MAC);
        link.up = false;
        let mut dhcp_stack = NetStack::new(StackConfig::dhcp());
        let report = dhcp_stack.poll(&mut link, 10);
        assert_eq!(report.link, LinkState::Down);
        assert!(link.tx.is_empty());
        assert_eq!(dhcp_stack.resolve_start("example.com", 10), Err(NetError::Dns(DnsError::NetworkDown)));
    }

    #[test]
    fn arp_request_reply_and_pending_traffic() {
        let mut stack = NetStack::new(StackConfig::static_config(static_config()));
        let mut link = MockLink::new(GUEST_MAC);
        let report = stack.poll(&mut link, 0);
        assert_eq!(report.link, LinkState::Up);

        // Generate outbound UDP before knowing the host MAC.
        let socket = stack.udp_bind(0).unwrap();
        stack.udp_send(socket, HOST_IP, 9999, b"hello").unwrap();
        stack.poll(&mut link, 10);
        let request = link.pop_tx().expect("ARP request");
        assert_eq!(read_u16(&request, 12), Some(ETH_TYPE_ARP));
        let arp = parse_arp(&request[ETH_HEADER_LEN..]).unwrap();
        assert_eq!(arp.op, ArpOp::Request);
        assert_eq!(arp.target_ip, HOST_IP);
        assert!(link.tx.is_empty(), "packet waits for ARP");
        assert!(stack.status().arp.iter().any(|entry| entry.ip == HOST_IP && entry.pending_packets == 1));

        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        stack.poll(&mut link, 20);
        let data = link.pop_tx().expect("queued IPv4 after ARP learn");
        assert_eq!(read_u16(&data, 12), Some(ETH_TYPE_IPV4));
        assert_eq!(&data[0..6], &HOST_MAC.0);

        // Answer an ARP request addressed to our IP.
        inject_arp(&mut link, ArpOp::Request, HOST_MAC, HOST_IP, GUEST_IP);
        stack.poll(&mut link, 30);
        let reply = link.pop_tx().expect("ARP reply");
        let arp = parse_arp(&reply[ETH_HEADER_LEN..]).unwrap();
        assert_eq!(arp.op, ArpOp::Reply);
        assert_eq!(arp.sender_ip, GUEST_IP);
        assert!(stack.status().stats.arp_replies >= 1);
    }

    #[test]
    fn dhcp_full_lease_and_renewal_over_udp() {
        let mut stack = NetStack::new(StackConfig::dhcp());
        let mut link = MockLink::new(GUEST_MAC);
        stack.poll(&mut link, 100);
        let discover_frame = link.pop_tx().expect("DHCP discover");
        let ip_start = 14;
        assert_eq!(discover_frame[ip_start + 9], IP_PROTO_UDP);
        let discover = &discover_frame[14 + 20 + 8..];
        let offer = crate::dhcp::test_server_reply(
            discover,
            2,
            GUEST_IP,
            HOST_IP,
            600,
        );
        let udp_offer = build_udp(HOST_IP, Ipv4Addr::BROADCAST, 67, 68, &offer).unwrap();
        inject_ipv4(&mut link, HOST_MAC, HOST_IP, Ipv4Addr::BROADCAST, 17, &udp_offer);
        stack.poll(&mut link, 200);
        let request_frame = link.pop_tx().expect("DHCP request");
        let request = &request_frame[14 + 20 + 8..];
        assert_eq!(request[242], 3);
        let ack = crate::dhcp::test_server_reply(request, 5, GUEST_IP, HOST_IP, 600);
        let udp_ack = build_udp(HOST_IP, Ipv4Addr::BROADCAST, 67, 68, &ack).unwrap();
        inject_ipv4(&mut link, HOST_MAC, HOST_IP, Ipv4Addr::BROADCAST, 17, &udp_ack);
        stack.poll(&mut link, 300);
        // Config change primes ARP for the gateway.
        let arp_frame = link.pop_tx().expect("gateway ARP after DHCP ACK");
        assert_eq!(read_u16(&arp_frame, 12), Some(ETH_TYPE_ARP));
        let status = stack.status();
        assert_eq!(status.dhcp, DhcpState::Bound);
        assert_eq!(status.config.unwrap().ip, GUEST_IP);
        assert_eq!(status.stats.dhcp_rx, 2);
        assert!(status.stats.dhcp_tx >= 2);

        // Renew at T1 with ciaddr set and unicast destination.
        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        stack.poll(&mut link, 1_000);
        while link.pop_tx().is_some() {}
        stack.poll(&mut link, 300_300);
        let renew_frame = link.pop_tx().expect("renew");
        let ip = &renew_frame[14..];
        let dst_ip = Ipv4Addr([ip[16], ip[17], ip[18], ip[19]]);
        assert_eq!(dst_ip, HOST_IP);
        let renew = &ip[20 + 8..];
        assert_eq!(renew[242], 3);
        let ack2 = crate::dhcp::test_server_reply(renew, 5, GUEST_IP, HOST_IP, 1200);
        let udp_ack2 = build_udp(HOST_IP, GUEST_IP, 67, 68, &ack2).unwrap();
        inject_ipv4(&mut link, HOST_MAC, HOST_IP, GUEST_IP, 17, &udp_ack2);
        stack.poll(&mut link, 300_400);
        assert_eq!(stack.status().dhcp, DhcpState::Bound);
        assert_eq!(stack.status().dhcp_lease.unwrap().lease_ms, 1_200_000);
    }

    fn build_dns_answer(query: &[u8], ip: [u8; 4], txid: u16) -> Vec<u8> {
        let mut out = query[..12].to_vec();
        write_u16(&mut out, 0, txid);
        write_u16(&mut out, 2, 0x8180);
        write_u16(&mut out, 6, 1);
        out.extend_from_slice(&query[12..]);
        out.extend_from_slice(&0xc00cu16.to_be_bytes());
        out.extend_from_slice(&[0, 1, 0, 1]);
        out.extend_from_slice(&60u32.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&ip);
        out
    }

    #[test]
    fn dns_resolve_success_errors_and_retry() {
        let mut stack = NetStack::new(StackConfig::static_config(static_config()));
        let mut link = MockLink::new(GUEST_MAC);
        stack.poll(&mut link, 0);
        setup_static_arp(&mut link, &mut stack);
        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, DNS_IP, GUEST_IP);
        stack.poll(&mut link, 1);
        while link.pop_tx().is_some() {}

        let id = stack.resolve_start("example.com", 100).unwrap();
        assert_eq!(stack.resolve_poll(id), ResolvePoll::Pending);
        stack.poll(&mut link, 110);
        let dns_frame = link.pop_tx().expect("DNS query");
        let ip = &dns_frame[14..];
        let udp = &ip[20..];
        assert_eq!(read_u16(udp, 0), Some(stack.udp_local_port(UdpHandle(1)).unwrap_or(49152)));
        assert_eq!(read_u16(udp, 2), Some(53));
        let query = &udp[8..];
        let local_port = read_u16(udp, 0).unwrap();
        let txid = read_u16(query, 0).unwrap();

        // Build the answer for the actual ephemeral port.
        let dns = build_dns_answer(query, [93, 184, 216, 34], txid);
        let answer = build_udp(DNS_IP, GUEST_IP, 53, local_port, &dns).unwrap();
        inject_ipv4(&mut link, HOST_MAC, DNS_IP, GUEST_IP, 17, &answer);
        stack.poll(&mut link, 120);
        assert_eq!(
            stack.resolve_poll(id),
            ResolvePoll::Ready(Ipv4Addr::new(93, 184, 216, 34))
        );
        // Cached lookup avoids another query.
        assert_eq!(stack.resolve_cached("EXAMPLE.COM.", 130), Some(Ipv4Addr::new(93, 184, 216, 34)));

        // NXDOMAIN is terminal.
        let id2 = stack.resolve_start("missing.example", 200).unwrap();
        stack.poll(&mut link, 210);
        let frame2 = link.pop_tx().unwrap();
        let udp2 = &frame2[14 + 20..];
        let query2 = &udp2[8..];
        let port2 = read_u16(udp2, 0).unwrap();
        let txid2 = read_u16(query2, 0).unwrap();
        let mut nx = query2[..12].to_vec();
        write_u16(&mut nx, 0, txid2);
        write_u16(&mut nx, 2, 0x8183);
        nx.extend_from_slice(&query2[12..]);
        let answer2 = build_udp(DNS_IP, GUEST_IP, 53, port2, &nx).unwrap();
        inject_ipv4(&mut link, HOST_MAC, DNS_IP, GUEST_IP, 17, &answer2);
        stack.poll(&mut link, 220);
        assert_eq!(stack.resolve_poll(id2), ResolvePoll::Failed(DnsError::NxDomain));

        // No response -> retransmit then timeout across 2 servers/2 attempts.
        let mut cfg = static_config();
        cfg.dns = [Some(DNS_IP), Some(Ipv4Addr::new(10, 0, 2, 4))];
        let mut timeout_stack = NetStack::new(StackConfig::static_config(cfg));
        let mut tlink = MockLink::new(GUEST_MAC);
        timeout_stack.poll(&mut tlink, 0);
        inject_arp(&mut tlink, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        inject_arp(&mut tlink, ArpOp::Reply, HOST_MAC, DNS_IP, GUEST_IP);
        inject_arp(&mut tlink, ArpOp::Reply, HOST_MAC, Ipv4Addr::new(10, 0, 2, 4), GUEST_IP);
        timeout_stack.poll(&mut tlink, 1);
        while tlink.pop_tx().is_some() {}
        let tid = timeout_stack.resolve_start("slow.example", 1_000).unwrap();
        let mut now = 1_000;
        for _ in 0..10 {
            now += 2_000;
            timeout_stack.poll(&mut tlink, now);
            while tlink.pop_tx().is_some() {}
        }
        assert_eq!(timeout_stack.resolve_poll(tid), ResolvePoll::Failed(DnsError::Timeout));
    }

    #[test]
    fn dns_timer_retries_and_cancel_no_network() {
        let mut stack = NetStack::new(StackConfig::static_config(static_config()));
        let mut link = MockLink::new(GUEST_MAC);
        stack.poll(&mut link, 0);
        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, DNS_IP, GUEST_IP);
        stack.poll(&mut link, 1);
        while link.pop_tx().is_some() {}

        let id = stack.resolve_start("slow.example", 100).unwrap();
        stack.poll(&mut link, 110);
        assert!(link.pop_tx().is_some());
        stack.poll(&mut link, 2_100);
        assert!(link.pop_tx().is_some(), "retry at deadline");
        assert_eq!(stack.resolve_poll(id), ResolvePoll::Pending);
        assert!(stack.resolve_cancel(id));
        assert_eq!(stack.resolve_poll(id), ResolvePoll::Unknown);
        assert_eq!(stack.udp.socket_count(), 0);
    }

    struct TcpPeer {
        seq: u32,
        ack: u32,
        port: u16,
        local_port: u16,
    }

    fn inject_tcp(
        link: &mut MockLink,
        peer: &mut TcpPeer,
        flags: u8,
        payload: &[u8],
    ) {
        inject_tcp_mss(link, peer, flags, payload, None);
    }

    fn inject_tcp_mss(
        link: &mut MockLink,
        peer: &mut TcpPeer,
        flags: u8,
        payload: &[u8],
        mss: Option<u16>,
    ) {
        let segment = build_tcp_segment(peer.port, peer.local_port, peer.seq, peer.ack, flags, 65535, mss, payload);
        let mut segment = segment;
        let ips = Ipv4Addr::new(93, 184, 216, 34);
        let sum = transport_checksum(ips, GUEST_IP, IP_PROTO_TCP, &segment);
        write_u16(&mut segment, 16, sum);
        inject_ipv4(link, HOST_MAC, ips, GUEST_IP, 6, &segment);
    }

    fn parse_tcp_frame(frame: &[u8]) -> (u32, u32, u8, u16, Vec<u8>) {
        let ip = &frame[14..];
        let ip_total = read_u16(ip, 2).unwrap() as usize;
        let tcp = &ip[20..ip_total];
        let offset = ((tcp[12] >> 4) as usize) * 4;
        (
            read_u32(tcp, 4).unwrap(),
            read_u32(tcp, 8).unwrap(),
            tcp[13],
            read_u16(tcp, 0).unwrap(),
            tcp[offset..].to_vec(),
        )
    }

    #[test]
    fn tcp_handshake_stream_data_close_and_reconnect() {
        let mut stack = NetStack::new(StackConfig::static_config(static_config()));
        let mut link = MockLink::new(GUEST_MAC);
        stack.poll(&mut link, 0);
        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        stack.poll(&mut link, 1);
        while link.pop_tx().is_some() {}

        let remote = Ipv4Addr::new(93, 184, 216, 34);
        let handle = stack.tcp_connect_start(remote, 80, 100).unwrap();
        stack.poll(&mut link, 100);
        let syn_frame = link.pop_tx().expect("SYN (after ARP for remote? gateway route)");
        // Our static gateway is 10.0.2.2, so first poll queued ARP for the
        // gateway if unresolved, and now it is resolved above.
        let (seq, _, flags, local_port, _) = parse_tcp_frame(&syn_frame);
        assert_eq!(flags & crate::tcp::TCP_SYN, crate::tcp::TCP_SYN);
        assert_eq!(local_port, 49152);
        let mut peer = TcpPeer {
            seq: 5_000,
            ack: seq.wrapping_add(1),
            port: 80,
            local_port,
        };
        inject_tcp_mss(
            &mut link,
            &mut peer,
            crate::tcp::TCP_SYN | crate::tcp::TCP_ACK,
            &[],
            Some(1460),
        );
        peer.seq += 1;
        stack.poll(&mut link, 110);
        assert_eq!(stack.tcp_state(handle), Some(TcpState::Established));
        let ack_frame = link.pop_tx().expect("ACK");
        let (_, ack, flags, _, _) = parse_tcp_frame(&ack_frame);
        assert_eq!(flags & crate::tcp::TCP_ACK, crate::tcp::TCP_ACK);
        assert_eq!(ack, 5_001);

        // Write > MSS to validate segmentation and retransmission-ready queue.
        let data = vec![0x5au8; 3000];
        assert_eq!(stack.tcp_write(handle, &data), TcpWriteResult::Written(3000));
        stack.poll(&mut link, 120);
        let seg1 = link.pop_tx().unwrap();
        let (seq1, _, _, _, p1) = parse_tcp_frame(&seg1);
        assert_eq!(p1.len(), 1460);
        let seg2 = link.pop_tx().unwrap();
        let (seq2, _, _, _, p2) = parse_tcp_frame(&seg2);
        assert_eq!(seq2, seq1 + 1460);
        assert_eq!(p2.len(), 1460);
        let seg3 = link.pop_tx().unwrap();
        let (seq3, _, _, _, p3) = parse_tcp_frame(&seg3);
        assert_eq!(seq3, seq2 + 1460);
        assert_eq!(p3.len(), 80);

        // Peer ACKs only first two segments; poll resends the last after RTO.
        peer.ack = seq3 + p3.len() as u32;
        inject_tcp(&mut link, &mut peer, crate::tcp::TCP_ACK, &[]);
        stack.poll(&mut link, 130);
        assert!(link.tx.is_empty());
        assert_eq!(stack.tcp_write(handle, b"tail"), TcpWriteResult::Written(4));
        stack.poll(&mut link, 140);
        let tail = link.pop_tx().unwrap();
        let (tail_seq, _, _, _, tail_payload) = parse_tcp_frame(&tail);
        assert_eq!(tail_payload, b"tail");
        // Do not ack tail; expire RTO.
        stack.poll(&mut link, 1_200);
        let retrans = link.pop_tx().expect("retransmission");
        let (rseq, _, _, _, rpayload) = parse_tcp_frame(&retrans);
        assert_eq!((rseq, rpayload.as_slice()), (tail_seq, b"tail".as_slice()));

        // Peer sends 2 segments with one out-of-order, then ACKs all our data.
        let inbound_a = b"HTTP/1.1 200 OK\r\n";
        let inbound_b = b"Content-Length: 5\r\n\r\nhello";
        peer.ack = tail_seq + 4;
        let inbound_b_seq = 5_001 + inbound_a.len() as u32;
        peer.seq = inbound_b_seq;
        inject_tcp(&mut link, &mut peer, crate::tcp::TCP_ACK | crate::tcp::TCP_PSH, inbound_b);
        // A pure ACK at the expected receive sequence must not overwrite OOO.
        peer.seq = 5_001;
        inject_tcp(&mut link, &mut peer, crate::tcp::TCP_ACK, &[]);
        let mut filler = TcpPeer {
            seq: 5_001,
            ack: peer.ack,
            port: 80,
            local_port,
        };
        inject_tcp(&mut link, &mut filler, crate::tcp::TCP_ACK | crate::tcp::TCP_PSH, inbound_a);
        peer.seq = 5_001 + inbound_a.len() as u32 + inbound_b.len() as u32;
        stack.poll(&mut link, 1_210);
        let mut got = Vec::new();
        let mut buf = [0u8; 64];
        loop {
            match stack.tcp_read(handle, &mut buf) {
                TcpReadResult::Data(n) => got.extend_from_slice(&buf[..n]),
                TcpReadResult::WouldBlock => break,
                other => panic!("unexpected read {other:?}"),
            }
        }
        assert_eq!(got, b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello");

        // Peer closes; we see EOF, then close and finish LAST_ACK.
        inject_tcp(&mut link, &mut peer, crate::tcp::TCP_FIN | crate::tcp::TCP_ACK, &[]);
        peer.seq += 1;
        stack.poll(&mut link, 1_220);
        assert_eq!(stack.tcp_state(handle), Some(TcpState::CloseWait));
        assert_eq!(stack.tcp_read(handle, &mut buf), TcpReadResult::Eof);
        assert!(stack.tcp_close(handle));
        stack.poll(&mut link, 1_230);
        let mut fin_seen = false;
        while let Some(frame) = link.pop_tx() {
            let (seq, _, flags, _, _) = parse_tcp_frame(&frame);
            if flags & crate::tcp::TCP_FIN != 0 {
                fin_seen = true;
                peer.ack = seq + 1;
            }
        }
        assert!(fin_seen);
        inject_tcp(&mut link, &mut peer, crate::tcp::TCP_ACK, &[]);
        stack.poll(&mut link, 1_240);
        assert_eq!(stack.tcp_state(handle), Some(TcpState::Closed));

        // Reconnect gets a fresh handle/port and can complete handshake again.
        let handle2 = stack.tcp_connect_start(remote, 80, 2_000).unwrap();
        assert_ne!(handle, handle2);
        stack.poll(&mut link, 2_000);
        let syn2 = link.pop_tx().unwrap();
        let (seq2, _, _, port2, _) = parse_tcp_frame(&syn2);
        assert_ne!(port2, 49152);
        let mut peer2 = TcpPeer {
            seq: 9_000,
            ack: seq2 + 1,
            port: 80,
            local_port: port2,
        };
        inject_tcp(&mut link, &mut peer2, crate::tcp::TCP_SYN | crate::tcp::TCP_ACK, &[]);
        stack.poll(&mut link, 2_010);
        assert_eq!(stack.tcp_state(handle2), Some(TcpState::Established));
    }

    #[test]
    fn tcp_timeout_and_link_loss_are_bounded() {
        let mut stack = NetStack::new(StackConfig::static_config(static_config()));
        let mut link = MockLink::new(GUEST_MAC);
        stack.poll(&mut link, 0);
        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        stack.poll(&mut link, 1);
        while link.pop_tx().is_some() {}
        let handle = stack.tcp_connect_start(Ipv4Addr::new(93, 184, 216, 34), 80, 10).unwrap();
        let mut now = 10;
        for _ in 0..20 {
            stack.poll(&mut link, now);
            while link.pop_tx().is_some() {}
            now += 5_000;
        }
        assert_eq!(stack.tcp_state(handle), Some(TcpState::TimedOut));

        let handle2 = stack.tcp_connect_start(Ipv4Addr::new(93, 184, 216, 34), 80, now).unwrap();
        stack.poll(&mut link, now);
        assert!(link.pop_tx().is_some());
        link.up = false;
        stack.poll(&mut link, now + 10);
        assert_eq!(stack.link_state(), LinkState::Down);
        assert_eq!(stack.tcp_state(handle2), Some(TcpState::Reset));
        assert!(link.tx.is_empty());
        link.up = true;
        stack.poll(&mut link, now + 20);
        assert_eq!(stack.link_state(), LinkState::Up);
        let handle3 = stack.tcp_connect_start(Ipv4Addr::new(93, 184, 216, 34), 80, now + 20).unwrap();
        assert_ne!(handle2, handle3);
    }

    #[test]
    fn blocked_tx_queue_preserves_frames_without_spinning() {
        let mut stack = NetStack::new(StackConfig::static_config(static_config()));
        let mut link = MockLink::new(GUEST_MAC);
        stack.poll(&mut link, 0);
        inject_arp(&mut link, ArpOp::Reply, HOST_MAC, HOST_IP, GUEST_IP);
        stack.poll(&mut link, 1);
        while link.pop_tx().is_some() {}
        link.block_tx = true;
        let socket = stack.udp_bind(0).unwrap();
        stack.udp_send(socket, HOST_IP, 5000, b"queued").unwrap();
        let report = stack.poll(&mut link, 10);
        assert_eq!(report.tx_frames, 0);
        assert_eq!(report.pending_tx, 1);
        assert!(link.tx.is_empty());
        link.block_tx = false;
        let report = stack.poll(&mut link, 20);
        assert_eq!(report.tx_frames, 1);
        assert_eq!(report.pending_tx, 0);
        let frame = link.pop_tx().unwrap();
        assert!(frame[14 + 20 + 8..].starts_with(b"queued"));
    }

    #[test]
    fn status_format_contains_required_sections() {
        let mut stack = NetStack::new(StackConfig::static_config(static_config()));
        let mut link = MockLink::new(GUEST_MAC);
        stack.poll(&mut link, 0);
        let text = stack.format_status();
        assert!(text.contains("network: link=up"));
        assert!(text.contains("network: ipv4=10.0.2.15/24"));
        assert!(text.contains("network: dns=10.0.2.3"));
        assert!(text.contains("network: route 0.0.0.0/0 via 10.0.2.2"));
        assert!(text.contains("network: route 10.0.2.0/24 direct"));
        assert!(text.contains("network: stats "));
    }
}
