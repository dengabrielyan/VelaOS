// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS userspace-independent IPv4 network stack.
//!
//! The crate is `no_std` outside tests and depends only on `alloc` plus the
//! `Link` trait supplied by the NIC owner. All operations are poll-driven:
//! no method sleeps, spins on hardware or waits for a peer.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod arp;
mod dhcp;
mod dns;
mod ether;
mod link;
mod queue;
mod stack;
mod tcp;
mod types;
mod udp;
mod util;
mod worker;

pub use arp::{ArpOp, ArpView};
pub use dhcp::{DhcpLease, DhcpState};
pub use link::{Link, TxResult};
pub use queue::{
    BoundedQueue, BoundedQueueStats, FramePop, FramePushError, FrameQueue, FrameQueueStats,
    PushError, QueuePop, QueuePush,
};
pub use stack::{
    DnsQueryState, DnsView, LinkState, NetStack, NetStatus, PollReport, ResolveId,
    ResolvePoll, RouteInfo,
};
pub use tcp::{
    TcpHandle, TcpReadResult, TcpState, TcpView, TcpWriteResult,
};
pub use types::{
    DnsError, IpMode, Ipv4Addr, MacAddr, NetConfig, NetError, NetStats, StackConfig,
};
pub use udp::{UdpHandle, UdpRecvResult};
pub use worker::{
    ChannelLink, CommandEnvelope, EventSignal, MAX_ETHERNET_FRAME_LEN, NetCommand,
    NetCompletion, NetResponse, NetWorker, NetworkClient, NetworkQueues, NicDriverWorker,
    NicStepReport, QueueConfig, QueueConfigError, QueueReport, RequestId, TxCompletion,
    TxCompletionStatus, WorkerReport, WorkerStats,
};
