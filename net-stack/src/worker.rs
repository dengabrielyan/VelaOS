// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Multi-threaded network workstation split.
//!
//! Ownership is explicit:
//! * `NicDriverWorker::step(device, now)` is the only code allowed to touch
//!   NIC registers and DMA. It owns `device` through the caller's `&mut`.
//! * `NetWorker::step(now)` owns `NetStack` and a `ChannelLink`; it never sees
//!   hardware registers or DMA, only bounded RX/TX frame queues.
//! * GUI/browser/shell callers own only `NetworkClient`; they submit bounded
//!   commands with request ids/deadlines and drain bounded completions.
//!
//! All queues are fixed-capacity and non-blocking. No operation waits for a
//! peer or hardware completion.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::queue::{
    BoundedQueue, BoundedQueueStats, FramePop, FramePushError, FrameQueue, FrameQueueStats,
    QueuePop, QueuePush, SpinLock,
};
use crate::stack::{
    LinkState, NetStack, NetStatus, PollReport, ResolveId, ResolvePoll,
};
use crate::tcp::{TcpHandle, TcpReadResult, TcpState, TcpWriteResult};
use crate::types::{Ipv4Addr, MacAddr, NetError, StackConfig};
use crate::udp::{UdpHandle, UdpRecvResult};
use crate::{Link, TxResult};

/// Largest complete Ethernet II frame accepted from/to the NIC, including
/// optional VLAN tag space and excluding FCS.
pub const MAX_ETHERNET_FRAME_LEN: usize = 1518;
const NIC_LINK_SHIFT: u32 = 48;
const NIC_LINK_MASK: u64 = 0x3 << NIC_LINK_SHIFT;
const NIC_NO_INTERFACE: u64 = 0;
const NIC_DOWN: u64 = 1;
const NIC_UP: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueConfigError {
    ZeroCapacity,
    FrameLengthOutOfRange,
    CommandDataLimit,
    HostnameLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueConfig {
    pub rx_frames: usize,
    pub rx_bytes: usize,
    pub tx_frames: usize,
    pub tx_bytes: usize,
    pub max_frame_len: usize,
    pub commands: usize,
    pub completions: usize,
    pub tx_completions: usize,
    pub max_requests: usize,
    pub max_command_data: usize,
    pub max_host_bytes: usize,
    pub commands_per_step: usize,
    pub tx_frames_per_step: usize,
    pub rx_frames_per_step: usize,
    pub tx_completions_per_step: usize,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            rx_frames: 64,
            rx_bytes: 128 * 1024,
            tx_frames: 64,
            tx_bytes: 128 * 1024,
            max_frame_len: MAX_ETHERNET_FRAME_LEN,
            commands: 64,
            completions: 64,
            tx_completions: 64,
            max_requests: 128,
            max_command_data: 16 * 1024,
            max_host_bytes: 255,
            commands_per_step: 8,
            tx_frames_per_step: 16,
            rx_frames_per_step: 32,
            tx_completions_per_step: 16,
        }
    }
}

impl QueueConfig {
    pub fn validate(&self) -> Result<(), QueueConfigError> {
        if self.rx_frames == 0
            || self.rx_bytes == 0
            || self.tx_frames == 0
            || self.tx_bytes == 0
            || self.commands == 0
            || self.completions == 0
            || self.tx_completions == 0
            || self.max_requests == 0
            || self.commands_per_step == 0
            || self.tx_frames_per_step == 0
            || self.rx_frames_per_step == 0
            || self.tx_completions_per_step == 0
        {
            return Err(QueueConfigError::ZeroCapacity);
        }
        if !(60..=MAX_ETHERNET_FRAME_LEN).contains(&self.max_frame_len) {
            return Err(QueueConfigError::FrameLengthOutOfRange);
        }
        if self.max_command_data == 0 || self.max_command_data > 64 * 1024 {
            return Err(QueueConfigError::CommandDataLimit);
        }
        if self.max_host_bytes == 0 || self.max_host_bytes > 255 {
            return Err(QueueConfigError::HostnameLimit);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetCommand {
    Resolve {
        host: String,
    },
    ResolvePoll {
        id: ResolveId,
    },
    ResolveCancel {
        id: ResolveId,
    },
    ResolveCached {
        host: String,
    },
    TcpConnect {
        remote_ip: Ipv4Addr,
        port: u16,
    },
    TcpWrite {
        handle: TcpHandle,
        data: Vec<u8>,
    },
    TcpRead {
        handle: TcpHandle,
        max_bytes: usize,
    },
    TcpState {
        handle: TcpHandle,
    },
    TcpClose {
        handle: TcpHandle,
    },
    TcpAbort {
        handle: TcpHandle,
    },
    TcpRelease {
        handle: TcpHandle,
    },
    UdpBind {
        local_port: u16,
    },
    UdpSend {
        handle: UdpHandle,
        dst_ip: Ipv4Addr,
        dst_port: u16,
        data: Vec<u8>,
    },
    UdpRecv {
        handle: UdpHandle,
        max_bytes: usize,
    },
    UdpClose {
        handle: UdpHandle,
    },
    Snapshot,
    StatusText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetResponse {
    ResolveStarted(ResolveId),
    ResolvePoll(ResolvePoll),
    ResolveCancelled(bool),
    ResolveCached(Option<Ipv4Addr>),
    TcpHandle(TcpHandle),
    TcpWrite(TcpWriteResult),
    TcpRead {
        result: TcpReadResult,
        data: Vec<u8>,
    },
    TcpState(Option<TcpState>),
    UdpHandle(UdpHandle),
    UdpRecv {
        result: UdpRecvResult,
        data: Vec<u8>,
    },
    Bool(bool),
    Unit,
    Snapshot(NetStatus),
    StatusText(String),
    Error(NetError),
    Cancelled,
    TimedOut,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandEnvelope {
    pub request_id: RequestId,
    /// Absolute monotonic milliseconds; `None` means no queued-command deadline.
    pub deadline_ms: Option<u64>,
    pub command: NetCommand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetCompletion {
    pub request_id: RequestId,
    pub completed_ms: u64,
    pub response: NetResponse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxCompletionStatus {
    Sent,
    Failed(NetError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxCompletion {
    pub bytes: usize,
    pub completed_ms: u64,
    pub status: TxCompletionStatus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueReport {
    pub rx: FrameQueueStats,
    pub tx: FrameQueueStats,
    pub commands: BoundedQueueStats,
    pub completions: BoundedQueueStats,
    pub tx_completions: BoundedQueueStats,
    pub pending_requests: usize,
    pub shutdown: bool,
}

/// Monotonic wake-up hint for a worker park/wakeup adapter. A thread records
/// `sequence()`, drains queues, and sleeps only if `changed_since(seen)` remains
/// false (or its timer tick expires). Atomic sequence prevents lost wakeups.
pub struct EventSignal {
    sequence: AtomicU64,
}

impl EventSignal {
    pub const fn new() -> Self {
        Self {
            sequence: AtomicU64::new(0),
        }
    }

    pub fn notify(&self) {
        self.sequence.fetch_add(1, Ordering::Release);
    }

    pub fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    pub fn changed_since(&self, seen: u64) -> bool {
        self.sequence.load(Ordering::Acquire) != seen
    }
}

impl Default for EventSignal {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DispatchDecision {
    Run,
    Cancelled,
    TimedOut,
}

struct RequestMeta {
    deadline_ms: Option<u64>,
    cancelled: bool,
}

struct RequestState {
    pending: BTreeMap<RequestId, RequestMeta>,
    max_requests: usize,
}

struct RequestRegistry {
    state: SpinLock<RequestState>,
}

impl RequestRegistry {
    const fn new(max_requests: usize) -> Self {
        Self {
            state: SpinLock::new(RequestState {
                pending: BTreeMap::new(),
                max_requests,
            }),
        }
    }

    fn register(&self, id: RequestId, deadline_ms: Option<u64>) -> bool {
        let mut state = self.state.lock();
        if state.pending.len() >= state.max_requests {
            return false;
        }
        state.pending.insert(
            id,
            RequestMeta {
                deadline_ms,
                cancelled: false,
            },
        );
        true
    }

    fn cancel(&self, id: RequestId) -> bool {
        let mut state = self.state.lock();
        let Some(meta) = state.pending.get_mut(&id) else {
            return false;
        };
        if meta.cancelled {
            return false;
        }
        meta.cancelled = true;
        true
    }

    fn take_dispatch(&self, id: RequestId, now_ms: u64) -> DispatchDecision {
        let meta = self.state.lock().pending.remove(&id);
        match meta {
            Some(meta) => {
                if meta.cancelled {
                    DispatchDecision::Cancelled
                } else if meta
                    .deadline_ms
                    .map(|deadline| now_ms >= deadline)
                    .unwrap_or(false)
                {
                    DispatchDecision::TimedOut
                } else {
                    DispatchDecision::Run
                }
            }
            None => DispatchDecision::Run,
        }
    }

    fn forget(&self, id: RequestId) {
        self.state.lock().pending.remove(&id);
    }

    fn clear(&self) {
        self.state.lock().pending.clear();
    }

    fn pending_count(&self) -> usize {
        self.state.lock().pending.len()
    }
}

/// Shared bounded queues connecting exactly one NIC worker, one net worker
/// and any number of `NetworkClient` handles.
pub struct NetworkQueues {
    config: QueueConfig,
    rx: FrameQueue,
    tx: FrameQueue,
    tx_completions: BoundedQueue<TxCompletion>,
    commands: BoundedQueue<CommandEnvelope>,
    completions: BoundedQueue<NetCompletion>,
    requests: RequestRegistry,
    nic_status: AtomicU64,
    shutdown: AtomicBool,
    next_request_id: AtomicU64,
    net_signal: EventSignal,
    nic_signal: EventSignal,
}

fn encode_mac(mac: MacAddr) -> u64 {
    let b = mac.0;
    (b[0] as u64)
        | ((b[1] as u64) << 8)
        | ((b[2] as u64) << 16)
        | ((b[3] as u64) << 24)
        | ((b[4] as u64) << 32)
        | ((b[5] as u64) << 40)
}

fn decode_mac(value: u64) -> MacAddr {
    MacAddr([
        value as u8,
        (value >> 8) as u8,
        (value >> 16) as u8,
        (value >> 24) as u8,
        (value >> 32) as u8,
        (value >> 40) as u8,
    ])
}

impl NetworkQueues {
    pub fn new(config: QueueConfig) -> Result<Arc<Self>, QueueConfigError> {
        config.validate()?;
        Ok(Arc::new(Self {
            config,
            rx: FrameQueue::new(config.rx_frames, config.rx_bytes, config.max_frame_len),
            tx: FrameQueue::new(config.tx_frames, config.tx_bytes, config.max_frame_len),
            tx_completions: BoundedQueue::new(config.tx_completions),
            commands: BoundedQueue::new(config.commands),
            completions: BoundedQueue::new(config.completions),
            requests: RequestRegistry::new(config.max_requests),
            nic_status: AtomicU64::new(NIC_NO_INTERFACE),
            shutdown: AtomicBool::new(false),
            next_request_id: AtomicU64::new(1),
            net_signal: EventSignal::new(),
            nic_signal: EventSignal::new(),
        }))
    }

    pub fn config(&self) -> QueueConfig {
        self.config
    }

    /// Publish link/MAC sampled by the NIC owner thread. MAC is packed in the
    /// low 48 bits and link state in bits 48..49 of one atomic word.
    pub fn publish_nic(&self, mac: MacAddr, link_up: bool) {
        let state = if mac == MacAddr::ZERO {
            NIC_NO_INTERFACE
        } else if link_up {
            NIC_UP
        } else {
            NIC_DOWN
        };
        let packed = encode_mac(mac) | (state << NIC_LINK_SHIFT);
        self.nic_status.store(packed, Ordering::Release);
    }

    pub fn nic_mac(&self) -> MacAddr {
        let value = self.nic_status.load(Ordering::Acquire);
        decode_mac(value & 0x0000_ffff_ffff_ffff)
    }

    pub fn nic_link_state(&self) -> LinkState {
        let value = self.nic_status.load(Ordering::Acquire);
        let mac = decode_mac(value & 0x0000_ffff_ffff_ffff);
        let state = (value & NIC_LINK_MASK) >> NIC_LINK_SHIFT;
        if self.shutdown.load(Ordering::Acquire) || mac == MacAddr::ZERO || state == NIC_NO_INTERFACE {
            LinkState::NoInterface
        } else if state == NIC_UP {
            LinkState::Up
        } else {
            LinkState::Down
        }
    }

    pub fn nic_link_up(&self) -> bool {
        self.nic_link_state() == LinkState::Up
    }

    pub fn net_sequence(&self) -> u64 {
        self.net_signal.sequence()
    }

    pub fn nic_sequence(&self) -> u64 {
        self.nic_signal.sequence()
    }

    pub(crate) fn notify_net(&self) {
        self.net_signal.notify();
    }

    pub(crate) fn notify_nic(&self) {
        self.nic_signal.notify();
    }

    fn alloc_request_id(&self) -> RequestId {
        loop {
            let raw = self.next_request_id.fetch_add(1, Ordering::Relaxed);
            if raw != 0 {
                return RequestId(raw);
            }
        }
    }

    fn register_request(&self, id: RequestId, deadline_ms: Option<u64>) -> bool {
        self.requests.register(id, deadline_ms)
    }

    fn cancel_request(&self, id: RequestId) -> bool {
        self.requests.cancel(id)
    }

    fn forget_request(&self, id: RequestId) {
        self.requests.forget(id);
    }

    fn take_dispatch(&self, id: RequestId, now_ms: u64) -> DispatchDecision {
        self.requests.take_dispatch(id, now_ms)
    }

    pub fn queue_report(&self) -> QueueReport {
        QueueReport {
            rx: self.rx.stats(),
            tx: self.tx.stats(),
            commands: self.commands.stats(),
            completions: self.completions.stats(),
            tx_completions: self.tx_completions.stats(),
            pending_requests: self.requests.pending_count(),
            shutdown: self.shutdown.load(Ordering::Acquire),
        }
    }

    /// Ask NIC and net workers to stop. Accepted RX/TX frames become irrelevant
    /// once shutdown starts and are drained/closed by the workers. Calling this
    /// method repeatedly is safe.
    pub fn request_shutdown(&self) {
        if !self.shutdown.swap(true, Ordering::AcqRel) {
            self.rx.close();
            self.tx.close();
            self.commands.close();
            self.net_signal.notify();
            self.nic_signal.notify();
        }
    }

    pub fn is_shutdown_requested(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    pub fn client(self: &Arc<Self>) -> NetworkClient {
        NetworkClient::new(self.clone())
    }
}

fn command_is_valid(config: QueueConfig, command: &NetCommand) -> bool {
    match command {
        NetCommand::Resolve { host } | NetCommand::ResolveCached { host } => {
            host.len() <= config.max_host_bytes
        }
        NetCommand::TcpWrite { data, .. } | NetCommand::UdpSend { data, .. } => {
            data.len() <= config.max_command_data
        }
        NetCommand::TcpRead { max_bytes, .. } | NetCommand::UdpRecv { max_bytes, .. } => {
            *max_bytes > 0 && *max_bytes <= config.max_command_data
        }
        _ => true,
    }
}

/// Caller-side bounded command/completion interface. Cheap to clone and safe
/// to keep in GUI, browser, shell or web-client state machines.
#[derive(Clone)]
pub struct NetworkClient {
    queues: Arc<NetworkQueues>,
}

impl NetworkClient {
    pub fn new(queues: Arc<NetworkQueues>) -> Self {
        Self { queues }
    }

    /// Register a request and enqueue one bounded command. `deadline_ms` is an
    /// absolute monotonic timestamp; expired commands complete as `TimedOut`
    /// without touching sockets. On queue-full, the request registration is
    /// rolled back, so a later retry gets a clean id.
    pub fn submit(
        &self,
        command: NetCommand,
        deadline_ms: Option<u64>,
    ) -> Result<RequestId, NetError> {
        if !command_is_valid(self.queues.config, &command) {
            return Err(NetError::InvalidArgument);
        }
        let id = self.queues.alloc_request_id();
        if !self.queues.register_request(id, deadline_ms) {
            return Err(NetError::QueueFull);
        }
        let envelope = CommandEnvelope {
            request_id: id,
            deadline_ms,
            command,
        };
        match self.queues.commands.push(envelope) {
            QueuePush::Enqueued => {
                self.queues.notify_net();
                Ok(id)
            }
            QueuePush::Full(_) => {
                self.queues.forget_request(id);
                Err(NetError::QueueFull)
            }
            QueuePush::Closed(_) => {
                self.queues.forget_request(id);
                Err(NetError::Closed)
            }
        }
    }

    /// Cancel a command that has not started executing yet. The worker emits
    /// one `NetResponse::Cancelled` completion for the cancelled request id.
    /// For an already-active DNS/TCP operation use `ResolveCancel`/`TcpAbort`.
    pub fn cancel(&self, id: RequestId) -> bool {
        let cancelled = self.queues.cancel_request(id);
        if cancelled {
            self.queues.notify_net();
        }
        cancelled
    }

    /// Non-blocking completion pop; after shutdown queued completions are
    /// returned first and then `Closed`.
    pub fn pop_completion(&self) -> QueuePop<NetCompletion> {
        self.queues.completions.pop()
    }

    pub fn queue_report(&self) -> QueueReport {
        self.queues.queue_report()
    }

    pub fn net_sequence(&self) -> u64 {
        self.queues.net_sequence()
    }

    pub fn is_shutdown(&self) -> bool {
        self.queues.is_shutdown_requested()
    }

    /// Request orderly shutdown of NIC and net workers. Non-blocking.
    pub fn shutdown(&self) {
        self.queues.request_shutdown();
    }
}

/// Net-worker-side Link implementation. It turns hardware access into queue
/// operations: RX is popped from NIC->net frames and TX is accepted into the
/// bounded net->NIC command queue. There is no hardware pointer here.
pub struct ChannelLink {
    queues: Arc<NetworkQueues>,
}

impl ChannelLink {
    pub fn new(queues: Arc<NetworkQueues>) -> Self {
        Self { queues }
    }
}

impl Link for ChannelLink {
    fn mac(&self) -> MacAddr {
        self.queues.nic_mac()
    }

    fn link_up(&self) -> bool {
        self.queues.nic_link_up() && !self.queues.is_shutdown_requested()
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<Option<usize>, NetError> {
        match self.queues.rx.pop_frame(out) {
            FramePop::Frame(len) => Ok(Some(len)),
            FramePop::Empty => Ok(None),
            FramePop::BufferTooSmall(_) => Err(NetError::BufferTooSmall),
            FramePop::Closed => Err(NetError::Closed),
        }
    }

    fn send(&mut self, frame: &[u8]) -> Result<TxResult, NetError> {
        if self.queues.is_shutdown_requested() {
            return Err(NetError::Closed);
        }
        match self.queues.tx.push_frame(frame) {
            Ok(()) => {
                self.queues.notify_nic();
                Ok(TxResult::Sent)
            }
            Err(FramePushError::Full) => Ok(TxResult::WouldBlock),
            Err(FramePushError::Closed) => Err(NetError::Closed),
            Err(FramePushError::TooLarge) => Err(NetError::InvalidPacket),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NicStepReport {
    pub link: LinkState,
    pub rx_received: usize,
    pub rx_enqueued: usize,
    pub rx_dropped: usize,
    pub rx_errors: usize,
    pub tx_pulled: usize,
    pub tx_attempts: usize,
    pub tx_sent: usize,
    pub tx_failed: usize,
    pub tx_blocked: bool,
    pub pending_completion: bool,
    pub shutdown: bool,
}

/// NIC-owner-thread half of the pipeline. Construct it on the NIC worker
/// thread and pass the only `&mut D` hardware owner into `step`.
pub struct NicDriverWorker {
    queues: Arc<NetworkQueues>,
    pending_tx: Option<Vec<u8>>,
    pending_completion: Option<TxCompletion>,
    rx_buf: [u8; MAX_ETHERNET_FRAME_LEN],
    finished: bool,
}

impl NicDriverWorker {
    pub fn new(queues: Arc<NetworkQueues>) -> Self {
        Self {
            queues,
            pending_tx: None,
            pending_completion: None,
            rx_buf: [0; MAX_ETHERNET_FRAME_LEN],
            finished: false,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn has_pending_tx(&self) -> bool {
        self.pending_tx.is_some()
    }

    /// One bounded NIC-driver poll turn. `device` is exclusively borrowed by
    /// this NIC worker thread; RX and TX queues are the only shared state.
    pub fn step<D: Link>(&mut self, device: &mut D, now_ms: u64) -> NicStepReport {
        let mut report = NicStepReport::default();
        if self.finished || self.queues.is_shutdown_requested() {
            self.pending_tx = None;
            self.pending_completion = None;
            self.finished = true;
            self.queues.publish_nic(MacAddr::ZERO, false);
            report.link = LinkState::NoInterface;
            report.shutdown = true;
            return report;
        }

        let mac = device.mac();
        let link_up = device.link_up() && mac != MacAddr::ZERO;
        let link = if mac == MacAddr::ZERO {
            LinkState::NoInterface
        } else if link_up {
            LinkState::Up
        } else {
            LinkState::Down
        };
        self.queues.publish_nic(mac, link_up);
        report.link = link;
        let config = self.queues.config;

        if link != LinkState::NoInterface {
            for _ in 0..config.rx_frames_per_step {
                match device.recv(&mut self.rx_buf) {
                    Ok(Some(len)) => {
                        report.rx_received += 1;
                        if len > config.max_frame_len {
                            report.rx_dropped += 1;
                            continue;
                        }
                        match self.queues.rx.push_frame(&self.rx_buf[..len]) {
                            Ok(()) => {
                                report.rx_enqueued += 1;
                                self.queues.notify_net();
                            }
                            Err(FramePushError::Full) => {
                                report.rx_dropped += 1;
                                // The hardware frame was already consumed; let
                                // the net worker drain before reading more.
                                break;
                            }
                            Err(FramePushError::Closed | FramePushError::TooLarge) => {
                                report.rx_dropped += 1;
                                break;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        report.rx_errors += 1;
                        break;
                    }
                }
            }
        }

        if let Some(completion) = self.pending_completion.take() {
            match self.queues.tx_completions.push(completion) {
                QueuePush::Enqueued => self.queues.notify_net(),
                QueuePush::Full(completion) => self.pending_completion = Some(completion),
                QueuePush::Closed(_) => {}
            }
        }

        if self.pending_completion.is_none() {
            for _ in 0..config.tx_frames_per_step {
                if self.pending_tx.is_none() {
                    match self.queues.tx.pop_owned() {
                        QueuePop::Item(frame) => {
                            self.pending_tx = Some(frame);
                            report.tx_pulled += 1;
                        }
                        QueuePop::Empty | QueuePop::Closed => break,
                    }
                }
                let Some(frame) = self.pending_tx.take() else {
                    break;
                };
                report.tx_attempts += 1;
                match device.send(&frame) {
                    Ok(TxResult::Sent) => {
                        report.tx_sent += 1;
                        let completion = TxCompletion {
                            bytes: frame.len(),
                            completed_ms: now_ms,
                            status: TxCompletionStatus::Sent,
                        };
                        match self.queues.tx_completions.push(completion) {
                            QueuePush::Enqueued => self.queues.notify_net(),
                            QueuePush::Full(completion) => {
                                self.pending_completion = Some(completion);
                                break;
                            }
                            QueuePush::Closed(_) => break,
                        }
                    }
                    Ok(TxResult::WouldBlock) => {
                        self.pending_tx = Some(frame);
                        report.tx_blocked = true;
                        break;
                    }
                    Err(error) => {
                        report.tx_failed += 1;
                        let completion = TxCompletion {
                            bytes: frame.len(),
                            completed_ms: now_ms,
                            status: TxCompletionStatus::Failed(error),
                        };
                        match self.queues.tx_completions.push(completion) {
                            QueuePush::Enqueued => self.queues.notify_net(),
                            QueuePush::Full(completion) => {
                                self.pending_completion = Some(completion);
                            }
                            QueuePush::Closed(_) => {}
                        }
                        break;
                    }
                }
            }
        }
        report.pending_completion = self.pending_completion.is_some();
        report
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkerStats {
    pub steps: u64,
    pub commands: u64,
    pub completions: u64,
    pub cancelled: u64,
    pub timed_out: u64,
    pub tx_completed: u64,
    pub tx_failed: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkerReport {
    pub now_ms: u64,
    pub commands: usize,
    pub completions: usize,
    pub pending_completion: bool,
    pub poll: PollReport,
    pub tx_completions: usize,
    pub tx_failures: usize,
    pub shutdown: bool,
}

/// Dedicated net-stack thread body. It owns `NetStack`; it never stores or
/// touches a NIC driver. Call `step(now_ms)` from exactly one worker thread,
/// bounded by `QueueConfig` budgets.
pub struct NetWorker {
    queues: Arc<NetworkQueues>,
    stack: NetStack,
    link: ChannelLink,
    pending_completion: Option<NetCompletion>,
    stack_shutdown: bool,
    shutdown_done: bool,
    stats: WorkerStats,
}

impl NetWorker {
    pub fn new(queues: Arc<NetworkQueues>, stack: NetStack) -> Self {
        let link = ChannelLink::new(queues.clone());
        Self {
            queues,
            stack,
            link,
            pending_completion: None,
            stack_shutdown: false,
            shutdown_done: false,
            stats: WorkerStats::default(),
        }
    }

    pub fn from_config(queues: Arc<NetworkQueues>, config: StackConfig, seed: u32) -> Self {
        Self::new(queues, NetStack::with_seed(config, seed))
    }

    pub fn stats(&self) -> WorkerStats {
        self.stats
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown_done
    }

    pub fn queue_report(&self) -> QueueReport {
        self.queues.queue_report()
    }

    fn emit_completion(&mut self, completion: NetCompletion, report: &mut WorkerReport) {
        match self.queues.completions.push(completion) {
            QueuePush::Enqueued => {
                report.completions += 1;
                self.stats.completions = self.stats.completions.saturating_add(1);
            }
            QueuePush::Full(completion) => self.pending_completion = Some(completion),
            QueuePush::Closed(_) => {}
        }
    }

    fn flush_pending_completion(&mut self, report: &mut WorkerReport) {
        if let Some(completion) = self.pending_completion.take() {
            self.emit_completion(completion, report);
        }
    }

    fn drain_tx_completions(&mut self, limit: usize, report: &mut WorkerReport) {
        for _ in 0..limit {
            match self.queues.tx_completions.pop() {
                QueuePop::Item(completion) => {
                    report.tx_completions += 1;
                    match completion.status {
                        TxCompletionStatus::Sent => {
                            self.stats.tx_completed = self.stats.tx_completed.saturating_add(1);
                        }
                        TxCompletionStatus::Failed(_) => {
                            report.tx_failures += 1;
                            self.stats.tx_failed = self.stats.tx_failed.saturating_add(1);
                        }
                    }
                }
                QueuePop::Empty | QueuePop::Closed => break,
            }
        }
    }

    fn execute(&mut self, command: NetCommand, now_ms: u64) -> NetResponse {
        match command {
            NetCommand::Resolve { host } => match self.stack.resolve_start(&host, now_ms) {
                Ok(id) => NetResponse::ResolveStarted(id),
                Err(error) => NetResponse::Error(error),
            },
            NetCommand::ResolvePoll { id } => {
                NetResponse::ResolvePoll(self.stack.resolve_poll(id))
            }
            NetCommand::ResolveCancel { id } => {
                NetResponse::ResolveCancelled(self.stack.resolve_cancel(id))
            }
            NetCommand::ResolveCached { host } => {
                NetResponse::ResolveCached(self.stack.resolve_cached(&host, now_ms))
            }
            NetCommand::TcpConnect { remote_ip, port } => {
                match self.stack.tcp_connect_start(remote_ip, port, now_ms) {
                    Ok(handle) => NetResponse::TcpHandle(handle),
                    Err(error) => NetResponse::Error(error),
                }
            }
            NetCommand::TcpWrite { handle, data } => {
                NetResponse::TcpWrite(self.stack.tcp_write(handle, &data))
            }
            NetCommand::TcpRead { handle, max_bytes } => {
                let mut data = vec![0u8; max_bytes];
                let result = self.stack.tcp_read(handle, &mut data);
                if let TcpReadResult::Data(len) = result {
                    data.truncate(len);
                } else {
                    data.clear();
                }
                NetResponse::TcpRead { result, data }
            }
            NetCommand::TcpState { handle } => {
                NetResponse::TcpState(self.stack.tcp_state(handle))
            }
            NetCommand::TcpClose { handle } => NetResponse::Bool(self.stack.tcp_close(handle)),
            NetCommand::TcpAbort { handle } => NetResponse::Bool(self.stack.tcp_abort(handle)),
            NetCommand::TcpRelease { handle } => {
                NetResponse::Bool(self.stack.tcp_release(handle))
            }
            NetCommand::UdpBind { local_port } => match self.stack.udp_bind(local_port) {
                Ok(handle) => NetResponse::UdpHandle(handle),
                Err(error) => NetResponse::Error(error),
            },
            NetCommand::UdpSend {
                handle,
                dst_ip,
                dst_port,
                data,
            } => match self.stack.udp_send(handle, dst_ip, dst_port, &data) {
                Ok(()) => NetResponse::Unit,
                Err(error) => NetResponse::Error(error),
            },
            NetCommand::UdpRecv { handle, max_bytes } => {
                let mut data = vec![0u8; max_bytes];
                let result = self.stack.udp_recv(handle, &mut data);
                if let UdpRecvResult::Packet { len, .. } = result {
                    data.truncate(len);
                } else {
                    data.clear();
                }
                NetResponse::UdpRecv { result, data }
            }
            NetCommand::UdpClose { handle } => NetResponse::Bool(self.stack.udp_close(handle)),
            NetCommand::Snapshot => NetResponse::Snapshot(self.stack.status()),
            NetCommand::StatusText => NetResponse::StatusText(self.stack.format_status()),
        }
    }

    fn finish_shutdown(&mut self, now_ms: u64, report: &mut WorkerReport) {
        if !self.stack_shutdown {
            self.stack.shutdown(now_ms);
            self.stack_shutdown = true;
        }
        // Complete accepted commands with Closed while space remains, then
        // discard undeliverable completions and close the queue. This makes
        // shutdown terminate even if the client no longer drains completions.
        self.pending_completion = None;
        while let QueuePop::Item(envelope) = self.queues.commands.pop() {
            self.queues.forget_request(envelope.request_id);
            let completion = NetCompletion {
                request_id: envelope.request_id,
                completed_ms: now_ms,
                response: NetResponse::Closed,
            };
            if matches!(self.queues.completions.push(completion), QueuePush::Enqueued) {
                report.completions += 1;
                self.stats.completions = self.stats.completions.saturating_add(1);
            }
        }
        self.queues.requests.clear();
        self.queues.completions.close();
        self.queues.tx_completions.close();
        self.shutdown_done = true;
        report.shutdown = true;
        report.pending_completion = false;
    }

    /// One bounded worker turn: flush at most one deferred completion, execute
    /// at most `commands_per_step` commands, pump NetStack once, then consume
    /// at most `tx_completions_per_step` NIC completion records. Never sleeps.
    pub fn step(&mut self, now_ms: u64) -> WorkerReport {
        let mut report = WorkerReport {
            now_ms,
            ..WorkerReport::default()
        };
        self.stats.steps = self.stats.steps.saturating_add(1);
        if self.shutdown_done {
            report.shutdown = true;
            return report;
        }
        if self.queues.is_shutdown_requested() {
            self.finish_shutdown(now_ms, &mut report);
            return report;
        }

        let config = self.queues.config;
        self.flush_pending_completion(&mut report);
        for _ in 0..config.commands_per_step {
            if self.pending_completion.is_some() {
                break;
            }
            let envelope = match self.queues.commands.pop() {
                QueuePop::Item(envelope) => envelope,
                QueuePop::Empty | QueuePop::Closed => break,
            };
            report.commands += 1;
            self.stats.commands = self.stats.commands.saturating_add(1);
            let response = match self.queues.take_dispatch(envelope.request_id, now_ms) {
                DispatchDecision::Run => self.execute(envelope.command, now_ms),
                DispatchDecision::Cancelled => {
                    self.stats.cancelled = self.stats.cancelled.saturating_add(1);
                    NetResponse::Cancelled
                }
                DispatchDecision::TimedOut => {
                    self.stats.timed_out = self.stats.timed_out.saturating_add(1);
                    NetResponse::TimedOut
                }
            };
            let completion = NetCompletion {
                request_id: envelope.request_id,
                completed_ms: now_ms,
                response,
            };
            self.emit_completion(completion, &mut report);
        }

        report.poll = self.stack.poll(&mut self.link, now_ms);
        self.drain_tx_completions(config.tx_completions_per_step, &mut report);
        report.pending_completion = self.pending_completion.is_some();
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::NetConfig;
    use alloc::collections::VecDeque;

    struct MemoryLink {
        mac: MacAddr,
        up: bool,
        rx: VecDeque<Vec<u8>>,
        tx: Vec<Vec<u8>>,
        block_tx: bool,
    }

    impl MemoryLink {
        fn new(mac: MacAddr) -> Self {
            Self {
                mac,
                up: true,
                rx: VecDeque::new(),
                tx: Vec::new(),
                block_tx: false,
            }
        }
    }

    impl Link for MemoryLink {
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
            if self.block_tx {
                return Ok(TxResult::WouldBlock);
            }
            self.tx.push(frame.to_vec());
            Ok(TxResult::Sent)
        }
    }

    const GUEST: MacAddr = MacAddr([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    const GUEST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
    const HOST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);

    fn fixtures() -> (Arc<NetworkQueues>, MemoryLink, NicDriverWorker, NetWorker) {
        let queues = NetworkQueues::new(QueueConfig::default()).unwrap();
        let config = StackConfig::static_config(
            NetConfig::new(GUEST_IP, 24, Some(HOST_IP))
                .with_dns(Ipv4Addr::new(10, 0, 2, 3), None),
        );
        let stack = NetStack::with_seed(config, 0x1234_5678);
        let nic = NicDriverWorker::new(queues.clone());
        let net = NetWorker::new(queues.clone(), stack);
        (queues, MemoryLink::new(GUEST), nic, net)
    }

    #[test]
    fn command_timeouts_and_cancellation_complete_without_executing() {
        let (queues, _device, _nic, mut net) = fixtures();
        let client = queues.client();
        let expired = client
            .submit(NetCommand::Snapshot, Some(100))
            .unwrap();
        let queued = client
            .submit(NetCommand::TcpState { handle: TcpHandle(99) }, None)
            .unwrap();
        assert!(client.cancel(queued));
        assert!(!client.cancel(queued));
        net.step(100);
        let mut responses = Vec::new();
        while let QueuePop::Item(item) = client.pop_completion() {
            responses.push((item.request_id, item.response));
        }
        assert!(responses.contains(&(expired, NetResponse::TimedOut)));
        assert!(responses.contains(&(queued, NetResponse::Cancelled)));
        assert_eq!(net.stats().timed_out, 1);
        assert_eq!(net.stats().cancelled, 1);
    }

    #[test]
    fn bounded_queues_backpressure_and_nic_worker_preserve_frames() {
        let config = QueueConfig {
            tx_frames: 1,
            tx_bytes: 1518,
            ..QueueConfig::default()
        };
        let queues = NetworkQueues::new(config).unwrap();
        let mut device = MemoryLink::new(GUEST);
        let mut nic = NicDriverWorker::new(queues.clone());
        let mut link = ChannelLink::new(queues.clone());
        let frame = [0x5au8; 60];
        assert_eq!(link.send(&frame), Ok(TxResult::Sent));
        assert_eq!(link.send(&frame), Ok(TxResult::WouldBlock));
        device.block_tx = true;
        let report = nic.step(&mut device, 10);
        assert!(report.tx_blocked);
        assert!(nic.has_pending_tx());
        device.block_tx = false;
        let report = nic.step(&mut device, 20);
        assert_eq!(report.tx_sent, 1);
        assert_eq!(device.tx.len(), 1);
        assert_eq!(queues.queue_report().tx.high_water_frames, 1);

        queues.tx.push_frame(&frame).unwrap();
        queues.tx.push_frame(&frame).unwrap_err();
        let mut out = [0u8; 64];
        assert!(matches!(link.recv(&mut out), Ok(None)));
    }

    #[test]
    fn nic_to_net_rx_and_tx_completion_roundtrip() {
        let (queues, mut device, mut nic, mut net) = fixtures();
        queues.publish_nic(GUEST, true);
        let mut link = ChannelLink::new(queues.clone());
        assert!(link.link_up());
        assert_eq!(link.mac(), GUEST);
        assert!(queues.rx.push_frame(&[1u8; 64]).is_ok());
        let report = net.step(5);
        assert_eq!(report.poll.link, LinkState::Up);
        assert_eq!(queues.queue_report().rx.frames, 0);
        assert!(link.send(&[2u8; 60]).is_ok());
        let nic_report = nic.step(&mut device, 10);
        assert_eq!(nic_report.tx_sent, 1);
        let net_report = net.step(20);
        assert_eq!(net_report.tx_completions, 1);
        assert_eq!(net.stats().tx_completed, 1);
    }

    #[test]
    fn completion_backpressure_defers_commands_and_shutdown_finishes_without_draining() {
        let config = QueueConfig {
            completions: 1,
            commands_per_step: 1,
            ..QueueConfig::default()
        };
        let queues = NetworkQueues::new(config).unwrap();
        let client = queues.client();
        let stack = NetStack::new(StackConfig::dhcp());
        let mut net = NetWorker::new(queues.clone(), stack);
        let first = client.submit(NetCommand::StatusText, None).unwrap();
        let second = client.submit(NetCommand::StatusText, None).unwrap();
        let r1 = net.step(1);
        assert_eq!(r1.commands, 1);
        assert!(!r1.pending_completion);
        let r2 = net.step(2);
        assert_eq!(r2.commands, 1);
        assert!(r2.pending_completion, "second response waits for completion space");
        let r3 = net.step(3);
        assert_eq!(r3.commands, 0);
        let first_done = client.pop_completion();
        assert!(matches!(
            first_done,
            QueuePop::Item(NetCompletion { request_id, .. }) if request_id == first
        ));
        let r4 = net.step(4);
        assert!(!r4.pending_completion);
        let second_done = client.pop_completion();
        assert!(matches!(
            second_done,
            QueuePop::Item(NetCompletion { request_id, .. }) if request_id == second
        ));

        let pending = client.submit(NetCommand::Snapshot, None).unwrap();
        net.step(5);
        client.shutdown();
        let shutdown = net.step(6);
        assert!(shutdown.shutdown);
        assert!(net.is_shutdown());
        let queued = client.pop_completion();
        assert!(matches!(
            queued,
            QueuePop::Item(NetCompletion { request_id, .. }) if request_id == pending
        ));
        assert_eq!(client.pop_completion(), QueuePop::Closed);
        assert_eq!(client.submit(NetCommand::Snapshot, None), Err(NetError::Closed));
        let nic_shutdown = nic_shutdown_report(&queues);
        assert!(nic_shutdown);
    }

    fn nic_shutdown_report(queues: &Arc<NetworkQueues>) -> bool {
        let mut device = MemoryLink::new(GUEST);
        let mut nic = NicDriverWorker::new(queues.clone());
        nic.step(&mut device, 7).shutdown
    }
}
