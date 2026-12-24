// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS `no_std` modern-PCI virtio-blk driver for the dedicated data disk.
//!
//! Discovery recognises only modern (`0x1042`) virtio block functions, enables
//! bus mastering, brings up polling queue 0, and validates three properties
//! before exposing a [`DataDisk`]:
//!
//! 1. capacity is exactly 8 MiB (`16384` 512-byte sectors);
//! 2. bytes `0..8` of LBA 0 are exactly `b"RUSTHOME"`;
//! 3. `VIRTIO_F_VERSION_1` was offered and `VIRTIO_BLK_F_FLUSH` was
//!    negotiated (FLUSH is optional only for a read-only device advertising
//!    `VIRTIO_BLK_F_RO`).
//!
//! `probe` performs no block write at all.  A constructed [`DataDisk`] accepts
//! only LBA `1..16384` for [`DataDisk::write`]; LBA 0 stays read-only forever.
//! The single DMA bounce sector is copied from/to caller memory, so callers do
//! not need physically contiguous buffers.
//!
//! [`probe_tagged`] applies the same discovery to other dedicated modern
//! virtio-blk images (`RUSTXFER`, `RUSHARE1`). Its [`RawDisk`] also keeps LBA 0
//! write-protected and rejects all writes with [`Error::ReadOnly`] when the
//! device advertises `VIRTIO_BLK_F_RO`. PCI claims are acquired before any
//! device reset so probes cannot race on a shared device.

#![no_std]

mod error;
mod pci;

pub use error::Error;
pub use rustos_virtio_input::MmioMapper;

use core::sync::atomic::{fence, AtomicU32, Ordering};

use pci::{
    resolve_virtio_ranges, PciAddress, PciConfigAccess, PciFunction, PhysRange,
    PCI_COMMAND_BUS_MASTER, PCI_COMMAND_INTX_DISABLE, PCI_COMMAND_MEMORY, PCI_COMMAND_OFFSET,
    VIRTIO_BLK_MODERN_DEVICE_ID, VIRTIO_VENDOR_ID,
};

const SECTOR_SIZE: usize = 512;
const SECTOR_SIZE_U32: u32 = 512;
const SECTOR_COUNT: u64 = 16_384;
const MAGIC: [u8; 8] = *b"RUSTHOME";

const MAX_CLAIMS: usize = 8;
static CLAIMED: [AtomicU32; MAX_CLAIMS] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

fn claim_key(address: PciAddress) -> u32 {
    ((address.bus as u32) << 16 | (address.device as u32) << 8 | address.function as u32) + 1
}

fn claim_address(key: u32) -> bool {
    for slot in &CLAIMED {
        if slot
            .compare_exchange(0, key, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return true;
        }
    }
    false
}

fn release_address(key: u32) {
    for slot in &CLAIMED {
        if slot
            .compare_exchange(key, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return;
        }
    }
}

/// Owns a PCI address claim while a candidate is being reset, configured and
/// validated. On failure it is dropped after the local Driver has been reset,
/// so another probe can never observe a claimed device in a half-reset state.
struct ClaimGuard {
    key: u32,
    held: bool,
}

impl ClaimGuard {
    fn acquire(key: u32) -> Option<Self> {
        claim_address(key).then_some(Self { key, held: true })
    }

    fn disarm(&mut self) -> u32 {
        self.held = false;
        self.key
    }
}

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        if self.held {
            release_address(self.key);
        }
    }
}

const MAX_QUEUE_SIZE: u16 = 64;
/// One read/write request uses header -> data -> status descriptors.  Queue
/// sizes are powers of two, so the smallest usable queue is 4 entries.
const MIN_QUEUE_SIZE: u16 = 4;
const REQUEST_DESCRIPTORS: usize = 3;
const QUEUE_MEM_SIZE: usize = 4096;
const SECTOR_OFFSET: usize = 4096;
const DMA_SIZE: usize = SECTOR_OFFSET + SECTOR_SIZE;

// Fixed split-virtqueue layout inside the 4 KiB queue area.
const DESC_OFFSET: usize = 0;
const DESC_SIZE: usize = 16;
const AVAIL_OFFSET: usize = 1024;
const USED_OFFSET: usize = 1536;
const REQ_HEADER_OFFSET: usize = 2304;
const REQ_STATUS_OFFSET: usize = 2320;

// Virtio PCI common configuration fields.
const COMMON_DEVICE_FEATURE_SELECT: usize = 0x00;
const COMMON_DEVICE_FEATURE: usize = 0x04;
const COMMON_DRIVER_FEATURE_SELECT: usize = 0x08;
const COMMON_DRIVER_FEATURE: usize = 0x0C;
const COMMON_NUM_QUEUES: usize = 0x12;
const COMMON_DEVICE_STATUS: usize = 0x14;
const COMMON_CONFIG_GENERATION: usize = 0x15;
const COMMON_QUEUE_SELECT: usize = 0x16;
const COMMON_QUEUE_SIZE: usize = 0x18;
const COMMON_QUEUE_ENABLE: usize = 0x1C;
const COMMON_QUEUE_NOTIFY_OFF: usize = 0x1E;
const COMMON_QUEUE_DESC: usize = 0x20;
const COMMON_QUEUE_DRIVER: usize = 0x28;
const COMMON_QUEUE_DEVICE: usize = 0x30;

const STATUS_ACK: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;
const STATUS_DEVICE_NEEDS_RESET: u8 = 64;
const STATUS_FAILED: u8 = 128;

const FEATURE_VERSION_1_HIGH: u32 = 1 << 0;
const FEATURE_BLK_FLUSH_LOW: u32 = 1 << 9;
const FEATURE_BLK_RO_LOW: u32 = 1 << 5;

const VRING_DESC_F_NEXT: u16 = 1;
const VRING_DESC_F_WRITE: u16 = 2;

const BLK_T_IN: u32 = 0;
const BLK_T_OUT: u32 = 1;
const BLK_T_FLUSH: u32 = 4;

const BLK_S_OK: u8 = 0;
const BLK_S_IOERR: u8 = 1;
const BLK_S_UNSUPP: u8 = 2;

const RESET_TIMEOUT_SPINS: u64 = 10_000_000;
const IO_TIMEOUT_SPINS: u64 = 100_000_000;
/// Re-post the queue notification while a poll is waiting.  The first kick can
/// be lost while a KVM ioeventfd/block AioContext transitions between idle and
/// active; re-kicking is cheap and idempotent until used.idx advances.  Keep
/// the first retry short so alternating multi-device I/O does not pay a large
/// latency penalty, while 64 retries still cover a meaningful startup window.
const RENOTIFY_INTERVAL_SPINS: u64 = 10_000;
const MAX_RENOTIFY_ATTEMPTS: u32 = 64;
const CONFIG_RETRIES: usize = 64;

/// Identity-mapped DMA workspace for the data-disk driver.
///
/// Keep one instance in a `static` (or another stable identity-mapped
/// location) and pass it as `&'static mut` to [`probe`].  It contains the
/// split-virtqueue rings, one block request header/status and one 512-byte
/// bounce sector.  Alignment is 4 KiB and the layout is fixed at compile time.
#[repr(C, align(4096))]
pub struct Dma {
    queue_mem: [u8; QUEUE_MEM_SIZE],
    sector: [u8; SECTOR_SIZE],
}

impl Dma {
    /// Construct a zeroed DMA workspace.
    pub const fn new() -> Self {
        Self {
            queue_mem: [0; QUEUE_MEM_SIZE],
            sector: [0; SECTOR_SIZE],
        }
    }
}

const _: () = {
    assert!(core::mem::offset_of!(Dma, sector) == SECTOR_OFFSET);
    assert!(core::mem::size_of::<Dma>() >= DMA_SIZE);
    assert!(core::mem::size_of::<Dma>() % 4096 == 0);
    assert!(DESC_OFFSET + MAX_QUEUE_SIZE as usize * DESC_SIZE <= AVAIL_OFFSET);
    assert!(AVAIL_OFFSET + 4 + MAX_QUEUE_SIZE as usize * 2 <= USED_OFFSET);
    assert!(USED_OFFSET + 4 + MAX_QUEUE_SIZE as usize * 8 <= REQ_HEADER_OFFSET);
    assert!(REQ_HEADER_OFFSET + 16 <= REQ_STATUS_OFFSET);
    assert!(REQ_STATUS_OFFSET + 1 <= QUEUE_MEM_SIZE);
};

#[inline]
fn memory_fence() {
    fence(Ordering::SeqCst);
}

#[derive(Clone, Copy)]
struct MmioRegion {
    base: *mut u8,
    len: u32,
}

impl MmioRegion {
    #[inline]
    unsafe fn read8(&self, offset: usize) -> u8 {
        // SAFETY: caller uses a field within the mapped capability range.
        unsafe { core::ptr::read_volatile(self.base.add(offset)) }
    }

    #[inline]
    unsafe fn write8(&self, offset: usize, value: u8) {
        // SAFETY: caller uses a field within the mapped capability range.
        unsafe { core::ptr::write_volatile(self.base.add(offset), value) }
    }

    #[inline]
    unsafe fn read16(&self, offset: usize) -> u16 {
        // SAFETY: base is 4-byte aligned and caller uses an aligned field in
        // the mapped capability range.
        u16::from_le(unsafe { core::ptr::read_volatile(self.base.add(offset) as *const u16) })
    }

    #[inline]
    unsafe fn write16(&self, offset: usize, value: u16) {
        // SAFETY: same alignment and bounds invariant as read16.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u16, value.to_le());
        }
    }

    #[inline]
    unsafe fn read32(&self, offset: usize) -> u32 {
        // SAFETY: base is 4-byte aligned and caller uses an aligned field in
        // the mapped capability range.
        u32::from_le(unsafe { core::ptr::read_volatile(self.base.add(offset) as *const u32) })
    }

    #[inline]
    unsafe fn write32(&self, offset: usize, value: u32) {
        // SAFETY: same alignment and bounds invariant as read32.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u32, value.to_le());
        }
    }
}

fn map_range<M: MmioMapper>(mapper: &M, range: PhysRange) -> Result<MmioRegion, Error> {
    if range.length == 0 {
        return Err(Error::MmioMapping);
    }
    // SAFETY: the range comes from a resolved virtio PCI capability for the
    // candidate device; MmioMapper guarantees a live CPU mapping.
    let base = unsafe { mapper.map_mmio(range.phys, range.length) }
        .map_err(|_| Error::MmioMapping)?;
    if base.is_null() {
        return Err(Error::MmioMapping);
    }
    Ok(MmioRegion {
        base,
        len: range.length,
    })
}

const fn choose_queue_size(device_max: u16) -> Result<u16, Error> {
    if device_max < MIN_QUEUE_SIZE {
        return Err(Error::QueueUnavailable);
    }
    let cap = if device_max < MAX_QUEUE_SIZE {
        device_max
    } else {
        MAX_QUEUE_SIZE
    };
    let mut size = 1u16;
    while size <= cap / 2 {
        size <<= 1;
    }
    Ok(size)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestKind {
    Read,
    Write,
    Flush,
}

impl RequestKind {
    const fn type_code(self) -> u32 {
        match self {
            Self::Read => BLK_T_IN,
            Self::Write => BLK_T_OUT,
            Self::Flush => BLK_T_FLUSH,
        }
    }

    const fn expected_used_len(self) -> u32 {
        match self {
            Self::Read => SECTOR_SIZE_U32 + 1,
            Self::Write | Self::Flush => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DescriptorChain {
    head: usize,
    data: usize,
    status: usize,
}

/// Pick the descriptor chain for a request from the monotonic available index.
///
/// The queue is split into non-overlapping three-entry chains.  Flush uses
/// only the head (request header) and the second descriptor (status); the
/// third slot stays unused for that request, so a later read/write can never
/// alias an in-flight chain.  Indices use `u16` wrapping arithmetic because
/// avail.idx is a 16-bit counter even though the ring itself is smaller.
fn descriptor_chain(
    queue_size: u16,
    avail_idx: u16,
    kind: RequestKind,
) -> Result<DescriptorChain, Error> {
    let queue_size = queue_size as usize;
    if queue_size < MIN_QUEUE_SIZE as usize || queue_size < REQUEST_DESCRIPTORS {
        return Err(Error::QueueUnavailable);
    }
    let chain_count = queue_size / REQUEST_DESCRIPTORS;
    let head = (avail_idx as usize % chain_count) * REQUEST_DESCRIPTORS;
    let data = head + 1;
    let status = match kind {
        RequestKind::Read | RequestKind::Write => head + 2,
        RequestKind::Flush => head + 1,
    };
    if status >= queue_size {
        return Err(Error::QueueSetupFailed);
    }
    Ok(DescriptorChain { head, data, status })
}

fn ring_slot(index: u16, queue_size: u16) -> usize {
    index as usize % queue_size as usize
}

fn poll_used_idx(
    old_used: u16,
    mut read_used: impl FnMut() -> u16,
    mut renotify: impl FnMut(),
    mut idle: impl FnMut(),
) -> Result<u16, Error> {
    poll_used_idx_with(
        old_used,
        IO_TIMEOUT_SPINS,
        RENOTIFY_INTERVAL_SPINS,
        MAX_RENOTIFY_ATTEMPTS,
        &mut read_used,
        &mut renotify,
        &mut idle,
    )
}

fn poll_used_idx_with(
    old_used: u16,
    timeout_spins: u64,
    renotify_interval: u64,
    max_renotify: u32,
    read_used: &mut impl FnMut() -> u16,
    renotify: &mut impl FnMut(),
    idle: &mut impl FnMut(),
) -> Result<u16, Error> {
    let mut spins_since_notify = 0u64;
    let mut renotify_attempts = 0u32;
    for _ in 0..timeout_spins {
        let used = read_used();
        if used != old_used {
            return Ok(used);
        }
        spins_since_notify += 1;
        if spins_since_notify >= renotify_interval && renotify_attempts < max_renotify {
            // Re-posting a notification for the same available entry is
            // harmless: the device advances last_avail_idx when it pops the
            // request, so a later kick simply observes an empty ring.
            spins_since_notify = 0;
            renotify_attempts += 1;
            renotify();
        }
        idle();
    }
    Err(Error::IoTimeout)
}

struct Driver {
    pci: PciAddress,
    common: MmioRegion,
    notify: MmioRegion,
    device: MmioRegion,
    notify_multiplier: u32,
    notify_offset: u32,
    original_command: u16,
    pci_touched: bool,
    mmio_accessible: bool,
    active: bool,
    queue_size: u16,
    avail_idx: u16,
    last_used_idx: u16,
    capacity: u64,
    read_only: bool,
    flush_supported: bool,
    base: *mut u8,
    base_phys: u64,
}

impl Driver {
    fn new(
        pci: PciAddress,
        common: MmioRegion,
        notify: MmioRegion,
        device: MmioRegion,
        notify_multiplier: u32,
        original_command: u16,
        base: *mut u8,
        base_phys: u64,
    ) -> Self {
        Self {
            pci,
            common,
            notify,
            device,
            notify_multiplier,
            notify_offset: 0,
            original_command,
            pci_touched: false,
            mmio_accessible: false,
            active: false,
            queue_size: 0,
            avail_idx: 0,
            last_used_idx: 0,
            capacity: 0,
            read_only: false,
            flush_supported: false,
            base,
            base_phys,
        }
    }

    fn bring_up(&mut self) -> Result<(), Error> {
        let function = PciFunction::new(self.pci);
        self.pci_touched = true;
        let wanted = self.original_command
            | PCI_COMMAND_MEMORY
            | PCI_COMMAND_BUS_MASTER
            | PCI_COMMAND_INTX_DISABLE;
        function.write16(PCI_COMMAND_OFFSET, wanted);
        memory_fence();
        let command = function.command();
        if command
            & (PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER | PCI_COMMAND_INTX_DISABLE)
            != (PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER | PCI_COMMAND_INTX_DISABLE)
        {
            return Err(Error::DeviceStatus);
        }
        self.mmio_accessible = true;

        self.reset_bounded()?;
        self.write_status(STATUS_ACK);
        let status = self.read_status();
        if status & STATUS_ACK == 0 || status & (STATUS_FAILED | STATUS_DEVICE_NEEDS_RESET) != 0 {
            return Err(Error::DeviceStatus);
        }
        let num_queues = unsafe { self.common.read16(COMMON_NUM_QUEUES) };
        if num_queues == 0 {
            return Err(Error::QueueUnavailable);
        }
        self.write_status(STATUS_ACK | STATUS_DRIVER);
        let status = self.read_status();
        if status & (STATUS_ACK | STATUS_DRIVER) != (STATUS_ACK | STATUS_DRIVER)
            || status & (STATUS_FAILED | STATUS_DEVICE_NEEDS_RESET) != 0
        {
            return Err(Error::DeviceStatus);
        }

        let (low_features, high_features) = self.read_device_features();
        if high_features & FEATURE_VERSION_1_HIGH == 0 {
            return Err(Error::UnsupportedVersion);
        }
        let read_only = low_features & FEATURE_BLK_RO_LOW != 0;
        let flush_supported = low_features & FEATURE_BLK_FLUSH_LOW != 0;
        // A writable disk must support an honest flush. A read-only share
        // pack cannot be modified, so it remains usable even without FLUSH;
        // RawDisk::flush becomes a no-op only in that read-only case.
        if !flush_supported && !read_only {
            return Err(Error::MissingFlushFeature);
        }
        self.read_only = read_only;
        self.flush_supported = flush_supported;
        self.write_driver_features(
            if flush_supported {
                FEATURE_BLK_FLUSH_LOW
            } else {
                0
            },
            FEATURE_VERSION_1_HIGH,
        );

        self.write_status(STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK);
        let status = self.read_status();
        if status & STATUS_FEATURES_OK == 0
            || status & STATUS_FAILED != 0
            || status & STATUS_DEVICE_NEEDS_RESET != 0
        {
            return Err(Error::FeatureNegotiationFailed);
        }

        unsafe { self.common.write16(COMMON_QUEUE_SELECT, 0) };
        memory_fence();
        let device_max = unsafe { self.common.read16(COMMON_QUEUE_SIZE) };
        let chosen = choose_queue_size(device_max)?;
        self.zero_queue_mem();
        unsafe { self.common.write16(COMMON_QUEUE_SIZE, chosen) };
        self.write_common_u64(COMMON_QUEUE_DESC, self.base_phys + DESC_OFFSET as u64);
        self.write_common_u64(COMMON_QUEUE_DRIVER, self.base_phys + AVAIL_OFFSET as u64);
        self.write_common_u64(COMMON_QUEUE_DEVICE, self.base_phys + USED_OFFSET as u64);
        memory_fence();
        unsafe { self.common.write16(COMMON_QUEUE_ENABLE, 1) };
        memory_fence();
        if unsafe { self.common.read16(COMMON_QUEUE_ENABLE) } != 1 {
            return Err(Error::QueueSetupFailed);
        }

        let notify_off = unsafe { self.common.read16(COMMON_QUEUE_NOTIFY_OFF) };
        let relative = (notify_off as u64)
            .checked_mul(self.notify_multiplier as u64)
            .ok_or(Error::QueueSetupFailed)?;
        let end = relative.checked_add(2).ok_or(Error::QueueSetupFailed)?;
        if relative & 1 != 0 || relative > u32::MAX as u64 || end > self.notify.len as u64 {
            return Err(Error::QueueSetupFailed);
        }
        self.notify_offset = relative as u32;

        self.write_status(
            STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
        let status = self.read_status();
        if status & (STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK)
            != (STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK)
            || status & STATUS_FAILED != 0
            || status & STATUS_DEVICE_NEEDS_RESET != 0
        {
            return Err(Error::DeviceStatus);
        }

        self.queue_size = chosen;
        self.avail_idx = 0;
        self.last_used_idx = 0;
        self.active = true;
        Ok(())
    }

    fn read_capacity_stable(&self) -> Result<u64, Error> {
        for _ in 0..CONFIG_RETRIES {
            let before = unsafe { self.common.read8(COMMON_CONFIG_GENERATION) };
            memory_fence();
            let low = unsafe { self.device.read32(0) };
            let high = unsafe { self.device.read32(4) };
            memory_fence();
            let after = unsafe { self.common.read8(COMMON_CONFIG_GENERATION) };
            if before == after {
                return Ok(((high as u64) << 32) | low as u64);
            }
        }
        Err(Error::ConfigTimeout)
    }

    fn read_status(&self) -> u8 {
        unsafe { self.common.read8(COMMON_DEVICE_STATUS) }
    }

    fn write_status(&self, value: u8) {
        unsafe { self.common.write8(COMMON_DEVICE_STATUS, value) };
        memory_fence();
    }

    fn reset_bounded(&self) -> Result<(), Error> {
        self.write_status(0);
        for _ in 0..RESET_TIMEOUT_SPINS {
            if self.read_status() == 0 {
                memory_fence();
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::ResetTimeout)
    }

    fn read_device_features(&self) -> (u32, u32) {
        unsafe { self.common.write32(COMMON_DEVICE_FEATURE_SELECT, 0) };
        memory_fence();
        let low = unsafe { self.common.read32(COMMON_DEVICE_FEATURE) };
        unsafe { self.common.write32(COMMON_DEVICE_FEATURE_SELECT, 1) };
        memory_fence();
        let high = unsafe { self.common.read32(COMMON_DEVICE_FEATURE) };
        (low, high)
    }

    fn write_driver_features(&self, low: u32, high: u32) {
        unsafe { self.common.write32(COMMON_DRIVER_FEATURE_SELECT, 0) };
        memory_fence();
        unsafe { self.common.write32(COMMON_DRIVER_FEATURE, low) };
        unsafe { self.common.write32(COMMON_DRIVER_FEATURE_SELECT, 1) };
        memory_fence();
        unsafe { self.common.write32(COMMON_DRIVER_FEATURE, high) };
        memory_fence();
    }

    fn write_common_u64(&self, offset: usize, value: u64) {
        unsafe {
            self.common.write32(offset, value as u32);
            self.common.write32(offset + 4, (value >> 32) as u32);
        }
    }

    fn zero_queue_mem(&self) {
        for offset in 0..QUEUE_MEM_SIZE {
            // SAFETY: offset is within the fixed queue area of Dma; the queue
            // has not been enabled yet.
            unsafe {
                core::ptr::write_volatile(self.base.add(offset), 0);
            }
        }
        memory_fence();
    }

    #[inline]
    unsafe fn write_dma_u16(&self, offset: usize, value: u16) {
        // SAFETY: caller uses an aligned field inside the fixed Dma layout.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u16, value.to_le());
        }
    }

    #[inline]
    unsafe fn write_dma_u32(&self, offset: usize, value: u32) {
        // SAFETY: caller uses an aligned field inside the fixed Dma layout.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u32, value.to_le());
        }
    }

    #[inline]
    unsafe fn write_dma_u64(&self, offset: usize, value: u64) {
        // SAFETY: caller uses an aligned field inside the fixed Dma layout.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u64, value.to_le());
        }
    }

    #[inline]
    fn read_used_idx(&self) -> u16 {
        // SAFETY: USED_OFFSET + 2 is the aligned used.idx field.
        u16::from_le(unsafe {
            core::ptr::read_volatile(self.base.add(USED_OFFSET + 2) as *const u16)
        })
    }

    fn notify(&self) {
        memory_fence();
        // SAFETY: bring_up validated notify_offset + 2 <= notify.len and
        // 2-byte alignment.
        unsafe {
            core::ptr::write_volatile(
                self.notify.base.add(self.notify_offset as usize) as *mut u16,
                0u16.to_le(),
            );
        }
    }

    fn copy_sector_from(&self, src: &[u8]) {
        // SAFETY: both ranges are 512 bytes and cannot overlap because one is
        // the driver's private DMA workspace and the other caller memory.
        unsafe {
            core::ptr::copy_nonoverlapping(
                src.as_ptr(),
                self.base.add(SECTOR_OFFSET),
                SECTOR_SIZE,
            );
        }
    }

    fn copy_sector_to(&self, dst: &mut [u8]) {
        // SAFETY: both ranges are 512 bytes and cannot overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.base.add(SECTOR_OFFSET) as *const u8,
                dst.as_mut_ptr(),
                SECTOR_SIZE,
            );
        }
    }

    fn sector_matches(&self, magic: &[u8; 8]) -> bool {
        for (i, expected) in magic.iter().enumerate() {
            // SAFETY: bytes 0..8 of the bounce sector are within Dma.
            let actual = unsafe { core::ptr::read_volatile(self.base.add(SECTOR_OFFSET + i)) };
            if actual != *expected {
                return false;
            }
        }
        true
    }

    fn execute(&mut self, kind: RequestKind, lba: u64) -> Result<(), Error> {
        if !self.active {
            return Err(Error::NotActive);
        }
        match self.execute_once(kind, lba) {
            Err(Error::IoTimeout) => {
                // The guest can miss a virtual queue notification while a
                // KVM ioeventfd/block AioContext transitions between idle and
                // active.  A timed-out request is still the only owner of the
                // single-entry queue, so reset/reinitialize the device once
                // and resubmit the idempotent sector request.
                if let Err(error) = self.bring_up() {
                    self.fail_stop();
                    return Err(error);
                }
                match self.execute_once(kind, lba) {
                    Err(Error::IoTimeout) => {
                        self.fail_stop();
                        Err(Error::IoTimeout)
                    }
                    other => other,
                }
            }
            other => other,
        }
    }

    fn execute_once(&mut self, kind: RequestKind, lba: u64) -> Result<(), Error> {
        let queue_size = self.queue_size;
        let chain = descriptor_chain(queue_size, self.avail_idx, kind)?;
        let head = chain.head;
        let data_desc = chain.data;
        let status_desc = chain.status;
        let status_ptr = unsafe { self.base.add(REQ_STATUS_OFFSET) };

        let status_phys = self.base_phys + REQ_STATUS_OFFSET as u64;
        let header_phys = self.base_phys + REQ_HEADER_OFFSET as u64;
        let sector_phys = self.base_phys + SECTOR_OFFSET as u64;
        let head_off = DESC_OFFSET + head * DESC_SIZE;
        let data_off = DESC_OFFSET + data_desc * DESC_SIZE;
        let status_off = DESC_OFFSET + status_desc * DESC_SIZE;

        // SAFETY: all offsets below are aligned fields in the fixed Dma layout.
        unsafe {
            self.write_dma_u32(REQ_HEADER_OFFSET, kind.type_code());
            self.write_dma_u32(REQ_HEADER_OFFSET + 4, 0);
            self.write_dma_u64(REQ_HEADER_OFFSET + 8, lba);

            self.write_dma_u64(head_off, header_phys);
            self.write_dma_u32(head_off + 8, 16);
            self.write_dma_u16(head_off + 12, VRING_DESC_F_NEXT);
            self.write_dma_u16(head_off + 14, data_desc as u16);
        }

        match kind {
            RequestKind::Read | RequestKind::Write => {
                let data_flags = VRING_DESC_F_NEXT
                    | if kind == RequestKind::Read {
                        VRING_DESC_F_WRITE
                    } else {
                        0
                    };
                // SAFETY: descriptor 1 and 2 fit in the 64-entry code layout.
                unsafe {
                    self.write_dma_u64(data_off, sector_phys);
                    self.write_dma_u32(data_off + 8, SECTOR_SIZE_U32);
                    self.write_dma_u16(data_off + 12, data_flags);
                    self.write_dma_u16(data_off + 14, status_desc as u16);

                    self.write_dma_u64(status_off, status_phys);
                    self.write_dma_u32(status_off + 8, 1);
                    self.write_dma_u16(status_off + 12, VRING_DESC_F_WRITE);
                    self.write_dma_u16(status_off + 14, 0);
                }
            }
            RequestKind::Flush => {
                // SAFETY: descriptor 1 is the one-byte write-only status.
                unsafe {
                    self.write_dma_u64(data_off, status_phys);
                    self.write_dma_u32(data_off + 8, 1);
                    self.write_dma_u16(data_off + 12, VRING_DESC_F_WRITE);
                    self.write_dma_u16(data_off + 14, 0);
                }
            }
        }

        let slot = ring_slot(self.avail_idx, queue_size);
        let next_avail = self.avail_idx.wrapping_add(1);
        memory_fence();
        // SAFETY: slot and field offsets are within the queue memory.
        unsafe {
            self.write_dma_u16(AVAIL_OFFSET + 4 + slot * 2, head as u16);
        }
        memory_fence();
        // SAFETY: AVAIL_OFFSET + 2 is the aligned avail.idx field.
        unsafe {
            self.write_dma_u16(AVAIL_OFFSET + 2, next_avail);
        }
        memory_fence();
        self.notify();

        let old_used = self.last_used_idx;
        let used = match poll_used_idx(
            old_used,
            || self.read_used_idx(),
            || self.notify(),
            core::hint::spin_loop,
        ) {
            Ok(used) => used,
            Err(error) => return Err(error),
        };
        memory_fence();
        if used.wrapping_sub(old_used) != 1 {
            self.fail_stop();
            return Err(Error::CorruptUsedRing);
        }
        let used_slot = ring_slot(old_used, queue_size);
        let used_elem = USED_OFFSET + 4 + used_slot * 8;
        // SAFETY: used_slot is in range and the used-ring element is
        // two aligned little-endian u32 values.
        let (id, len) = unsafe {
            let id = u32::from_le(core::ptr::read_volatile(
                self.base.add(used_elem) as *const u32,
            ));
            let len = u32::from_le(core::ptr::read_volatile(
                self.base.add(used_elem + 4) as *const u32,
            ));
            (id, len)
        };
        if id as usize != head || len != kind.expected_used_len() {
            self.fail_stop();
            return Err(Error::CorruptCompletion);
        }

        // SAFETY: status_ptr remains the one-byte completion field.
        let status = unsafe { core::ptr::read_volatile(status_ptr) };
        self.last_used_idx = used;
        self.avail_idx = next_avail;
        match status {
            BLK_S_OK => Ok(()),
            BLK_S_IOERR => Err(Error::DeviceIoError),
            BLK_S_UNSUPP => Err(Error::DeviceUnsupported),
            other => {
                self.fail_stop();
                Err(Error::InvalidDeviceStatus(other))
            }
        }
    }

    fn fail_stop(&mut self) {
        self.active = false;
        self.shutdown_best_effort();
    }

    fn shutdown_best_effort(&mut self) {
        if !self.pci_touched {
            self.active = false;
            return;
        }
        let reset_ok = if self.mmio_accessible {
            self.reset_bounded().is_ok()
        } else {
            false
        };
        let command = if reset_ok {
            self.original_command
        } else {
            self.original_command & !PCI_COMMAND_BUS_MASTER
        };
        PciFunction::new(self.pci).restore_command(command);
        self.pci_touched = false;
        self.mmio_accessible = false;
        self.active = false;
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.shutdown_best_effort();
    }
}

/// Generic validated modern virtio-blk disk.
///
/// This type is used for additional dedicated images such as the exchange
/// store and read-only host share pack. Every tagged disk keeps its LBA 0
/// marker/header write-protected, and a device advertising
/// `VIRTIO_BLK_F_RO` rejects all writes before submitting a request.
pub struct RawDisk {
    driver: Driver,
    claim: u32,
}

impl Drop for RawDisk {
    fn drop(&mut self) {
        // Reset the controller while the PCI address is still claimed, then
        // release the claim so another probe cannot touch it mid-reset.
        self.driver.shutdown_best_effort();
        release_address(self.claim);
    }
}

fn validate_raw_write(lba: u64, capacity: u64, read_only: bool) -> Result<(), Error> {
    if read_only {
        return Err(Error::ReadOnly);
    }
    if lba == 0 {
        return Err(Error::WriteToReservedSector);
    }
    if lba >= capacity {
        return Err(Error::OutOfRange);
    }
    Ok(())
}

impl RawDisk {
    /// Read one 512-byte sector from `lba` into exactly 512 bytes of `dst`.
    pub fn read(&mut self, lba: u64, dst: &mut [u8]) -> Result<(), Error> {
        if dst.len() != SECTOR_SIZE {
            return Err(Error::InvalidBufferSize);
        }
        if lba >= self.driver.capacity {
            return Err(Error::OutOfRange);
        }
        self.driver.execute(RequestKind::Read, lba)?;
        self.driver.copy_sector_to(dst);
        Ok(())
    }

    /// Write one 512-byte sector from `src` to `lba`.
    ///
    /// LBA 0 is reserved for the disk marker/header on every tagged disk.
    /// Read-only devices (including `RUSHARE1` with `VIRTIO_BLK_F_RO`)
    /// return [`Error::ReadOnly`] before any virtio request is submitted.
    pub fn write(&mut self, lba: u64, src: &[u8]) -> Result<(), Error> {
        if src.len() != SECTOR_SIZE {
            return Err(Error::InvalidBufferSize);
        }
        validate_raw_write(lba, self.driver.capacity, self.driver.read_only)?;
        self.driver.copy_sector_from(src);
        self.driver.execute(RequestKind::Write, lba)
    }

    /// Flush completed writes to the backing storage.
    pub fn flush(&mut self) -> Result<(), Error> {
        if self.driver.read_only && !self.driver.flush_supported {
            // Nothing can have been written to a read-only device without
            // FLUSH; there is no dirty cache to persist.
            return Ok(());
        }
        self.driver.execute(RequestKind::Flush, 0)
    }

    /// Validated capacity in 512-byte sectors.
    pub fn capacity(&self) -> u64 {
        self.driver.capacity
    }
}

/// The validated, active 8 MiB RustOS data disk.
pub struct DataDisk {
    disk: RawDisk,
}

impl DataDisk {
    /// Read one 512-byte sector from `lba` into exactly 512 bytes of `dst`.
    pub fn read(&mut self, lba: u64, dst: &mut [u8]) -> Result<(), Error> {
        self.disk.read(lba, dst)
    }

    /// Write one 512-byte sector from `src` to `lba`.
    ///
    /// LBA 0 is rejected with [`Error::WriteToReservedSector`] before any
    /// request is submitted. Pass a flush when persistence is required.
    pub fn write(&mut self, lba: u64, src: &[u8]) -> Result<(), Error> {
        if src.len() != SECTOR_SIZE {
            return Err(Error::InvalidBufferSize);
        }
        if lba == 0 {
            return Err(Error::WriteToReservedSector);
        }
        self.disk.write(lba, src)
    }

    /// Flush completed writes to the backing storage.
    pub fn flush(&mut self) -> Result<(), Error> {
        self.disk.flush()
    }

    /// Validated capacity in 512-byte sectors (always `16384`).
    pub fn capacity(&self) -> u64 {
        self.disk.capacity()
    }
}

/// Probe a modern virtio-blk device by LBA-0 magic and capacity range.
///
/// Already claimed disks (the legacy home disk or another exchange device)
/// are skipped without touching their virtqueue or PCI command register.
/// `probe_tagged` itself never writes any disk sector.
pub fn probe_tagged(
    mapper: &impl MmioMapper,
    dma: &'static mut Dma,
    magic: [u8; 8],
    min_sectors: u64,
    max_sectors: u64,
) -> Result<Option<RawDisk>, Error> {
    if min_sectors == 0 || min_sectors > max_sectors {
        return Ok(None);
    }
    let base = dma as *mut Dma as *mut u8;
    let address = base as usize;
    if address == 0 || address & 0xFFF != 0 {
        return Err(Error::InvalidDma);
    }
    let base_phys = address as u64;
    if base_phys.checked_add(DMA_SIZE as u64).is_none()
        || base_phys.checked_add(core::mem::size_of::<Dma>() as u64).is_none()
    {
        return Err(Error::InvalidDma);
    }

    let mut first_error: Option<Error> = None;
    for bus in 0u16..=255 {
        for device in 0u8..32 {
            let function0 = PciFunction::new(PciAddress::new(bus as u8, device, 0));
            if function0.vendor_id() == 0xFFFF {
                continue;
            }
            let functions = if function0.header_type() & 0x80 != 0 {
                8
            } else {
                1
            };
            for function_index in 0..functions {
                let address = PciAddress::new(bus as u8, device, function_index);
                let key = claim_key(address);
                let function = PciFunction::new(address);
                if function.vendor_id() != VIRTIO_VENDOR_ID
                    || function.device_id() != VIRTIO_BLK_MODERN_DEVICE_ID
                {
                    continue;
                }
                // Claim before changing PCI command/status or the virtqueue.
                // On any error the Driver local is dropped (reset + command
                // restore) before this guard releases the address.
                let Some(claim) = ClaimGuard::acquire(key) else {
                    continue;
                };

                match probe_candidate(
                    &function,
                    claim,
                    mapper,
                    base,
                    base_phys,
                    magic,
                    min_sectors,
                    max_sectors,
                ) {
                    Ok(Some(disk)) => return Ok(Some(disk)),
                    Ok(None) => {}
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

/// Probe modern PCI functions for the validated 8 MiB `RUSTHOME` data disk.
///
/// `dma` must point to identity-mapped, stable, 4 KiB-aligned memory and stay
/// exclusively owned by the returned driver for its lifetime.  The function
/// never writes a disk sector: it only configures the virtqueue, reads
/// capacity and LBA 0, and returns `Ok(None)` for a modern virtio-blk device
/// whose capacity or magic does not match.  Matching devices are reset and
/// their original PCI command register is restored before returning `None` or
/// an error.
pub fn probe(
    mapper: &impl MmioMapper,
    dma: &'static mut Dma,
) -> Result<Option<DataDisk>, Error> {
    Ok(
        probe_tagged(mapper, dma, MAGIC, SECTOR_COUNT, SECTOR_COUNT)?
            .map(|disk| DataDisk { disk }),
    )
}

fn probe_candidate(
    function: &PciFunction,
    mut claim: ClaimGuard,
    mapper: &impl MmioMapper,
    base: *mut u8,
    base_phys: u64,
    magic: [u8; 8],
    min_sectors: u64,
    max_sectors: u64,
) -> Result<Option<RawDisk>, Error> {
    let ranges = resolve_virtio_ranges(function)?;
    let common = map_range(mapper, ranges.common)?;
    let notify = map_range(mapper, ranges.notify)?;
    let device_cfg = map_range(mapper, ranges.device)?;
    if (common.base as usize) & 0x3 != 0
        || (notify.base as usize) & 0x1 != 0
        || (device_cfg.base as usize) & 0x3 != 0
    {
        return Err(Error::MmioMapping);
    }
    let original_command = function.command();
    let mut driver = Driver::new(
        function.address,
        common,
        notify,
        device_cfg,
        ranges.notify_multiplier,
        original_command,
        base,
        base_phys,
    );
    driver.bring_up()?;

    let capacity = driver.read_capacity_stable()?;
    if capacity < min_sectors || capacity > max_sectors {
        // Wrong capacity: drop resets the device and restores PCI command; no
        // sector was read or written.
        return Ok(None);
    }
    driver.execute(RequestKind::Read, 0)?;
    if !driver.sector_matches(&magic) {
        // Wrong magic: no write was issued. Drop cleans up and the scan
        // continues in case another candidate follows.
        return Ok(None);
    }
    let claimed_key = claim.disarm();
    driver.capacity = capacity;
    Ok(Some(RawDisk {
        driver,
        claim: claimed_key,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dma_is_page_aligned_and_const_constructible() {
        static DMA: Dma = Dma::new();
        assert_eq!(core::mem::align_of::<Dma>(), 4096);
        assert_eq!((core::ptr::addr_of!(DMA) as usize) & 0xFFF, 0);
        assert_eq!(core::mem::offset_of!(Dma, sector), SECTOR_OFFSET);
        assert!(core::mem::size_of::<Dma>() >= DMA_SIZE);
    }

    #[test]
    fn claim_key_is_nonzero_and_unique_per_pci_function() {
        let keys = [
            claim_key(PciAddress::new(0, 0, 0)),
            claim_key(PciAddress::new(0, 0, 1)),
            claim_key(PciAddress::new(0, 1, 0)),
            claim_key(PciAddress::new(1, 0, 0)),
            claim_key(PciAddress::new(255, 31, 7)),
        ];
        for (index, key) in keys.iter().enumerate() {
            assert_ne!(*key, 0);
            for other in &keys[index + 1..] {
                assert_ne!(key, other);
            }
        }
        assert_eq!(keys[0], 1);
    }

    #[test]
    fn raw_write_policy_protects_marker_and_readonly_disks() {
        assert_eq!(
            validate_raw_write(0, 65_536, false),
            Err(Error::WriteToReservedSector)
        );
        assert_eq!(
            validate_raw_write(1, 65_536, true),
            Err(Error::ReadOnly)
        );
        assert_eq!(
            validate_raw_write(65_536, 65_536, false),
            Err(Error::OutOfRange)
        );
        assert_eq!(validate_raw_write(1, 65_536, false), Ok(()));
        assert_eq!(validate_raw_write(65_535, 65_536, false), Ok(()));
    }

    #[test]
    fn queue_size_is_largest_power_of_two_up_to_cap() {
        assert_eq!(choose_queue_size(0), Err(Error::QueueUnavailable));
        assert_eq!(choose_queue_size(1), Err(Error::QueueUnavailable));
        assert_eq!(choose_queue_size(2), Err(Error::QueueUnavailable));
        assert_eq!(choose_queue_size(3), Err(Error::QueueUnavailable));
        assert_eq!(choose_queue_size(4), Ok(4));
        assert_eq!(choose_queue_size(7), Ok(4));
        assert_eq!(choose_queue_size(64), Ok(64));
        assert_eq!(choose_queue_size(255), Ok(64));
        assert_eq!(choose_queue_size(1024), Ok(64));
    }

    #[test]
    fn chosen_queues_always_fit_complete_descriptor_chains() {
        for device_max in 4..=1024u16 {
            let queue_size = choose_queue_size(device_max).unwrap();
            assert!(queue_size >= MIN_QUEUE_SIZE);
            for kind in [RequestKind::Read, RequestKind::Write, RequestKind::Flush] {
                let chain = descriptor_chain(queue_size, u16::MAX, kind).unwrap();
                assert_eq!(chain.head % REQUEST_DESCRIPTORS, 0);
                assert_eq!(chain.data, chain.head + 1);
                assert!(chain.status < queue_size as usize);
            }
        }
    }

    #[test]
    fn descriptor_chains_cycle_through_all_slots_without_overlap() {
        let queue_size = 64u16;
        let chain_count = queue_size as usize / REQUEST_DESCRIPTORS;
        let mut seen = [false; 21];
        for request in 0..1000u16 {
            for kind in [RequestKind::Read, RequestKind::Write, RequestKind::Flush] {
                let chain = descriptor_chain(queue_size, request, kind).unwrap();
                assert!(chain.head < queue_size as usize);
                assert_eq!(chain.head % REQUEST_DESCRIPTORS, 0);
                assert_eq!(chain.data, chain.head + 1);
                assert!(chain.status < queue_size as usize);
                if kind != RequestKind::Flush {
                    assert_eq!(chain.status, chain.head + 2);
                } else {
                    assert_eq!(chain.status, chain.data);
                }
            }
            let read = descriptor_chain(queue_size, request, RequestKind::Read).unwrap();
            seen[read.head / REQUEST_DESCRIPTORS] = true;
        }
        assert!(seen.iter().all(|slot| *slot));
        assert_eq!(chain_count, seen.len());
        // The first post-mount requests observed in QEMU (130 and 193
        // including the probe read) map to a valid in-range chain.
        for index in [130u16, 193, u16::MAX] {
            let chain = descriptor_chain(queue_size, index, RequestKind::Write).unwrap();
            assert!(chain.status < queue_size as usize);
        }
    }

    #[test]
    fn tiny_queues_are_rejected_before_descriptor_access() {
        for queue_size in 1..=3u16 {
            for kind in [RequestKind::Read, RequestKind::Write, RequestKind::Flush] {
                assert_eq!(
                    descriptor_chain(queue_size, 0, kind),
                    Err(Error::QueueUnavailable)
                );
            }
        }
        assert_eq!(
            descriptor_chain(4, 0, RequestKind::Read),
            Ok(DescriptorChain {
                head: 0,
                data: 1,
                status: 2
            })
        );
        assert_eq!(
            descriptor_chain(4, 0, RequestKind::Flush),
            Ok(DescriptorChain {
                head: 0,
                data: 1,
                status: 1
            })
        );
    }

    #[test]
    fn ring_slots_wrap_at_queue_size_independently_of_u16_counter() {
        for old in [0u16, 1, 62, 63, 64, 127, 65_534, 65_535] {
            let used = old.wrapping_add(1);
            assert_eq!(used.wrapping_sub(old), 1);
            assert_eq!(ring_slot(old, 64), old as usize % 64);
            assert_eq!(ring_slot(used, 64), used as usize % 64);
        }
        assert_eq!(ring_slot(64, 64), 0);
        assert_eq!(ring_slot(0xFFFF, 64), 63);
    }

    #[test]
    fn timeout_reenotify_is_bounded() {
        assert!(RENOTIFY_INTERVAL_SPINS > 0);
        assert!(MAX_RENOTIFY_ATTEMPTS > 0);
        assert!(RENOTIFY_INTERVAL_SPINS * u64::from(MAX_RENOTIFY_ATTEMPTS) < IO_TIMEOUT_SPINS);
    }

    #[test]
    fn poll_reenotifies_periodically_until_completion() {
        let mut reads = 0u32;
        let mut kicks = 0u32;
        let mut idles = 0u32;
        let result = poll_used_idx_with(
            0,
            20,
            3,
            2,
            &mut || {
                reads += 1;
                if reads >= 8 {
                    1
                } else {
                    0
                }
            },
            &mut || kicks += 1,
            &mut || idles += 1,
        );
        assert_eq!(result, Ok(1));
        assert_eq!(reads, 8);
        assert_eq!(kicks, 2);
        assert_eq!(idles, 7);
    }

    #[test]
    fn poll_stops_reenotifying_at_budget_and_times_out() {
        let mut reads = 0u32;
        let mut kicks = 0u32;
        let result = poll_used_idx_with(
            0,
            12,
            2,
            3,
            &mut || {
                reads += 1;
                0
            },
            &mut || kicks += 1,
            &mut || {},
        );
        assert_eq!(result, Err(Error::IoTimeout));
        assert_eq!(reads, 12);
        assert_eq!(kicks, 3);
    }

    #[test]
    fn poll_observes_single_u16_used_idx_wrap() {
        let mut reads = 0u32;
        let result = poll_used_idx_with(
            0xFFFF,
            4,
            1,
            2,
            &mut || {
                reads += 1;
                if reads == 2 {
                    0
                } else {
                    0xFFFF
                }
            },
            &mut || {},
            &mut || {},
        );
        assert_eq!(result, Ok(0));
        assert_eq!(reads, 2);
    }

    #[test]
    fn queue_layout_has_no_overlap() {
        assert_eq!(DESC_OFFSET % 16, 0);
        assert_eq!(AVAIL_OFFSET % 2, 0);
        assert_eq!(USED_OFFSET % 4, 0);
        assert_eq!(REQ_HEADER_OFFSET % 8, 0);
        assert!(DESC_OFFSET + MAX_QUEUE_SIZE as usize * DESC_SIZE <= AVAIL_OFFSET);
        assert!(AVAIL_OFFSET + 4 + MAX_QUEUE_SIZE as usize * 2 <= USED_OFFSET);
        assert!(USED_OFFSET + 4 + MAX_QUEUE_SIZE as usize * 8 <= REQ_HEADER_OFFSET);
        assert!(REQ_HEADER_OFFSET + 16 <= REQ_STATUS_OFFSET);
    }

    #[test]
    fn request_metadata_matches_virtio_blk_spec() {
        assert_eq!(RequestKind::Read.type_code(), 0);
        assert_eq!(RequestKind::Write.type_code(), 1);
        assert_eq!(RequestKind::Flush.type_code(), 4);
        assert_eq!(RequestKind::Read.expected_used_len(), 513);
        assert_eq!(RequestKind::Write.expected_used_len(), 1);
        assert_eq!(RequestKind::Flush.expected_used_len(), 1);
        assert_eq!(MAGIC, *b"RUSTHOME");
        assert_eq!(SECTOR_COUNT * SECTOR_SIZE as u64, 8 * 1024 * 1024);
    }
}
