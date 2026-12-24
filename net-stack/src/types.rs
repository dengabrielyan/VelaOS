use alloc::string::String;
use core::fmt;

/// Ethernet MAC address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MacAddr(pub [u8; 6]);

impl MacAddr {
    pub const BROADCAST: Self = Self([0xff; 6]);
    pub const ZERO: Self = Self([0; 6]);

    pub const fn new(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }

    pub const fn octets(self) -> [u8; 6] {
        self.0
    }

    pub fn is_broadcast(self) -> bool {
        self.0 == [0xff; 6]
    }

    pub fn is_group(self) -> bool {
        self.0[0] & 1 != 0
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut out = [0u8; 6];
        let mut parts = text.split([':', '-']);
        for slot in &mut out {
            let part = parts.next()?;
            if part.len() != 2 {
                return None;
            }
            *slot = u8::from_str_radix(part, 16).ok()?;
        }
        if parts.next().is_some() {
            return None;
        }
        Some(Self(out))
    }
}

impl fmt::Display for MacAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[4], self.0[5]
        )
    }
}

/// IPv4 address in network byte order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ipv4Addr(pub [u8; 4]);

impl Ipv4Addr {
    pub const UNSPECIFIED: Self = Self([0, 0, 0, 0]);
    pub const BROADCAST: Self = Self([255, 255, 255, 255]);

    pub const fn new(a: u8, b: u8, c: u8, d: u8) -> Self {
        Self([a, b, c, d])
    }

    pub const fn octets(self) -> [u8; 4] {
        self.0
    }

    pub const fn from_u32(value: u32) -> Self {
        Self(value.to_be_bytes())
    }

    pub const fn to_u32(self) -> u32 {
        u32::from_be_bytes(self.0)
    }

    pub const fn is_unspecified(self) -> bool {
        matches!(self.0, [0, 0, 0, 0])
    }

    pub const fn is_broadcast(self) -> bool {
        matches!(self.0, [255, 255, 255, 255])
    }

    pub const fn is_multicast(self) -> bool {
        let first = self.0[0];
        first >= 224 && first <= 239
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut out = [0u8; 4];
        let mut parts = text.split('.');
        for slot in &mut out {
            let part = parts.next()?;
            if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let value: u16 = part.parse().ok()?;
            if value > 255 {
                return None;
            }
            *slot = value as u8;
        }
        if parts.next().is_some() {
            return None;
        }
        Some(Self(out))
    }
}

impl fmt::Display for Ipv4Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}.{}", self.0[0], self.0[1], self.0[2], self.0[3])
    }
}

/// DNS-specific failures exposed to the resolver consumer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsError {
    NoDns,
    NetworkDown,
    InvalidName,
    Timeout,
    NxDomain,
    ServerFailure,
    Refused,
    FormError,
    BadResponse,
    Truncated,
    NoData,
    Cancelled,
}

impl DnsError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoDns => "no DNS server",
            Self::NetworkDown => "network down",
            Self::InvalidName => "invalid hostname",
            Self::Timeout => "DNS timeout",
            Self::NxDomain => "NXDOMAIN",
            Self::ServerFailure => "DNS SERVFAIL",
            Self::Refused => "DNS REFUSED",
            Self::FormError => "DNS FORMERR",
            Self::BadResponse => "malformed DNS response",
            Self::Truncated => "truncated DNS response",
            Self::NoData => "DNS response has no A record",
            Self::Cancelled => "DNS query cancelled",
        }
    }
}

impl fmt::Display for DnsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Errors returned by the stack API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetError {
    InvalidArgument,
    InvalidPacket,
    BufferTooSmall,
    NoInterface,
    NoLink,
    NetworkDown,
    NoRoute,
    QueueFull,
    UnknownHandle,
    Closed,
    Link,
    Dns(DnsError),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument => f.write_str("invalid argument"),
            Self::InvalidPacket => f.write_str("invalid packet"),
            Self::BufferTooSmall => f.write_str("buffer too small"),
            Self::NoInterface => f.write_str("no network interface"),
            Self::NoLink => f.write_str("network link down"),
            Self::NetworkDown => f.write_str("network unavailable"),
            Self::NoRoute => f.write_str("no route"),
            Self::QueueFull => f.write_str("network queue full"),
            Self::UnknownHandle => f.write_str("unknown socket handle"),
            Self::Closed => f.write_str("socket closed"),
            Self::Link => f.write_str("link device error"),
            Self::Dns(error) => write!(f, "{}", error),
        }
    }
}

/// Static IPv4 configuration or DHCP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetConfig {
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub gateway: Option<Ipv4Addr>,
    pub dns: [Option<Ipv4Addr>; 2],
}

impl NetConfig {
    pub const fn new(ip: Ipv4Addr, prefix_len: u8, gateway: Option<Ipv4Addr>) -> Self {
        Self {
            ip,
            prefix_len,
            gateway,
            dns: [None, None],
        }
    }

    pub const fn with_dns(mut self, primary: Ipv4Addr, secondary: Option<Ipv4Addr>) -> Self {
        self.dns = [Some(primary), secondary];
        self
    }

    pub const fn netmask(self) -> Ipv4Addr {
        if self.prefix_len == 0 {
            Ipv4Addr::UNSPECIFIED
        } else if self.prefix_len >= 32 {
            Ipv4Addr::BROADCAST
        } else {
            Ipv4Addr::from_u32(!0u32 << (32 - self.prefix_len))
        }
    }

    pub const fn subnet_broadcast(self) -> Ipv4Addr {
        let mask = self.netmask().to_u32();
        Ipv4Addr::from_u32((self.ip.to_u32() & mask) | !mask)
    }

    pub const fn contains(self, address: Ipv4Addr) -> bool {
        if self.prefix_len == 0 {
            return true;
        }
        let mask = self.netmask().to_u32();
        (self.ip.to_u32() & mask) == (address.to_u32() & mask)
    }

    pub fn dns_servers(&self) -> impl Iterator<Item = Ipv4Addr> + '_ {
        self.dns.iter().flatten().copied()
    }
}

/// How the stack obtains its address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpMode {
    Static(NetConfig),
    Dhcp,
}

/// Construction options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackConfig {
    pub mode: IpMode,
    pub hostname: String,
}

impl Default for StackConfig {
    fn default() -> Self {
        Self {
            mode: IpMode::Dhcp,
            hostname: String::from("rustos"),
        }
    }
}

impl StackConfig {
    pub fn dhcp() -> Self {
        Self::default()
    }

    pub fn static_config(config: NetConfig) -> Self {
        Self {
            mode: IpMode::Static(config),
            hostname: String::from("rustos"),
        }
    }

    pub fn with_hostname(mut self, hostname: &str) -> Self {
        self.hostname.clear();
        for byte in hostname.bytes().take(63) {
            if byte.is_ascii_graphic() || byte == b'-' || byte == b'.' {
                self.hostname.push(byte as char);
            } else {
                self.hostname.push('-');
            }
        }
        if self.hostname.is_empty() {
            self.hostname.push_str("rustos");
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetStats {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_errors: u64,
    pub tx_errors: u64,
    pub tx_dropped: u64,
    pub arp_requests: u64,
    pub arp_replies: u64,
    pub ip_rx: u64,
    pub ip_tx: u64,
    pub ip_dropped: u64,
    pub icmp_echo_replies: u64,
    pub udp_rx: u64,
    pub udp_tx: u64,
    pub udp_dropped: u64,
    pub udp_checksum_errors: u64,
    pub tcp_rx: u64,
    pub tcp_tx: u64,
    pub tcp_retransmits: u64,
    pub tcp_resets: u64,
    pub tcp_timeouts: u64,
    pub dns_queries: u64,
    pub dns_responses: u64,
    pub dns_errors: u64,
    pub dhcp_tx: u64,
    pub dhcp_rx: u64,
    pub queue_drops: u64,
}
