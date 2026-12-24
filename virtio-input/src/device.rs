//! Discovery, bring-up and polling of a modern PCI virtio absolute tablet.

use core::fmt;

use crate::error::Error;
use crate::event::{
    AxisCalibration, DecoderStats, PointerDecoder, PointerEvent, PointerPacket, RawInputEvent,
    ABS_X, ABS_Y, EV_ABS,
};
use crate::memory_fence;
use crate::pci::{
    parse_virtio_caps, resolve_virtio_ranges, FunctionConfig, PhysRange, PciAddress,
    PciConfigAccess, PciConfigBus, PciFunction, PortPciBus, PCI_HEADER_TYPE_OFFSET,
    VIRTIO_INPUT_MODERN_DEVICE_ID, VIRTIO_INPUT_TRANSITIONAL_DEVICE_ID, VIRTIO_VENDOR_ID,
    PCI_COMMAND_BUS_MASTER, PCI_COMMAND_INTX_DISABLE, PCI_COMMAND_MEMORY,
};
use crate::queue::{validate_queue_size, DmaRegion, SplitQueue, MAX_QUEUE_SIZE};
use rustos_drivers::input::{InputEventKind, InputProducer, QueueError};

// Modern PCI common configuration structure offsets.
const COMMON_DEVICE_FEATURE_SELECT: usize = 0x00;
const COMMON_DEVICE_FEATURE: usize = 0x04;
const COMMON_DRIVER_FEATURE_SELECT: usize = 0x08;
const COMMON_DRIVER_FEATURE: usize = 0x0C;
const COMMON_DEVICE_STATUS: usize = 0x14;
const COMMON_CONFIG_GENERATION: usize = 0x15;
const COMMON_QUEUE_SELECT: usize = 0x16;
const COMMON_QUEUE_SIZE: usize = 0x18;
const COMMON_QUEUE_ENABLE: usize = 0x1C;
const COMMON_QUEUE_NOTIFY_OFF: usize = 0x1E;
const COMMON_QUEUE_DESC: usize = 0x20;
const COMMON_QUEUE_DRIVER: usize = 0x28;
const COMMON_QUEUE_DEVICE: usize = 0x30;
const COMMON_NUM_QUEUES: usize = 0x12;

// Device status bits.
const STATUS_ACK: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;
const STATUS_DEVICE_NEEDS_RESET: u8 = 64;
const STATUS_FAILED: u8 = 128;

// Feature 32 (VIRTIO_F_VERSION_1) is bit 0 of the high feature word.
const FEATURE_VERSION_1_HIGH: u32 = 1 << 0;

// Device-specific virtio-input config selector values and layout.
const INPUT_CFG_EV_BITS: u8 = 0x11;
const INPUT_CFG_ABS_INFO: u8 = 0x12;
const INPUT_CFG_DATA_OFFSET: usize = 8;
const INPUT_CFG_EV_BITS_ABS: u8 = EV_ABS as u8;
const CONFIG_GENERATION_RETRIES: u32 = 64;
const RESET_POLL_LIMIT: u32 = 1_000_000;

const ABS_X_BIT: u8 = 1 << (ABS_X as u8);
const ABS_Y_BIT: u8 = 1 << (ABS_Y as u8);

// PCI bridge discovery bounds.  Root bus 0 is always reachable through the
// legacy host bridge.  On q35 deployments with PCI expander bridges the extra
// root bus numbers are commonly allocated from this small known set.  If a
// root bus is not listed here, the bounded fallback probes slot 0 on each
// unvisited bus so a root port (QEMU puts the first root port on 00.0) and its
// downstream devices are still found without an exhaustive 256 x 32 scan.
pub(crate) const KNOWN_ADDITIONAL_ROOT_BUSES: &[u8] = &[1, 2, 3, 4];
pub(crate) const MAX_FALLBACK_BRIDGE_BUSES: usize = 8;
const PCI_BRIDGE_BUSES_OFFSET: u8 = 0x18;

/// Mapping service for physical MMIO capability ranges.
///
/// `IdentityMmio` is enough for the UEFI selftest (and kernels that keep a
/// 1:1 physical map).  A kernel with a higher-half direct map can implement
/// this trait to map or translate the BAR pages before returning the CPU
/// virtual pointer used for volatile MMIO accesses.
pub trait MmioMapper {
    /// Translate `phys..phys+length` into a MMIO pointer.
    ///
    /// # Safety
    ///
    /// The caller guarantees the range belongs to a valid PCI BAR for a device
    /// owned by this driver; the implementation must return a pointer that
    /// remains valid for the lifetime of the driver and is legal for volatile
    /// byte/halfword/word/dword/QWORD accesses.
    unsafe fn map_mmio(&self, phys: u64, length: u32) -> Result<*mut u8, Error>;
}

/// Identity mapper for environments where physical addresses are directly
/// accessible (OVMF leaves RAM and BARs identity-mapped after
/// `ExitBootServices`).
#[derive(Clone, Copy, Debug, Default)]
pub struct IdentityMmio;

impl MmioMapper for IdentityMmio {
    unsafe fn map_mmio(&self, phys: u64, length: u32) -> Result<*mut u8, Error> {
        let end = phys
            .checked_add(length as u64)
            .ok_or(Error::MmioMapping)?;
        if phys == 0
            || length == 0
            || phys > usize::MAX as u64
            || end > usize::MAX as u64
            || end <= phys
        {
            return Err(Error::MmioMapping);
        }
        // SAFETY: caller upholds the MmioMapper contract; on x86_64 UEFI the
        // BAR is identity-mapped at its physical address.
        Ok(phys as usize as *mut u8)
    }
}

#[derive(Clone, Copy)]
struct MmioRegion {
    base: *mut u8,
    len: u32,
}

impl fmt::Debug for MmioRegion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MmioRegion")
            .field("base", &self.base)
            .field("len", &self.len)
            .finish()
    }
}

impl MmioRegion {
    #[inline]
    unsafe fn read8(&self, offset: usize) -> u8 {
        // SAFETY: callers only use offsets covered by the validated capability
        // length.
        unsafe { core::ptr::read_volatile(self.base.add(offset)) }
    }

    #[inline]
    unsafe fn write8(&self, offset: usize, value: u8) {
        // SAFETY: same offset invariant as read8.
        unsafe { core::ptr::write_volatile(self.base.add(offset), value) }
    }

    #[inline]
    unsafe fn read16(&self, offset: usize) -> u16 {
        // SAFETY: callers use 2-byte-aligned fields within the capacity.
        u16::from_le(unsafe {
            core::ptr::read_volatile(self.base.add(offset) as *const u16)
        })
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
        // SAFETY: callers use 4-byte-aligned fields within the capacity.
        u32::from_le(unsafe {
            core::ptr::read_volatile(self.base.add(offset) as *const u32)
        })
    }

    #[inline]
    unsafe fn write32(&self, offset: usize, value: u32) {
        // SAFETY: same alignment and bounds invariant as read32.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u32, value.to_le());
        }
    }
}

fn map_range<M: MmioMapper>(mapper: &M, range: PhysRange) -> Option<MmioRegion> {
    if range.length == 0 {
        return None;
    }
    // SAFETY: range comes from a resolved virtio PCI capability; the mapper
    // contract requires the returned pointer to remain valid.
    let base = unsafe { mapper.map_mmio(range.phys, range.length).ok()? };
    if base.is_null() {
        return None;
    }
    Some(MmioRegion {
        base,
        len: range.length,
    })
}

fn query_config(
    common: &MmioRegion,
    device: &MmioRegion,
    select: u8,
    subsel: u8,
    out: &mut [u8],
) -> Result<u8, Error> {
    for _ in 0..CONFIG_GENERATION_RETRIES {
        let generation_before = unsafe { common.read8(COMMON_CONFIG_GENERATION) };
        memory_fence();
        unsafe {
            device.write8(0, select);
            device.write8(1, subsel);
        }
        memory_fence();
        let size = unsafe { device.read8(2) };
        memory_fence();
        let data_room = (device.len as usize).saturating_sub(INPUT_CFG_DATA_OFFSET);
        let count = out.len().min(data_room);
        for (i, slot) in out.iter_mut().enumerate().take(count) {
            *slot = unsafe { device.read8(INPUT_CFG_DATA_OFFSET + i) };
        }
        memory_fence();
        let generation_after = unsafe { common.read8(COMMON_CONFIG_GENERATION) };
        if generation_before == generation_after {
            return Ok(size);
        }
    }
    Err(Error::ConfigTimeout)
}

fn decode_abs_info(bytes: &[u8; 8]) -> AxisCalibration {
    let min = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let max = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    AxisCalibration::new(min, max)
}

fn probe_tablet_config(
    common: &MmioRegion,
    device: &MmioRegion,
) -> Result<Option<(AxisCalibration, AxisCalibration)>, Error> {
    let mut bits = [0u8; 8];
    let size = query_config(
        common,
        device,
        INPUT_CFG_EV_BITS,
        INPUT_CFG_EV_BITS_ABS,
        &mut bits,
    )?;
    if size < 1 || (bits[0] & (ABS_X_BIT | ABS_Y_BIT)) != (ABS_X_BIT | ABS_Y_BIT) {
        return Ok(None);
    }

    let mut x_bytes = [0u8; 8];
    query_config(common, device, INPUT_CFG_ABS_INFO, ABS_X as u8, &mut x_bytes)?;
    let mut y_bytes = [0u8; 8];
    query_config(common, device, INPUT_CFG_ABS_INFO, ABS_Y as u8, &mut y_bytes)?;
    Ok(Some((decode_abs_info(&x_bytes), decode_abs_info(&y_bytes))))
}

fn is_virtio_input_id(device_id: u16) -> bool {
    device_id == VIRTIO_INPUT_MODERN_DEVICE_ID
        || device_id == VIRTIO_INPUT_TRANSITIONAL_DEVICE_ID
}

fn read_ids<B: PciConfigBus + ?Sized>(bus: &B, address: PciAddress) -> (u16, u16) {
    let ids = bus.read32(address, 0x00);
    (ids as u16, (ids >> 16) as u16)
}

fn bridge_secondary<B: PciConfigBus + ?Sized>(
    bus: &B,
    address: PciAddress,
) -> Option<u8> {
    let buses = bus.read32(address, PCI_BRIDGE_BUSES_OFFSET);
    let secondary = ((buses >> 8) & 0xFF) as u8;
    let subordinate = ((buses >> 16) & 0xFF) as u8;
    if secondary == 0 || secondary > subordinate {
        return None;
    }
    Some(secondary)
}

struct BusQueue {
    visited: [bool; 256],
    pending: [u8; 256],
    head: usize,
    tail: usize,
}

impl BusQueue {
    fn new() -> Self {
        Self {
            visited: [false; 256],
            pending: [0u8; 256],
            head: 0,
            tail: 0,
        }
    }

    fn enqueue(&mut self, bus: u8) -> bool {
        if self.visited[bus as usize] || self.tail >= self.pending.len() {
            return false;
        }
        self.visited[bus as usize] = true;
        self.pending[self.tail] = bus;
        self.tail += 1;
        true
    }

    fn pop(&mut self) -> Option<u8> {
        if self.head >= self.tail {
            return None;
        }
        let bus = self.pending[self.head];
        self.head += 1;
        Some(bus)
    }

    fn is_visited(&self, bus: u8) -> bool {
        self.visited[bus as usize]
    }

    fn has_pending(&self) -> bool {
        self.head < self.tail
    }

    fn clear_pending(&mut self) {
        self.head = 0;
        self.tail = 0;
    }
}

fn scan_bus<M: MmioMapper, B: PciConfigBus + ?Sized>(
    bus: u8,
    io: &B,
    mapper: &M,
    queue: &mut BusQueue,
) -> Option<Discovery> {
    for device in 0u8..32 {
        let base_address = PciAddress::new(bus, device, 0);
        let (vendor0, device0) = read_ids(io, base_address);
        if vendor0 == 0xFFFF {
            continue;
        }
        let header0 = io.read8(base_address, PCI_HEADER_TYPE_OFFSET);
        let functions = if header0 & 0x80 != 0 { 8u8 } else { 1u8 };

        for function in 0u8..functions {
            let address = PciAddress::new(bus, device, function);
            let (vendor_id, device_id) = if function == 0 {
                (vendor0, device0)
            } else {
                let ids = read_ids(io, address);
                if ids.0 == 0xFFFF {
                    continue;
                }
                ids
            };

            if vendor_id == VIRTIO_VENDOR_ID {
                if is_virtio_input_id(device_id) {
                    if let Some(discovery) =
                        probe_candidate(io, address, vendor_id, device_id, mapper)
                    {
                        return Some(discovery);
                    }
                }
                // Virtio functions are endpoints, never PCI bridges; skip the
                // extra header/class reads for them.
                continue;
            }

            let header = if function == 0 {
                header0
            } else {
                io.read8(address, PCI_HEADER_TYPE_OFFSET)
            };
            if header & 0x7F == 1 {
                if let Some(secondary) = bridge_secondary(io, address) {
                    queue.enqueue(secondary);
                }
            }
        }
    }
    None
}

fn probe_fallback_slot0<M: MmioMapper, B: PciConfigBus + ?Sized>(
    bus: u8,
    io: &B,
    mapper: &M,
    queue: &mut BusQueue,
) -> Option<Discovery> {
    let address = PciAddress::new(bus, 0, 0);
    let (vendor_id, device_id) = read_ids(io, address);
    if vendor_id == 0xFFFF {
        return None;
    }
    if vendor_id == VIRTIO_VENDOR_ID {
        if is_virtio_input_id(device_id) {
            return probe_candidate(io, address, vendor_id, device_id, mapper);
        }
        return None;
    }
    let header = io.read8(address, PCI_HEADER_TYPE_OFFSET);
    if header & 0x7F == 1 {
        if let Some(secondary) = bridge_secondary(io, address) {
            queue.enqueue(secondary);
        }
    }
    None
}

fn drain_bus_queue<M: MmioMapper, B: PciConfigBus + ?Sized>(
    io: &B,
    mapper: &M,
    queue: &mut BusQueue,
    budget: &mut usize,
    bounded: bool,
) -> Option<Discovery> {
    loop {
        if bounded && *budget == 0 {
            queue.clear_pending();
            return None;
        }
        let bus = queue.pop()?;
        if bounded {
            *budget -= 1;
        }
        if let Some(discovery) = scan_bus(bus, io, mapper, queue) {
            return Some(discovery);
        }
    }
}

fn discover_with_bus<M: MmioMapper, B: PciConfigBus + ?Sized>(
    io: &B,
    mapper: &M,
) -> Option<Discovery> {
    let mut queue = BusQueue::new();
    queue.enqueue(0);

    let mut unlimited = usize::MAX;
    if let Some(discovery) = drain_bus_queue(io, mapper, &mut queue, &mut unlimited, false) {
        return Some(discovery);
    }
    // Only after bus 0 and every bridge-reachable bus below it is exhausted
    // do the known extra root buses need scanning.
    for &extra_root in KNOWN_ADDITIONAL_ROOT_BUSES {
        queue.enqueue(extra_root);
    }
    if let Some(discovery) = drain_bus_queue(io, mapper, &mut queue, &mut unlimited, false) {
        return Some(discovery);
    }

    // The known reachable buses did not expose a tablet.  Probe slot 0 on
    // every still-unvisited bus (bounded to one config read per bus, plus a
    // limited downstream scan when that slot is a bridge).  This catches
    // QEMU pxb/q35 root buses whose bus_nr is outside the known list and whose
    // root port sits at 00.0, without returning to a 256 x 32 scan.
    let mut fallback_budget = MAX_FALLBACK_BRIDGE_BUSES;
    for raw_bus in 0u16..=255 {
        let bus = raw_bus as u8;
        if queue.is_visited(bus) {
            continue;
        }
        if let Some(discovery) = probe_fallback_slot0(bus, io, mapper, &mut queue) {
            return Some(discovery);
        }
        if queue.has_pending() {
            if fallback_budget == 0 {
                queue.clear_pending();
                continue;
            }
            if let Some(discovery) =
                drain_bus_queue(io, mapper, &mut queue, &mut fallback_budget, true)
            {
                return Some(discovery);
            }
        }
    }
    None
}

fn probe_candidate<M: MmioMapper, B: PciConfigBus + ?Sized>(
    io: &B,
    address: PciAddress,
    vendor_id: u16,
    device_id: u16,
    mapper: &M,
) -> Option<Discovery> {
    let function = FunctionConfig { bus: io, address };
    let caps = parse_virtio_caps(&function).ok()?;
    let ranges = resolve_virtio_ranges(&function, &caps).ok()?;
    let common = map_range(mapper, ranges.common)?;
    let notify = map_range(mapper, ranges.notify)?;
    let device_cfg = map_range(mapper, ranges.device)?;
    if (common.base as usize) & 0x3 != 0 || (notify.base as usize) & 0x1 != 0 {
        return None;
    }

    let original_command = function.command();
    let needs_temp_memory = original_command & PCI_COMMAND_MEMORY == 0;
    if needs_temp_memory {
        function.write16(
            crate::pci::PCI_COMMAND_OFFSET,
            original_command | PCI_COMMAND_MEMORY,
        );
        memory_fence();
        if function.command() & PCI_COMMAND_MEMORY == 0 {
            function.restore_command(original_command);
            return None;
        }
    }

    let axes = probe_tablet_config(&common, &device_cfg);

    if needs_temp_memory {
        function.restore_command(original_command);
        memory_fence();
    }

    let (x_axis, y_axis) = axes.ok()??;
    Some(Discovery {
        pci: address,
        vendor_id,
        device_id,
        common,
        notify,
        notify_multiplier: ranges.notify_multiplier,
        x_axis,
        y_axis,
        has_isr: ranges.isr.is_some(),
    })
}

/// A discovered modern virtio-input absolute pointer that has not been claimed
/// or reset yet.
#[derive(Debug)]
pub struct Discovery {
    pci: PciAddress,
    vendor_id: u16,
    device_id: u16,
    common: MmioRegion,
    notify: MmioRegion,
    notify_multiplier: u32,
    x_axis: AxisCalibration,
    y_axis: AxisCalibration,
    has_isr: bool,
}

impl Discovery {
    pub const fn pci_address(&self) -> PciAddress {
        self.pci
    }

    pub const fn vendor_id(&self) -> u16 {
        self.vendor_id
    }

    pub const fn device_id(&self) -> u16 {
        self.device_id
    }

    pub const fn x_axis(&self) -> AxisCalibration {
        self.x_axis
    }

    pub const fn y_axis(&self) -> AxisCalibration {
        self.y_axis
    }

    pub const fn has_isr_capability(&self) -> bool {
        self.has_isr
    }

    /// Initialise the device, negotiate features and queue 0, and return an
    /// active polling driver.
    ///
    /// `queue_size == 0` selects the default 16 descriptors.  Otherwise it
    /// must be a power of two in `1..=256`; the driver uses
    /// `min(requested, device_max)`.
    pub fn init(
        self,
        width: u32,
        height: u32,
        queue_size: u16,
        dma: DmaRegion,
    ) -> Result<VirtioInput, Error> {
        let requested = if queue_size == 0 {
            16
        } else {
            validate_queue_size(queue_size)?
        };
        dma.validate()?;
        let decoder = PointerDecoder::new(self.x_axis, self.y_axis, width, height)?;
        let original_command = PciFunction::new(self.pci).command();

        let mut device = VirtioInput {
            pci: self.pci,
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            x_axis: self.x_axis,
            y_axis: self.y_axis,
            width,
            height,
            queue_size: 0,
            common: self.common,
            notify: self.notify,
            notify_multiplier: self.notify_multiplier,
            notify_offset: 0,
            original_command,
            pci_touched: false,
            mmio_accessible: false,
            active: false,
            queue: None,
            avail_idx: 0,
            last_used_idx: 0,
            decoder,
            stats: DriverStats::default(),
        };
        device.bring_up(requested, dma)?;
        Ok(device)
    }
}

/// Public identity/geometry summary of an active tablet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub pci: PciAddress,
    pub vendor_id: u16,
    pub device_id: u16,
    pub x_axis: AxisCalibration,
    pub y_axis: AxisCalibration,
    pub display_width: u32,
    pub display_height: u32,
    pub queue_size: u16,
}

/// Driver-level counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DriverStats {
    pub used_descriptors: u64,
    pub malformed_events: u64,
    pub notifications: u64,
    pub max_used_batch: u16,
}

/// Result of one non-blocking polling pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollOutcome {
    pub descriptors_recycled: u32,
    pub raw_events: u32,
    pub packets: u32,
    pub dropped: u32,
}

/// Result of polling queue 0 and publishing decoded events to a dispatcher ring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollEnqueueOutcome {
    pub poll: PollOutcome,
    pub enqueued: u32,
}

impl PollOutcome {
    fn merge(&mut self, other: Self) {
        self.descriptors_recycled = self
            .descriptors_recycled
            .saturating_add(other.descriptors_recycled);
        self.raw_events = self.raw_events.saturating_add(other.raw_events);
        self.packets = self.packets.saturating_add(other.packets);
        self.dropped = self.dropped.saturating_add(other.dropped);
    }
}

/// Active polling virtio-input absolute pointer.
pub struct VirtioInput {
    pci: PciAddress,
    vendor_id: u16,
    device_id: u16,
    x_axis: AxisCalibration,
    y_axis: AxisCalibration,
    width: u32,
    height: u32,
    queue_size: u16,
    common: MmioRegion,
    notify: MmioRegion,
    notify_multiplier: u32,
    notify_offset: u32,
    original_command: u16,
    pci_touched: bool,
    mmio_accessible: bool,
    active: bool,
    queue: Option<SplitQueue>,
    avail_idx: u16,
    last_used_idx: u16,
    decoder: PointerDecoder,
    stats: DriverStats,
}

// SAFETY: the driver uniquely owns its mapped MMIO and DMA pointers; every
// operation requires `&mut self`, so moving ownership to one input worker
// thread cannot create concurrent access. The caller must keep the mappings
// valid for the lifetime of the device (as for the existing single-core use).
unsafe impl Send for VirtioInput {}

impl VirtioInput {
    /// Scan reachable PCI buses for a modern virtio-input device exposing both
    /// absolute X and Y axes.
    ///
    /// Discovery starts at root bus 0, follows PCI/PCIe bridges recursively
    /// (secondary bus register of header type 1), and includes the known
    /// additional q35 root buses.  When no tablet is found, a bounded fallback
    /// probes slot 0 of each unvisited bus and follows a bridge found there
    /// (up to the fixed eight-bus fallback budget), avoiding an
    /// exhaustive 256 x 32 scan while still catching extra root buses.
    ///
    /// Keyboards, relative mice and legacy-only functions are left untouched
    /// and skipped.
    pub fn discover<M: MmioMapper>(mapper: &M) -> Result<Option<Discovery>, Error> {
        Ok(discover_with_bus(&PortPciBus, mapper))
    }

    /// Discover and initialise a tablet in one step.
    ///
    /// Returns `Ok(None)` when no absolute-pointer virtio-input device exists,
    /// leaving the caller free to keep using PS/2.  Device/config errors are
    /// returned as `Err` and the device is reset on cleanup.
    pub fn probe<M: MmioMapper>(
        mapper: &M,
        width: u32,
        height: u32,
        queue_size: u16,
        dma: DmaRegion,
    ) -> Result<Option<Self>, Error> {
        match Self::discover(mapper)? {
            Some(discovery) => discovery.init(width, height, queue_size, dma).map(Some),
            None => Ok(None),
        }
    }

    pub const fn info(&self) -> DeviceInfo {
        DeviceInfo {
            pci: self.pci,
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            x_axis: self.x_axis,
            y_axis: self.y_axis,
            display_width: self.width,
            display_height: self.height,
            queue_size: self.queue_size,
        }
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub const fn current(&self) -> PointerPacket {
        self.decoder.current()
    }

    pub const fn decoder_stats(&self) -> DecoderStats {
        self.decoder.stats()
    }

    pub const fn stats(&self) -> DriverStats {
        self.stats
    }

    /// Reconfigure absolute X/Y scaling after a host display-mode switch.
    /// Device features, queue state and raw axis calibration stay untouched;
    /// the decoder re-scales its last raw position into the new extents.
    pub fn set_display_size(&mut self, width: u32, height: u32) -> Result<(), Error> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidDisplaySize);
        }
        self.decoder.set_display_size(width, height)?;
        self.width = width;
        self.height = height;
        Ok(())
    }

    /// Poll queue 0 once without blocking.  Each completed 8-byte event is
    /// decoded; completed descriptors are returned to the available ring and
    /// one notify is sent if anything was consumed.
    pub fn poll_once<F: FnMut(PointerEvent)>(
        &mut self,
        mut on_event: F,
    ) -> Result<PollOutcome, Error> {
        if !self.active {
            return Err(Error::NotReady);
        }
        let queue = self.queue.ok_or(Error::NotReady)?;
        let queue_size = queue.queue_size();
        let used_idx = unsafe { queue.read_used_idx() };
        let delta = used_idx.wrapping_sub(self.last_used_idx) as usize;
        if delta > queue_size as usize {
            return Err(Error::CorruptUsedRing);
        }
        if delta == 0 {
            return Ok(PollOutcome::default());
        }

        // Validate the whole snapshot before mutating ring indices so a
        // corrupt used ring cannot cause out-of-bounds DMA buffer access.
        let mut ring_index = self.last_used_idx;
        for _ in 0..delta {
            let slot = ring_index % queue_size;
            let (id_raw, _len) = unsafe { queue.read_used_entry(slot) };
            if id_raw >= queue_size as u32 {
                return Err(Error::CorruptDescriptor);
            }
            ring_index = ring_index.wrapping_add(1);
        }

        let mut outcome = PollOutcome::default();
        let mut avail_idx = self.avail_idx;
        let mut ring_index = self.last_used_idx;
        for _ in 0..delta {
            let slot = ring_index % queue_size;
            let (id_raw, written_len) = unsafe { queue.read_used_entry(slot) };
            let descriptor_id = id_raw as u16;
            ring_index = ring_index.wrapping_add(1);
            outcome.descriptors_recycled = outcome.descriptors_recycled.saturating_add(1);
            self.stats.used_descriptors = self.stats.used_descriptors.saturating_add(1);

            if written_len == 8 {
                let bytes = unsafe { queue.read_event_bytes(descriptor_id) };
                let raw = RawInputEvent::from_bytes(bytes);
                outcome.raw_events = outcome.raw_events.saturating_add(1);
                if let Some(event) = self.decoder.feed(raw) {
                    match event {
                        PointerEvent::Packet(_) => {
                            outcome.packets = outcome.packets.saturating_add(1);
                        }
                        PointerEvent::SyncDropped => {
                            outcome.dropped = outcome.dropped.saturating_add(1);
                        }
                    }
                    on_event(event);
                }
            } else {
                self.stats.malformed_events = self.stats.malformed_events.saturating_add(1);
            }

            avail_idx = unsafe { queue.stage_available(avail_idx, descriptor_id) };
        }

        self.last_used_idx = ring_index;
        self.avail_idx = avail_idx;
        unsafe { queue.publish_avail_idx(avail_idx) };
        if delta as u16 > self.stats.max_used_batch {
            self.stats.max_used_batch = delta as u16;
        }
        self.notify_queue0()?;
        Ok(outcome)
    }

    /// Poll queue 0 once and publish decoded events into a bounded dispatcher
    /// ring. The device must be owned by an input worker; never call this from
    /// the GUI thread. A full/closed ring is reported after all descriptors
    /// from the poll pass have been recycled back to the device.
    pub fn poll_into<const N: usize>(
        &mut self,
        producer: &mut InputProducer<'_, N>,
    ) -> Result<PollEnqueueOutcome, Error> {
        let mut enqueued = 0u32;
        let mut queue_error: Option<Error> = None;
        let poll = self.poll_once(|event| {
            if queue_error.is_some() {
                return;
            }
            let kind = match event {
                PointerEvent::Packet(packet) => InputEventKind::PointerAbsolute {
                    x: packet.x.min(i32::MAX as u32) as i32,
                    y: packet.y.min(i32::MAX as u32) as i32,
                    wheel: packet.wheel,
                    buttons: packet.buttons.mask(),
                },
                PointerEvent::SyncDropped => InputEventKind::SyncDropped,
            };
            match producer.publish(kind) {
                Ok(()) => enqueued = enqueued.saturating_add(1),
                Err(QueueError::Full) => queue_error = Some(Error::EventQueueFull),
                Err(QueueError::Closed) => queue_error = Some(Error::EventQueueClosed),
                Err(_) => queue_error = Some(Error::NotReady),
            }
        })?;
        if let Some(error) = queue_error {
            return Err(error);
        }
        Ok(PollEnqueueOutcome { poll, enqueued })
    }

    /// Poll repeatedly for up to `max_spins` iterations, stopping early once
    /// any raw event was consumed.
    ///
    /// The wait is explicitly bounded by the caller; the driver has no timer
    /// or scheduler dependency.  A production kernel can instead call
    /// `poll_once` from its timer/IRQ pump.
    pub fn wait_event<F: FnMut(PointerEvent)>(
        &mut self,
        max_spins: u32,
        mut on_event: F,
    ) -> Result<PollOutcome, Error> {
        let mut total = PollOutcome::default();
        for _ in 0..max_spins {
            let outcome = self.poll_once(&mut on_event)?;
            total.merge(outcome);
            if outcome.raw_events != 0 {
                break;
            }
            for _ in 0..16 {
                core::hint::spin_loop();
            }
        }
        Ok(total)
    }

    /// Reset the device and restore the saved PCI command register.
    pub fn shutdown(&mut self) -> Result<(), Error> {
        if !self.pci_touched {
            self.active = false;
            return Ok(());
        }
        let mut result = Ok(());
        if self.mmio_accessible {
            if let Err(error) = self.reset_bounded() {
                result = Err(error);
            }
        }
        self.active = false;
        self.queue = None;
        let command = if result.is_ok() {
            self.original_command
        } else {
            // Never leave bus mastering enabled if reset failed.
            self.original_command & !PCI_COMMAND_BUS_MASTER
        };
        PciFunction::new(self.pci).restore_command(command);
        self.pci_touched = false;
        self.mmio_accessible = false;
        result
    }

    fn bring_up(&mut self, requested_queue: u16, dma: DmaRegion) -> Result<(), Error> {
        let function = PciFunction::new(self.pci);
        self.pci_touched = true;
        let wanted = self.original_command
            | PCI_COMMAND_MEMORY
            | PCI_COMMAND_BUS_MASTER
            | PCI_COMMAND_INTX_DISABLE;
        function.write16(crate::pci::PCI_COMMAND_OFFSET, wanted);
        memory_fence();
        let command = function.command();
        if command & (PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER)
            != (PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER)
        {
            return Err(Error::DeviceStatus);
        }
        self.mmio_accessible = true;

        self.reset_bounded()?;

        self.write_status(STATUS_ACK);
        if self.read_status() & STATUS_ACK == 0 {
            return Err(Error::DeviceStatus);
        }
        let num_queues = unsafe { self.common.read16(COMMON_NUM_QUEUES) };
        if num_queues == 0 {
            return Err(Error::QueueUnavailable);
        }

        self.write_status(STATUS_ACK | STATUS_DRIVER);

        let (_low_features, high_features) = self.read_device_features();
        if high_features & FEATURE_VERSION_1_HIGH == 0 {
            return Err(Error::UnsupportedVersion);
        }
        self.write_driver_features(0, FEATURE_VERSION_1_HIGH);

        self.write_status(STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK);
        let status = self.read_status();
        if status & STATUS_FEATURES_OK == 0 || status & STATUS_FAILED != 0 {
            return Err(Error::FeatureNegotiationFailed);
        }

        unsafe { self.common.write16(COMMON_QUEUE_SELECT, 0) };
        memory_fence();
        let device_max = unsafe { self.common.read16(COMMON_QUEUE_SIZE) };
        if device_max == 0 {
            return Err(Error::QueueUnavailable);
        }
        let capped_max = device_max.min(MAX_QUEUE_SIZE as u16);
        let chosen = validate_queue_size(requested_queue.min(capped_max))?;

        // SAFETY: dma was validated above; device queue is still disabled.
        let queue = unsafe { SplitQueue::new(dma, chosen)? };
        // SAFETY: device DMA is not enabled for queue 0 yet.
        unsafe { queue.initialize_rings() };

        unsafe { self.common.write16(COMMON_QUEUE_SIZE, chosen) };
        self.write_common_u64(COMMON_QUEUE_DESC, queue.desc_phys());
        self.write_common_u64(COMMON_QUEUE_DRIVER, queue.avail_phys());
        self.write_common_u64(COMMON_QUEUE_DEVICE, queue.used_phys());
        memory_fence();
        unsafe { self.common.write16(COMMON_QUEUE_ENABLE, 1) };
        memory_fence();
        if unsafe { self.common.read16(COMMON_QUEUE_ENABLE) } != 1 {
            return Err(Error::QueueSetupFailed);
        }
        let notify_off = unsafe { self.common.read16(COMMON_QUEUE_NOTIFY_OFF) };
        let multiplier = self.notify_multiplier as u64;
        let relative = (notify_off as u64)
            .checked_mul(multiplier)
            .ok_or(Error::QueueSetupFailed)?;
        let end = relative.checked_add(2).ok_or(Error::QueueSetupFailed)?;
        if relative & 1 != 0
            || relative > self.notify.len as u64
            || end > self.notify.len as u64
        {
            return Err(Error::QueueSetupFailed);
        }
        if relative > u32::MAX as u64 {
            return Err(Error::QueueSetupFailed);
        }

        self.write_status(
            STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
        let status = self.read_status();
        if status & STATUS_DRIVER_OK == 0
            || status & STATUS_FEATURES_OK == 0
            || status & STATUS_FAILED != 0
            || status & STATUS_DEVICE_NEEDS_RESET != 0
        {
            return Err(Error::DeviceStatus);
        }

        self.queue = Some(queue);
        self.queue_size = chosen;
        self.avail_idx = chosen;
        self.last_used_idx = 0;
        self.notify_offset = relative as u32;
        self.active = true;
        self.notify_queue0()?;
        Ok(())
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
        for _ in 0..RESET_POLL_LIMIT {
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
        memory_fence();
        unsafe { self.common.write32(COMMON_DEVICE_FEATURE_SELECT, 1) };
        memory_fence();
        let high = unsafe { self.common.read32(COMMON_DEVICE_FEATURE) };
        memory_fence();
        (low, high)
    }

    fn write_driver_features(&self, low: u32, high: u32) {
        unsafe { self.common.write32(COMMON_DRIVER_FEATURE_SELECT, 0) };
        memory_fence();
        unsafe { self.common.write32(COMMON_DRIVER_FEATURE, low) };
        memory_fence();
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

    fn notify_queue0(&mut self) -> Result<(), Error> {
        if !self.active || self.queue.is_none() {
            return Err(Error::NotReady);
        }
        memory_fence();
        let address = unsafe { self.notify.base.add(self.notify_offset as usize) };
        unsafe {
            core::ptr::write_volatile(address as *mut u16, 0u16.to_le());
        }
        self.stats.notifications = self.stats.notifications.saturating_add(1);
        Ok(())
    }
}

impl Drop for VirtioInput {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::{Cell, RefCell};
    use std::boxed::Box;
    use std::vec::Vec;

    use crate::event::{
        Buttons, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, EV_KEY, EV_REL, EV_SYN, REL_WHEEL, SYN_DROPPED,
        SYN_REPORT,
    };
    use crate::queue::{DMA_REGION_SIZE, EVENT_OFFSET, USED_OFFSET};
    use rustos_drivers::input::{
        InputChannel, InputSource, INPUT_BUTTON_LEFT, INPUT_BUTTON_RIGHT,
    };

    const MOCK_BAR_BASE: u64 = 0x8000_0000;
    const MOCK_BAR_STRIDE: u64 = 0x1_0000;
    const MOCK_COMMON_OFF: u32 = 0x1000;
    const MOCK_NOTIFY_OFF: u32 = 0x2000;
    const MOCK_DEVICE_OFF: u32 = 0x3000;
    const MOCK_ISR_OFF: u32 = 0x4000;

    #[repr(C, align(4096))]
    struct MockMmio {
        bytes: [u8; 0x400],
    }

    struct MockFunction {
        address: PciAddress,
        config: [u8; 256],
    }

    struct MockBus {
        functions: RefCell<Vec<MockFunction>>,
        reads: Cell<u64>,
        writes: Cell<u64>,
    }

    impl MockBus {
        fn new() -> Self {
            Self {
                functions: RefCell::new(Vec::new()),
                reads: Cell::new(0),
                writes: Cell::new(0),
            }
        }

        fn add(&self, address: PciAddress, config: [u8; 256]) {
            self.functions
                .borrow_mut()
                .push(MockFunction { address, config });
        }

        fn reset_counts(&self) {
            self.reads.set(0);
            self.writes.set(0);
        }

        fn reads(&self) -> u64 {
            self.reads.get()
        }

        fn writes(&self) -> u64 {
            self.writes.get()
        }

        fn command(&self, address: PciAddress) -> Option<u16> {
            let functions = self.functions.borrow();
            let function = functions.iter().find(|f| f.address == address)?;
            Some(u16::from_le_bytes([
                function.config[0x04],
                function.config[0x05],
            ]))
        }
    }

    impl PciConfigBus for MockBus {
        fn read8(&self, address: PciAddress, offset: u8) -> u8 {
            self.reads.set(self.reads.get() + 1);
            let off = offset as usize;
            if off >= 256 {
                return 0xFF;
            }
            let functions = self.functions.borrow();
            match functions.iter().find(|f| f.address == address) {
                Some(function) => function.config[off],
                None => 0xFF,
            }
        }

        fn read16(&self, address: PciAddress, offset: u8) -> u16 {
            self.reads.set(self.reads.get() + 1);
            let off = offset as usize;
            if off + 2 > 256 {
                return 0xFFFF;
            }
            let functions = self.functions.borrow();
            match functions.iter().find(|f| f.address == address) {
                Some(function) => {
                    u16::from_le_bytes([function.config[off], function.config[off + 1]])
                }
                None => 0xFFFF,
            }
        }

        fn read32(&self, address: PciAddress, offset: u8) -> u32 {
            self.reads.set(self.reads.get() + 1);
            let off = offset as usize;
            if off + 4 > 256 {
                return 0xFFFF_FFFF;
            }
            let functions = self.functions.borrow();
            match functions.iter().find(|f| f.address == address) {
                Some(function) => u32::from_le_bytes([
                    function.config[off],
                    function.config[off + 1],
                    function.config[off + 2],
                    function.config[off + 3],
                ]),
                None => 0xFFFF_FFFF,
            }
        }

        fn write16(&self, address: PciAddress, offset: u8, value: u16) {
            self.writes.set(self.writes.get() + 1);
            let off = offset as usize;
            if off + 2 > 256 {
                return;
            }
            let mut functions = self.functions.borrow_mut();
            if let Some(function) = functions.iter_mut().find(|f| f.address == address) {
                let bytes = value.to_le_bytes();
                function.config[off] = bytes[0];
                function.config[off + 1] = bytes[1];
            }
        }
    }

    struct MockMapper {
        mmios: Vec<usize>,
    }

    impl MmioMapper for MockMapper {
        unsafe fn map_mmio(&self, phys: u64, length: u32) -> Result<*mut u8, Error> {
            let relative = phys
                .checked_sub(MOCK_BAR_BASE)
                .ok_or(Error::MmioMapping)?;
            let index = (relative / MOCK_BAR_STRIDE) as usize;
            let offset = (relative % MOCK_BAR_STRIDE) as usize;
            let local = match offset as u32 {
                MOCK_COMMON_OFF => 0x000,
                MOCK_NOTIFY_OFF => 0x100,
                MOCK_DEVICE_OFF => 0x200,
                MOCK_ISR_OFF => 0x300,
                _ => return Err(Error::MmioMapping),
            };
            if local + length as usize > 0x400 {
                return Err(Error::MmioMapping);
            }
            let base = *self.mmios.get(index).ok_or(Error::MmioMapping)? as *mut u8;
            // SAFETY: test-owned heap allocation of 0x400 aligned bytes.
            Ok(unsafe { base.add(local) })
        }
    }

    struct MockWorld {
        bus: MockBus,
        mmios: Vec<Box<MockMmio>>,
    }

    fn put16(config: &mut [u8; 256], offset: usize, value: u16) {
        let bytes = value.to_le_bytes();
        config[offset] = bytes[0];
        config[offset + 1] = bytes[1];
    }

    fn put32(config: &mut [u8; 256], offset: usize, value: u32) {
        config[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn add_vendor_cap(
        config: &mut [u8; 256],
        at: usize,
        next: u8,
        cfg_type: u8,
        bar: u8,
        offset: u32,
        length: u32,
        multiplier: Option<u32>,
    ) {
        config[at] = 0x09;
        config[at + 1] = next;
        config[at + 2] = if multiplier.is_some() { 20 } else { 16 };
        config[at + 3] = cfg_type;
        config[at + 4] = bar;
        put32(config, at + 8, offset);
        put32(config, at + 12, length);
        if let Some(value) = multiplier {
            put32(config, at + 16, value);
        }
    }

    fn endpoint_config(vendor: u16, device: u16, class: u32, header: u8) -> [u8; 256] {
        let mut config = [0u8; 256];
        put16(&mut config, 0x00, vendor);
        put16(&mut config, 0x02, device);
        put16(&mut config, 0x04, 0x0007);
        put32(&mut config, 0x08, class);
        config[0x0E] = header;
        config
    }

    fn bridge_config(secondary: u8, subordinate: u8) -> [u8; 256] {
        let mut config = endpoint_config(0x8086, 0x1111, 0x0604_0000, 1);
        let buses = (secondary as u32) << 8 | (subordinate as u32) << 16;
        put32(&mut config, 0x18, buses);
        config
    }

    fn virtio_input_config(bar_base: u32, command: u16) -> [u8; 256] {
        let mut config = [0u8; 256];
        put16(&mut config, 0x00, VIRTIO_VENDOR_ID);
        put16(&mut config, 0x02, VIRTIO_INPUT_MODERN_DEVICE_ID);
        put16(&mut config, 0x04, command);
        put16(&mut config, 0x06, 0x0010); // capabilities present
        put32(&mut config, 0x08, 0x0980_0001);
        config[0x34] = 0x40;
        put32(&mut config, 0x14, bar_base); // BAR1: 32-bit MMIO
        add_vendor_cap(
            &mut config,
            0x40,
            0x50,
            crate::pci::VIRTIO_PCI_CAP_COMMON_CFG,
            1,
            MOCK_COMMON_OFF,
            0x100,
            None,
        );
        add_vendor_cap(
            &mut config,
            0x50,
            0x60,
            crate::pci::VIRTIO_PCI_CAP_DEVICE_CFG,
            1,
            MOCK_DEVICE_OFF,
            0x100,
            None,
        );
        add_vendor_cap(
            &mut config,
            0x60,
            0x80,
            crate::pci::VIRTIO_PCI_CAP_NOTIFY_CFG,
            1,
            MOCK_NOTIFY_OFF,
            0x100,
            Some(4),
        );
        add_vendor_cap(
            &mut config,
            0x80,
            0,
            crate::pci::VIRTIO_PCI_CAP_ISR_CFG,
            1,
            MOCK_ISR_OFF,
            1,
            None,
        );
        config
    }

    impl MockWorld {
        fn new() -> Self {
            Self {
                bus: MockBus::new(),
                mmios: Vec::new(),
            }
        }

        fn add_virtio_input(&mut self, address: PciAddress, tablet: bool, command: u16) {
            let index = self.mmios.len();
            let mut mmio = Box::new(MockMmio {
                bytes: [0u8; 0x400],
            });
            let device = &mut mmio.bytes[0x200..0x400];
            device[2] = 8; // config.size for EV_BITS
            if tablet {
                // EV_BITS: ABS_X | ABS_Y in byte 0; ABS_INFO interprets the
                // same 8 bytes as signed min=3, max=32767 for both axes.
                device[8..16].copy_from_slice(&[3, 0, 0, 0, 0xFF, 0x7F, 0, 0]);
            }
            self.mmios.push(mmio);
            let bar_base = MOCK_BAR_BASE as u32 + index as u32 * MOCK_BAR_STRIDE as u32;
            self.bus
                .add(address, virtio_input_config(bar_base, command));
        }

        fn add_endpoint(&self, address: PciAddress, vendor: u16, device: u16, class: u32, header: u8) {
            self.bus
                .add(address, endpoint_config(vendor, device, class, header));
        }

        fn add_bridge(&self, address: PciAddress, secondary: u8, subordinate: u8) {
            self.bus
                .add(address, bridge_config(secondary, subordinate));
        }

        fn mapper(&self) -> MockMapper {
            MockMapper {
                mmios: self
                    .mmios
                    .iter()
                    .map(|mmio| (&**mmio as *const MockMmio) as usize)
                    .collect(),
            }
        }

        fn add_q35_base(&mut self) {
            self.add_endpoint(PciAddress::new(0, 0, 0), 0x8086, 0x29C0, 0x0600_0000, 0);
            self.add_endpoint(PciAddress::new(0, 1, 0), 0x1234, 0x1111, 0x0300_0000, 0);
            self.add_endpoint(PciAddress::new(0, 31, 0), 0x8086, 0x2918, 0x0601_0000, 0);
            self.add_endpoint(PciAddress::new(0, 31, 2), 0x8086, 0x2922, 0x0106_0100, 0);
            self.add_endpoint(PciAddress::new(0, 31, 3), 0x8086, 0x2930, 0x0C05_0000, 0);
        }
    }

    #[test]
    fn abs_info_is_signed_little_endian() {
        let mut bytes = [0u8; 8];
        bytes[..4].copy_from_slice(&(-120i32).to_le_bytes());
        bytes[4..].copy_from_slice(&32_767i32.to_le_bytes());
        assert_eq!(decode_abs_info(&bytes), AxisCalibration::new(-120, 32_767));
    }

    #[test]
    fn identity_mapper_rejects_zero_and_overflow() {
        let mapper = IdentityMmio;
        assert!(unsafe { mapper.map_mmio(0, 4) }.is_err());
        assert!(unsafe { mapper.map_mmio(1, 4) }.is_ok());
        assert!(unsafe { mapper.map_mmio(u64::MAX, 4) }.is_err());
    }

    #[test]
    fn q35_tablet_on_root_bus_found_with_bounded_reads() {
        let mut world = MockWorld::new();
        world.add_q35_base();
        world.add_virtio_input(PciAddress::new(0, 2, 0), false, 0x0007);
        world.add_virtio_input(PciAddress::new(0, 3, 0), false, 0x0007);
        world.add_virtio_input(PciAddress::new(0, 4, 0), true, 0x0007);
        let mapper = world.mapper();
        world.bus.reset_counts();

        let found = discover_with_bus(&world.bus, &mapper).expect("tablet");
        assert_eq!(found.pci_address(), PciAddress::new(0, 4, 0));
        assert_eq!(found.x_axis(), AxisCalibration::new(3, 32_767));
        assert_eq!(found.y_axis(), AxisCalibration::new(3, 32_767));
        let reads = world.bus.reads();
        assert!(reads <= 180, "tablet discovery read {} config cycles", reads);
        assert_eq!(world.bus.writes(), 0);
        std::println!("PROFILE root-tablet reads={} writes=0", reads);
    }

    #[test]
    fn q35_absent_tablet_stops_at_known_buses_plus_bounded_fallback() {
        let mut world = MockWorld::new();
        world.add_q35_base();
        world.add_virtio_input(PciAddress::new(0, 2, 0), false, 0x0007);
        world.add_virtio_input(PciAddress::new(0, 3, 0), false, 0x0007);
        let mapper = world.mapper();
        world.bus.reset_counts();

        assert!(discover_with_bus(&world.bus, &mapper).is_none());
        let reads = world.bus.reads();
        // Exhaustive 256 x 32 vendor probes would be at least 8192 reads.
        assert!(reads < 650, "absent discovery read {} config cycles", reads);
        assert!(reads * 16 < 256 * 32, "not enough savings: {} reads", reads);
        assert_eq!(world.bus.writes(), 0);
        std::println!("PROFILE absent reads={} writes={}", reads, world.bus.writes());
    }

    #[test]
    fn follows_pci_bridge_and_nested_bridge_to_tablet() {
        let mut world = MockWorld::new();
        world.add_q35_base();
        world.add_bridge(PciAddress::new(0, 28, 0), 5, 7);
        world.add_bridge(PciAddress::new(5, 1, 0), 6, 6);
        world.add_virtio_input(PciAddress::new(6, 2, 0), true, 0x0007);
        let mapper = world.mapper();
        world.bus.reset_counts();

        let found = discover_with_bus(&world.bus, &mapper).expect("tablet behind nested bridges");
        assert_eq!(found.pci_address(), PciAddress::new(6, 2, 0));
        let reads = world.bus.reads();
        assert!(reads <= 240, "bridge discovery read {} config cycles", reads);
        assert_eq!(world.bus.writes(), 0);
        std::println!("PROFILE bridge reads={}", reads);
    }

    #[test]
    fn known_extra_root_bus_and_fallback_root_bus_are_reached() {
        // Known extra root bus (q35 pxb bus_nr = 2) with a root port at 00.0
        // whose downstream bus has the tablet.
        let mut known = MockWorld::new();
        known.add_q35_base();
        known.add_bridge(PciAddress::new(2, 0, 0), 3, 3);
        known.add_virtio_input(PciAddress::new(3, 0, 0), true, 0x0007);
        let mapper = known.mapper();
        known.bus.reset_counts();
        let found = discover_with_bus(&known.bus, &mapper).expect("known root bus");
        assert_eq!(found.pci_address(), PciAddress::new(3, 0, 0));
        std::println!("PROFILE known-root reads={}", known.bus.reads());

        // Unknown root bus number: bounded fallback probes slot 0, sees the
        // root port, and then scans the downstream bus.
        let mut fallback = MockWorld::new();
        fallback.add_q35_base();
        fallback.add_bridge(PciAddress::new(77, 0, 0), 78, 78);
        fallback.add_virtio_input(PciAddress::new(78, 2, 0), true, 0x0007);
        let mapper = fallback.mapper();
        fallback.bus.reset_counts();
        let found = discover_with_bus(&fallback.bus, &mapper).expect("fallback root bus");
        assert_eq!(found.pci_address(), PciAddress::new(78, 2, 0));
        let reads = fallback.bus.reads();
        assert!(reads < 700, "fallback discovery read {} config cycles", reads);
        std::println!("PROFILE fallback-bridge reads={}", reads);
    }

    #[test]
    fn fallback_finds_direct_tablet_on_unlisted_root_bus_slot0() {
        let mut world = MockWorld::new();
        world.add_q35_base();
        world.add_virtio_input(PciAddress::new(42, 0, 0), true, 0x0007);
        let mapper = world.mapper();
        world.bus.reset_counts();
        let found = discover_with_bus(&world.bus, &mapper).expect("direct root bus tablet");
        assert_eq!(found.pci_address(), PciAddress::new(42, 0, 0));
        assert!(world.bus.reads() < 650);
    }

    #[test]
    fn multifunction_function_scan_finds_tablet_on_function_one() {
        let mut world = MockWorld::new();
        world.add_endpoint(PciAddress::new(0, 0, 0), 0x8086, 0x29C0, 0x0600_0000, 0);
        world.add_endpoint(PciAddress::new(0, 2, 0), 0x8086, 0x1234, 0x0200_0000, 0x80);
        world.add_virtio_input(PciAddress::new(0, 2, 1), true, 0x0007);
        let mapper = world.mapper();
        let found = discover_with_bus(&world.bus, &mapper).expect("function one tablet");
        assert_eq!(found.pci_address(), PciAddress::new(0, 2, 1));
    }

    #[test]
    fn temporary_memory_decode_is_restored_for_found_and_skipped_devices() {
        let mut world = MockWorld::new();
        world.add_q35_base();
        world.add_virtio_input(PciAddress::new(0, 2, 0), false, 0x0000);
        world.add_virtio_input(PciAddress::new(0, 3, 0), true, 0x0000);
        let mapper = world.mapper();
        world.bus.reset_counts();

        let found = discover_with_bus(&world.bus, &mapper).expect("tablet");
        assert_eq!(found.pci_address(), PciAddress::new(0, 3, 0));
        assert_eq!(world.bus.command(PciAddress::new(0, 2, 0)), Some(0x0000));
        assert_eq!(world.bus.command(PciAddress::new(0, 3, 0)), Some(0x0000));
        assert!(world.bus.writes() >= 4);
    }

    #[test]
    fn invalid_bridge_ranges_do_not_loop_or_expand_scan() {
        let mut world = MockWorld::new();
        world.add_q35_base();
        world.add_bridge(PciAddress::new(0, 20, 0), 0, 255);
        world.add_bridge(PciAddress::new(0, 21, 0), 9, 8);
        let mapper = world.mapper();
        world.bus.reset_counts();
        assert!(discover_with_bus(&world.bus, &mapper).is_none());
        assert!(world.bus.reads() < 650);
    }

    #[test]
    fn fallback_bridge_scan_budget_is_enforced() {
        let mut world = MockWorld::new();
        world.add_q35_base();
        for bus in 5u8..=30 {
            world.add_bridge(PciAddress::new(bus, 0, 0), bus + 1, bus + 1);
        }
        world.add_virtio_input(PciAddress::new(31, 2, 0), true, 0x0007);
        let mapper = world.mapper();
        world.bus.reset_counts();
        // The chain is longer than the bounded fallback budget: discovery
        // must stop rather than follow arbitrarily many fallback bridges.
        assert!(discover_with_bus(&world.bus, &mapper).is_none());
        let reads = world.bus.reads();
        assert!(reads < 950, "bounded fallback used {} reads", reads);
        std::println!("PROFILE bounded-fallback-chain reads={}", reads);
    }

    const TEST_DMA_PHYS: u64 = 0x1000_0000;

    #[repr(C, align(4096))]
    struct TestDma([u8; DMA_REGION_SIZE]);

    /// Self-contained pollable driver with a fake device-owned used ring.
    /// The fixture plays the device role: it writes event buffers and used
    /// entries, then advances `used.idx` exactly as virtio would.
    struct PollFixture {
        input: VirtioInput,
        _scratch: Box<[u8; 32]>,
        _storage: Box<TestDma>,
        next_desc: u32,
        used_count: u32,
    }

    impl PollFixture {
        fn new(queue_size: u16, width: u32, height: u32) -> Self {
            let mut storage = Box::new(TestDma([0u8; DMA_REGION_SIZE]));
            // SAFETY: fixture-owned page-aligned storage outlives the driver.
            let dma = unsafe {
                DmaRegion::new(
                    storage.0.as_mut_ptr(),
                    TEST_DMA_PHYS,
                    DMA_REGION_SIZE,
                )
            };
            // SAFETY: device DMA is inactive before initialize_rings.
            let queue = unsafe { SplitQueue::new(dma, queue_size).unwrap() };
            // SAFETY: freshly zeroed DMA storage and valid queue size.
            unsafe { queue.initialize_rings() };

            let mut scratch = Box::new([0u8; 32]);
            let scratch_ptr = scratch.as_mut_ptr();
            let common = MmioRegion {
                base: scratch_ptr,
                len: 32,
            };
            let notify = MmioRegion {
                base: scratch_ptr,
                len: 32,
            };
            let x_axis = AxisCalibration::new(0, 32_767);
            let y_axis = AxisCalibration::new(0, 32_767);
            let decoder =
                PointerDecoder::new(x_axis, y_axis, width, height).expect("valid test display");
            let input = VirtioInput {
                pci: PciAddress::new(0, 2, 0),
                vendor_id: VIRTIO_VENDOR_ID,
                device_id: VIRTIO_INPUT_MODERN_DEVICE_ID,
                x_axis,
                y_axis,
                width,
                height,
                queue_size,
                common,
                notify,
                notify_multiplier: 1,
                notify_offset: 0,
                original_command: 0,
                pci_touched: false,
                mmio_accessible: false,
                active: true,
                queue: Some(queue),
                avail_idx: queue_size,
                last_used_idx: 0,
                decoder,
                stats: DriverStats::default(),
            };
            Self {
                input,
                _scratch: scratch,
                _storage: storage,
                next_desc: 0,
                used_count: 0,
            }
        }

        fn complete(&mut self, event: RawInputEvent, written_len: u32) {
            let queue = self.input.queue.expect("fixture queue");
            let queue_size = queue.queue_size();
            let descriptor = (self.next_desc % u32::from(queue_size)) as u16;
            self.next_desc = self.next_desc.wrapping_add(1);
            let used_slot = (self.used_count % u32::from(queue_size)) as usize;
            let entry = USED_OFFSET + 4 + used_slot * 8;
            let bytes = event.to_bytes();
            let base = self._storage.0.as_mut_ptr();
            // SAFETY: descriptor < queue_size, event buffer and used entry are
            // inside the fixture-owned DMA region, and offsets are aligned.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    base.add(EVENT_OFFSET + usize::from(descriptor) * 8),
                    8,
                );
                core::ptr::write_volatile(
                    base.add(entry) as *mut u32,
                    u32::from(descriptor).to_le(),
                );
                core::ptr::write_volatile(base.add(entry + 4) as *mut u32, written_len.to_le());
                crate::memory_fence();
                self.used_count = self.used_count.wrapping_add(1);
                core::ptr::write_volatile(
                    base.add(USED_OFFSET + 2) as *mut u16,
                    (self.used_count as u16).to_le(),
                );
            }
        }

        fn complete_packet(&mut self, x: i32, y: i32, buttons: Buttons, wheel: i32) {
            self.complete(
                RawInputEvent {
                    kind: EV_ABS,
                    code: ABS_X,
                    value: x,
                },
                8,
            );
            self.complete(
                RawInputEvent {
                    kind: EV_ABS,
                    code: ABS_Y,
                    value: y,
                },
                8,
            );
            if buttons.left {
                self.complete(
                    RawInputEvent {
                        kind: EV_KEY,
                        code: BTN_LEFT,
                        value: 1,
                    },
                    8,
                );
            }
            if buttons.right {
                self.complete(
                    RawInputEvent {
                        kind: EV_KEY,
                        code: BTN_RIGHT,
                        value: 1,
                    },
                    8,
                );
            }
            if buttons.middle {
                self.complete(
                    RawInputEvent {
                        kind: EV_KEY,
                        code: BTN_MIDDLE,
                        value: 1,
                    },
                    8,
                );
            }
            if wheel != 0 {
                self.complete(
                    RawInputEvent {
                        kind: EV_REL,
                        code: REL_WHEEL,
                        value: wheel,
                    },
                    8,
                );
            }
            self.complete(
                RawInputEvent {
                    kind: EV_SYN,
                    code: SYN_REPORT,
                    value: 0,
                },
                8,
            );
        }
    }

    #[test]
    fn poll_into_publishes_normalized_absolute_pointer() {
        let channel = InputChannel::<4>::new();
        let (mut producer, mut consumer) =
            channel.split(InputSource::VirtioTablet, 7).unwrap();
        let mut fixture = PollFixture::new(8, 1024, 768);
        fixture.complete_packet(
            32_767,
            16_384,
            Buttons {
                left: true,
                right: true,
                middle: false,
            },
            -2,
        );

        let result = fixture.input.poll_into(&mut producer).expect("poll");
        assert_eq!(result.poll.descriptors_recycled, 6);
        assert_eq!(result.poll.raw_events, 6);
        assert_eq!(result.poll.packets, 1);
        assert_eq!(result.poll.dropped, 0);
        assert_eq!(result.enqueued, 1);
        assert_eq!(fixture.input.last_used_idx, 6);
        assert_eq!(fixture.input.avail_idx, 14);
        assert_eq!(fixture.input.stats().used_descriptors, 6);
        assert_eq!(fixture.input.stats().notifications, 1);

        let mut seen = None;
        let (wakes, outcome) = consumer.dispatcher_turn(8, |event| seen = Some(event));
        assert_eq!(wakes, 1);
        assert_eq!(outcome.popped, 1);
        assert!(!outcome.budget_exhausted);
        assert!(!outcome.closed);
        let event = seen.expect("enqueued event");
        assert_eq!(event.device.source, InputSource::VirtioTablet);
        assert_eq!(event.device.instance, 7);
        assert_eq!(event.sequence, 0);
        assert_eq!(
            event.kind,
            InputEventKind::PointerAbsolute {
                x: 1023,
                y: 383,
                wheel: -2,
                buttons: INPUT_BUTTON_LEFT | INPUT_BUTTON_RIGHT,
            }
        );
        assert_eq!(consumer.try_pop(), Err(QueueError::Empty));
    }

    #[test]
    fn poll_into_maps_syn_dropped_to_sync_event() {
        let channel = InputChannel::<4>::new();
        let (mut producer, mut consumer) =
            channel.split(InputSource::VirtioTablet, 2).unwrap();
        let mut fixture = PollFixture::new(8, 1024, 768);
        fixture.complete(
            RawInputEvent {
                kind: EV_SYN,
                code: SYN_DROPPED,
                value: 0,
            },
            8,
        );

        let result = fixture.input.poll_into(&mut producer).expect("poll");
        assert_eq!(result.poll.descriptors_recycled, 1);
        assert_eq!(result.poll.raw_events, 1);
        assert_eq!(result.poll.packets, 0);
        assert_eq!(result.poll.dropped, 1);
        assert_eq!(result.enqueued, 1);
        let event = consumer.try_pop().expect("sync dropped event");
        assert_eq!(event.sequence, 0);
        assert_eq!(event.kind, InputEventKind::SyncDropped);
    }

    #[test]
    fn poll_into_recycles_across_used_ring_wrap_and_advances_sequence() {
        let channel = InputChannel::<4>::new();
        let (mut producer, mut consumer) =
            channel.split(InputSource::VirtioTablet, 0).unwrap();
        let mut fixture = PollFixture::new(4, 1024, 768);
        fixture.complete_packet(0, 0, Buttons::default(), 0);
        let first = fixture.input.poll_into(&mut producer).expect("first poll");
        assert_eq!(first.poll.descriptors_recycled, 3);
        assert_eq!(fixture.input.avail_idx, 7);

        // The second batch starts at descriptor 3, then wraps through the
        // recycled descriptors 0 and 1; the used ring wraps as well.
        fixture.complete_packet(32_767, 32_767, Buttons::default(), 0);
        let second = fixture.input.poll_into(&mut producer).expect("second poll");
        assert_eq!(second.poll.descriptors_recycled, 3);
        assert_eq!(fixture.input.last_used_idx, 6);
        assert_eq!(fixture.input.avail_idx, 10);
        assert_eq!(fixture.input.stats().used_descriptors, 6);

        let event_zero = consumer.try_pop().expect("first packet");
        let event_one = consumer.try_pop().expect("second packet");
        assert_eq!(event_zero.sequence, 0);
        assert_eq!(event_one.sequence, 1);
        assert_eq!(
            event_zero.kind,
            InputEventKind::PointerAbsolute {
                x: 0,
                y: 0,
                wheel: 0,
                buttons: 0,
            }
        );
        assert_eq!(
            event_one.kind,
            InputEventKind::PointerAbsolute {
                x: 1023,
                y: 767,
                wheel: 0,
                buttons: 0,
            }
        );
    }

    #[test]
    fn poll_into_full_ring_reports_backpressure_after_recycling_descriptors() {
        let channel = InputChannel::<1>::new();
        let (mut producer, mut consumer) =
            channel.split(InputSource::VirtioTablet, 0).unwrap();
        let mut fixture = PollFixture::new(8, 1024, 768);
        fixture.complete_packet(0, 32_767, Buttons::default(), 0);
        fixture.complete_packet(32_767, 0, Buttons::default(), 0);

        assert_eq!(
            fixture.input.poll_into(&mut producer),
            Err(Error::EventQueueFull)
        );
        // Dispatcher backpressure must not leak DMA descriptors: all six
        // used entries were consumed and returned to the available ring.
        assert_eq!(fixture.input.last_used_idx, 6);
        assert_eq!(fixture.input.avail_idx, 14);
        assert_eq!(fixture.input.stats().used_descriptors, 6);
        assert_eq!(fixture.input.stats().malformed_events, 0);
        assert_eq!(fixture.input.stats().notifications, 1);

        let event = consumer.try_pop().expect("first packet buffered");
        assert_eq!(event.sequence, 0);
        assert_eq!(
            event.kind,
            InputEventKind::PointerAbsolute {
                x: 0,
                y: 767,
                wheel: 0,
                buttons: 0,
            }
        );
        // The second packet could not enter the full ring and was not
        // silently overwritten or queued.
        assert_eq!(consumer.try_pop(), Err(QueueError::Empty));
    }

    #[test]
    fn poll_into_closed_ring_reports_closed_after_recycling_descriptors() {
        let channel = InputChannel::<4>::new();
        let (mut producer, mut consumer) =
            channel.split(InputSource::VirtioTablet, 0).unwrap();
        let mut fixture = PollFixture::new(8, 1024, 768);
        fixture.complete_packet(16_384, 16_384, Buttons::default(), 0);
        producer.close();

        assert_eq!(
            fixture.input.poll_into(&mut producer),
            Err(Error::EventQueueClosed)
        );
        assert_eq!(fixture.input.last_used_idx, 3);
        assert_eq!(fixture.input.avail_idx, 11);
        assert_eq!(fixture.input.stats().used_descriptors, 3);
        assert_eq!(consumer.try_pop(), Err(QueueError::Closed));
    }
}
