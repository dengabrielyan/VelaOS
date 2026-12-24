use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

use crate::types::{Ipv4Addr, NetError};
use crate::util::{read_u16, read_u32, write_u16, write_u32};

pub const TCP_FIN: u8 = 0x01;
pub const TCP_SYN: u8 = 0x02;
pub const TCP_RST: u8 = 0x04;
pub const TCP_PSH: u8 = 0x08;
pub const TCP_ACK: u8 = 0x10;

const TCP_HEADER_LEN: usize = 20;
const TCP_DEFAULT_MSS: u16 = 536;
const TCP_LOCAL_MSS: u16 = 1460;
const TCP_SND_CAP: usize = 64 * 1024;
const TCP_RCV_CAP: usize = 65_535;
const TCP_OOO_MAX_SEGMENTS: usize = 8;
const TCP_OOO_MAX_BYTES: usize = 64 * 1024;
const TCP_MAX_CONNS: usize = 16;
const TCP_OUTBOX_MAX_SEGMENTS: usize = 128;
const TCP_OUTBOX_MAX_BYTES: usize = 256 * 1024;
const TCP_MAX_SEGMENTS_PER_POLL: usize = 8;
const TCP_EPHEMERAL_START: u16 = 49152;
const TCP_WINDOW_MAX: u32 = 65_535;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TcpHandle(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TcpState {
    Connecting,
    Established,
    CloseWait,
    FinWait1,
    FinWait2,
    Closing,
    LastAck,
    TimeWait,
    Closed,
    Reset,
    Refused,
    TimedOut,
}

impl TcpState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "SYN_SENT",
            Self::Established => "ESTABLISHED",
            Self::CloseWait => "CLOSE_WAIT",
            Self::FinWait1 => "FIN_WAIT_1",
            Self::FinWait2 => "FIN_WAIT_2",
            Self::Closing => "CLOSING",
            Self::LastAck => "LAST_ACK",
            Self::TimeWait => "TIME_WAIT",
            Self::Closed => "CLOSED",
            Self::Reset => "RESET",
            Self::Refused => "REFUSED",
            Self::TimedOut => "TIMED_OUT",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Closed | Self::Reset | Self::Refused | Self::TimedOut
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TcpReadResult {
    Data(usize),
    WouldBlock,
    Eof,
    Reset,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TcpWriteResult {
    Written(usize),
    WouldBlock,
    Closed,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpView {
    pub handle: TcpHandle,
    pub state: TcpState,
    pub local_port: u16,
    pub remote_ip: Ipv4Addr,
    pub remote_port: u16,
    pub send_queued: usize,
    pub recv_queued: usize,
    pub retransmits: u32,
    pub rto_ms: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct TcpDatagram {
    pub remote_ip: Ipv4Addr,
    pub local_port: u16,
    pub remote_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub mss_option: Option<u16>,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TcpCounters {
    pub retransmits: u64,
    pub resets: u64,
    pub timeouts: u64,
    pub rx_segments: u64,
    pub tx_segments: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TcpTuning {
    pub initial_rto_ms: u64,
    pub min_rto_ms: u64,
    pub max_rto_ms: u64,
    pub max_retries: u8,
    pub time_wait_ms: u64,
    pub persist_ms: u64,
}

impl Default for TcpTuning {
    fn default() -> Self {
        Self {
            initial_rto_ms: 1_000,
            min_rto_ms: 1_000,
            max_rto_ms: 16_000,
            max_retries: 5,
            time_wait_ms: 30_000,
            persist_ms: 1_000,
        }
    }
}

pub(crate) struct TcpSegment<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub mss: Option<u16>,
    pub payload: &'a [u8],
}

pub(crate) fn parse_tcp(segment: &[u8]) -> Option<TcpSegment<'_>> {
    if segment.len() < TCP_HEADER_LEN {
        return None;
    }
    let src_port = read_u16(segment, 0)?;
    let dst_port = read_u16(segment, 2)?;
    let seq = read_u32(segment, 4)?;
    let ack = read_u32(segment, 8)?;
    let offset = ((segment[12] >> 4) as usize) * 4;
    let flags = segment[13] & 0x3f;
    if offset < TCP_HEADER_LEN || offset > segment.len() {
        return None;
    }
    let window = read_u16(segment, 14)?;
    let mut mss = None;
    let mut cursor = TCP_HEADER_LEN;
    while cursor < offset {
        match segment[cursor] {
            0 => break,
            1 => cursor += 1,
            kind => {
                if cursor + 2 > offset {
                    return None;
                }
                let len = segment[cursor + 1] as usize;
                if len < 2 || cursor + len > offset {
                    return None;
                }
                if kind == 2 && len == 4 {
                    mss = Some(read_u16(segment, cursor + 2)?);
                }
                cursor += len;
            }
        }
    }
    Some(TcpSegment {
        src_port,
        dst_port,
        seq,
        ack,
        flags,
        window,
        mss,
        payload: &segment[offset..],
    })
}

pub(crate) fn build_tcp_segment(
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    mss_option: Option<u16>,
    payload: &[u8],
) -> Vec<u8> {
    let header_len = if mss_option.is_some() {
        24
    } else {
        TCP_HEADER_LEN
    };
    let mut out = Vec::with_capacity(header_len + payload.len());
    out.resize(header_len, 0);
    write_u16(&mut out, 0, src_port);
    write_u16(&mut out, 2, dst_port);
    write_u32(&mut out, 4, seq);
    write_u32(&mut out, 8, ack);
    out[12] = ((header_len / 4) as u8) << 4;
    out[13] = flags & 0x3f;
    write_u16(&mut out, 14, window);
    if let Some(mss) = mss_option {
        out[20] = 2;
        out[21] = 4;
        write_u16(&mut out, 22, mss);
    }
    out.extend_from_slice(payload);
    out
}

fn seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

fn seq_gt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

fn seq_le(a: u32, b: u32) -> bool {
    a == b || seq_lt(a, b)
}

#[derive(Debug)]
struct TcpConn {
    handle: TcpHandle,
    state: TcpState,
    local_port: u16,
    remote_ip: Ipv4Addr,
    remote_port: u16,
    iss: u32,
    snd_una: u32,
    snd_nxt: u32,
    snd_wnd: u32,
    cwnd: u32,
    ssthresh: u32,
    mss: u16,
    rcv_nxt: u32,
    rcv_base: u32,
    send_buf: VecDeque<u8>,
    user_closed: bool,
    fin_sent: bool,
    fin_acked: bool,
    fin_seq: Option<u32>,
    recv_buf: VecDeque<u8>,
    peer_fin: bool,
    ooo: BTreeMap<u32, (Vec<u8>, bool)>,
    ooo_bytes: usize,
    last_tx_ms: u64,
    rto_ms: u64,
    retries: u8,
    last_ack_ms: u64,
    dup_acks: u8,
    last_window: u32,
    persist_at: Option<u64>,
    timewait_until: Option<u64>,
    closed_at: Option<u64>,
    pending_ack: bool,
    last_activity_ms: u64,
    retransmits: u32,
}

impl TcpConn {
    fn recv_window(&self) -> u16 {
        TCP_RCV_CAP
            .saturating_sub(self.recv_buf.len())
            .min(TCP_WINDOW_MAX as usize) as u16
    }

    fn clear_queues(&mut self) {
        self.send_buf.clear();
        self.recv_buf.clear();
        self.ooo.clear();
        self.ooo_bytes = 0;
    }

    fn mark_closed(&mut self, state: TcpState, now: u64) {
        self.state = state;
        self.closed_at = Some(now);
        self.pending_ack = false;
        self.persist_at = None;
        self.timewait_until = None;
    }
}

#[derive(Debug, Default)]
struct Outbox {
    queue: VecDeque<TcpDatagram>,
    bytes: usize,
}

impl Outbox {
    fn push(&mut self, datagram: TcpDatagram) -> bool {
        if self.queue.len() >= TCP_OUTBOX_MAX_SEGMENTS
            || self.bytes + datagram.payload.len() > TCP_OUTBOX_MAX_BYTES
        {
            return false;
        }
        self.bytes += datagram.payload.len();
        self.queue.push_back(datagram);
        true
    }

    fn pop(&mut self) -> Option<TcpDatagram> {
        let datagram = self.queue.pop_front()?;
        self.bytes = self.bytes.saturating_sub(datagram.payload.len());
        Some(datagram)
    }

    fn clear(&mut self) {
        self.queue.clear();
        self.bytes = 0;
    }
}

fn queue_segment(
    conn: &TcpConn,
    outbox: &mut Outbox,
    seq: u32,
    ack: u32,
    flags: u8,
    mss_option: Option<u16>,
    payload: Vec<u8>,
) -> bool {
    outbox.push(TcpDatagram {
        remote_ip: conn.remote_ip,
        local_port: conn.local_port,
        remote_port: conn.remote_port,
        seq,
        ack,
        flags,
        window: conn.recv_window(),
        mss_option,
        payload,
    })
}

fn queue_ack(conn: &mut TcpConn, outbox: &mut Outbox) -> bool {
    let ok = queue_segment(
        conn,
        outbox,
        conn.snd_nxt,
        conn.rcv_nxt,
        TCP_ACK,
        None,
        Vec::new(),
    );
    if ok {
        conn.pending_ack = false;
    } else {
        conn.pending_ack = true;
    }
    ok
}

pub(crate) struct TcpManager {
    conns: Vec<TcpConn>,
    outbox: Outbox,
    next_handle: u32,
    next_ephemeral: u16,
    rng: u32,
    tuning: TcpTuning,
    pub(crate) counters: TcpCounters,
}

impl TcpManager {
    pub(crate) fn new(seed: u32, tuning: TcpTuning) -> Self {
        let seeded = seed ^ 0xa511_e9b3;
        Self {
            conns: Vec::new(),
            outbox: Outbox::default(),
            next_handle: 1,
            next_ephemeral: TCP_EPHEMERAL_START,
            rng: if seeded == 0 { 0x17ad_1c3d } else { seeded },
            tuning,
            counters: TcpCounters::default(),
        }
    }

    fn next_random(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = if x == 0 { 0x6c8e_9cf1 } else { x };
        x
    }

    fn allocate_port(&mut self) -> Result<u16, NetError> {
        for _ in 0..16384 {
            let port = self.next_ephemeral;
            self.next_ephemeral = if self.next_ephemeral == 65535 {
                TCP_EPHEMERAL_START
            } else {
                self.next_ephemeral + 1
            };
            let busy = self.conns.iter().any(|conn| {
                conn.local_port == port
                    && !matches!(
                        conn.state,
                        TcpState::Closed
                            | TcpState::Reset
                            | TcpState::Refused
                            | TcpState::TimedOut
                    )
            });
            if !busy {
                return Ok(port);
            }
        }
        Err(NetError::QueueFull)
    }

    fn prune_closed(&mut self, now: u64) {
        self.conns.retain(|conn| {
            !(conn.state.is_terminal()
                && conn
                    .closed_at
                    .map(|at| now.saturating_sub(at) >= 60_000)
                    .unwrap_or(false))
        });
    }

    fn prune_for_capacity(&mut self, now: u64) {
        if self.conns.len() < TCP_MAX_CONNS {
            return;
        }
        // Closed/reset handles never occupy capacity when a new connection is
        // requested, even if they are still observable for diagnostics.
        self.conns.retain(|conn| !conn.state.is_terminal());
        if self.conns.len() < TCP_MAX_CONNS {
            return;
        }
        // A burst of client-initiated closes can fill every slot with
        // TIME_WAIT entries. Drop the oldest one and allocate a fresh
        // ephemeral port; this keeps subsequent browser requests responsive.
        if let Some(index) = self
            .conns
            .iter()
            .enumerate()
            .filter(|(_, conn)| conn.state == TcpState::TimeWait)
            .min_by_key(|(_, conn)| conn.timewait_until.unwrap_or(now))
            .map(|(index, _)| index)
        {
            self.conns.remove(index);
        }
    }

    pub(crate) fn connect(
        &mut self,
        local_ip: Ipv4Addr,
        remote_ip: Ipv4Addr,
        remote_port: u16,
        now_ms: u64,
    ) -> Result<TcpHandle, NetError> {
        if remote_port == 0
            || remote_ip.is_unspecified()
            || remote_ip.is_broadcast()
            || remote_ip.is_multicast()
            || local_ip.is_unspecified()
        {
            return Err(NetError::InvalidArgument);
        }
        self.prune_for_capacity(now_ms);
        if self.conns.len() >= TCP_MAX_CONNS {
            return Err(NetError::QueueFull);
        }
        let local_port = self.allocate_port()?;
        let handle = TcpHandle(self.next_handle);
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        let iss = (self.next_random() & 0x3fff_ffff) | 0x1000_0000;
        let mss = TCP_LOCAL_MSS;
        let mut conn = TcpConn {
            handle,
            state: TcpState::Connecting,
            local_port,
            remote_ip,
            remote_port,
            iss,
            snd_una: iss,
            snd_nxt: iss,
            snd_wnd: 0,
            cwnd: 4 * mss as u32,
            ssthresh: TCP_WINDOW_MAX,
            mss,
            rcv_nxt: 0,
            rcv_base: 0,
            send_buf: VecDeque::new(),
            user_closed: false,
            fin_sent: false,
            fin_acked: false,
            fin_seq: None,
            recv_buf: VecDeque::new(),
            peer_fin: false,
            ooo: BTreeMap::new(),
            ooo_bytes: 0,
            last_tx_ms: now_ms,
            rto_ms: self.tuning.initial_rto_ms,
            retries: 0,
            last_ack_ms: now_ms,
            dup_acks: 0,
            last_window: 0,
            persist_at: None,
            timewait_until: None,
            closed_at: None,
            pending_ack: false,
            last_activity_ms: now_ms,
            retransmits: 0,
        };
        if !queue_segment(
            &conn,
            &mut self.outbox,
            iss,
            0,
            TCP_SYN,
            Some(mss),
            Vec::new(),
        ) {
            return Err(NetError::QueueFull);
        }
        conn.snd_nxt = iss.wrapping_add(1);
        self.counters.tx_segments += 1;
        self.conns.push(conn);
        Ok(handle)
    }

    fn find_mut(&mut self, handle: TcpHandle) -> Option<&mut TcpConn> {
        self.conns.iter_mut().find(|conn| conn.handle == handle)
    }

    pub(crate) fn write(&mut self, handle: TcpHandle, data: &[u8]) -> TcpWriteResult {
        let Some(conn) = self.find_mut(handle) else {
            return TcpWriteResult::Closed;
        };
        match conn.state {
            TcpState::Reset | TcpState::Refused => return TcpWriteResult::Reset,
            TcpState::Closed | TcpState::TimedOut => return TcpWriteResult::Closed,
            TcpState::Connecting
            | TcpState::FinWait1
            | TcpState::FinWait2
            | TcpState::Closing
            | TcpState::LastAck
            | TcpState::TimeWait => return TcpWriteResult::WouldBlock,
            TcpState::Established | TcpState::CloseWait => {}
        }
        if conn.user_closed {
            return TcpWriteResult::Closed;
        }
        let room = TCP_SND_CAP.saturating_sub(conn.send_buf.len());
        if room == 0 || data.is_empty() {
            return if data.is_empty() {
                TcpWriteResult::Written(0)
            } else {
                TcpWriteResult::WouldBlock
            };
        }
        let take = data.len().min(room);
        conn.send_buf.extend(&data[..take]);
        TcpWriteResult::Written(take)
    }

    pub(crate) fn read(&mut self, handle: TcpHandle, out: &mut [u8]) -> TcpReadResult {
        let Some(index) = self.conns.iter().position(|conn| conn.handle == handle) else {
            return TcpReadResult::Closed;
        };
        let old_window = self.conns[index].recv_window();
        let mut read = 0usize;
        {
            let conn = &mut self.conns[index];
            if !conn.recv_buf.is_empty() && !out.is_empty() {
                read = out.len().min(conn.recv_buf.len());
                for slot in &mut out[..read] {
                    *slot = conn.recv_buf.pop_front().unwrap_or(0);
                }
            }
        }
        if read > 0 {
            let conn = &mut self.conns[index];
            let new_window = conn.recv_window();
            if old_window == 0
                || new_window.saturating_sub(old_window) >= conn.mss
                || conn.recv_buf.is_empty()
            {
                if !matches!(
                    conn.state,
                    TcpState::Closed
                        | TcpState::Reset
                        | TcpState::Refused
                        | TcpState::TimedOut
                ) {
                    queue_ack(conn, &mut self.outbox);
                }
            }
            return TcpReadResult::Data(read);
        }
        let conn = &self.conns[index];
        if !conn.recv_buf.is_empty() {
            return TcpReadResult::WouldBlock;
        }
        match conn.state {
            TcpState::Reset | TcpState::Refused => TcpReadResult::Reset,
            TcpState::Closed | TcpState::TimedOut => TcpReadResult::Closed,
            _ if conn.peer_fin
                || matches!(
                    conn.state,
                    TcpState::CloseWait | TcpState::LastAck | TcpState::TimeWait
                ) =>
            {
                TcpReadResult::Eof
            }
            _ => TcpReadResult::WouldBlock,
        }
    }

    pub(crate) fn close(&mut self, handle: TcpHandle) -> bool {
        let Some(conn) = self.find_mut(handle) else {
            return false;
        };
        match conn.state {
            TcpState::Connecting => {
                let at = conn.last_activity_ms;
                conn.user_closed = true;
                conn.mark_closed(TcpState::Closed, at);
            }
            TcpState::Established | TcpState::CloseWait => {
                conn.user_closed = true;
            }
            TcpState::FinWait1
            | TcpState::FinWait2
            | TcpState::Closing
            | TcpState::LastAck
            | TcpState::TimeWait => {
                conn.user_closed = true;
            }
            TcpState::Closed
            | TcpState::Reset
            | TcpState::Refused
            | TcpState::TimedOut => {}
        }
        true
    }

    pub(crate) fn abort(&mut self, handle: TcpHandle) -> bool {
        let Some(index) = self.conns.iter().position(|conn| conn.handle == handle) else {
            return false;
        };
        let at = self.conns[index].last_activity_ms;
        let active = !matches!(
            self.conns[index].state,
            TcpState::Closed
                | TcpState::Reset
                | TcpState::Refused
                | TcpState::TimedOut
        );
        if active {
            let conn = &mut self.conns[index];
            let (seq, ack, flags) = if conn.state == TcpState::Connecting {
                (conn.iss, 0, TCP_RST)
            } else {
                (conn.snd_nxt, conn.rcv_nxt, TCP_RST | TCP_ACK)
            };
            queue_segment(conn, &mut self.outbox, seq, ack, flags, None, Vec::new());
            conn.clear_queues();
            conn.mark_closed(TcpState::Reset, at);
            self.counters.resets += 1;
        }
        true
    }

    pub(crate) fn state(&self, handle: TcpHandle) -> Option<TcpState> {
        self.conns
            .iter()
            .find(|conn| conn.handle == handle)
            .map(|conn| conn.state)
    }

    pub(crate) fn release(&mut self, handle: TcpHandle) -> bool {
        if let Some(index) = self.conns.iter().position(|conn| conn.handle == handle) {
            if self.conns[index].state.is_terminal() {
                self.conns.remove(index);
                return true;
            }
        }
        false
    }

    pub(crate) fn views(&self) -> Vec<TcpView> {
        self.conns
            .iter()
            .map(|conn| TcpView {
                handle: conn.handle,
                state: conn.state,
                local_port: conn.local_port,
                remote_ip: conn.remote_ip,
                remote_port: conn.remote_port,
                send_queued: conn.send_buf.len(),
                recv_queued: conn.recv_buf.len(),
                retransmits: conn.retransmits,
                rto_ms: conn.rto_ms,
            })
            .collect()
    }

    pub(crate) fn active_count(&self) -> usize {
        self.conns
            .iter()
            .filter(|conn| !conn.state.is_terminal())
            .count()
    }

    pub(crate) fn reset_all(&mut self) {
        self.conns.retain(|conn| !conn.state.is_terminal());
        for conn in &mut self.conns {
            if !conn.state.is_terminal() {
                let at = conn.last_activity_ms;
                conn.clear_queues();
                conn.mark_closed(TcpState::Reset, at);
                self.counters.resets += 1;
            }
        }
        self.outbox.clear();
    }

    pub(crate) fn pop_outbound(&mut self) -> Option<TcpDatagram> {
        self.outbox.pop()
    }

    pub(crate) fn on_segment(
        &mut self,
        src_ip: Ipv4Addr,
        _dst_ip: Ipv4Addr,
        segment: &[u8],
        now_ms: u64,
    ) {
        let Some(seg) = parse_tcp(segment) else {
            return;
        };
        let index = self.conns.iter().position(|conn| {
            conn.local_port == seg.dst_port
                && conn.remote_port == seg.src_port
                && conn.remote_ip == src_ip
                && !conn.state.is_terminal()
                && conn.state != TcpState::TimeWait
        });
        if let Some(index) = index {
            self.counters.rx_segments += 1;
            let handle = self.conns[index].handle;
            let mut conn = self.conns.remove(index);
            handle_segment(
                &mut conn,
                &seg,
                now_ms,
                &mut self.outbox,
                self.tuning,
                &mut self.counters,
            );
            self.conns.push(conn);
            let _ = handle;
        } else if let Some(index) = self.conns.iter().position(|conn| {
            conn.local_port == seg.dst_port
                && conn.remote_port == seg.src_port
                && conn.remote_ip == src_ip
                && conn.state == TcpState::TimeWait
        }) {
            let mut conn = self.conns.remove(index);
            if seg.flags & TCP_RST != 0 {
                let at = conn.last_activity_ms.max(now_ms);
                conn.mark_closed(TcpState::Closed, at);
                self.counters.resets += 1;
            } else {
                if seg.flags & TCP_FIN != 0 {
                    conn.timewait_until = Some(now_ms.saturating_add(self.tuning.time_wait_ms));
                }
                queue_ack(&mut conn, &mut self.outbox);
            }
            self.conns.push(conn);
        } else if seg.flags & TCP_RST == 0 {
            // RFC 793 reset for a segment that matches no connection.
            let remote_ip = src_ip;
            let local_port = seg.dst_port;
            let remote_port = seg.src_port;
            let (seq, ack, flags) = if seg.flags & TCP_ACK != 0 {
                (seg.ack, 0, TCP_RST)
            } else {
                let consumed = seg.payload.len() as u32
                    + (seg.flags & TCP_SYN != 0) as u32
                    + (seg.flags & TCP_FIN != 0) as u32;
                (
                    0,
                    seg.seq.wrapping_add(consumed),
                    TCP_RST | TCP_ACK,
                )
            };
            if self.outbox.push(TcpDatagram {
                remote_ip,
                local_port,
                remote_port,
                seq,
                ack,
                flags,
                window: 0,
                mss_option: None,
                payload: Vec::new(),
            }) {
                self.counters.tx_segments += 1;
            }
        }
    }

    pub(crate) fn poll(&mut self, now_ms: u64) {
        let tuning = self.tuning;
        // Remove from the front and push to the back exactly `count` times:
        // each connection is polled once even though the vector rotates.
        let count = self.conns.len();
        for _ in 0..count {
            let mut conn = self.conns.remove(0);
            poll_connection(
                &mut conn,
                now_ms,
                &mut self.outbox,
                tuning,
                &mut self.counters,
            );
            self.conns.push(conn);
        }
        self.prune_closed(now_ms);
    }
}

fn handle_syn_sent(
    conn: &mut TcpConn,
    seg: &TcpSegment<'_>,
    now: u64,
    outbox: &mut Outbox,
    tuning: TcpTuning,
    counters: &mut TcpCounters,
) {
    if seg.flags & TCP_RST != 0 {
        if seg.flags & TCP_ACK != 0 && seg.ack == conn.iss.wrapping_add(1) {
            conn.mark_closed(TcpState::Refused, now);
            counters.resets += 1;
        }
        return;
    }
    if seg.flags & TCP_SYN != 0 && seg.flags & TCP_ACK != 0 {
        if seg.ack != conn.iss.wrapping_add(1) {
            return;
        }
        conn.rcv_nxt = seg.seq.wrapping_add(1);
        conn.rcv_base = conn.rcv_nxt;
        conn.snd_una = conn.iss.wrapping_add(1);
        conn.snd_nxt = conn.iss.wrapping_add(1);
        conn.snd_wnd = seg.window as u32;
        conn.last_window = conn.snd_wnd;
        conn.mss = seg
            .mss
            .unwrap_or(TCP_DEFAULT_MSS)
            .clamp(TCP_DEFAULT_MSS, TCP_LOCAL_MSS);
        conn.cwnd = 4 * conn.mss as u32;
        conn.ssthresh = TCP_WINDOW_MAX;
        conn.rto_ms = tuning.initial_rto_ms;
        conn.retries = 0;
        conn.last_tx_ms = now;
        conn.last_ack_ms = now;
        conn.last_activity_ms = now;
        conn.state = TcpState::Established;
        queue_ack(conn, outbox);
    }
}

fn acceptable_reset(conn: &TcpConn, seg: &TcpSegment<'_>) -> bool {
    let window = conn.recv_window() as u32;
    if window == 0 {
        seg.seq == conn.rcv_nxt
    } else {
        !seq_lt(seg.seq, conn.rcv_nxt)
            && seq_lt(seg.seq, conn.rcv_nxt.wrapping_add(window.max(1)))
    }
}

fn process_ack(
    conn: &mut TcpConn,
    seg: &TcpSegment<'_>,
    now: u64,
    tuning: TcpTuning,
    counters: &mut TcpCounters,
) -> bool {
    let ack = seg.ack;
    let old_una = conn.snd_una;
    let old_window = conn.snd_wnd;
    let mut advanced = false;
    if seq_gt(ack, conn.snd_una) && seq_le(ack, conn.snd_nxt) {
        let delta = ack.wrapping_sub(conn.snd_una);
        let data_acked = (delta as usize).min(conn.send_buf.len());
        for _ in 0..data_acked {
            conn.send_buf.pop_front();
        }
        if conn.fin_sent {
            if let Some(fin_seq) = conn.fin_seq {
                if ack == fin_seq.wrapping_add(1) {
                    conn.fin_acked = true;
                }
            }
        }
        conn.snd_una = ack;
        conn.last_ack_ms = now;
        conn.dup_acks = 0;
        conn.retries = 0;
        conn.rto_ms = tuning.initial_rto_ms;
        conn.persist_at = None;
        if conn.cwnd < conn.ssthresh {
            conn.cwnd = conn
                .cwnd
                .saturating_add(delta.min(conn.mss as u32))
                .min(TCP_WINDOW_MAX * 2);
        } else if conn.cwnd > 0 {
            let add = (conn.mss as u32)
                .saturating_mul(conn.mss as u32)
                / conn.cwnd.max(1);
            conn.cwnd = conn
                .cwnd
                .saturating_add(add.max(1))
                .min(TCP_WINDOW_MAX * 2);
        }
        if conn.snd_una == conn.snd_nxt {
            conn.last_tx_ms = now;
        }
        advanced = true;
    } else if ack == conn.snd_una
        && conn.snd_nxt != conn.snd_una
        && seg.payload.is_empty()
        && seg.flags & TCP_FIN == 0
    {
        if seg.window as u32 == old_window {
            conn.dup_acks = conn.dup_acks.saturating_add(1);
            if conn.dup_acks == 3 && !conn.fin_acked {
                conn.snd_nxt = conn.snd_una;
                conn.fin_sent = false;
                conn.fin_seq = None;
                conn.retries = conn.retries.saturating_add(1);
                conn.retransmits = conn.retransmits.saturating_add(1);
                conn.rto_ms = (conn.rto_ms / 2).max(tuning.min_rto_ms);
                counters.retransmits += 1;
            }
        } else {
            conn.dup_acks = 0;
        }
    }
    conn.last_tx_ms = now;
    if seq_le(ack, conn.snd_nxt) {
        conn.snd_wnd = (seg.window as u32).min(TCP_WINDOW_MAX);
    }
    if conn.snd_wnd != old_window {
        conn.persist_at = None;
    }
    advanced || old_una != conn.snd_una
}

fn accept_in_order(
    conn: &mut TcpConn,
    data: &[u8],
    fin: bool,
) -> bool {
    let window = conn.recv_window() as usize;
    let take = data.len().min(window);
    if take > 0 {
        conn.recv_buf.extend(&data[..take]);
        conn.rcv_nxt = conn.rcv_nxt.wrapping_add(take as u32);
    }
    if take == data.len() && fin {
        conn.rcv_nxt = conn.rcv_nxt.wrapping_add(1);
        conn.peer_fin = true;
    }
    take == data.len()
}

fn drain_ooo(conn: &mut TcpConn) -> bool {
    let mut activity = false;
    loop {
        let Some((&key, _)) = conn.ooo.first_key_value() else {
            break;
        };
        let start = conn.rcv_base.wrapping_add(key);
        if seq_gt(start, conn.rcv_nxt) {
            break;
        }
        let Some((_, (data, fin))) = conn.ooo.pop_first() else {
            break;
        };
        conn.ooo_bytes = conn.ooo_bytes.saturating_sub(data.len());
        let offset = conn.rcv_nxt.wrapping_sub(start) as usize;
        if offset > data.len() {
            activity = true;
            continue;
        }
        let trimmed = &data[offset..];
        let fin_here = fin && offset == data.len();
        accept_in_order(conn, trimmed, fin_here);
        activity = true;
    }
    activity
}

fn receive_segment(
    conn: &mut TcpConn,
    seg: &TcpSegment<'_>,
    now: u64,
    tuning: TcpTuning,
    counters: &mut TcpCounters,
) -> bool {
    let fin = seg.flags & TCP_FIN != 0;
    let seg_len = seg.payload.len() + fin as usize;
    if seg_len == 0 {
        return false;
    }
    let window = conn.recv_window() as u32;
    let seg_end = seg.seq.wrapping_add(seg_len as u32);
    if window == 0 {
        return true;
    }
    let win_end = conn.rcv_nxt.wrapping_add(window);
    // Reject segments completely outside the advertised window.
    if seq_gt(seg.seq, win_end) || seq_le(seg_end, conn.rcv_nxt) {
        return true;
    }
    let mut activity = false;
    if seq_gt(seg.seq, conn.rcv_nxt) {
        let key = seg.seq.wrapping_sub(conn.rcv_base);
        if seq_lt(seg.seq, win_end)
            && (conn.ooo.len() < TCP_OOO_MAX_SEGMENTS
                || conn.ooo.contains_key(&key))
            && conn.ooo_bytes + seg.payload.len() <= TCP_OOO_MAX_BYTES
        {
            if let Some((old_data, old_fin)) = conn.ooo.get_mut(&key) {
                if seg.payload.len() > old_data.len() {
                    conn.ooo_bytes = conn
                        .ooo_bytes
                        .saturating_add(seg.payload.len() - old_data.len());
                    old_data.clear();
                    old_data.extend_from_slice(seg.payload);
                }
                *old_fin |= fin;
            } else {
                conn.ooo_bytes += seg.payload.len();
                conn.ooo.insert(key, (seg.payload.to_vec(), fin));
            }
            activity = true;
        }
    } else {
        let offset = conn.rcv_nxt.wrapping_sub(seg.seq) as usize;
        if offset <= seg.payload.len() {
            let trimmed = &seg.payload[offset..];
            let fin_here = fin && offset == seg.payload.len();
            accept_in_order(conn, trimmed, fin_here);
        }
        activity = true;
    }
    activity |= drain_ooo(conn);
    let _ = (now, tuning, counters);
    activity
}

fn enter_time_wait(conn: &mut TcpConn, now: u64, tuning: TcpTuning) {
    if conn.state != TcpState::TimeWait {
        conn.state = TcpState::TimeWait;
    }
    conn.timewait_until = Some(now.saturating_add(tuning.time_wait_ms));
}

fn update_state_after_fin(conn: &mut TcpConn, now: u64, tuning: TcpTuning) {
    match conn.state {
        TcpState::Established if conn.peer_fin => {
            conn.state = TcpState::CloseWait;
        }
        TcpState::FinWait1 => {
            if conn.peer_fin && conn.fin_acked {
                enter_time_wait(conn, now, tuning);
            } else if conn.peer_fin {
                conn.state = TcpState::Closing;
            } else if conn.fin_acked {
                conn.state = TcpState::FinWait2;
            }
        }
        TcpState::FinWait2 if conn.peer_fin => {
            enter_time_wait(conn, now, tuning);
        }
        TcpState::Closing if conn.fin_acked => {
            enter_time_wait(conn, now, tuning);
        }
        TcpState::LastAck if conn.fin_acked => {
            conn.mark_closed(TcpState::Closed, now);
        }
        _ => {}
    }
}

fn handle_segment(
    conn: &mut TcpConn,
    seg: &TcpSegment<'_>,
    now: u64,
    outbox: &mut Outbox,
    tuning: TcpTuning,
    counters: &mut TcpCounters,
) {
    conn.last_activity_ms = now;
    if conn.state == TcpState::Connecting {
        handle_syn_sent(conn, seg, now, outbox, tuning, counters);
        return;
    }
    if seg.flags & TCP_RST != 0 {
        if acceptable_reset(conn, seg) {
            conn.clear_queues();
            conn.mark_closed(TcpState::Reset, now);
            counters.resets += 1;
        }
        return;
    }
    if seg.flags & TCP_SYN != 0 {
        // SYN in synchronized states is invalid; challenge with an ACK.
        queue_ack(conn, outbox);
        return;
    }
    let mut need_ack = false;
    if seg.flags & TCP_ACK != 0 {
        if process_ack(conn, seg, now, tuning, counters) {
            need_ack = false;
        }
    } else if conn.state == TcpState::Established {
        return;
    }
    if !seg.payload.is_empty() || seg.flags & TCP_FIN != 0 {
        if receive_segment(conn, seg, now, tuning, counters) {
            need_ack = true;
        }
    }
    update_state_after_fin(conn, now, tuning);
    if need_ack || conn.pending_ack {
        queue_ack(conn, outbox);
    }
}

fn flush_send(
    conn: &mut TcpConn,
    now: u64,
    outbox: &mut Outbox,
    tuning: TcpTuning,
    counters: &mut TcpCounters,
) -> usize {
    if !matches!(
        conn.state,
        TcpState::Established
            | TcpState::CloseWait
            | TcpState::FinWait1
            | TcpState::FinWait2
            | TcpState::Closing
            | TcpState::LastAck
    ) {
        return 0;
    }
    let mut queued = 0usize;
    let was_outstanding = conn.snd_nxt != conn.snd_una;

    if conn.snd_wnd == 0 && !conn.send_buf.is_empty() && conn.snd_nxt == conn.snd_una {
        let at = conn.persist_at.unwrap_or_else(|| now.saturating_add(tuning.persist_ms));
        conn.persist_at = Some(at);
        if now >= at {
            if let Some(&byte) = conn.send_buf.front() {
                // RFC 793 persist probe: retransmit one already-sent byte at
                // SND.NXT-1. The peer answers with its current ACK number and
                // updated window; advancing SND.NXT here would instead make a
                // zero-window ACK look like an out-of-range acknowledgement.
                if queue_segment(
                    conn,
                    outbox,
                    conn.snd_nxt.wrapping_sub(1),
                    conn.rcv_nxt,
                    TCP_ACK,
                    None,
                    alloc::vec![byte],
                ) {
                    queued += 1;
                    counters.tx_segments += 1;
                    conn.persist_at = Some(now.saturating_add(tuning.persist_ms));
                }
            }
        }
        return queued;
    }

    if !conn.fin_sent {
        loop {
            if queued >= TCP_MAX_SEGMENTS_PER_POLL {
                break;
            }
            let offset = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
            if offset >= conn.send_buf.len() {
                break;
            }
            let win_left = conn.snd_wnd.saturating_sub(offset as u32) as usize;
            let cwnd_left = conn.cwnd.saturating_sub(offset as u32) as usize;
            let chunk = (conn.mss as usize)
                .min(conn.send_buf.len() - offset)
                .min(win_left)
                .min(cwnd_left);
            if chunk == 0 {
                break;
            }
            let payload: Vec<u8> = conn
                .send_buf
                .iter()
                .skip(offset)
                .take(chunk)
                .copied()
                .collect();
            if !queue_segment(
                conn,
                outbox,
                conn.snd_nxt,
                conn.rcv_nxt,
                TCP_ACK | TCP_PSH,
                None,
                payload,
            ) {
                break;
            }
            conn.snd_nxt = conn.snd_nxt.wrapping_add(chunk as u32);
            if !was_outstanding && queued == 0 {
                conn.last_tx_ms = now;
                conn.retries = 0;
                conn.rto_ms = tuning.initial_rto_ms;
            }
            queued += 1;
            counters.tx_segments += 1;
        }
    }

    let offset = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
    if conn.user_closed
        && !conn.fin_sent
        && !conn.fin_acked
        && offset == conn.send_buf.len()
        && conn.snd_wnd >= (offset as u32).saturating_add(1)
        && queue_segment(
            conn,
            outbox,
            conn.snd_nxt,
            conn.rcv_nxt,
            TCP_FIN | TCP_ACK,
            None,
            Vec::new(),
        )
    {
        conn.fin_seq = Some(conn.snd_nxt);
        conn.fin_sent = true;
        conn.snd_nxt = conn.snd_nxt.wrapping_add(1);
        if !was_outstanding && queued == 0 {
            conn.last_tx_ms = now;
            conn.retries = 0;
            conn.rto_ms = tuning.initial_rto_ms;
        }
        match conn.state {
            TcpState::Established => conn.state = TcpState::FinWait1,
            TcpState::CloseWait => conn.state = TcpState::LastAck,
            _ => {}
        }
        queued += 1;
        counters.tx_segments += 1;
    }
    queued
}

fn poll_connection(
    conn: &mut TcpConn,
    now: u64,
    outbox: &mut Outbox,
    tuning: TcpTuning,
    counters: &mut TcpCounters,
) {
    if conn.state == TcpState::TimeWait {
        if conn
            .timewait_until
            .is_some_and(|until| now >= until)
        {
            conn.mark_closed(TcpState::Closed, now);
        }
        return;
    }
    if conn.state.is_terminal() {
        return;
    }
    if conn.state == TcpState::Connecting {
        if now >= conn.last_tx_ms.saturating_add(conn.rto_ms) {
            if conn.retries >= tuning.max_retries {
                conn.mark_closed(TcpState::TimedOut, now);
                counters.timeouts += 1;
                return;
            }
            conn.retries = conn.retries.saturating_add(1);
            if queue_segment(
                conn,
                outbox,
                conn.iss,
                0,
                TCP_SYN,
                Some(TCP_LOCAL_MSS),
                Vec::new(),
            ) {
                counters.tx_segments += 1;
                counters.retransmits += 1;
                conn.retransmits = conn.retransmits.saturating_add(1);
                conn.last_tx_ms = now;
                conn.rto_ms = conn
                    .rto_ms
                    .saturating_mul(2)
                    .min(tuning.max_rto_ms)
                    .max(tuning.min_rto_ms);
            }
        }
        return;
    }

    if conn.pending_ack {
        queue_ack(conn, outbox);
    }
    flush_send(conn, now, outbox, tuning, counters);
    update_state_after_fin(conn, now, tuning);

    let outstanding = conn.snd_nxt != conn.snd_una;
    if outstanding && now >= conn.last_tx_ms.saturating_add(conn.rto_ms) {
        if conn.retries >= tuning.max_retries {
            conn.clear_queues();
            conn.mark_closed(TcpState::TimedOut, now);
            counters.timeouts += 1;
            return;
        }
        conn.retries = conn.retries.saturating_add(1);
        conn.ssthresh = (conn.cwnd / 2).max(2 * conn.mss as u32);
        conn.cwnd = conn.mss as u32;
        conn.snd_nxt = conn.snd_una;
        conn.fin_sent = false;
        conn.fin_seq = None;
        conn.retransmits = conn.retransmits.saturating_add(1);
        counters.retransmits += 1;
        conn.rto_ms = conn
            .rto_ms
            .saturating_mul(2)
            .min(tuning.max_rto_ms)
            .max(tuning.min_rto_ms);
        let sent = flush_send(conn, now, outbox, tuning, counters);
        if sent > 0 {
            conn.last_tx_ms = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_segment_roundtrip_and_mss() {
        let raw = build_tcp_segment(1234, 80, 0x11223344, 0x55667788, TCP_SYN, 60000, Some(1460), &[]);
        let parsed = parse_tcp(&raw).unwrap();
        assert_eq!(parsed.src_port, 1234);
        assert_eq!(parsed.dst_port, 80);
        assert_eq!(parsed.seq, 0x11223344);
        assert_eq!(parsed.ack, 0x55667788);
        assert_eq!(parsed.flags, TCP_SYN);
        assert_eq!(parsed.window, 60000);
        assert_eq!(parsed.mss, Some(1460));
        assert!(parsed.payload.is_empty());
    }

    #[test]
    fn malformed_header_is_rejected() {
        let mut raw = build_tcp_segment(1, 2, 0, 0, TCP_ACK, 100, None, b"x");
        raw[12] = 0x20; // data offset 8 < len?
        assert!(parse_tcp(&raw).is_none());
        raw[12] = 0x10;
        assert!(parse_tcp(&raw[..19]).is_none());
    }

    #[test]
    fn time_wait_slots_do_not_exhaust_browser_connections() {
        let local = Ipv4Addr::new(10, 0, 2, 15);
        let remote = Ipv4Addr::new(93, 184, 216, 34);
        let mut tcp = TcpManager::new(0x1234_5678, TcpTuning::default());
        let mut first_handle = None;

        for index in 0..TCP_MAX_CONNS {
            let now = 1_000 + index as u64;
            let handle = tcp.connect(local, remote, 443, now).expect("connection slot");
            if first_handle.is_none() {
                first_handle = Some(handle);
            }
            let syn = tcp.pop_outbound().expect("SYN");
            let local_port = syn.local_port;
            let syn_ack = build_tcp_segment(
                443,
                local_port,
                7_000,
                syn.seq.wrapping_add(1),
                TCP_SYN | TCP_ACK,
                65_535,
                Some(1_460),
                &[],
            );
            tcp.on_segment(remote, local, &syn_ack, now + 1);
            assert_eq!(tcp.state(handle), Some(TcpState::Established));
            // Consume the handshake ACK and close actively.
            let _ = tcp.pop_outbound();
            assert!(matches!(
                tcp.write(handle, b"x"),
                TcpWriteResult::Written(1)
            ));
            tcp.poll(now + 2);
            while tcp.pop_outbound().is_some() {}
            assert!(tcp.close(handle));
            tcp.poll(now + 3);
            let mut fin = None;
            while let Some(segment) = tcp.pop_outbound() {
                if segment.flags & TCP_FIN != 0 {
                    fin = Some(segment.seq);
                }
            }
            let fin = fin.expect("FIN");
            let peer_ack = build_tcp_segment(
                443,
                local_port,
                7_001,
                fin.wrapping_add(1),
                TCP_ACK,
                65_535,
                None,
                &[],
            );
            tcp.on_segment(remote, local, &peer_ack, now + 4);
            let peer_fin = build_tcp_segment(
                443,
                local_port,
                7_001,
                fin.wrapping_add(1),
                TCP_FIN | TCP_ACK,
                65_535,
                None,
                &[],
            );
            tcp.on_segment(remote, local, &peer_fin, now + 5);
            assert_eq!(tcp.state(handle), Some(TcpState::TimeWait));
            while tcp.pop_outbound().is_some() {}
        }

        assert_eq!(tcp.conns.len(), TCP_MAX_CONNS);
        let next = tcp
            .connect(local, remote, 443, 2_000)
            .expect("TimeWait must not block a fresh connection");
        assert_eq!(tcp.conns.len(), TCP_MAX_CONNS);
        assert!(!tcp.release(first_handle.unwrap()));
        assert!(tcp.state(next).is_some());
    }

    #[test]
    fn retired_handles_are_pruned_after_retention() {
        let local = Ipv4Addr::new(10, 0, 2, 15);
        let remote = Ipv4Addr::new(93, 184, 216, 34);
        let mut tcp = TcpManager::new(0x8765_4321, TcpTuning::default());
        let handle = tcp.connect(local, remote, 80, 100).unwrap();
        let syn = tcp.pop_outbound().unwrap();
        let rst = build_tcp_segment(
            80,
            syn.local_port,
            0,
            syn.seq.wrapping_add(1),
            TCP_RST | TCP_ACK,
            0,
            None,
            &[],
        );
        tcp.on_segment(remote, local, &rst, 110);
        assert_eq!(tcp.state(handle), Some(TcpState::Refused));
        tcp.poll(500);
        assert_eq!(tcp.state(handle), Some(TcpState::Refused));
        tcp.poll(61_200);
        assert_eq!(tcp.state(handle), None);
    }

    #[test]
    fn zero_window_persist_probe_and_window_reopen() {
        let local = Ipv4Addr::new(10, 0, 2, 15);
        let remote = Ipv4Addr::new(93, 184, 216, 34);
        let mut tcp = TcpManager::new(0x55aa_1234, TcpTuning::default());
        let handle = tcp.connect(local, remote, 80, 100).unwrap();
        let syn = tcp.pop_outbound().unwrap();
        let port = syn.local_port;
        let syn_ack = build_tcp_segment(
            80,
            port,
            500,
            syn.seq.wrapping_add(1),
            TCP_SYN | TCP_ACK,
            0,
            Some(1_460),
            &[],
        );
        tcp.on_segment(remote, local, &syn_ack, 110);
        let _ = tcp.pop_outbound();
        let data_seq = syn.seq.wrapping_add(1);
        assert_eq!(tcp.write(handle, b"payload"), TcpWriteResult::Written(7));
        tcp.poll(120);
        assert!(tcp.pop_outbound().is_none(), "zero window must hold data");

        tcp.poll(1_120);
        let probe = tcp.pop_outbound().expect("persist probe");
        assert_eq!(probe.seq, data_seq.wrapping_sub(1));
        assert_eq!(probe.payload, b"p");

        // Peer opens the window and acknowledges up to the old una: data
        // must flow with the original sequence number.
        let reopen = build_tcp_segment(80, port, 501, data_seq, TCP_ACK, 65_535, None, &[]);
        tcp.on_segment(remote, local, &reopen, 1_130);
        tcp.poll(1_130);
        let data = tcp.pop_outbound().expect("queued payload after reopen");
        assert_eq!(data.seq, data_seq);
        assert_eq!(data.payload, b"payload");
    }
}
