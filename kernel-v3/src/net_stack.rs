// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Kernel-owned polling network service.
//!
//! This module bridges three single-threaded kernel domains:
//! * `rustos-net-device` raw e1000 Ethernet frames ([`KernelLink`]),
//! * `rustos-net-stack` ARP/IPv4/DHCP/DNS/UDP/TCP ([`NetStack`]),
//! * shell/UI/web-client callers that only observe and enqueue operations.
//!
//! All public calls must come from the GUI/service thread. `poll` never
//! sleeps or waits for a peer; it drains a bounded number of RX frames and
//! advances timers. The first allocation initialises the locked static arena
//! used by Rust `alloc` consumers in the kernel binary (net stack, web-client
//! and TLS); the legacy `kernel_v3::heap::Heap` stays untouched for PE loading.

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use rustos_console::serial_println;
use rustos_cpu::smp::sync::SpinLock;
use rustos_kernel_v3::heap::Heap;
use rustos_net_device::{Error as NicError, LinkState as DeviceLinkState};
use rustos_net_stack::{
    Ipv4Addr, Link, LinkState, MacAddr, NetConfig, NetError, NetStack, NetStatus, PollReport,
    ResolveId, ResolvePoll, StackConfig, TcpHandle, TcpReadResult, TcpState, TcpWriteResult,
    TxResult, UdpHandle, UdpRecvResult,
};

const RUST_HEAP_BYTES: usize = 8 * 1024 * 1024;
const DNS_TRACK_MAX: usize = 8;

#[repr(C, align(16))]
struct Arena([u8; RUST_HEAP_BYTES]);

static mut ALLOC_ARENA: Arena = Arena([0; RUST_HEAP_BYTES]);
static mut RUST_HEAP: Option<Heap<'static>> = None;
static ALLOC_LOCK: AtomicBool = AtomicBool::new(false);
static ALLOC_READY: AtomicBool = AtomicBool::new(false);

struct KernelAllocator;

#[global_allocator]
static GLOBAL_ALLOCATOR: KernelAllocator = KernelAllocator;

fn alloc_lock() {
    while ALLOC_LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}

fn alloc_unlock() {
    ALLOC_LOCK.store(false, Ordering::Release);
}

/// SAFETY: caller holds `ALLOC_LOCK`.
unsafe fn allocator_init_locked() {
    if ALLOC_READY.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: single allocator init under ALLOC_LOCK; the arena is static,
    // 16-byte aligned and lives for the remainder of the kernel.
    let region = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(ALLOC_ARENA.0) as *mut u8,
            RUST_HEAP_BYTES,
        )
    };
    let heap = Heap::new(region).expect("kernel alloc arena");
    // SAFETY: exclusive access while holding ALLOC_LOCK.
    unsafe {
        core::ptr::write(core::ptr::addr_of_mut!(RUST_HEAP), Some(heap));
    }
    ALLOC_READY.store(true, Ordering::Release);
}

/// SAFETY: caller holds `ALLOC_LOCK` and has initialised the heap.
unsafe fn heap_alloc(size: usize, align: usize) -> *mut u8 {
    // SAFETY: `RUST_HEAP` is initialised and access is serialised by the lock.
    let heap = unsafe { &mut *core::ptr::addr_of_mut!(RUST_HEAP) };
    heap.as_mut()
        .and_then(|heap| heap.alloc(size.max(1), align))
        .unwrap_or(core::ptr::null_mut())
}

/// SAFETY: caller holds `ALLOC_LOCK` and `ptr` came from `heap_alloc`.
unsafe fn heap_free(ptr: *mut u8) {
    // SAFETY: `RUST_HEAP` is initialised and access is serialised by the lock.
    let heap = unsafe { &mut *core::ptr::addr_of_mut!(RUST_HEAP) };
    if let Some(heap) = heap.as_mut() {
        let _ = heap.free(ptr);
    }
}

unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        alloc_lock();
        // SAFETY: ALLOC_LOCK serialises initialisation and arena access.
        unsafe { allocator_init_locked() };
        let size = layout.size();
        let align = layout.align().max(1);
        let ptr = if align <= 16 {
            // SAFETY: allocator lock held, heap initialised.
            unsafe { heap_alloc(size, align) }
        } else {
            // Over-aligned request: reserve room for a base pointer just before
            // the aligned payload and remember the original heap pointer.
            let extra = match align.checked_add(16).and_then(|pad| size.checked_add(pad)) {
                Some(total) => total,
                None => {
                    alloc_unlock();
                    return core::ptr::null_mut();
                }
            };
            // SAFETY: allocator lock held, heap initialised.
            let base = unsafe { heap_alloc(extra, 16) };
            if base.is_null() {
                core::ptr::null_mut()
            } else {
                let aligned = (base as usize + 16 + align - 1) & !(align - 1);
                // SAFETY: `extra` includes 16 bytes of headroom before the
                // aligned payload and align >= 32 keeps aligned-8 8-byte aligned.
                unsafe {
                    core::ptr::write((aligned - 8) as *mut usize, base as usize);
                }
                aligned as *mut u8
            }
        };
        alloc_unlock();
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.is_null() {
            return;
        }
        alloc_lock();
        // SAFETY: ALLOC_LOCK serialises initialisation and arena access.
        unsafe { allocator_init_locked() };
        let base = if layout.align() <= 16 {
            ptr
        } else {
            // SAFETY: over-aligned allocations stored their base pointer at
            // `ptr - 8` in `alloc`.
            unsafe { core::ptr::read((ptr as usize - 8) as *const usize) as *mut u8 }
        };
        // SAFETY: `base` came from `heap_alloc`; allocator lock held.
        unsafe { heap_free(base) };
        alloc_unlock();
    }
}

struct KernelLink;

impl Link for KernelLink {
    fn mac(&self) -> MacAddr {
        MacAddr(crate::net_device::mac().unwrap_or([0; 6]))
    }

    fn link_up(&self) -> bool {
        crate::net_device::is_available()
            && crate::net_device::link() == DeviceLinkState::Up
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<Option<usize>, NetError> {
        crate::net_device::receive(out).map_err(|error| match error {
            NicError::NoDevice => NetError::NoInterface,
            NicError::LinkDown => NetError::NoLink,
            NicError::BufferTooSmall => NetError::BufferTooSmall,
            _ => NetError::Link,
        })
    }

    fn send(&mut self, frame: &[u8]) -> Result<TxResult, NetError> {
        if !crate::net_device::is_available() {
            return Err(NetError::NoInterface);
        }
        if crate::net_device::link() != DeviceLinkState::Up {
            return Err(NetError::NoLink);
        }
        match crate::net_device::transmit(frame) {
            Ok(()) => Ok(TxResult::Sent),
            // The e1000 driver has one synchronous DMA slot. A busy/timeout
            // result means completion was not observed; keep the frame queued
            // and retry on the next bounded poll instead of blocking the GUI.
            Err(NicError::TxTimeout) => Ok(TxResult::WouldBlock),
            Err(NicError::LinkDown) => Err(NetError::NoLink),
            Err(NicError::NoDevice) => Err(NetError::NoInterface),
            Err(NicError::InvalidFrame) => Err(NetError::InvalidPacket),
            Err(_) => Err(NetError::Link),
        }
    }
}

#[derive(Clone)]
struct TrackedDns {
    id: ResolveId,
    host: String,
}

#[derive(Clone, Copy)]
struct TrackedTcp {
    handle: TcpHandle,
    remote: Ipv4Addr,
    port: u16,
    last: TcpState,
}

struct NetService {
    stack: NetStack,
    last_link: LinkState,
    last_dhcp: rustos_net_stack::DhcpState,
    last_obtained_ms: u64,
    last_config: Option<NetConfig>,
    dns_tracked: Vec<TrackedDns>,
    tcp_tracked: Vec<TrackedTcp>,
}

static SERVICE: SpinLock<Option<NetService>> = SpinLock::new(None);
static POLL_INFLIGHT: AtomicBool = AtomicBool::new(false);
static POLL_AP_JOBS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    rustos_cpu::pit::ticks().saturating_mul(10)
}

fn seed_from_clock() -> u32 {
    // SAFETY: RDTSC is unprivileged on x86_64. Mix it with the PIT tick so
    // early-boot calls still differ across VM starts.
    let tsc = unsafe { core::arch::x86_64::_rdtsc() };
    let mixed = (tsc as u32)
        .rotate_left(13)
        ^ ((tsc >> 32) as u32).rotate_right(7)
        ^ (rustos_cpu::pit::ticks() as u32).wrapping_mul(0x9e37_79b9);
    if mixed == 0 {
        0x6d2b_79f5
    } else {
        mixed
    }
}

fn log_link(state: LinkState, mac: MacAddr) {
    match state {
        LinkState::Up => serial_println!("[net] link up mac={}", mac),
        LinkState::Down => serial_println!("[net] link down"),
        LinkState::NoInterface => serial_println!("[net] no-interface"),
    }
}

fn log_config(config: Option<NetConfig>) {
    match config {
        Some(config) => {
            let mut dns0 = String::from("none");
            let mut dns1 = String::from("none");
            if let Some(ip) = config.dns[0] {
                dns0 = alloc::format!("{}", ip);
            }
            if let Some(ip) = config.dns[1] {
                dns1 = alloc::format!("{}", ip);
            }
            let gateway = match config.gateway {
                Some(ip) => alloc::format!("{}", ip),
                None => String::from("none"),
            };
            serial_println!(
                "[net] ipv4 ip={} prefix={} mask={} gateway={} dns0={} dns1={}",
                config.ip,
                config.prefix_len,
                config.netmask(),
                gateway,
                dns0,
                dns1
            );
        }
        None => serial_println!("[net] ipv4 none"),
    }
}

fn log_dhcp_state(service: &NetService, state: rustos_net_stack::DhcpState) {
    use rustos_net_stack::DhcpState;
    match state {
        DhcpState::Init if service.last_dhcp == DhcpState::Bound => {
            serial_println!("[net] dhcp lost");
        }
        DhcpState::Selecting => serial_println!("[net] dhcp discover"),
        DhcpState::Requesting => serial_println!("[net] dhcp request"),
        DhcpState::Bound => {
            if let Some(lease) = service.stack.dhcp_lease() {
                let gw = lease
                    .gateway
                    .map(|ip| alloc::format!("{}", ip))
                    .unwrap_or_else(|| String::from("none"));
                let dns0 = lease.dns[0]
                    .map(|ip| alloc::format!("{}", ip))
                    .unwrap_or_else(|| String::from("none"));
                let dns1 = lease.dns[1]
                    .map(|ip| alloc::format!("{}", ip))
                    .unwrap_or_else(|| String::from("none"));
                if service.last_obtained_ms != 0 && service.last_obtained_ms != lease.obtained_ms {
                    serial_println!(
                        "[net] dhcp renewed ip={} lease_ms={} expires_at_ms={}",
                        lease.ip,
                        lease.lease_ms,
                        lease.expires_at_ms
                    );
                } else {
                    serial_println!(
                        "[net] dhcp bound ip={} mask={} gateway={} dns0={} dns1={} lease_ms={} renew_at_ms={} rebind_at_ms={} expires_at_ms={}",
                        lease.ip,
                        lease.netmask,
                        gw,
                        dns0,
                        dns1,
                        lease.lease_ms,
                        lease.renew_at_ms,
                        lease.rebind_at_ms,
                        lease.expires_at_ms
                    );
                }
            }
        }
        DhcpState::Renewing => serial_println!("[net] dhcp renew"),
        DhcpState::Rebinding => serial_println!("[net] dhcp rebind"),
        DhcpState::Init | DhcpState::Disabled => {}
    }
}

/// Initialise the allocator and network service once. Safe to call with no
/// NIC: the stack observes `NoInterface` and every operation fails honestly.
pub fn init() {
    alloc_lock();
    // SAFETY: lock serialises allocator initialisation.
    unsafe { allocator_init_locked() };
    alloc_unlock();

    let mut slot = SERVICE.lock();
    if slot.is_none() {
        let config = StackConfig::dhcp().with_hostname("rustos");
        let stack = NetStack::with_seed(config, seed_from_clock());
        *slot = Some(NetService {
            stack,
            last_link: LinkState::Down,
            last_dhcp: rustos_net_stack::DhcpState::Init,
            last_obtained_ms: 0,
            last_config: None,
            dns_tracked: Vec::new(),
            tcp_tracked: Vec::new(),
        });
    }
    drop(slot);
    serial_println!(
        "[net] stack init mode=dhcp nic={} mac={}",
        if crate::net_device::is_available() {
            "yes"
        } else {
            "no"
        },
        crate::net_device::mac()
            .map(|octets| MacAddr(octets).to_string())
            .unwrap_or_else(|| String::from("00:00:00:00:00:00"))
    );
}

fn with_service<R>(f: impl FnOnce(&mut NetService) -> R) -> R {
    if SERVICE.lock().is_none() {
        init();
    }
    let mut slot = SERVICE.lock();
    let service = slot.as_mut().expect("network service initialised");
    f(service)
}

fn ap_poll_job(_arg: usize) {
    let _ = poll();
    POLL_AP_JOBS.fetch_add(1, Ordering::Relaxed);
    POLL_INFLIGHT.store(false, Ordering::Release);
}

/// Queue one bounded network poll on an online AP.
///
/// Returns `true` when the poll is running (or already queued) on an AP, so
/// the GUI/BSP caller must not poll synchronously as well. Returns `false`
/// when no AP worker is available or the shared work queue is full, in which
/// case the caller keeps the single-core fallback.
pub fn schedule_poll_on_ap() -> bool {
    if !rustos_kernel_v3::smp::ap_workers_available() {
        return false;
    }
    if POLL_INFLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return true;
    }
    let item = rustos_cpu::smp::WorkItem::new(ap_poll_job, 0);
    if rustos_kernel_v3::smp::submit_work(item) {
        true
    } else {
        POLL_INFLIGHT.store(false, Ordering::Release);
        false
    }
}

/// Number of network poll steps completed on AP workers.
pub fn ap_poll_jobs_done() -> u64 {
    POLL_AP_JOBS.load(Ordering::Relaxed)
}

/// Poll the e1000 and advance all network timers. Must be called every GUI
/// iteration (usually at the top of the compositor loop). Never sleeps.
pub fn poll() -> PollReport {
    let now = now_ms();
    with_service(|service| {
        let report = service.stack.poll(&mut KernelLink, now);

        let link = service.stack.link_state();
        if link != service.last_link {
            log_link(link, service.stack.mac());
            service.last_link = link;
        }
        let config = service.stack.ipv4_config();
        if config != service.last_config {
            log_config(config);
            service.last_config = config;
        }
        let dhcp = service.stack.dhcp_state();
        let obtained = service
            .stack
            .dhcp_lease()
            .map(|lease| lease.obtained_ms)
            .unwrap_or(0);
        if dhcp != service.last_dhcp || obtained != service.last_obtained_ms {
            log_dhcp_state(service, dhcp);
            service.last_dhcp = dhcp;
            service.last_obtained_ms = obtained;
        }

        let mut index = 0usize;
        while index < service.dns_tracked.len() {
            let id = service.dns_tracked[index].id;
            match service.stack.resolve_poll(id) {
                ResolvePoll::Pending => index += 1,
                ResolvePoll::Ready(ip) => {
                    let item = service.dns_tracked.remove(index);
                    serial_println!(
                        "[dns] resolved id={} host={} ip={}",
                        item.id.0,
                        item.host,
                        ip
                    );
                }
                ResolvePoll::Failed(error) => {
                    let item = service.dns_tracked.remove(index);
                    serial_println!(
                        "[dns] failed id={} host={} error={}",
                        item.id.0,
                        item.host,
                        error.as_str()
                    );
                }
                ResolvePoll::Unknown => {
                    service.dns_tracked.remove(index);
                }
            }
        }

        let mut index = 0usize;
        while index < service.tcp_tracked.len() {
            let handle = service.tcp_tracked[index].handle;
            match service.stack.tcp_state(handle) {
                Some(state) if state != service.tcp_tracked[index].last => {
                    let remote = service.tcp_tracked[index].remote;
                    let port = service.tcp_tracked[index].port;
                    service.tcp_tracked[index].last = state;
                    serial_println!(
                        "[net] tcp state handle={} state={} peer={}:{}",
                        handle.0,
                        state.as_str(),
                        remote,
                        port
                    );
                    if state == TcpState::Established {
                        serial_println!(
                            "[net] tcp connected handle={} peer={}:{}",
                            handle.0,
                            remote,
                            port
                        );
                    }
                    if state.is_terminal() {
                        if matches!(
                            state,
                            TcpState::Reset | TcpState::Refused | TcpState::TimedOut
                        ) {
                            serial_println!(
                                "[net] tcp error handle={} state={} peer={}:{}",
                                handle.0,
                                state.as_str(),
                                remote,
                                port
                            );
                        } else {
                            serial_println!("[net] tcp closed handle={}", handle.0);
                        }
                        service.tcp_tracked.remove(index);
                        continue;
                    }
                    index += 1;
                }
                Some(_) => index += 1,
                None => {
                    service.tcp_tracked.remove(index);
                }
            }
        }
        report
    })
}

/// Run `f` against the shared stack. Intended for the kernel web-client
/// adapter and host providers; do not call `poll` from inside `f` (the GUI
/// loop already pumps it).
pub fn with_stack<R>(f: impl FnOnce(&mut NetStack) -> R) -> R {
    with_stack_at(|stack, _| f(stack))
}

/// Like [`with_stack`], also passing the current monotonic millisecond clock.
pub fn with_stack_at<R>(f: impl FnOnce(&mut NetStack, u64) -> R) -> R {
    let now = now_ms();
    with_service(|service| f(&mut service.stack, now))
}

pub fn snapshot() -> NetStatus {
    with_stack(|stack| stack.status())
}

pub fn status_text() -> String {
    with_stack(|stack| stack.format_status())
}

pub fn log_status() {
    let text = status_text();
    for line in text.lines() {
        serial_println!("{}", line);
    }
}

pub fn driver_available() -> bool {
    crate::net_device::is_available()
}

pub fn link_state() -> LinkState {
    with_stack(|stack| stack.link_state())
}

pub fn dns_resolve_start(host: &str) -> Result<ResolveId, NetError> {
    let now = now_ms();
    with_service(|service| {
        let id = service.stack.resolve_start(host, now)?;
        serial_println!("[dns] query id={} host={}", id.0, host);
        if service.dns_tracked.len() >= DNS_TRACK_MAX {
            service.dns_tracked.remove(0);
        }
        service.dns_tracked.push(TrackedDns {
            id,
            host: String::from(host),
        });
        Ok(id)
    })
}

pub fn dns_resolve_poll(id: ResolveId) -> ResolvePoll {
    with_stack(|stack| stack.resolve_poll(id))
}

pub fn dns_resolve_cancel(id: ResolveId) -> bool {
    with_service(|service| {
        service.dns_tracked.retain(|item| item.id != id);
        service.stack.resolve_cancel(id)
    })
}

pub fn dns_resolve_cached(host: &str) -> Option<Ipv4Addr> {
    let now = now_ms();
    with_stack(|stack| stack.resolve_cached(host, now))
}

pub fn tcp_connect_start(remote: Ipv4Addr, port: u16) -> Result<TcpHandle, NetError> {
    let now = now_ms();
    with_service(|service| {
        let handle = service.stack.tcp_connect_start(remote, port, now)?;
        serial_println!(
            "[net] tcp connect handle={} peer={}:{}",
            handle.0,
            remote,
            port
        );
        service.tcp_tracked.retain(|item| item.handle != handle);
        service.tcp_tracked.push(TrackedTcp {
            handle,
            remote,
            port,
            last: TcpState::Connecting,
        });
        Ok(handle)
    })
}

pub fn tcp_write(handle: TcpHandle, data: &[u8]) -> TcpWriteResult {
    with_stack(|stack| stack.tcp_write(handle, data))
}

pub fn tcp_read(handle: TcpHandle, out: &mut [u8]) -> TcpReadResult {
    with_stack(|stack| stack.tcp_read(handle, out))
}

pub fn tcp_state(handle: TcpHandle) -> Option<TcpState> {
    with_stack(|stack| stack.tcp_state(handle))
}

pub fn tcp_close(handle: TcpHandle) -> bool {
    with_stack(|stack| stack.tcp_close(handle))
}

pub fn tcp_abort(handle: TcpHandle) -> bool {
    with_stack(|stack| stack.tcp_abort(handle))
}

pub fn tcp_release(handle: TcpHandle) -> bool {
    with_service(|service| {
        let released = service.stack.tcp_release(handle);
        if released {
            service.tcp_tracked.retain(|item| item.handle != handle);
        }
        released
    })
}

pub fn udp_bind(port: u16) -> Result<UdpHandle, NetError> {
    with_stack(|stack| stack.udp_bind(port))
}

pub fn udp_send(
    handle: UdpHandle,
    dst_ip: Ipv4Addr,
    dst_port: u16,
    payload: &[u8],
) -> Result<(), NetError> {
    with_stack(|stack| stack.udp_send(handle, dst_ip, dst_port, payload))
}

pub fn udp_recv(handle: UdpHandle, out: &mut [u8]) -> UdpRecvResult {
    with_stack(|stack| stack.udp_recv(handle, out))
}

pub fn udp_close(handle: UdpHandle) -> bool {
    with_stack(|stack| stack.udp_close(handle))
}
