// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Kernel adapter for the guest HTTP/HTTPS client, clock, entropy and
//! browser/download host driver.
//!
//! The protocol/TLS implementation lives in the `rustos-web-client` crate.
//! This module owns the RustOS seams: CMOS RTC -> Unix time, a ChaCha20 DRBG
//! seeded from hardware/timing entropy for rustls, a non-blocking transport
//! over `crate::net_stack`, incremental downloads into `crate::exchange`, and
//! the `rustos-browser` [`BrowserDriver`] bridge.

#![cfg_attr(not(target_os = "uefi"), allow(dead_code))]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
#[cfg(target_os = "uefi")]
use core::sync::atomic::Ordering;
#[cfg(target_os = "uefi")]
use core::sync::atomic::AtomicU64;

use rustos_console::serial_println;
use rustos_web_client::{
    choose_download_name, AbortReason, BodySink, CancelToken, ConnectState, Connection,
    DownloadInfo, HttpError, OwnedHttpExchange, PollOutcome, ReadStatus, RequestOptions,
    ResponseMeta, SinkError, Transport, TransportError, WebClient, WriteStatus,
};

// ---------------------------------------------------------------------------
// Deterministic clock helpers (CMOS decode + civil calendar)
// ---------------------------------------------------------------------------

/// Raw CMOS register values used by the RTC decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CmosRaw {
    pub second: u8,
    pub minute: u8,
    pub hour: u8,
    pub day: u8,
    pub month: u8,
    pub year: u8,
    pub century: u8,
    pub status_b: u8,
}

fn bcd(value: u8) -> Option<u8> {
    let lo = value & 0x0f;
    let hi = value >> 4;
    if lo > 9 || hi > 9 {
        None
    } else {
        Some(hi * 10 + lo)
    }
}

fn decode_number(value: u8, binary: bool) -> Option<u32> {
    if binary {
        Some(value as u32)
    } else {
        bcd(value).map(u32::from)
    }
}

pub(crate) fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub(crate) fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian UTC date.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || day == 0 || day > 31 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Decode one coherent CMOS snapshot into UTC Unix seconds.
pub(crate) fn decode_cmos_unix(raw: &CmosRaw) -> Option<u64> {
    let binary = raw.status_b & 0x04 != 0;
    let is_24h = raw.status_b & 0x02 != 0;
    let year2 = decode_number(raw.year, binary)?;
    let century = decode_number(raw.century, binary)?;
    if !(19..=21).contains(&century) || year2 > 99 {
        return None;
    }
    let year = century * 100 + year2;
    let month = decode_number(raw.month, binary)?;
    let day = decode_number(raw.day, binary)?;
    let mut hour = decode_number(raw.hour & 0x7f, binary)?;
    if !is_24h {
        let pm = raw.hour & 0x80 != 0;
        hour %= 12;
        if pm {
            hour += 12;
        }
    }
    let minute = decode_number(raw.minute, binary)?;
    let second = decode_number(raw.second, binary)?;
    if hour > 23
        || minute > 59
        || second > 59
        || month == 0
        || month > 12
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }
    let days = days_from_civil(year as i64, month, day)?;
    if days < 0 {
        return None;
    }
    Some(
        (days as u64)
            .checked_mul(86_400)?
            .checked_add(hour as u64 * 3_600 + minute as u64 * 60 + second as u64)?,
    )
}

#[cfg(target_os = "uefi")]
static LAST_VALID_UNIX: AtomicU64 = AtomicU64::new(0);

/// Read a coherent UTC wall clock from the CMOS RTC.
///
/// Returns `None` when the RTC has never produced a coherent in-range sample
/// (for example, an invalid or uninitialised date). TLS then refuses to start
/// instead of bypassing certificate time validation.
#[cfg(target_os = "uefi")]
pub fn unix_time_seconds() -> Option<u64> {
    use rustos_cpu::asm::{inb, outb, InterruptGuard};

    fn read(reg: u8) -> u8 {
        // SAFETY: ring 0, fixed CMOS address/data ports.
        unsafe {
            outb(0x70, reg);
            inb(0x71)
        }
    }

    let _guard = InterruptGuard::new();
    for _ in 0..8 {
        let status_a = read(0x0a);
        if status_a & 0x80 != 0 {
            continue;
        }
        let second = read(0x00);
        let minute = read(0x02);
        let hour = read(0x04);
        let day = read(0x07);
        let month = read(0x08);
        let year = read(0x09);
        let century = read(0x32);
        let status_b = read(0x0b);
        let second_after = read(0x00);
        let status_a_after = read(0x0a);
        if status_a_after & 0x80 != 0 || second != second_after {
            continue;
        }
        let raw = CmosRaw {
            second,
            minute,
            hour,
            day,
            month,
            year,
            century,
            status_b,
        };
        if let Some(seconds) = decode_cmos_unix(&raw) {
            LAST_VALID_UNIX.store(seconds, Ordering::Relaxed);
            return Some(seconds);
        }
    }
    // A single transient UIP/rollover race must not make HTTPS unusable for
    // the rest of the boot. Reuse only a time that was already read coherently
    // from this RTC; never invent a default timestamp.
    let cached = LAST_VALID_UNIX.load(Ordering::Relaxed);
    (cached != 0).then_some(cached)
}

#[cfg(not(target_os = "uefi"))]
pub fn unix_time_seconds() -> Option<u64> {
    None
}

/// Monotonic millisecond clock used by the HTTP deadlines.
#[cfg(target_os = "uefi")]
pub fn monotonic_ms() -> u64 {
    rustos_cpu::pit::ticks().saturating_mul(10)
}

#[cfg(not(target_os = "uefi"))]
pub fn monotonic_ms() -> u64 {
    0
}

// ---------------------------------------------------------------------------
// ChaCha20 DRBG + hardware/timing entropy for rustls/getrandom
// ---------------------------------------------------------------------------

fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(7);
}

pub(crate) struct ChaCha20Drbg {
    key: [u32; 8],
    counter: u32,
    block: [u8; 64],
    block_pos: usize,
    seeded: bool,
}

impl ChaCha20Drbg {
    pub(crate) const fn new() -> Self {
        Self {
            key: [0; 8],
            counter: 0,
            block: [0; 64],
            block_pos: 64,
            seeded: false,
        }
    }

    pub(crate) fn seed(&mut self, seed: [u8; 32]) {
        for (index, word) in self.key.iter_mut().enumerate() {
            let offset = index * 4;
            *word = u32::from_le_bytes([
                seed[offset],
                seed[offset + 1],
                seed[offset + 2],
                seed[offset + 3],
            ]);
        }
        self.counter = 0;
        self.block_pos = 64;
        self.block.fill(0);
        self.seeded = true;
    }

    pub(crate) fn is_seeded(&self) -> bool {
        self.seeded
    }

    fn refill(&mut self) {
        let constants = [0x6170_7865u32, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];
        let mut initial = [0u32; 16];
        initial[..4].copy_from_slice(&constants);
        initial[4..12].copy_from_slice(&self.key);
        initial[12] = self.counter;
        initial[13] = 0x5255_4f53; // "RUOS" domain-separation nonce words
        initial[14] = 0x5f44_5242;
        initial[15] = 0x4730_3031;
        self.counter = self.counter.wrapping_add(1);
        let mut working = initial;
        for _ in 0..10 {
            quarter_round(&mut working, 0, 4, 8, 12);
            quarter_round(&mut working, 1, 5, 9, 13);
            quarter_round(&mut working, 2, 6, 10, 14);
            quarter_round(&mut working, 3, 7, 11, 15);
            quarter_round(&mut working, 0, 5, 10, 15);
            quarter_round(&mut working, 1, 6, 11, 12);
            quarter_round(&mut working, 2, 7, 8, 13);
            quarter_round(&mut working, 3, 4, 9, 14);
        }
        for index in 0..16 {
            let value = working[index].wrapping_add(initial[index]);
            self.block[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        self.block_pos = 0;
    }

    pub(crate) fn fill(&mut self, out: &mut [u8]) -> bool {
        if !self.seeded {
            return false;
        }
        let mut offset = 0usize;
        while offset < out.len() {
            if self.block_pos >= self.block.len() {
                self.refill();
            }
            let take = (out.len() - offset).min(self.block.len() - self.block_pos);
            out[offset..offset + take]
                .copy_from_slice(&self.block[self.block_pos..self.block_pos + take]);
            self.block_pos += take;
            offset += take;
        }
        true
    }
}

struct KernelRng(ChaCha20Drbg);

struct RngCell(core::cell::UnsafeCell<KernelRng>);

// SAFETY: access is serialised by disabling interrupts on this single-core
// kernel for the short duration of each fill.
unsafe impl Sync for RngCell {}

static KERNEL_RNG: RngCell = RngCell(core::cell::UnsafeCell::new(KernelRng(ChaCha20Drbg::new())));
static ENTROPY_SOURCE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

fn mix64(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(target_os = "uefi")]
fn rdrand64() -> Option<u64> {
    let mut value: u64;
    let ok: u8;
    // SAFETY: executed only after CPUID advertises RDRAND.
    unsafe {
        core::arch::asm!(
            "rdrand {value}",
            "setc {ok}",
            value = out(reg) value,
            ok = lateout(reg_byte) ok,
            options(nomem, nostack)
        );
    }
    (ok != 0).then_some(value)
}

#[cfg(target_os = "uefi")]
fn rdseed64() -> Option<u64> {
    let mut value: u64;
    let ok: u8;
    // SAFETY: executed only after CPUID advertises RDSEED.
    unsafe {
        core::arch::asm!(
            "rdseed {value}",
            "setc {ok}",
            value = out(reg) value,
            ok = lateout(reg_byte) ok,
            options(nomem, nostack)
        );
    }
    (ok != 0).then_some(value)
}

#[cfg(target_os = "uefi")]
fn collect_seed() -> [u8; 32] {
    use core::arch::x86_64::{__cpuid, __cpuid_count, _rdtsc};

    let cpuid1 = __cpuid(1);
    let cpuid7 = __cpuid_count(7, 0);
    let has_rdrand = cpuid1.ecx & (1 << 30) != 0;
    let has_rdseed = cpuid7.ebx & (1 << 18) != 0;

    let tsc = unsafe { _rdtsc() };
    let mut state = tsc
        ^ ((cpuid1.eax as u64) << 32)
        ^ (cpuid1.edx as u64).rotate_left(17)
        ^ rustos_cpu::pit::ticks().rotate_left(29)
        ^ unix_time_seconds().unwrap_or(0).rotate_left(7);
    let stack_probe = &state as *const u64 as u64;
    state ^= stack_probe.rotate_left(11);

    let mut hardware_bytes = 0usize;
    let mut remaining_hw = 32usize;
    if has_rdseed {
        let mut packed = [0u8; 32];
        for slot in packed.chunks_mut(8) {
            let mut got = None;
            for _ in 0..64 {
                if let Some(value) = rdseed64() {
                    got = Some(value);
                    break;
                }
            }
            if let Some(value) = got {
                slot.copy_from_slice(&value.to_le_bytes());
                hardware_bytes += slot.len();
                remaining_hw = remaining_hw.saturating_sub(slot.len());
            } else {
                break;
            }
        }
        if remaining_hw == 0 {
            ENTROPY_SOURCE.store(2, Ordering::Relaxed);
            return packed;
        }
        for &byte in &packed[..hardware_bytes] {
            state = state.rotate_left(9) ^ (byte as u64);
        }
    }
    if has_rdrand {
        let mut packed = [0u8; 32];
        let mut filled = 0usize;
        while filled < packed.len() {
            let mut got = None;
            for _ in 0..32 {
                if let Some(value) = rdrand64() {
                    got = Some(value);
                    break;
                }
            }
            let Some(value) = got else { break };
            let bytes = value.to_le_bytes();
            let take = (packed.len() - filled).min(8);
            packed[filled..filled + take].copy_from_slice(&bytes[..take]);
            filled += take;
        }
        if filled == packed.len() {
            ENTROPY_SOURCE.store(1, Ordering::Relaxed);
            return packed;
        }
        for &byte in &packed[..filled] {
            state = state.rotate_left(9) ^ (byte as u64);
        }
    }

    ENTROPY_SOURCE.store(0, Ordering::Relaxed);
    // No hardware RNG: mix multiple serialized timing samples, PIT ticks and
    // the CMOS timestamp. Intermediate `cpuid` calls serialize the pipeline so
    // TSC deltas capture host/VM scheduling jitter.
    for index in 0..64u64 {
        let before = unsafe { _rdtsc() };
        let _ = __cpuid(0);
        let after = unsafe { _rdtsc() };
        let sample = after.wrapping_sub(before) ^ after.rotate_left((index % 31) as u32);
        state = state.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ sample ^ index;
        let _ = mix64(&mut state);
    }
    let mut out = [0u8; 32];
    for (index, chunk) in out.chunks_mut(8).enumerate() {
        state ^= (index as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
        let value = mix64(&mut state);
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    out
}

#[cfg(target_os = "uefi")]
pub(crate) fn kernel_rng_fill(dest: &mut [u8]) -> bool {
    use rustos_cpu::asm::InterruptGuard;

    let _guard = InterruptGuard::new();
    // SAFETY: interrupts are disabled and this is the only accessor on the
    // single-core kernel.
    let rng = unsafe { &mut *KERNEL_RNG.0.get() };
    if !rng.0.is_seeded() {
        rng.0.seed(collect_seed());
    }
    rng.0.fill(dest)
}

#[cfg(not(target_os = "uefi"))]
pub(crate) fn kernel_rng_fill(_dest: &mut [u8]) -> bool {
    false
}

/// `getrandom 0.4` custom backend symbol for UEFI builds.
///
/// rustls-rustcrypto (TLS handshake randomness, ECDHE keys) and rustls's
/// SecureRandom call this through `getrandom`; it never falls back to fixed
/// bytes. On failure it returns an error and the handshake aborts.
#[cfg(target_os = "uefi")]
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), rustos_web_client::__getrandom::Error> {
    if dest.is_null() && len != 0 {
        return Err(rustos_web_client::__getrandom::Error::new_custom(1));
    }
    if len == 0 {
        return Ok(());
    }
    // SAFETY: getrandom's custom-backend contract guarantees `dest` is valid
    // for `len` bytes (possibly uninitialized); we fully initialize it below.
    let buffer = unsafe {
        core::ptr::write_bytes(dest, 0, len);
        core::slice::from_raw_parts_mut(dest, len)
    };
    if kernel_rng_fill(buffer) {
        Ok(())
    } else {
        Err(rustos_web_client::__getrandom::Error::new_custom(2))
    }
}

/// Log entropy/clock readiness at boot.
#[cfg(target_os = "uefi")]
pub fn init() {
    let mut probe = [0u8; 16];
    let rng_ok = kernel_rng_fill(&mut probe);
    let nonzero = probe.iter().any(|&byte| byte != 0);
    let unix = unix_time_seconds();
    let source = match ENTROPY_SOURCE.load(Ordering::Relaxed) {
        2 => "rdseed",
        1 => "rdrand",
        _ => "tsc-jitter+rtc",
    };
    serial_println!(
        "[web] init rng={} source={} clock_unix={} tls=rustls+webpki",
        if rng_ok && nonzero { "ok" } else { "error" },
        source,
        unix.map(|value| format!("{value}"))
            .unwrap_or_else(|| "unavailable".to_string())
    );
}

#[cfg(not(target_os = "uefi"))]
pub fn init() {}

// ---------------------------------------------------------------------------
// NetworkApi + non-blocking transport over rustos-net-stack
// ---------------------------------------------------------------------------

#[cfg(feature = "gui")]
pub trait NetApi {
    fn resolve_start(&mut self, host: &str, now_ms: u64) -> Result<rustos_net_stack::ResolveId, rustos_net_stack::NetError>;
    fn resolve_poll(&self, id: rustos_net_stack::ResolveId) -> rustos_net_stack::ResolvePoll;
    fn resolve_cancel(&mut self, id: rustos_net_stack::ResolveId) -> bool;
    fn tcp_connect_start(
        &mut self,
        ip: rustos_net_stack::Ipv4Addr,
        port: u16,
        now_ms: u64,
    ) -> Result<rustos_net_stack::TcpHandle, rustos_net_stack::NetError>;
    fn tcp_write(
        &mut self,
        handle: rustos_net_stack::TcpHandle,
        data: &[u8],
    ) -> rustos_net_stack::TcpWriteResult;
    fn tcp_read(
        &mut self,
        handle: rustos_net_stack::TcpHandle,
        out: &mut [u8],
    ) -> rustos_net_stack::TcpReadResult;
    fn tcp_state(
        &self,
        handle: rustos_net_stack::TcpHandle,
    ) -> Option<rustos_net_stack::TcpState>;
    fn tcp_close(&mut self, handle: rustos_net_stack::TcpHandle) -> bool;
    fn tcp_abort(&mut self, handle: rustos_net_stack::TcpHandle) -> bool;
    fn tcp_release(&mut self, handle: rustos_net_stack::TcpHandle) -> bool;
}

#[cfg(feature = "gui")]
impl NetApi for rustos_net_stack::NetStack {
    fn resolve_start(
        &mut self,
        host: &str,
        now_ms: u64,
    ) -> Result<rustos_net_stack::ResolveId, rustos_net_stack::NetError> {
        self.resolve_start(host, now_ms)
    }

    fn resolve_poll(&self, id: rustos_net_stack::ResolveId) -> rustos_net_stack::ResolvePoll {
        self.resolve_poll(id)
    }

    fn resolve_cancel(&mut self, id: rustos_net_stack::ResolveId) -> bool {
        self.resolve_cancel(id)
    }

    fn tcp_connect_start(
        &mut self,
        ip: rustos_net_stack::Ipv4Addr,
        port: u16,
        now_ms: u64,
    ) -> Result<rustos_net_stack::TcpHandle, rustos_net_stack::NetError> {
        self.tcp_connect_start(ip, port, now_ms)
    }

    fn tcp_write(
        &mut self,
        handle: rustos_net_stack::TcpHandle,
        data: &[u8],
    ) -> rustos_net_stack::TcpWriteResult {
        self.tcp_write(handle, data)
    }

    fn tcp_read(
        &mut self,
        handle: rustos_net_stack::TcpHandle,
        out: &mut [u8],
    ) -> rustos_net_stack::TcpReadResult {
        self.tcp_read(handle, out)
    }

    fn tcp_state(
        &self,
        handle: rustos_net_stack::TcpHandle,
    ) -> Option<rustos_net_stack::TcpState> {
        self.tcp_state(handle)
    }

    fn tcp_close(&mut self, handle: rustos_net_stack::TcpHandle) -> bool {
        self.tcp_close(handle)
    }

    fn tcp_abort(&mut self, handle: rustos_net_stack::TcpHandle) -> bool {
        self.tcp_abort(handle)
    }

    fn tcp_release(&mut self, handle: rustos_net_stack::TcpHandle) -> bool {
        self.tcp_release(handle)
    }
}

#[cfg(feature = "gui")]
fn map_net_error(error: rustos_net_stack::NetError) -> TransportError {
    use rustos_net_stack::NetError;
    match error {
        NetError::Dns(reason) => TransportError::Dns(reason.as_str().into()),
        NetError::NoLink | NetError::NoInterface | NetError::NetworkDown | NetError::NoRoute => {
            TransportError::NoRoute
        }
        NetError::QueueFull => TransportError::Io("network queue full".into()),
        NetError::UnknownHandle | NetError::Closed => TransportError::Closed,
        NetError::Link => TransportError::Io("link device error".into()),
        other => TransportError::Io(format!("{other}")),
    }
}

#[cfg(feature = "gui")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetPhase {
    Resolving,
    Connecting,
    Established,
    Closed,
    Failed,
}

#[cfg(feature = "gui")]
pub struct NetTransport<A: NetApi + Clone> {
    api: A,
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> NetTransport<A> {
    pub fn new(api: A) -> Self {
        Self { api }
    }
}

#[cfg(feature = "gui")]
pub struct NetConnection<A: NetApi + Clone> {
    api: A,
    port: u16,
    resolve_id: Option<rustos_net_stack::ResolveId>,
    handle: Option<rustos_net_stack::TcpHandle>,
    phase: NetPhase,
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> NetConnection<A> {
    fn release_handle(&mut self, abort: bool) {
        if let Some(handle) = self.handle.take() {
            if abort {
                self.api.tcp_abort(handle);
            } else {
                self.api.tcp_close(handle);
            }
            let _ = self.api.tcp_release(handle);
        }
        if let Some(id) = self.resolve_id.take() {
            self.api.resolve_cancel(id);
        }
    }
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> Transport for NetTransport<A> {
    type Connection = NetConnection<A>;

    fn open(
        &mut self,
        host: &str,
        port: u16,
        now_ms: u64,
    ) -> Result<Self::Connection, TransportError> {
        let resolve_id = self
            .api
            .resolve_start(host, now_ms)
            .map_err(map_net_error)?;
        Ok(NetConnection {
            api: self.api.clone(),
            port,
            resolve_id: Some(resolve_id),
            handle: None,
            phase: NetPhase::Resolving,
        })
    }
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> Connection for NetConnection<A> {
    fn poll_connect(&mut self, now_ms: u64) -> Result<ConnectState, TransportError> {
        use rustos_net_stack::{ResolvePoll, TcpState};
        loop {
            match self.phase {
                NetPhase::Resolving => {
                    let id = self.resolve_id.ok_or(TransportError::Closed)?;
                    match self.api.resolve_poll(id) {
                        ResolvePoll::Pending => return Ok(ConnectState::Pending),
                        ResolvePoll::Ready(ip) => {
                            self.resolve_id = None;
                            let handle = self
                                .api
                                .tcp_connect_start(ip, self.port, now_ms)
                                .map_err(map_net_error)?;
                            self.handle = Some(handle);
                            self.phase = NetPhase::Connecting;
                        }
                        ResolvePoll::Failed(error) => {
                            self.phase = NetPhase::Failed;
                            return Err(TransportError::Dns(error.as_str().into()));
                        }
                        ResolvePoll::Unknown => {
                            self.phase = NetPhase::Failed;
                            return Err(TransportError::Dns("DNS query disappeared".into()));
                        }
                    }
                }
                NetPhase::Connecting => {
                    let handle = self.handle.ok_or(TransportError::Closed)?;
                    match self.api.tcp_state(handle) {
                        Some(TcpState::Connecting) => return Ok(ConnectState::Pending),
                        Some(TcpState::Established | TcpState::CloseWait) => {
                            self.phase = NetPhase::Established;
                            return Ok(ConnectState::Connected);
                        }
                        Some(TcpState::Refused) => {
                            self.phase = NetPhase::Failed;
                            return Err(TransportError::Refused);
                        }
                        Some(TcpState::Reset) => {
                            self.phase = NetPhase::Failed;
                            return Err(TransportError::Reset);
                        }
                        Some(TcpState::TimedOut) => {
                            self.phase = NetPhase::Failed;
                            return Err(TransportError::Timeout);
                        }
                        Some(TcpState::Closed)
                        | Some(TcpState::FinWait1)
                        | Some(TcpState::FinWait2)
                        | Some(TcpState::Closing)
                        | Some(TcpState::LastAck)
                        | Some(TcpState::TimeWait)
                        | None => {
                            self.phase = NetPhase::Failed;
                            return Err(TransportError::Closed);
                        }
                    }
                }
                NetPhase::Established => return Ok(ConnectState::Connected),
                NetPhase::Closed | NetPhase::Failed => return Err(TransportError::Closed),
            }
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<ReadStatus, TransportError> {
        use rustos_net_stack::TcpReadResult;
        let handle = self.handle.ok_or(TransportError::Closed)?;
        match self.api.tcp_read(handle, buf) {
            TcpReadResult::Data(count) => Ok(ReadStatus::Data(count)),
            TcpReadResult::WouldBlock => Ok(ReadStatus::WouldBlock),
            TcpReadResult::Eof | TcpReadResult::Closed => Ok(ReadStatus::Eof),
            TcpReadResult::Reset => Err(TransportError::Reset),
        }
    }

    fn write(&mut self, buf: &[u8]) -> Result<WriteStatus, TransportError> {
        use rustos_net_stack::TcpWriteResult;
        let handle = self.handle.ok_or(TransportError::Closed)?;
        match self.api.tcp_write(handle, buf) {
            TcpWriteResult::Written(count) => Ok(WriteStatus::Written(count)),
            TcpWriteResult::WouldBlock => Ok(WriteStatus::WouldBlock),
            TcpWriteResult::Closed => Err(TransportError::Closed),
            TcpWriteResult::Reset => Err(TransportError::Reset),
        }
    }

    fn close(&mut self) {
        if self.phase == NetPhase::Closed {
            return;
        }
        self.phase = NetPhase::Closed;
        self.release_handle(false);
    }

    fn abort(&mut self) {
        if self.phase == NetPhase::Closed {
            return;
        }
        self.phase = NetPhase::Closed;
        self.release_handle(true);
    }
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> Drop for NetConnection<A> {
    fn drop(&mut self) {
        if self.phase != NetPhase::Closed {
            self.phase = NetPhase::Closed;
            self.release_handle(true);
        }
    }
}

// ---------------------------------------------------------------------------
// Downloads backend (exchange service on UEFI, fake in host tests)
// ---------------------------------------------------------------------------

#[cfg(feature = "gui")]
pub trait DownloadBackend {
    fn begin_download(&mut self, suggested_name: &str) -> Result<u16, SinkError>;
    fn write_download(&mut self, id: u16, chunk: &[u8]) -> Result<(), SinkError>;
    fn finish_download(&mut self, id: u16) -> Result<DownloadInfo, SinkError>;
    fn abort_download(&mut self, id: u16);
}

#[cfg(feature = "gui")]
pub type SharedDownloads = Rc<RefCell<dyn DownloadBackend>>;

#[cfg(feature = "gui")]
pub fn shared_downloads<B: DownloadBackend + 'static>(backend: B) -> SharedDownloads {
    Rc::new(RefCell::new(backend))
}

#[cfg(feature = "gui")]
#[derive(Clone, Debug, PartialEq, Eq)]
enum DownloadSinkStatus {
    Active,
    Finished(DownloadInfo),
    HttpStatus {
        status: u16,
        final_url: String,
        content_type: String,
        content_length: Option<u64>,
    },
    Aborted,
    Failed(String),
}

#[cfg(feature = "gui")]
struct TrackedDownloadSink {
    backend: SharedDownloads,
    preferred_name: Option<String>,
    staging_id: Option<u16>,
    bytes: u64,
    result: Rc<RefCell<DownloadSinkStatus>>,
}

#[cfg(feature = "gui")]
impl TrackedDownloadSink {
    fn new(
        backend: SharedDownloads,
        preferred_name: Option<String>,
        result: Rc<RefCell<DownloadSinkStatus>>,
    ) -> Self {
        Self {
            backend,
            preferred_name,
            staging_id: None,
            bytes: 0,
            result,
        }
    }

    fn backend_mut<T>(
        backend: &SharedDownloads,
        f: impl FnOnce(&mut dyn DownloadBackend) -> Result<T, SinkError>,
    ) -> Result<T, SinkError> {
        let mut borrow = backend
            .try_borrow_mut()
            .map_err(|_| SinkError::Storage("exchange service busy".into()))?;
        f(&mut *borrow)
    }
}

#[cfg(feature = "gui")]
impl BodySink for TrackedDownloadSink {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError> {
        if self.staging_id.is_some() {
            return Err(SinkError::Rejected("download begin twice".into()));
        }
        if !(200..300).contains(&meta.status) {
            *self.result.borrow_mut() = DownloadSinkStatus::HttpStatus {
                status: meta.status,
                final_url: meta.url.as_string(),
                content_type: meta.content_type.clone().unwrap_or_default(),
                content_length: meta.content_length,
            };
            return Err(SinkError::Rejected(format!("HTTP status {}", meta.status)));
        }
        let name = choose_download_name(
            self.preferred_name.as_deref(),
            meta.header("content-disposition"),
            &meta.url,
        );
        match Self::backend_mut(&self.backend, |backend| backend.begin_download(&name)) {
            Ok(id) => {
                self.staging_id = Some(id);
                self.bytes = 0;
                Ok(())
            }
            Err(error) => {
                *self.result.borrow_mut() = DownloadSinkStatus::Failed(error.to_string());
                Err(error)
            }
        }
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        let id = self
            .staging_id
            .ok_or_else(|| SinkError::Rejected("download write before begin".into()))?;
        match Self::backend_mut(&self.backend, |backend| backend.write_download(id, chunk)) {
            Ok(()) => {
                self.bytes = self.bytes.saturating_add(chunk.len() as u64);
                Ok(())
            }
            Err(error) => {
                *self.result.borrow_mut() = DownloadSinkStatus::Failed(error.to_string());
                Err(error)
            }
        }
    }

    fn finish(&mut self, total: u64) -> Result<(), SinkError> {
        let id = self
            .staging_id
            .take()
            .ok_or_else(|| SinkError::Rejected("download finish before begin".into()))?;
        match Self::backend_mut(&self.backend, |backend| backend.finish_download(id)) {
            Ok(mut info) => {
                info.bytes = total;
                self.bytes = total;
                *self.result.borrow_mut() = DownloadSinkStatus::Finished(info);
                Ok(())
            }
            Err(error) => {
                let _ = Self::backend_mut(&self.backend, |backend| {
                    backend.abort_download(id);
                    Ok(())
                });
                *self.result.borrow_mut() = DownloadSinkStatus::Failed(error.to_string());
                Err(error)
            }
        }
    }

    fn abort(&mut self, _reason: AbortReason) {
        if let Some(id) = self.staging_id.take() {
            let _ = Self::backend_mut(&self.backend, |backend| {
                backend.abort_download(id);
                Ok(())
            });
        }
        let mut state = self.result.borrow_mut();
        if matches!(*state, DownloadSinkStatus::Active) {
            *state = DownloadSinkStatus::Aborted;
        }
    }
}

#[cfg(all(target_os = "uefi", feature = "gui"))]
pub struct ExchangeDownloads {
    service: Rc<RefCell<crate::exchange::ExchangeService>>,
}

#[cfg(all(target_os = "uefi", feature = "gui"))]
impl ExchangeDownloads {
    pub fn new(service: Rc<RefCell<crate::exchange::ExchangeService>>) -> Self {
        Self { service }
    }
}

#[cfg(all(target_os = "uefi", feature = "gui"))]
impl DownloadBackend for ExchangeDownloads {
    fn begin_download(&mut self, suggested_name: &str) -> Result<u16, SinkError> {
        let mut service = self
            .service
            .try_borrow_mut()
            .map_err(|_| SinkError::Storage("exchange service busy".into()))?;
        service
            .download_begin(suggested_name)
            .map_err(|error| SinkError::Storage(format!("{error}")))
    }

    fn write_download(&mut self, id: u16, chunk: &[u8]) -> Result<(), SinkError> {
        let mut service = self
            .service
            .try_borrow_mut()
            .map_err(|_| SinkError::Storage("exchange service busy".into()))?;
        service
            .download_write(id, chunk)
            .map_err(|error| SinkError::Storage(format!("{error}")))
    }

    fn finish_download(&mut self, id: u16) -> Result<DownloadInfo, SinkError> {
        let mut service = self
            .service
            .try_borrow_mut()
            .map_err(|_| SinkError::Storage("exchange service busy".into()))?;
        service
            .download_finish(id)
            .map_err(|error| SinkError::Storage(format!("{error}")))?;
        let entry = service
            .entry(id)
            .ok_or_else(|| SinkError::Storage("published download disappeared".into()))?;
        let name = entry.name.to_string();
        let path = format!("Downloads/{name}");
        let bytes = entry.size as u64;
        Ok(DownloadInfo {
            name,
            path: Some(path),
            bytes,
        })
    }

    fn abort_download(&mut self, id: u16) {
        if let Ok(mut service) = self.service.try_borrow_mut() {
            service.download_abort(id);
        }
    }
}

#[cfg(all(target_os = "uefi", feature = "gui"))]
pub fn kernel_downloads(
    service: Rc<RefCell<crate::exchange::ExchangeService>>,
) -> SharedDownloads {
    shared_downloads(ExchangeDownloads::new(service))
}

// ---------------------------------------------------------------------------
// BrowserDriver host bridge
// ---------------------------------------------------------------------------

#[cfg(feature = "gui")]
const PAGE_SINK_LIMIT: usize = 256 * 1024;

#[cfg(feature = "gui")]
#[derive(Clone, Debug)]
struct PageHeaders {
    status: u16,
    final_url: String,
    content_type: String,
    content_length: Option<u64>,
}

#[cfg(feature = "gui")]
struct PageState {
    headers: Option<PageHeaders>,
    chunks: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    finished: bool,
    aborted: bool,
    begin_seen: bool,
}

#[cfg(feature = "gui")]
impl PageState {
    fn new() -> Self {
        Self {
            headers: None,
            chunks: VecDeque::new(),
            queued_bytes: 0,
            finished: false,
            aborted: false,
            begin_seen: false,
        }
    }
}

#[cfg(feature = "gui")]
struct PageSink {
    state: Rc<RefCell<PageState>>,
}

#[cfg(feature = "gui")]
impl PageSink {
    fn new(state: Rc<RefCell<PageState>>) -> Self {
        Self { state }
    }
}

#[cfg(feature = "gui")]
impl BodySink for PageSink {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError> {
        let mut state = self.state.borrow_mut();
        if state.begin_seen {
            return Err(SinkError::Rejected("page begin twice".into()));
        }
        state.begin_seen = true;
        state.headers = Some(PageHeaders {
            status: meta.status,
            final_url: meta.url.as_string(),
            content_type: meta.content_type.clone().unwrap_or_default(),
            content_length: meta.content_length,
        });
        Ok(())
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        let mut state = self.state.borrow_mut();
        if !state.begin_seen || state.aborted {
            return Err(SinkError::Rejected("page write before begin".into()));
        }
        let new_total = state
            .queued_bytes
            .checked_add(chunk.len())
            .ok_or(SinkError::TooLarge)?;
        if new_total > PAGE_SINK_LIMIT {
            return Err(SinkError::TooLarge);
        }
        state.queued_bytes = new_total;
        state.chunks.push_back(chunk.to_vec());
        Ok(())
    }

    fn finish(&mut self, _total: u64) -> Result<(), SinkError> {
        let mut state = self.state.borrow_mut();
        if !state.begin_seen {
            return Err(SinkError::Rejected("page finish before begin".into()));
        }
        state.finished = true;
        Ok(())
    }

    fn abort(&mut self, _reason: AbortReason) {
        let mut state = self.state.borrow_mut();
        state.aborted = true;
        state.queued_bytes = 0;
        state.chunks.clear();
    }
}

#[cfg(feature = "gui")]
enum TransferKind {
    Navigation {
        id: u32,
        page: Rc<RefCell<PageState>>,
    },
    Download {
        id: u32,
        result: Rc<RefCell<DownloadSinkStatus>>,
        last_reported: u64,
    },
}

#[cfg(feature = "gui")]
struct Transfer<A: NetApi + Clone> {
    exchange: Option<OwnedHttpExchange<NetTransport<A>>>,
    token: CancelToken,
    kind: TransferKind,
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> Transfer<A> {
    fn id(&self) -> u32 {
        match &self.kind {
            TransferKind::Navigation { id, .. } | TransferKind::Download { id, .. } => *id,
        }
    }
}

#[cfg(feature = "gui")]
fn map_browser_error(error: &HttpError) -> (rustos_gui::browser::BrowserErrorKind, String) {
    use rustos_gui::browser::BrowserErrorKind;
    use rustos_web_client::TransportError;
    let kind = match error {
        HttpError::InvalidUrl(_) => BrowserErrorKind::InvalidUrl,
        HttpError::UnsupportedUrl(_) => BrowserErrorKind::UnsupportedScheme,
        HttpError::ClockUnavailable
        | HttpError::EntropyUnavailable
        | HttpError::Tls(_)
        | HttpError::Certificate(_)
        | HttpError::InsecureRedirect(_) => BrowserErrorKind::Tls,
        HttpError::Transport(TransportError::Dns(_)) => BrowserErrorKind::Dns,
        HttpError::Transport(TransportError::Refused)
        | HttpError::Transport(TransportError::NoRoute) => BrowserErrorKind::Connect,
        HttpError::Transport(_) => BrowserErrorKind::Network,
        HttpError::ConnectTimeout | HttpError::Timeout => BrowserErrorKind::Timeout,
        HttpError::Cancelled => BrowserErrorKind::Cancelled,
        HttpError::BodyTooLarge { .. } | HttpError::HeaderTooLarge => {
            BrowserErrorKind::TooLarge
        }
        HttpError::Sink(SinkError::TooLarge) => BrowserErrorKind::TooLarge,
        HttpError::Sink(_) => BrowserErrorKind::Storage,
        _ => BrowserErrorKind::Other,
    };
    (kind, format!("{error}"))
}

#[cfg(feature = "gui")]
fn map_driver_begin_error(error: &HttpError) -> rustos_gui::browser::DriverError {
    use rustos_gui::browser::BrowserErrorKind;
    match error {
        HttpError::InvalidUrl(_) => BrowserErrorKind::InvalidUrl,
        HttpError::UnsupportedUrl(_) => BrowserErrorKind::UnsupportedScheme,
        HttpError::ClockUnavailable
        | HttpError::EntropyUnavailable
        | HttpError::Tls(_)
        | HttpError::Certificate(_)
        | HttpError::InsecureRedirect(_) => BrowserErrorKind::Tls,
        HttpError::BodyTooLarge { .. } | HttpError::HeaderTooLarge => {
            BrowserErrorKind::TooLarge
        }
        HttpError::Transport(rustos_web_client::TransportError::Dns(_)) => {
            BrowserErrorKind::Dns
        }
        HttpError::Transport(_) => BrowserErrorKind::Connect,
        _ => BrowserErrorKind::Other,
    }
}

/// Generic browser driver: browser state machine <-> web-client <-> Downloads.
#[cfg(feature = "gui")]
pub struct BrowserDriverCore<A: NetApi + Clone> {
    client: Option<WebClient>,
    network: A,
    downloads: SharedDownloads,
    transfers: Vec<Transfer<A>>,
    now_fn: fn() -> u64,
    wall_fn: fn() -> Option<u64>,
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> BrowserDriverCore<A> {
    pub fn new(
        network: A,
        downloads: SharedDownloads,
        limits: rustos_web_client::Limits,
        now_fn: fn() -> u64,
        wall_fn: fn() -> Option<u64>,
    ) -> Result<Self, HttpError> {
        Ok(Self {
            client: Some(WebClient::new(limits)?),
            network,
            downloads,
            transfers: Vec::new(),
            now_fn,
            wall_fn,
        })
    }
}

#[cfg(feature = "gui")]
impl<A: NetApi + Clone> rustos_gui::browser::BrowserDriver for BrowserDriverCore<A> {
    fn begin(
        &mut self,
        request: &rustos_gui::browser::FetchCommand,
    ) -> Result<(), rustos_gui::browser::DriverError> {
        use rustos_gui::browser::{BrowserErrorKind, FetchKind};
        if self.transfers.iter().any(|transfer| transfer.id() == request.id) {
            return Err(BrowserErrorKind::Other);
        }
        let Some(client) = self.client.as_ref() else {
            return Err(BrowserErrorKind::Other);
        };
        let cancel = CancelToken::new();
        let url = request.url.as_str();
        let wall_time = (self.wall_fn)();
        let options = RequestOptions {
            cancel: Some(cancel.clone()),
            preferred_filename: if request.kind == FetchKind::Download {
                Some(request.suggested_name.as_str().to_string())
            } else {
                None
            },
            ..RequestOptions::default()
        };
        match request.kind {
            FetchKind::Navigate => {
                let page = Rc::new(RefCell::new(PageState::new()));
                let sink: Box<dyn BodySink> = Box::new(PageSink::new(page.clone()));
                let exchange = client
                    .start_get_owned::<NetTransport<A>>(url, options, wall_time, sink)
                    .map_err(|error| map_driver_begin_error(&error))?;
                self.transfers.push(Transfer {
                    exchange: Some(exchange),
                    token: cancel,
                    kind: TransferKind::Navigation {
                        id: request.id,
                        page,
                    },
                });
            }
            FetchKind::Download => {
                let result = Rc::new(RefCell::new(DownloadSinkStatus::Active));
                let sink = TrackedDownloadSink::new(
                    self.downloads.clone(),
                    Some(request.suggested_name.as_str().to_string()),
                    result.clone(),
                );
                let boxed: Box<dyn BodySink> = Box::new(sink);
                let exchange = client
                    .start_get_owned::<NetTransport<A>>(url, options, wall_time, boxed)
                    .map_err(|error| map_driver_begin_error(&error))?;
                self.transfers.push(Transfer {
                    exchange: Some(exchange),
                    token: cancel,
                    kind: TransferKind::Download {
                        id: request.id,
                        result,
                        last_reported: 0,
                    },
                });
            }
        }
        serial_println!(
            "[browser] fetch begin id={} kind={} url={}",
            request.id,
            if request.kind == FetchKind::Navigate { "nav" } else { "download" },
            request.url.as_str()
        );
        Ok(())
    }

    fn cancel(&mut self, id: u32) {
        for transfer in &mut self.transfers {
            if transfer.id() == id {
                transfer.token.cancel();
                serial_println!("[browser] cancel id={}", id);
            }
        }
    }

    fn poll(&mut self, sink: &mut dyn rustos_gui::browser::DriverSink) -> bool {
        let mut changed = false;
        let now = (self.now_fn)();
        let mut index = 0usize;
        while index < self.transfers.len() {
            let mut remove = false;
            let mut transport = NetTransport::new(self.network.clone());
            let poll_result = {
                let transfer = &mut self.transfers[index];
                match transfer.exchange.as_mut() {
                    Some(exchange) => exchange.poll(&mut transport, now),
                    None => Err(HttpError::Internal("missing exchange".into())),
                }
            };
            let transfer = &mut self.transfers[index];
            let exchange_meta = transfer
                .exchange
                .as_ref()
                .and_then(|exchange| exchange.meta().cloned());
            let (
                exchange_status,
                exchange_bytes,
                exchange_content_len,
                exchange_redirects,
            ) = transfer
                .exchange
                .as_ref()
                .map(|exchange| {
                    let progress = exchange.progress();
                    (
                        exchange.status(),
                        progress.bytes_received,
                        progress.content_length,
                        progress.redirects,
                    )
                })
                .unwrap_or((None, 0, None, 0));
            let _ = (exchange_redirects, exchange_status);

            match &mut transfer.kind {
                TransferKind::Navigation { id, page } => {
                    let (headers, chunks, finished, aborted) = {
                        let mut state = page.borrow_mut();
                        let headers = state.headers.take();
                        let mut chunks: VecDeque<Vec<u8>> = VecDeque::new();
                        core::mem::swap(&mut chunks, &mut state.chunks);
                        state.queued_bytes = 0;
                        let finished = state.finished;
                        let aborted = state.aborted;
                        (headers, chunks, finished, aborted)
                    };
                    let mut status_failed = false;
                    if let Some(headers) = headers {
                        sink.on_headers(
                            *id,
                            headers.status,
                            &headers.final_url,
                            &headers.content_type,
                            headers.content_length,
                        );
                        changed = true;
                        serial_println!(
                            "[browser] headers id={} status={} url={} bytes={:?}",
                            *id,
                            headers.status,
                            headers.final_url,
                            headers.content_length
                        );
                        if headers.status >= 400 || (300..400).contains(&headers.status) {
                            status_failed = true;
                            remove = true;
                        }
                    }
                    if !remove {
                        let had_chunks = !chunks.is_empty();
                        for chunk in chunks {
                            sink.on_chunk(*id, &chunk);
                        }
                        if had_chunks {
                            changed = true;
                        }
                    }
                    match &poll_result {
                        Ok(PollOutcome::Done) => {
                            if !remove {
                                sink.on_finished(*id);
                                if let Some(meta) = &exchange_meta {
                                    serial_println!(
                                        "[browser] loaded id={} status={} url={} bytes={}",
                                        *id,
                                        meta.status,
                                        meta.url.as_string(),
                                        meta.bytes
                                    );
                                }
                                changed = true;
                            }
                            remove = true;
                        }
                        Ok(PollOutcome::Pending) => {
                            if finished && !remove && !aborted {
                                sink.on_finished(*id);
                                changed = true;
                                remove = true;
                            }
                        }
                        Err(error) => {
                            if !status_failed && !remove {
                                let (kind, detail) = map_browser_error(error);
                                sink.on_failed(*id, kind, &detail);
                                serial_println!(
                                    "[browser] error id={} kind={:?} detail={}",
                                    *id,
                                    kind,
                                    detail
                                );
                                changed = true;
                            }
                            remove = true;
                        }
                    }
                }
                TransferKind::Download {
                    id,
                    result,
                    last_reported,
                } => {
                    let state = result.borrow().clone();
                    let progress = match &state {
                        DownloadSinkStatus::Finished(info) => Some((info.bytes, Some(info.bytes))),
                        _ => Some((exchange_bytes, exchange_content_len)),
                    };
                    if let Some((received, total)) = progress {
                        if received != *last_reported || matches!(state, DownloadSinkStatus::Finished(_)) {
                            *last_reported = received;
                            sink.on_download_progress(*id, received, total);
                            changed = true;
                        }
                    }
                    match state {
                        DownloadSinkStatus::Finished(info) => {
                            let path = info
                                .path
                                .clone()
                                .unwrap_or_else(|| format!("Downloads/{}", info.name));
                            sink.on_download_finished(*id, &info.name, &path, info.bytes);
                            serial_println!(
                                "[browser] download saved id={} path={} bytes={}",
                                *id,
                                path,
                                info.bytes
                            );
                            changed = true;
                            remove = true;
                        }
                        DownloadSinkStatus::HttpStatus {
                            status,
                            final_url,
                            content_type,
                            content_length,
                        } => {
                            sink.on_headers(
                                *id,
                                status,
                                &final_url,
                                &content_type,
                                content_length,
                            );
                            let detail = format!("HTTP status {status}");
                            sink.on_failed(
                                *id,
                                rustos_gui::browser::BrowserErrorKind::HttpStatus(status),
                                &detail,
                            );
                            serial_println!(
                                "[browser] download http_error id={} status={}",
                                *id,
                                status
                            );
                            changed = true;
                            remove = true;
                        }
                        DownloadSinkStatus::Failed(detail) => {
                            if let Err(error) = &poll_result {
                                let (kind, mapped) = map_browser_error(error);
                                sink.on_failed(*id, kind, &mapped);
                                serial_println!(
                                    "[browser] download error id={} detail={}",
                                    *id,
                                    mapped
                                );
                            } else {
                                sink.on_failed(
                                    *id,
                                    rustos_gui::browser::BrowserErrorKind::Storage,
                                    &detail,
                                );
                            }
                            changed = true;
                            remove = true;
                        }
                        DownloadSinkStatus::Aborted => {
                            if let Err(error) = &poll_result {
                                let (kind, detail) = map_browser_error(error);
                                sink.on_failed(*id, kind, &detail);
                                serial_println!(
                                    "[browser] download failed id={} detail={}",
                                    *id,
                                    detail
                                );
                                changed = true;
                            }
                            remove = true;
                        }
                        DownloadSinkStatus::Active => match &poll_result {
                            Ok(PollOutcome::Done) => {
                                sink.on_failed(
                                    *id,
                                    rustos_gui::browser::BrowserErrorKind::Storage,
                                    "download finished without storage result",
                                );
                                changed = true;
                                remove = true;
                            }
                            Ok(PollOutcome::Pending) => {}
                            Err(error) => {
                                let (kind, detail) = map_browser_error(error);
                                sink.on_failed(*id, kind, &detail);
                                serial_println!(
                                    "[browser] download error id={} kind={:?} detail={}",
                                    *id,
                                    kind,
                                    detail
                                );
                                changed = true;
                                remove = true;
                            }
                        },
                    }
                }
            }
            if remove {
                self.transfers.remove(index);
            } else {
                index += 1;
            }
        }
        changed
    }
}

// ---------------------------------------------------------------------------
// UEFI kernel network backend + concrete driver factory
// ---------------------------------------------------------------------------

#[cfg(all(target_os = "uefi", feature = "gui"))]
#[derive(Clone, Copy, Default)]
pub struct KernelNetworkApi;

#[cfg(all(target_os = "uefi", feature = "gui"))]
impl NetApi for KernelNetworkApi {
    fn resolve_start(
        &mut self,
        host: &str,
        _now_ms: u64,
    ) -> Result<rustos_net_stack::ResolveId, rustos_net_stack::NetError> {
        crate::net_stack::dns_resolve_start(host)
    }

    fn resolve_poll(&self, id: rustos_net_stack::ResolveId) -> rustos_net_stack::ResolvePoll {
        crate::net_stack::dns_resolve_poll(id)
    }

    fn resolve_cancel(&mut self, id: rustos_net_stack::ResolveId) -> bool {
        crate::net_stack::dns_resolve_cancel(id)
    }

    fn tcp_connect_start(
        &mut self,
        ip: rustos_net_stack::Ipv4Addr,
        port: u16,
        _now_ms: u64,
    ) -> Result<rustos_net_stack::TcpHandle, rustos_net_stack::NetError> {
        crate::net_stack::tcp_connect_start(ip, port)
    }

    fn tcp_write(
        &mut self,
        handle: rustos_net_stack::TcpHandle,
        data: &[u8],
    ) -> rustos_net_stack::TcpWriteResult {
        crate::net_stack::tcp_write(handle, data)
    }

    fn tcp_read(
        &mut self,
        handle: rustos_net_stack::TcpHandle,
        out: &mut [u8],
    ) -> rustos_net_stack::TcpReadResult {
        crate::net_stack::tcp_read(handle, out)
    }

    fn tcp_state(
        &self,
        handle: rustos_net_stack::TcpHandle,
    ) -> Option<rustos_net_stack::TcpState> {
        crate::net_stack::tcp_state(handle)
    }

    fn tcp_close(&mut self, handle: rustos_net_stack::TcpHandle) -> bool {
        crate::net_stack::tcp_close(handle)
    }

    fn tcp_abort(&mut self, handle: rustos_net_stack::TcpHandle) -> bool {
        crate::net_stack::tcp_abort(handle)
    }

    fn tcp_release(&mut self, handle: rustos_net_stack::TcpHandle) -> bool {
        crate::net_stack::tcp_release(handle)
    }
}

#[cfg(all(target_os = "uefi", feature = "gui"))]
pub type KernelBrowserDriver = BrowserDriverCore<KernelNetworkApi>;

#[cfg(all(target_os = "uefi", feature = "gui"))]
pub fn kernel_browser_driver(downloads: SharedDownloads) -> Result<KernelBrowserDriver, HttpError> {
    BrowserDriverCore::new(
        KernelNetworkApi,
        downloads,
        rustos_web_client::Limits::default(),
        monotonic_ms,
        unix_time_seconds,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_epoch_and_cmos_decoding() {
        assert_eq!(days_from_civil(1970, 1, 1), Some(0));
        assert_eq!(days_from_civil(2026, 1, 1), Some(20_454));
        assert_eq!(days_from_civil(2024, 2, 29), Some(19_782));
    }

    #[test]
    fn decodes_bcd_24h_cmos_2026_and_12h_binary() {
        let raw = CmosRaw {
            second: 0x56,
            minute: 0x34,
            hour: 0x12,
            day: 0x01,
            month: 0x01,
            year: 0x26,
            century: 0x20,
            status_b: 0x02,
        };
        assert_eq!(decode_cmos_unix(&raw), Some(1_767_225_600 + 12 * 3600 + 34 * 60 + 56));
        let binary = CmosRaw {
            second: 5,
            minute: 6,
            hour: 0x80 | 7,
            day: 1,
            month: 1,
            year: 26,
            century: 20,
            status_b: 0x04,
        };
        assert_eq!(
            decode_cmos_unix(&binary),
            Some(1_767_225_600 + 19 * 3600 + 6 * 60 + 5)
        );
        let invalid = CmosRaw {
            month: 0x13,
            ..raw
        };
        assert_eq!(decode_cmos_unix(&invalid), None);
    }

    #[test]
    fn chacha_drbg_streams_deterministically_after_seed() {
        let mut a = ChaCha20Drbg::new();
        let mut unseeded = [0u8; 8];
        assert!(!a.fill(&mut unseeded));
        let mut seed = [0u8; 32];
        for (index, byte) in seed.iter_mut().enumerate() {
            *byte = index as u8;
        }
        a.seed(seed);
        let mut out1 = [0u8; 96];
        let mut out2 = [0u8; 96];
        assert!(a.fill(&mut out1));
        assert!(a.fill(&mut out2));
        assert_ne!(out1, out2);
        let mut b = ChaCha20Drbg::new();
        b.seed(seed);
        let mut out3 = [0u8; 96];
        assert!(b.fill(&mut out3));
        assert_eq!(out1, out3);
        assert!(out1.iter().any(|&byte| byte != 0));
    }
}
