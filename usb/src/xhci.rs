//! xHCI controller bring-up, command/event/transfer rings, enumeration and
//! minimal class transports for HID and UVC.

use core::fmt;
use core::sync::atomic::{fence, Ordering};

use crate::descriptor::{
    config_total_length, parse_config, ConfigInfo, DeviceDescriptor, EndpointInfo, CLASS_HID,
    PROTOCOL_HID_KEYBOARD, PROTOCOL_HID_MOUSE, REQUEST_GET_DESCRIPTOR,
    REQUEST_SET_CONFIGURATION, REQUEST_SET_IDLE, REQUEST_SET_PROTOCOL, SUBCLASS_HID_BOOT,
};
use crate::dma::{DmaArena, DmaBlock, DmaRegion, DMA_ALIGN};
use crate::error::{Result, UsbError};
use crate::hid::{HidDecoder, HidReportDescriptor};
pub use crate::hid::HidEvent;
use crate::uvc::{UvcControl, UvcInfo, UvcProbeCommit};

// Re-export HidEvent at this module path for kernel adapter convenience.
pub use crate::hid::HidEvent as Event;

pub const MAX_DEVICES: usize = 8;
pub const MAX_PORTS: usize = 64;
pub const MAX_HID_PER_SLOT: usize = 2;
pub const MAX_HID_EVENTS: usize = 32;
pub const MAX_ENUM_ERRORS: usize = MAX_DEVICES;
const MAX_PORT_ATTEMPTS: u8 = 3;
const PORT_RETRY_DELAY: u8 = 8;
const MAX_SCRATCHPADS: usize = 64;
const CMD_RING_TRBS: usize = 64;
const EVENT_RING_TRBS: usize = 256;
const CTRL_RING_TRBS: usize = 32;
const HID_RING_TRBS: usize = 32;
const HID_BUFFERS: usize = 8;
const HID_REPORT_MAX: usize = 64;
const ISO_RING_TRBS: usize = 32;
const ISO_PACKETS: usize = 8;
const ISO_BUFFER_STRIDE: usize = 4096;
const MAX_ISO_PACKET: usize = ISO_BUFFER_STRIDE;
const MAX_CONFIG_BYTES_FOR_UVC: usize = 4096;

const PORTSC_CCS: u32 = 1 << 0;
const PORTSC_PED: u32 = 1 << 1;
const PORTSC_OCA: u32 = 1 << 3;
const PORTSC_PR: u32 = 1 << 4;
const PORTSC_PLS_MASK: u32 = 0xf << 5;
const PORTSC_PP: u32 = 1 << 9;
const PORTSC_PIC_MASK: u32 = 0x3 << 14;
const PORTSC_LWS: u32 = 1 << 16;
const PORTSC_CSC: u32 = 1 << 17;
const PORTSC_PEC: u32 = 1 << 18;
const PORTSC_WRC: u32 = 1 << 19;
const PORTSC_OCC: u32 = 1 << 20;
const PORTSC_PRC: u32 = 1 << 21;
const PORTSC_PLC: u32 = 1 << 22;
const PORTSC_CEC: u32 = 1 << 23;
const PORTSC_CHANGE_BITS: u32 =
    PORTSC_CSC | PORTSC_PEC | PORTSC_WRC | PORTSC_OCC | PORTSC_PRC | PORTSC_PLC | PORTSC_CEC;
const PORTSC_WAKE_BITS: u32 = (1 << 25) | (1 << 26) | (1 << 27);
const PORTSC_SPEED_SHIFT: u32 = 10;
const PORTSC_SPEED_MASK: u32 = 0xf << PORTSC_SPEED_SHIFT;

const USBCMD_RS: u32 = 1 << 0;
const USBCMD_HCRST: u32 = 1 << 1;
const USBSTS_HCH: u32 = 1 << 0;
const USBSTS_HSE: u32 = 1 << 2;
const USBSTS_EINT: u32 = 1 << 3;
const USBSTS_PCD: u32 = 1 << 4;
const USBSTS_CNR: u32 = 1 << 11;
const USBSTS_HCE: u32 = 1 << 12;

const TRB_CYCLE: u32 = 1 << 0;
const TRB_TC: u32 = 1 << 1;
const TRB_ENT: u32 = 1 << 1;
const TRB_ISP: u32 = 1 << 2;
const TRB_CH: u32 = 1 << 4;
const TRB_IOC: u32 = 1 << 5;
const TRB_IDT: u32 = 1 << 6;
const TRB_DIR_IN: u32 = 1 << 16;
const TRB_TYPE_SHIFT: u32 = 10;

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_ISOC: u32 = 5;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_EVALUATE_CONTEXT: u32 = 13;

const EVENT_TRANSFER: u32 = 32;
const EVENT_COMMAND_COMPLETION: u32 = 33;
const EVENT_PORT_STATUS_CHANGE: u32 = 34;
const EVENT_HOST_CONTROLLER: u32 = 37;

const COMPLETION_SUCCESS: u8 = 1;
const COMPLETION_STALL: u8 = 6;
const COMPLETION_SHORT_PACKET: u8 = 13;

const EP_TYPE_ISOCH_OUT: u32 = 1;
const EP_TYPE_BULK_OUT: u32 = 2;
const EP_TYPE_INTERRUPT_OUT: u32 = 3;
const EP_TYPE_CONTROL: u32 = 4;
const EP_TYPE_ISOCH_IN: u32 = 5;
const EP_TYPE_BULK_IN: u32 = 6;
const EP_TYPE_INTERRUPT_IN: u32 = 7;

const POLL_RESET: u32 = 500_000;
const POLL_COMMAND: u32 = 400_000;
const POLL_TRANSFER: u32 = 800_000;
const POLL_PORT: u32 = 500_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct InterfaceSummary {
    pub number: u8,
    pub alternate: u8,
    pub class_code: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub endpoint_count: u8,
    pub interrupt_in_dci: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub slot_id: u8,
    pub port: u8,
    pub speed: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    pub bcd_usb: u16,
    pub bcd_device: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub config_value: u8,
    pub num_interfaces: u8,
    pub interfaces: [InterfaceSummary; 8],
    pub interface_count: usize,
    pub has_keyboard: bool,
    pub has_mouse: bool,
    pub has_absolute_pointer: bool,
    pub has_uvc: bool,
    pub hid_report_len: u16,
    pub hid_report_bytes: u16,
    pub hid_status: u8,
    pub hid_sample_len: u8,
    pub hid_sample: [u8; 80],
}

impl Default for DeviceInfo {
    fn default() -> Self {
        Self {
            slot_id: 0,
            port: 0,
            speed: 0,
            vendor_id: 0,
            product_id: 0,
            bcd_usb: 0,
            bcd_device: 0,
            class_code: 0,
            subclass: 0,
            protocol: 0,
            config_value: 0,
            num_interfaces: 0,
            interfaces: [InterfaceSummary::default(); 8],
            interface_count: 0,
            has_keyboard: false,
            has_mouse: false,
            has_absolute_pointer: false,
            has_uvc: false,
            hid_report_len: 0,
            hid_report_bytes: 0,
            hid_status: 0,
            hid_sample_len: 0,
            hid_sample: [0; 80],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControllerInfo {
    pub caplen: u8,
    pub hci_version: u16,
    pub max_slots: u8,
    pub max_slots_enabled: u8,
    pub max_interrupters: u8,
    pub max_ports: u8,
    pub active_ports: u8,
    pub context_size: u16,
    pub ac64: bool,
    pub scratchpads: u8,
    pub dma_used: usize,
    pub usbsts: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnumerationError {
    pub port: u8,
    pub error: UsbError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidKind {
    Keyboard,
    Mouse,
    AbsolutePointer,
}

#[derive(Clone, Copy)]
struct PortInfo {
    protocol: u8,
    connected: bool,
    enumerated: bool,
    attempts: u8,
    speed: u8,
    slot_id: u8,
}

impl Default for PortInfo {
    fn default() -> Self {
        Self {
            protocol: 2,
            connected: false,
            enumerated: false,
            attempts: 0,
            speed: 0,
            slot_id: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Ring {
    virt: *mut u8,
    phys: u64,
    entries: usize,
    tail: usize,
    cycle: u8,
}

impl Ring {
    fn new(phys: u64, virt: *mut u8, entries: usize) -> Self {
        debug_assert!(entries >= 2);
        Self {
            virt,
            phys,
            entries,
            tail: 0,
            cycle: 1,
        }
    }

    /// Append one TRB. The last ring slot is a Link TRB and is written with
    /// TC=1 whenever the producer wraps. Returns the index of the new TRB.
    fn push(&mut self, param: u64, status: u32, control: u32) -> usize {
        let index = self.tail;
        let ctrl = (control & !TRB_CYCLE) | self.cycle as u32;
        unsafe { write_trb(self.virt, index, param, status, ctrl) };
        self.tail += 1;
        if self.tail == self.entries - 1 {
            let link_control = (TRB_LINK << TRB_TYPE_SHIFT) | TRB_TC | self.cycle as u32;
            unsafe {
                write_trb(self.virt, self.entries - 1, self.phys, 0, link_control);
            }
            self.tail = 0;
            self.cycle ^= 1;
        }
        index
    }

    fn next_deq_dcs(&self) -> u64 {
        ((self.phys + (self.tail * 16) as u64) & !0xf) | self.cycle as u64
    }

    fn trb_phys(&self, index: usize) -> u64 {
        self.phys + (index * 16) as u64
    }
}

#[derive(Clone, Copy)]
struct EventRing {
    virt: *mut u8,
    phys: u64,
    entries: usize,
    deq: usize,
    ccs: u8,
}

impl EventRing {
    fn new(phys: u64, virt: *mut u8, entries: usize) -> Self {
        Self {
            virt,
            phys,
            entries,
            deq: 0,
            ccs: 1,
        }
    }

    fn advance(&mut self) {
        self.deq += 1;
        if self.deq == self.entries {
            self.deq = 0;
            self.ccs ^= 1;
        }
    }
}

#[derive(Clone, Copy)]
struct HidEndpoint {
    dci: u8,
    interface: u8,
    kind: HidKind,
    ring: Ring,
    buffers: DmaBlock,
    max_packet: u16,
    decoder: HidDecoder,
    buffer_for_trb: [u8; HID_RING_TRBS],
    halted: bool,
}

#[derive(Clone, Copy)]
struct IsoEndpoint {
    dci: u8,
    interface: u8,
    ring: Ring,
    buffers: DmaBlock,
    packet_size: u16,
    buffer_for_trb: [u8; ISO_RING_TRBS],
    stream_active: bool,
    stream_outstanding: u8,
    completed: [Option<IsoDone>; ISO_PACKETS],
    completed_count: usize,
}

#[derive(Clone, Copy)]
struct Slot {
    id: u8,
    port: u8,
    speed: u8,
    out_ctx: DmaBlock,
    ctrl_ring: Ring,
    ep0_mps: u16,
    device: DeviceDescriptor,
    config_value: u8,
    max_dci: u8,
    info: DeviceInfo,
    uvc: UvcInfo,
    uvc_config: Option<DmaBlock>,
    uvc_config_len: usize,
    hid: [Option<HidEndpoint>; MAX_HID_PER_SLOT],
    iso: Option<IsoEndpoint>,
}

#[derive(Clone, Copy)]
struct CommandEvent {
    completion: u8,
    slot_id: u8,
    ptr: u64,
}

#[derive(Clone, Copy)]
struct TransferWait {
    slot_id: u8,
    dci: u8,
}

#[derive(Clone, Copy)]
struct TransferDone {
    completion: u8,
    residual: u32,
    ptr: u64,
}

#[derive(Clone, Copy)]
struct IsoDone {
    buffer: u8,
    residual: u32,
    completion: u8,
}

#[derive(Clone, Copy)]
struct IsoWait {
    slot_id: u8,
    dci: u8,
    expected: u8,
    received: u8,
    packet_size: u16,
    events: [Option<IsoDone>; ISO_PACKETS],
    error: Option<u8>,
}

struct HidQueue {
    events: [Option<HidEvent>; MAX_HID_EVENTS],
    head: usize,
    len: usize,
}

impl HidQueue {
    const fn new() -> Self {
        Self {
            events: [None; MAX_HID_EVENTS],
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, event: HidEvent) {
        if self.len >= MAX_HID_EVENTS {
            return;
        }
        let index = (self.head + self.len) % MAX_HID_EVENTS;
        self.events[index] = Some(event);
        self.len += 1;
    }

    fn pop(&mut self) -> Option<HidEvent> {
        if self.len == 0 {
            return None;
        }
        let event = self.events[self.head].take();
        self.head = (self.head + 1) % MAX_HID_EVENTS;
        self.len -= 1;
        event
    }

    fn clear(&mut self) {
        self.events = [None; MAX_HID_EVENTS];
        self.head = 0;
        self.len = 0;
    }
}

/// Native xHCI controller instance backed by caller-provided MMIO and DMA.
pub struct XhciController {
    mmio: *mut u8,
    mmio_len: usize,
    op_base: usize,
    dboff: usize,
    rtsoff: usize,
    caplen: u8,
    hci_version: u16,
    max_slots_hw: u8,
    max_slots_enabled: u8,
    max_intrs: u8,
    max_ports_hw: u8,
    active_ports: u8,
    csz64: bool,
    ctx_size: usize,
    ac64: bool,
    ppc: bool,
    scratchpads: u8,
    dma: DmaArena,
    dcbaa: DmaBlock,
    input_ctx: DmaBlock,
    io_buf: DmaBlock,
    cmd_ring: Ring,
    event_ring: EventRing,
    slots: [Option<Slot>; MAX_DEVICES],
    ports: [PortInfo; MAX_PORTS],
    hid_queue: HidQueue,
    last_cmd: Option<CommandEvent>,
    waiting_transfer: Option<TransferWait>,
    last_transfer: Option<TransferDone>,
    waiting_iso: Option<IsoWait>,
    port_change_pending: bool,
    controller_error: Option<u32>,
    enum_errors: [Option<EnumerationError>; MAX_ENUM_ERRORS],
    enum_error_count: usize,
    topology_revision: u32,
    retry_delay: u8,
    command_count: u32,
    transfer_event_count: u32,
    hid_report_count: u32,
    usbsts_last: u32,
}

impl XhciController {
    /// Validate MMIO/DMA, reset the controller, allocate rings and start it.
    ///
    /// # Safety
    ///
    /// `mmio` must point to the mapped xHCI BAR for the lifetime of this
    /// object and `dma_region` must remain mapped/owned by the controller.
    pub unsafe fn new(
        mmio: *mut u8,
        mmio_len: usize,
        dma_region: DmaRegion,
    ) -> Result<Self> {
        if mmio.is_null() || mmio_len < 0x1000 {
            return Err(UsbError::InvalidMmio);
        }
        // Read CAPLENGTH/HCIVERSION as one dword: several controllers
        // (including QEMU's qemu-xhci) only decode 32-bit MMIO accesses.
        // SAFETY: caller guarantees at least 0x20 capability bytes are mapped.
        let cap0 = unsafe { mmio_r32(mmio, 0x00) };
        let caplen = (cap0 & 0xff) as usize;
        let hci_version = (cap0 >> 16) as u16;
        if caplen < 0x20 || caplen.checked_add(0x500).is_none_or(|end| end > mmio_len) {
            return Err(UsbError::InvalidMmio);
        }
        // SAFETY: validated caplen + minimal operational region.
        let hcs1 = unsafe { mmio_r32(mmio, 0x04) };
        // SAFETY: capability register inside mmio_len.
        let hcs2 = unsafe { mmio_r32(mmio, 0x08) };
        // SAFETY: capability register inside mmio_len.
        let hcc1 = unsafe { mmio_r32(mmio, 0x10) };
        // DBOFF and RTSOFF are byte offsets from the capability base.
        // SAFETY: capability register inside mmio_len.
        let dboff = unsafe { mmio_r32(mmio, 0x14) } as usize;
        // SAFETY: capability register inside mmio_len.
        let rtsoff = unsafe { mmio_r32(mmio, 0x18) } as usize;
        let max_slots_hw = (hcs1 & 0xff) as u8;
        let max_intrs = ((hcs1 >> 8) & 0xff) as u8;
        let max_ports_hw = ((hcs1 >> 24) & 0xff) as u8;
        if max_slots_hw == 0 || max_intrs == 0 || max_ports_hw == 0 {
            return Err(UsbError::Unsupported("xHCI reports zero slots/interrupters/ports"));
        }
        let active_ports = max_ports_hw.min(MAX_PORTS as u8);
        let port_base = caplen + 0x400;
        let port_end = port_base + active_ports as usize * 16;
        let db_end = dboff
            .checked_add((max_slots_hw as usize + 1) * 4)
            .ok_or(UsbError::InvalidMmio)?;
        let rt_end = rtsoff.checked_add(0x40).ok_or(UsbError::InvalidMmio)?;
        if port_end > mmio_len || db_end > mmio_len || rt_end > mmio_len {
            return Err(UsbError::InvalidMmio);
        }
        let csz64 = hcc1 & (1 << 2) != 0;
        let ppc = hcc1 & (1 << 3) != 0;
        let ac64 = hcc1 & 1 != 0;
        let ctx_size = if csz64 { 64 } else { 32 };
        let scratchpads =
            (((hcs2 >> 21) & 0x1f) | (((hcs2 >> 27) & 0x1f) << 5)) as u8;
        if scratchpads as usize > MAX_SCRATCHPADS {
            return Err(UsbError::Unsupported("xHCI requires more than 64 scratchpad pages"));
        }
        if !ac64 {
            // A 32-bit-only xHC cannot use a DMA block above 4 GiB. The frame
            // allocator normally places us below 4 GiB; validate the region.
            let end = dma_region.phys().checked_add(dma_region.len() as u64);
            if dma_region.phys() > 0xffff_ffff || end.is_none_or(|e| e > 0x1_0000_0000) {
                return Err(UsbError::Unsupported("xHCI is 32-bit DMA only"));
            }
        }

        let mut port_protocols = [2u8; MAX_PORTS];
        let xecp = (hcc1 >> 16) & 0xffff;
        if xecp != 0 {
            let mut ptr = xecp as usize * 4;
            let mut guard = 0usize;
            while ptr != 0 && ptr + 12 <= mmio_len && guard < 32 {
                guard += 1;
                // SAFETY: ptr+12 checked against mmio_len.
                let d0 = unsafe { mmio_r32(mmio, ptr) };
                let id = d0 & 0xff;
                // The next-capability pointer is a dword offset relative to
                // the start of the current capability structure.
                let next = ptr + (((d0 >> 8) & 0xff) as usize) * 4;
                let major = ((d0 >> 24) & 0xff) as u8;
                if id == 2 {
                    // SAFETY: ptr+12 validated.
                    let port_info = unsafe { mmio_r32(mmio, ptr + 8) };
                    let offset = (port_info & 0xff) as usize;
                    let count = ((port_info >> 8) & 0xff) as usize;
                    let protocol = if major == 3 { 3 } else { 2 };
                    for p in offset..offset.saturating_add(count) {
                        if p >= 1 && p <= MAX_PORTS {
                            port_protocols[p - 1] = protocol;
                        }
                    }
                }
                if next == 0 || next == ptr {
                    break;
                }
                ptr = next;
            }
        }

        // Stop, reset and wait for Controller Not Ready to clear.
        // SAFETY: registers validated above.
        let cmd = unsafe { mmio_r32(mmio, caplen) };
        if cmd & USBCMD_RS != 0 {
            // SAFETY: operational register.
            unsafe { mmio_w32(mmio, caplen, cmd & !USBCMD_RS) };
            let _ = spin_until(|| {
                // SAFETY: operational register.
                (unsafe { mmio_r32(mmio, caplen + 0x04) } & USBSTS_HCH) != 0
            });
        }
        // SAFETY: operational register.
        unsafe { mmio_w32(mmio, caplen, USBCMD_HCRST) };
        let reset_done = spin_until(|| {
            // SAFETY: operational registers.
            let c = unsafe { mmio_r32(mmio, caplen) };
            let s = unsafe { mmio_r32(mmio, caplen + 0x04) };
            c & USBCMD_HCRST == 0 && s & USBSTS_CNR == 0
        });
        if !reset_done {
            return Err(UsbError::ControllerReset);
        }
        // SAFETY: operational register.
        let status_after_reset = unsafe { mmio_r32(mmio, caplen + 0x04) };
        if status_after_reset & (USBSTS_HSE | USBSTS_HCE) != 0 {
            return Err(UsbError::ControllerHalted(status_after_reset));
        }

        let mut arena = DmaArena::new(dma_region)?;
        let dcbaa = arena.alloc((max_slots_hw as usize + 1) * 8, DMA_ALIGN)?;
        // SAFETY: fresh block not yet visible to device.
        unsafe { dcbaa.zero() };
        if scratchpads != 0 {
            let array = arena.alloc(scratchpads as usize * 8, DMA_ALIGN)?;
            // SAFETY: fresh block.
            unsafe { array.zero() };
            for index in 0..scratchpads as usize {
                let page = arena.alloc(4096, 4096)?;
                // SAFETY: fresh scratchpad page before controller runs.
                unsafe { page.zero() };
                // SAFETY: index < scratchpads.
                unsafe { array.write64(index * 8, page.phys()) };
            }
            // SAFETY: DCBAA entry 0 exists.
            unsafe { dcbaa.write64(0, array.phys()) };
        }
        let cmd_mem = arena.alloc(CMD_RING_TRBS * 16, DMA_ALIGN)?;
        // SAFETY: fresh ring storage.
        unsafe { cmd_mem.zero() };
        let cmd_ring = Ring::new(cmd_mem.phys(), cmd_mem.virt(), CMD_RING_TRBS);
        let evt_mem = arena.alloc(EVENT_RING_TRBS * 16, DMA_ALIGN)?;
        // SAFETY: fresh event ring storage.
        unsafe { evt_mem.zero() };
        let event_ring = EventRing::new(evt_mem.phys(), evt_mem.virt(), EVENT_RING_TRBS);
        let erst = arena.alloc(16, DMA_ALIGN)?;
        // SAFETY: fresh ERST storage.
        unsafe {
            erst.zero();
            erst.write64(0, evt_mem.phys());
            erst.write32(8, EVENT_RING_TRBS as u32);
        }
        let input_ctx = arena.alloc(4096, DMA_ALIGN)?;
        // SAFETY: fresh input context storage.
        unsafe { input_ctx.zero() };
        let io_buf = arena.alloc(4096, DMA_ALIGN)?;
        // SAFETY: fresh transfer buffer.
        unsafe { io_buf.zero() };

        let max_slots_enabled = max_slots_hw.min(64);
        // SAFETY: validated operational/runtime register ranges.
        unsafe {
            mmio_w32(mmio, caplen + 0x38, max_slots_enabled as u32);
            mmio_w64(mmio, caplen + 0x30, dcbaa.phys());
            mmio_w64(mmio, caplen + 0x18, cmd_ring.phys | 1);
            let ir = rtsoff + 0x20;
            mmio_w32(mmio, ir + 0x00, 0); // IMAN: IE=0, polling mode
            mmio_w32(mmio, ir + 0x04, 0); // IMOD
            mmio_w32(mmio, ir + 0x08, 1); // ERSTSZ
            mmio_w64(mmio, ir + 0x10, erst.phys());
            mmio_w64(mmio, ir + 0x18, event_ring.phys | 8); // ERDP, clear EHB
            mmio_w32(
                mmio,
                caplen + 0x04,
                USBSTS_HSE | USBSTS_EINT | USBSTS_PCD | USBSTS_HCE,
            );
            mmio_w32(mmio, caplen, USBCMD_RS);
        }
        let running = spin_until(|| {
            // SAFETY: operational status register.
            let s = unsafe { mmio_r32(mmio, caplen + 0x04) };
            s & USBSTS_CNR == 0 && s & USBSTS_HCH == 0
        });
        if !running {
            // SAFETY: operational status register.
            let s = unsafe { mmio_r32(mmio, caplen + 0x04) };
            return Err(if s & (USBSTS_HSE | USBSTS_HCE) != 0 {
                UsbError::ControllerHalted(s)
            } else {
                UsbError::ControllerReset
            });
        }
        // SAFETY: operational status register.
        let usbsts_last = unsafe { mmio_r32(mmio, caplen + 0x04) };
        let mut ports = [PortInfo::default(); MAX_PORTS];
        for (index, port) in ports.iter_mut().enumerate().take(active_ports as usize) {
            port.protocol = port_protocols[index];
        }
        Ok(Self {
            mmio,
            mmio_len,
            op_base: caplen,
            dboff,
            rtsoff,
            caplen: caplen as u8,
            hci_version,
            max_slots_hw,
            max_slots_enabled,
            max_intrs,
            max_ports_hw,
            active_ports,
            csz64,
            ctx_size,
            ac64,
            ppc,
            scratchpads,
            dma: arena,
            dcbaa,
            input_ctx,
            io_buf,
            cmd_ring,
            event_ring,
            slots: [None; MAX_DEVICES],
            ports,
            hid_queue: HidQueue::new(),
            last_cmd: None,
            waiting_transfer: None,
            last_transfer: None,
            waiting_iso: None,
            port_change_pending: false,
            controller_error: None,
            enum_errors: [None; MAX_ENUM_ERRORS],
            enum_error_count: 0,
            topology_revision: 0,
            retry_delay: 0,
            command_count: 0,
            transfer_event_count: 0,
            hid_report_count: 0,
            usbsts_last,
        })
    }

    pub fn info(&self) -> ControllerInfo {
        ControllerInfo {
            caplen: self.caplen,
            hci_version: self.hci_version,
            max_slots: self.max_slots_hw,
            max_slots_enabled: self.max_slots_enabled,
            max_interrupters: self.max_intrs,
            max_ports: self.max_ports_hw,
            active_ports: self.active_ports,
            context_size: self.ctx_size as u16,
            ac64: self.ac64,
            scratchpads: self.scratchpads,
            dma_used: self.dma.used_bytes(),
            usbsts: self.usbsts_last,
        }
    }

    pub fn devices(&self) -> impl Iterator<Item = &DeviceInfo> {
        self.slots
            .iter()
            .flatten()
            .map(|slot| &slot.info)
    }

    pub fn device_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    pub fn enumeration_errors(&self) -> &[Option<EnumerationError>] {
        &self.enum_errors[..self.enum_error_count.min(MAX_ENUM_ERRORS)]
    }

    /// Monotonic counter bumped whenever a slot is attached or removed.
    pub fn topology_revision(&self) -> u32 {
        self.topology_revision
    }

    pub fn port_connected(&self, port: u8) -> bool {
        port >= 1
            && port as usize <= self.active_ports as usize
            && self.ports[port as usize - 1].connected
    }

    pub fn connected_port_count(&self) -> usize {
        self.ports[..self.active_ports as usize]
            .iter()
            .filter(|p| p.connected)
            .count()
    }

    pub fn command_count(&self) -> u32 {
        self.command_count
    }

    pub fn transfer_event_count(&self) -> u32 {
        self.transfer_event_count
    }

    pub fn hid_report_count(&self) -> u32 {
        self.hid_report_count
    }

    pub fn device(&self, slot_id: u8) -> Option<&DeviceInfo> {
        self.slot(slot_id).map(|slot| &slot.info)
    }

    pub fn uvc(&self, slot_id: u8) -> Option<&UvcInfo> {
        self.slot(slot_id).map(|slot| &slot.uvc)
    }

    /// Raw configuration descriptor bytes retained for a UVC device (or any
    /// device whose chosen config contains UVC); used by class-driver parsers.
    pub fn uvc_config_descriptor(&self, slot_id: u8) -> Option<&[u8]> {
        let slot = self.slot(slot_id)?;
        let block = slot.uvc_config?;
        if slot.uvc_config_len == 0 || slot.uvc_config_len > block.len() {
            return None;
        }
        // SAFETY: block is owned DMA memory kept alive for the controller
        // lifetime and not modified after enumeration.
        Some(unsafe {
            core::slice::from_raw_parts(block.virt(), slot.uvc_config_len)
        })
    }

    fn slot(&self, slot_id: u8) -> Option<&Slot> {
        self.slots.iter().flatten().find(|slot| slot.id == slot_id)
    }

    fn slot_index(&self, slot_id: u8) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|s| s.id == slot_id))
    }

    // --- MMIO helpers ----------------------------------------------------

    #[inline]
    fn mmio_r32(&self, offset: usize) -> u32 {
        debug_assert!(offset + 4 <= self.mmio_len);
        // SAFETY: constructor validated all used MMIO register ranges.
        unsafe { mmio_r32(self.mmio, offset) }
    }

    #[inline]
    fn mmio_w32(&self, offset: usize, value: u32) {
        debug_assert!(offset + 4 <= self.mmio_len);
        // SAFETY: constructor validated all used MMIO register ranges.
        unsafe { mmio_w32(self.mmio, offset, value) }
    }

    #[inline]
    fn mmio_w64(&self, offset: usize, value: u64) {
        debug_assert!(offset + 8 <= self.mmio_len);
        // SAFETY: constructor validated all used MMIO register ranges.
        unsafe { mmio_w64(self.mmio, offset, value) }
    }

    fn write_doorbell(&self, index: usize, value: u32) {
        let offset = self.dboff + index * 4;
        debug_assert!(offset + 4 <= self.mmio_len);
        // SAFETY: doorbell array validated up to max slots+0.
        unsafe { mmio_w32(self.mmio, offset, value) };
    }

    fn ring_command_doorbell(&self) {
        fence(Ordering::SeqCst);
        self.write_doorbell(0, 0);
        fence(Ordering::SeqCst);
    }

    fn ring_slot_doorbell(&self, slot_id: u8, dci: u8) {
        fence(Ordering::SeqCst);
        self.write_doorbell(slot_id as usize, dci as u32);
        fence(Ordering::SeqCst);
    }

    fn update_erdp(&self) {
        let offset = self.rtsoff + 0x20 + 0x18;
        let erdp = (self.event_ring.phys + (self.event_ring.deq * 16) as u64) | 8;
        // SAFETY: runtime interrupter 0 validated in constructor.
        unsafe { mmio_w64(self.mmio, offset, erdp) };
    }

    fn portsc_offset(&self, port: u8) -> usize {
        self.op_base + 0x400 + (port as usize - 1) * 16
    }

    fn read_portsc(&self, port: u8) -> u32 {
        self.mmio_r32(self.portsc_offset(port))
    }

    fn write_portsc(&self, port: u8, value: u32) {
        self.mmio_w32(self.portsc_offset(port), value)
    }

    // --- Event and command rings ----------------------------------------

    fn drain_events(&mut self) {
        let mut processed = 0usize;
        loop {
            if processed >= 128 {
                break;
            }
            let er = self.event_ring;
            // SAFETY: event ring slot inside allocated DMA block.
            let param = unsafe { read_u64(er.virt, er.deq * 16) };
            // SAFETY: event TRB status field.
            let status = unsafe { read_u32(er.virt, er.deq * 16 + 8) };
            // SAFETY: event TRB control field.
            let control = unsafe { read_u32(er.virt, er.deq * 16 + 12) };
            if (control & 1) as u8 != er.ccs {
                break;
            }
            fence(Ordering::SeqCst);
            self.event_ring.advance();
            self.update_erdp();
            processed += 1;
            let trb_type = (control >> TRB_TYPE_SHIFT) & 0x3f;
            match trb_type {
                EVENT_TRANSFER => {
                    self.transfer_event_count = self.transfer_event_count.wrapping_add(1);
                    self.handle_transfer_event(param, status, control);
                }
                EVENT_COMMAND_COMPLETION => {
                    let completion = (status >> 24) as u8;
                    let slot_id = (control >> 24) as u8;
                    self.last_cmd = Some(CommandEvent {
                        completion,
                        slot_id,
                        ptr: param,
                    });
                }
                EVENT_PORT_STATUS_CHANGE => {
                    let _port_id = (param >> 24) as u8;
                    self.port_change_pending = true;
                }
                EVENT_HOST_CONTROLLER => {
                    let completion = (status >> 24) as u8;
                    self.controller_error = Some(completion as u32);
                }
                _ => {}
            }
        }
        // Update status snapshot for diagnostics.
        self.usbsts_last = self.mmio_r32(self.op_base + 0x04);
    }

    fn command(&mut self, param: u64, control: u32) -> Result<CommandEvent> {
        self.last_cmd = None;
        self.cmd_ring.push(param, 0, control);
        self.command_count = self.command_count.wrapping_add(1);
        self.ring_command_doorbell();
        for _ in 0..POLL_COMMAND {
            self.drain_events();
            if let Some(event) = self.last_cmd.take() {
                if event.completion == COMPLETION_SUCCESS {
                    return Ok(event);
                }
                return Err(UsbError::CommandFailed(event.completion));
            }
            core::hint::spin_loop();
        }
        Err(UsbError::Timeout)
    }

    fn handle_transfer_event(&mut self, ptr: u64, status: u32, control: u32) {
        let slot_id = (control >> 24) as u8;
        let dci = ((control >> 16) & 0x1f) as u8;
        let completion = (status >> 24) as u8;
        let residual = status & 0x00ff_ffff;

        if let Some(wait) = self.waiting_transfer {
            if wait.slot_id == slot_id && wait.dci == dci {
                self.last_transfer = Some(TransferDone {
                    completion,
                    residual,
                    ptr,
                });
                return;
            }
        }
        if let Some(wait) = self.waiting_iso {
            if wait.slot_id == slot_id && wait.dci == dci {
                self.record_iso_event(ptr, completion, residual);
                return;
            }
        }
        if self.handle_iso_stream_event(slot_id, dci, ptr, completion, residual) {
            return;
        }
        let Some(slot_index) = self.slot_index(slot_id) else {
            return;
        };
        let mut hid_index = None;
        if let Some(slot) = self.slots[slot_index].as_ref() {
            for index in 0..MAX_HID_PER_SLOT {
                if slot.hid[index].as_ref().is_some_and(|hid| hid.dci == dci) {
                    hid_index = Some(index);
                    break;
                }
            }
        }
        let Some(hid_index) = hid_index else {
            return;
        };
        let mut decoded = [None; 8];
        let mut decoded_len = 0usize;
        let mut rearm: Option<(usize, usize, usize)> = None;
        {
            let Some(slot) = self.slots[slot_index].as_mut() else {
                return;
            };
            let Some(hid) = slot.hid[hid_index].as_mut() else {
                return;
            };
            let ring_phys = hid.ring.phys;
            let ring_entries = hid.ring.entries;
            let aligned = ptr & !0xf;
            let trb_index = if aligned >= ring_phys {
                let delta = aligned - ring_phys;
                if delta % 16 == 0 {
                    let idx = (delta / 16) as usize;
                    (idx < ring_entries).then_some(idx)
                } else {
                    None
                }
            } else {
                None
            };
            let Some(trb_index) = trb_index else {
                return;
            };
            let buffer = hid.buffer_for_trb[trb_index];
            if buffer == 0xff {
                return;
            }
            hid.buffer_for_trb[trb_index] = 0xff;
            let buffer = buffer as usize;
            let requested = hid.max_packet as usize;
            if completion == COMPLETION_STALL {
                hid.halted = true;
            } else if completion == COMPLETION_SUCCESS || completion == COMPLETION_SHORT_PACKET {
                self.hid_report_count = self.hid_report_count.wrapping_add(1);
                let actual = requested
                    .saturating_sub((residual as usize).min(requested))
                    .min(HID_REPORT_MAX);
                if actual > 0 {
                    let mut report = [0u8; HID_REPORT_MAX];
                    // SAFETY: buffer index and report length fit the allocated
                    // HID buffers block.
                    for (byte_index, byte) in report[..actual].iter_mut().enumerate() {
                        *byte = unsafe {
                            hid.buffers.read8(buffer * HID_REPORT_MAX + byte_index)
                        };
                    }
                    let events = hid.decoder.feed(&report[..actual]);
                    for event in events.iter() {
                        if decoded_len < decoded.len() {
                            decoded[decoded_len] = Some(event);
                            decoded_len += 1;
                        }
                    }
                }
            }
            if !hid.halted {
                rearm = Some((slot_index, hid_index, buffer));
            }
        }
        for event in decoded[..decoded_len].iter().flatten() {
            self.hid_queue.push(*event);
        }
        if let Some((slot_index, hid_index, buffer)) = rearm {
            self.rearm_hid(slot_index, hid_index, buffer);
        }
    }

    fn rearm_hid(&mut self, slot_index: usize, hid_index: usize, buffer: usize) {
        let (slot_id, dci) = {
            let Some(slot) = self.slots[slot_index].as_mut() else {
                return;
            };
            let slot_id = slot.id;
            let Some(hid) = slot.hid[hid_index].as_mut() else {
                return;
            };
            if hid.halted {
                return;
            }
            let param = hid.buffers.phys() + (buffer * HID_REPORT_MAX) as u64;
            let status = hid.max_packet as u32;
            let index = hid
                .ring
                .push(param, status, (TRB_NORMAL << TRB_TYPE_SHIFT) | TRB_IOC);
            if index < hid.buffer_for_trb.len() {
                hid.buffer_for_trb[index] = buffer as u8;
            }
            (slot_id, hid.dci)
        };
        self.ring_slot_doorbell(slot_id, dci);
    }

    // --- Ports and enumeration ------------------------------------------

    /// Power ports, reset newly connected ports and enumerate devices.
    /// Returns `(connected_ports, newly_enumerated_devices)`.
    pub fn enumerate_ports(&mut self) -> (usize, usize) {
        for port in 1..=self.active_ports {
            let psc = self.read_portsc(port);
            if psc & PORTSC_PP == 0 {
                self.write_portsc(port, port_ctrl_base(psc) | PORTSC_PP);
            }
        }
        // Give emulated/hardware ports a short bounded window to report CCS.
        for _ in 0..2_000 {
            core::hint::spin_loop();
        }
        let mut added = 0usize;
        for port in 1..=self.active_ports {
            let psc = self.read_portsc(port);
            let connected = psc & PORTSC_CCS != 0;
            let index = port as usize - 1;
            let old_slot = self.ports[index].slot_id;
            self.ports[index].connected = connected;
            if !connected {
                self.ports[index].enumerated = false;
                self.ports[index].attempts = 0;
                self.ports[index].slot_id = 0;
                if old_slot != 0 {
                    if let Some(slot_index) = self.slot_index(old_slot) {
                        self.cleanup_slot(slot_index);
                    }
                    self.hid_queue.clear();
                    self.topology_revision = self.topology_revision.wrapping_add(1);
                }
                continue;
            }
            if self.ports[index].enumerated
                || self.ports[index].attempts >= MAX_PORT_ATTEMPTS
            {
                continue;
            }
            self.ports[index].attempts = self.ports[index].attempts.saturating_add(1);
            let speed = match self.reset_port(port) {
                Ok(speed) => speed,
                Err(error) => {
                    self.record_enum_error(port, error);
                    self.schedule_port_retry();
                    continue;
                }
            };
            self.ports[index].speed = speed;
            match self.enumerate_port(port, speed) {
                Ok(slot_id) => {
                    self.ports[index].enumerated = true;
                    self.ports[index].slot_id = slot_id;
                    self.ports[index].attempts = 0;
                    self.retry_delay = 0;
                    self.topology_revision = self.topology_revision.wrapping_add(1);
                    added += 1;
                }
                Err(error) => {
                    self.record_enum_error(port, error);
                    self.schedule_port_retry();
                }
            }
        }
        if added != 0 {
            self.retry_delay = 0;
        }
        (self.connected_port_count(), added)
    }

    fn schedule_port_retry(&mut self) {
        self.retry_delay = PORT_RETRY_DELAY;
    }

    fn needs_port_retry(&self) -> bool {
        self.ports[..self.active_ports as usize].iter().any(|port| {
            port.connected && !port.enumerated && port.attempts < MAX_PORT_ATTEMPTS
        })
    }

    fn record_enum_error(&mut self, port: u8, error: UsbError) {
        if self.enum_error_count < MAX_ENUM_ERRORS {
            self.enum_errors[self.enum_error_count] = Some(EnumerationError { port, error });
            self.enum_error_count += 1;
        }
    }

    fn reset_port(&mut self, port: u8) -> Result<u8> {
        let protocol = self.ports[port as usize - 1].protocol;
        let psc = self.read_portsc(port);
        if psc & PORTSC_CCS == 0 {
            return Err(UsbError::NotConnected);
        }
        let pending = psc & PORTSC_CHANGE_BITS;
        if pending != 0 {
            self.write_portsc(port, port_ctrl_base(psc) | pending);
        }
        if protocol == 3 {
            // USB3 ports normally auto-train to Enabled/U0 after attach. If
            // not enabled, kick RxDetect and wait for link-up.
            let mut current = self.read_portsc(port);
            if current & PORTSC_PED == 0 {
                self.write_portsc(port, port_ctrl_base(current) | PORTSC_LWS | (5 << 5));
            }
            let mut ok = false;
            for _ in 0..POLL_PORT {
                current = self.read_portsc(port);
                if current & PORTSC_PED != 0 && current & PORTSC_PLS_MASK == 0 {
                    ok = true;
                    break;
                }
                if current & PORTSC_CCS == 0 {
                    break;
                }
                core::hint::spin_loop();
            }
            if !ok {
                // Some USB3 controllers accept the PORTSC.PR path too; try it
                // before declaring the port failed.
                let neutral = port_ctrl_base(current);
                self.write_portsc(port, neutral | PORTSC_PR);
                let mut cleared = false;
                for _ in 0..POLL_PORT {
                    current = self.read_portsc(port);
                    if current & PORTSC_PR == 0 {
                        cleared = true;
                        break;
                    }
                    core::hint::spin_loop();
                }
                if !cleared || current & (PORTSC_CCS | PORTSC_PED) != (PORTSC_CCS | PORTSC_PED) {
                    return Err(UsbError::PortReset(port));
                }
            }
        } else {
            let neutral = port_ctrl_base(psc);
            self.write_portsc(port, neutral | PORTSC_PR);
            let mut current = psc;
            let mut completed = false;
            for _ in 0..POLL_PORT {
                current = self.read_portsc(port);
                if current & PORTSC_PR == 0 {
                    completed = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !completed || current & (PORTSC_CCS | PORTSC_PED) != (PORTSC_CCS | PORTSC_PED) {
                return Err(UsbError::PortReset(port));
            }
        }
        let final_psc = self.read_portsc(port);
        if final_psc & PORTSC_CCS == 0 || final_psc & PORTSC_PED == 0 {
            return Err(UsbError::PortReset(port));
        }
        let changes = final_psc & PORTSC_CHANGE_BITS;
        if changes != 0 {
            self.write_portsc(port, port_ctrl_base(final_psc) | changes);
        }
        let speed = ((final_psc & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT) as u8;
        if speed == 0 {
            return Err(UsbError::PortReset(port));
        }
        Ok(speed)
    }

    fn enable_slot(&mut self) -> Result<u8> {
        let event = self.command(0, TRB_ENABLE_SLOT << TRB_TYPE_SHIFT)?;
        let slot_id = event.slot_id;
        if slot_id == 0 || slot_id > self.max_slots_enabled {
            return Err(UsbError::NoSlot);
        }
        Ok(slot_id)
    }

    fn disable_slot(&mut self, slot_id: u8) {
        let control =
            (TRB_DISABLE_SLOT << TRB_TYPE_SHIFT) | ((slot_id as u32) << 24);
        let _ = self.command(0, control);
        // SAFETY: slot ID within DCBAA allocated for hardware max slots.
        unsafe { self.dcbaa.write64(slot_id as usize * 8, 0) };
    }

    fn cleanup_slot(&mut self, slot_index: usize) {
        let Some(slot) = self.slots[slot_index].take() else {
            return;
        };
        if slot.id != 0 {
            self.disable_slot(slot.id);
        }
    }

    fn enumerate_port(&mut self, port: u8, speed: u8) -> Result<u8> {
        let free_index = self
            .slots
            .iter()
            .position(|slot| slot.is_none())
            .ok_or(UsbError::NoSlot)?;
        let slot_id = self.enable_slot()?;
        if self.slots.iter().flatten().any(|s| s.id == slot_id) {
            let _ = self.disable_slot(slot_id);
            return Err(UsbError::NoSlot);
        }
        let out_ctx = self.dma.alloc(4096, DMA_ALIGN)?;
        // SAFETY: fresh output context memory.
        unsafe { out_ctx.zero() };
        let ctrl_mem = self.dma.alloc(CTRL_RING_TRBS * 16, DMA_ALIGN)?;
        // SAFETY: fresh transfer ring memory.
        unsafe { ctrl_mem.zero() };
        let ctrl_ring = Ring::new(ctrl_mem.phys(), ctrl_mem.virt(), CTRL_RING_TRBS);
        let initial_mps = default_ep0_mps(speed);
        let placeholder = Slot {
            id: slot_id,
            port,
            speed,
            out_ctx,
            ctrl_ring,
            ep0_mps: initial_mps,
            device: DeviceDescriptor::default(),
            config_value: 0,
            max_dci: 1,
            info: DeviceInfo::default(),
            uvc: UvcInfo::default(),
            uvc_config: None,
            uvc_config_len: 0,
            hid: [None; MAX_HID_PER_SLOT],
            iso: None,
        };
        // SAFETY: slot_id <= max_slots_hw; DCBAA has max_slots_hw+1 entries.
        unsafe { self.dcbaa.write64(slot_id as usize * 8, out_ctx.phys()) };
        self.slots[free_index] = Some(placeholder);

        let result = self.initialize_addressed_device(free_index, slot_id, port, speed);
        if result.is_err() {
            self.cleanup_slot(free_index);
        }
        result
    }

    fn initialize_addressed_device(
        &mut self,
        slot_index: usize,
        slot_id: u8,
        port: u8,
        speed: u8,
    ) -> Result<u8> {
        let initial_mps = self.slots[slot_index]
            .as_ref()
            .ok_or(UsbError::NoDevice)?
            .ep0_mps;
        self.address_device(slot_id, port, speed, initial_mps)?;

        // First 8 bytes of the device descriptor to discover the true EP0 MPS.
        let mut first8 = [0u8; 8];
        let got = self.control_in(slot_id, 0x80, REQUEST_GET_DESCRIPTOR, 0x0100, 0, &mut first8)?;
        if got < 8 {
            return Err(UsbError::InvalidDescriptor);
        }
        let mps = first8[7];
        let mps16 = if speed >= 4 { 512 } else { mps as u16 };
        if valid_ep0_mps(speed, mps) && mps16 != initial_mps {
            self.evaluate_ep0(slot_id, mps16)?;
        }
        let mut device_bytes = [0u8; 18];
        let got = self.control_in(
            slot_id,
            0x80,
            REQUEST_GET_DESCRIPTOR,
            0x0100,
            0,
            &mut device_bytes,
        )?;
        if got < 18 {
            return Err(UsbError::InvalidDescriptor);
        }
        let device = DeviceDescriptor::parse(&device_bytes)?;

        let mut chosen: Option<ConfigInfo> = None;
        let mut chosen_uvc_blob: Option<(DmaBlock, usize)> = None;
        for config_index in 0..device.num_configurations.min(4) {
            let mut header = [0u8; 9];
            let got = self.control_in(
                slot_id,
                0x80,
                REQUEST_GET_DESCRIPTOR,
                (2 << 8) | config_index as u16,
                0,
                &mut header,
            )?;
            if got < 9 {
                continue;
            }
            let total = match config_total_length(&header) {
                Ok(total) => total as usize,
                Err(_) => continue,
            };
            let got = self.control_in_io(
                slot_id,
                0x80,
                REQUEST_GET_DESCRIPTOR,
                (2 << 8) | config_index as u16,
                0,
                total,
            )?;
            if got < total {
                continue;
            }
            // SAFETY: io_buf is resident RAM of at least total bytes and no
            // DMA is in flight after the synchronous control transfer.
            let bytes = unsafe { core::slice::from_raw_parts(self.io_buf.virt(), total) };
            let config = match parse_config(bytes) {
                Ok(config) => config,
                Err(_) => continue,
            };
            let preferred = config.is_preferred();
            if chosen.is_none() || preferred {
                chosen = Some(config);
                if config.has_uvc() {
                    let blob = self.dma.alloc(MAX_CONFIG_BYTES_FOR_UVC, DMA_ALIGN)?;
                    // SAFETY: fresh private copy of the configuration descriptor.
                    unsafe {
                        blob.zero();
                        for index in 0..total {
                            blob.write8(index, self.io_buf.read8(index));
                        }
                    }
                    chosen_uvc_blob = Some((blob, total));
                } else {
                    chosen_uvc_blob = None;
                }
            }
            if preferred {
                break;
            }
        }
        let config = chosen.ok_or(UsbError::InvalidDescriptor)?;
        self.control_out(
            slot_id,
            0x00,
            REQUEST_SET_CONFIGURATION,
            config.config_value as u16,
            0,
            &[],
        )?;

        let mut info = DeviceInfo {
            slot_id,
            port,
            speed,
            vendor_id: device.vendor_id,
            product_id: device.product_id,
            bcd_usb: device.bcd_usb,
            bcd_device: device.bcd_device,
            class_code: device.class_code,
            subclass: device.subclass,
            protocol: device.protocol,
            config_value: config.config_value,
            num_interfaces: config.interface_number_count,
            ..DeviceInfo::default()
        };
        for i in 0..config.interface_count.min(info.interfaces.len()) {
            let iface = config.interfaces[i];
            info.interfaces[i] = InterfaceSummary {
                number: iface.number,
                alternate: iface.alternate,
                class_code: iface.class_code,
                subclass: iface.subclass,
                protocol: iface.protocol,
                endpoint_count: iface.endpoint_count as u8,
                interrupt_in_dci: iface
                    .endpoints
                    .iter()
                    .take(iface.endpoint_count)
                    .find(|ep| ep.is_in() && ep.transfer_type == 3)
                    .map_or(0, |ep| ep.dci),
            };
            info.interface_count = i + 1;
            if iface.class_code == CLASS_HID && info.hid_report_len == 0 {
                info.hid_report_len = iface.hid.map_or(0, |hid| hid.report_descriptor_len);
            }
        }
        info.has_uvc = config.has_uvc();

        for i in 0..config.interface_count {
            let iface = config.interfaces[i];
            if iface.class_code != CLASS_HID {
                continue;
            }
            let Some(endpoint) = iface
                .endpoints
                .iter()
                .take(iface.endpoint_count)
                .copied()
                .find(|ep| ep.is_in() && ep.transfer_type == 3)
            else {
                continue;
            };
            let report_len = iface
                .hid
                .map(|hid| hid.report_descriptor_len as usize)
                .filter(|&len| len > 0)
                .unwrap_or(512)
                .min(self.io_buf.len());
            let got = self
                .control_in_io(
                    slot_id,
                    0x81,
                    REQUEST_GET_DESCRIPTOR,
                    0x2200,
                    iface.number as u16,
                    report_len,
                )
                .unwrap_or(0);
            let layout = if got > 0 {
                // SAFETY: io_buf contains `got` bytes; parse copies into a
                // fixed stack layout immediately.
                let bytes = unsafe { core::slice::from_raw_parts(self.io_buf.virt(), got) };
                HidReportDescriptor::parse(bytes)
            } else {
                None
            };
            info.hid_report_bytes = got as u16;
            info.hid_status = if got == 0 { 3 } else { 1 };
            if got > 0 {
                let sample_len = got.min(info.hid_sample.len());
                for index in 0..sample_len {
                    // SAFETY: index < got <= io_buf.len().
                    info.hid_sample[index] = unsafe { self.io_buf.read8(index) };
                }
                info.hid_sample_len = sample_len as u8;
            }
            let (kind, decoder) = if iface.subclass == SUBCLASS_HID_BOOT
                && iface.protocol == PROTOCOL_HID_KEYBOARD
            {
                (HidKind::Keyboard, HidDecoder::keyboard())
            } else if iface.subclass == SUBCLASS_HID_BOOT
                && iface.protocol == PROTOCOL_HID_MOUSE
            {
                (HidKind::Mouse, HidDecoder::mouse())
            } else {
                let Some(layout) = layout else {
                    if got > 0 {
                        info.hid_status = 4;
                    }
                    continue;
                };
                if !layout.is_pointer() {
                    info.hid_status = 5;
                    continue;
                }
                info.hid_status = 2;
                let kind = if layout.is_absolute_pointer() {
                    HidKind::AbsolutePointer
                } else {
                    HidKind::Mouse
                };
                (kind, HidDecoder::pointer(layout))
            };
            if iface.subclass == SUBCLASS_HID_BOOT
                && (iface.protocol == PROTOCOL_HID_KEYBOARD
                    || iface.protocol == PROTOCOL_HID_MOUSE)
            {
                let _ = self.control_out(
                    slot_id,
                    0x21,
                    REQUEST_SET_PROTOCOL,
                    0,
                    iface.number as u16,
                    &[],
                );
                let _ = self.control_out(
                    slot_id,
                    0x21,
                    REQUEST_SET_IDLE,
                    0,
                    iface.number as u16,
                    &[],
                );
            }
            match self.configure_hid_endpoint(slot_id, iface.number, endpoint, kind, decoder) {
                Ok(()) => match kind {
                    HidKind::Keyboard => info.has_keyboard = true,
                    HidKind::Mouse => info.has_mouse = true,
                    HidKind::AbsolutePointer => info.has_absolute_pointer = true,
                },
                Err(_) => {
                    // One unsupported HID interface should not discard other
                    // interfaces/devices on a composite configuration.
                    info.hid_status = 6;
                }
            }
        }

        let slot = self.slots[slot_index]
            .as_mut()
            .ok_or(UsbError::NoDevice)?;
        slot.device = device;
        slot.config_value = config.config_value;
        slot.info = info;
        slot.uvc = config.uvc;
        if let Some((blob, len)) = chosen_uvc_blob {
            slot.uvc_config = Some(blob);
            slot.uvc_config_len = len;
        }
        Ok(slot_id)
    }

    fn address_device(&mut self, slot_id: u8, port: u8, speed: u8, mps: u16) -> Result<()> {
        let ctrl_ring = self
            .slot(slot_id)
            .ok_or(UsbError::NoDevice)?
            .ctrl_ring;
        // SAFETY: input context block is private DMA storage and no command
        // is active.
        unsafe { self.input_ctx.zero() };
        self.write_icc_add(0x3);
        self.write_slot_ctx(1, speed, port, 1);
        self.write_ep_ctx(
            2,
            EP_TYPE_CONTROL,
            0,
            mps,
            ep_interval(speed, 0),
            3,
            ctrl_ring.next_deq_dcs(),
            8,
            0,
        );
        let control =
            (TRB_ADDRESS_DEVICE << TRB_TYPE_SHIFT) | ((slot_id as u32) << 24);
        let event = self.command(self.input_ctx.phys(), control)?;
        if event.slot_id != 0 && event.slot_id != slot_id {
            return Err(UsbError::CommandFailed(19));
        }
        if let Some(slot) = self.slot_mut(slot_id) {
            slot.ep0_mps = mps;
        }
        Ok(())
    }

    fn evaluate_ep0(&mut self, slot_id: u8, mps: u16) -> Result<()> {
        let (speed, port, ctrl_ring) = {
            let slot = self.slot(slot_id).ok_or(UsbError::NoDevice)?;
            (slot.speed, slot.port, slot.ctrl_ring)
        };
        // SAFETY: private input context, no command in flight.
        unsafe { self.input_ctx.zero() };
        self.write_icc_add(0x3);
        self.write_slot_ctx(1, speed, port, 1);
        self.write_ep_ctx(
            2,
            EP_TYPE_CONTROL,
            0,
            mps,
            ep_interval(speed, 0),
            3,
            ctrl_ring.next_deq_dcs(),
            8,
            0,
        );
        let control =
            (TRB_EVALUATE_CONTEXT << TRB_TYPE_SHIFT) | ((slot_id as u32) << 24);
        self.command(self.input_ctx.phys(), control)?;
        if let Some(slot) = self.slot_mut(slot_id) {
            slot.ep0_mps = mps;
        }
        Ok(())
    }

    fn configure_hid_endpoint(
        &mut self,
        slot_id: u8,
        interface: u8,
        endpoint: EndpointInfo,
        kind: HidKind,
        decoder: HidDecoder,
    ) -> Result<()> {
        let slot_index = self.slot_index(slot_id).ok_or(UsbError::NoDevice)?;
        let (speed, port, max_dci, hid_slot) = {
            let slot = self.slots[slot_index].as_ref().ok_or(UsbError::NoDevice)?;
            let hid_slot = slot
                .hid
                .iter()
                .position(|entry| entry.is_none())
                .ok_or(UsbError::NoEndpoint)?;
            (slot.speed, slot.port, slot.max_dci, hid_slot)
        };
        if endpoint.max_packet == 0 || endpoint.max_packet as usize > HID_REPORT_MAX {
            return Err(UsbError::UnsupportedEndpoint);
        }
        let ring_mem = self.dma.alloc(HID_RING_TRBS * 16, DMA_ALIGN)?;
        // SAFETY: fresh ring block.
        unsafe { ring_mem.zero() };
        let ring = Ring::new(ring_mem.phys(), ring_mem.virt(), HID_RING_TRBS);
        let buffers = self.dma.alloc(HID_BUFFERS * HID_REPORT_MAX, DMA_ALIGN)?;
        // SAFETY: fresh report buffer block.
        unsafe { buffers.zero() };
        let interval = ep_interval(speed, endpoint.interval);
        let burst = endpoint.max_burst as u32;
        let max_esit = endpoint.max_packet as u32 * (burst + 1);
        self.configure_endpoint_raw(
            slot_id,
            speed,
            port,
            max_dci,
            endpoint.dci,
            EP_TYPE_INTERRUPT_IN,
            endpoint.max_packet,
            endpoint.max_burst,
            interval,
            ring.phys,
            3,
            endpoint.max_packet as u16,
            max_esit,
        )?;
        let hid = HidEndpoint {
            dci: endpoint.dci,
            interface,
            kind,
            ring,
            buffers,
            max_packet: endpoint.max_packet,
            decoder,
            buffer_for_trb: [0xff; HID_RING_TRBS],
            halted: false,
        };
        {
            let slot = self.slots[slot_index].as_mut().ok_or(UsbError::NoDevice)?;
            slot.hid[hid_slot] = Some(hid);
            slot.max_dci = slot.max_dci.max(endpoint.dci);
        }
        for buffer in 0..HID_BUFFERS {
            self.rearm_hid(slot_index, hid_slot, buffer);
        }
        Ok(())
    }

    fn configure_endpoint_raw(
        &mut self,
        slot_id: u8,
        speed: u8,
        port: u8,
        existing_max_dci: u8,
        dci: u8,
        ep_type: u32,
        max_packet: u16,
        max_burst: u8,
        interval: u8,
        ring_phys: u64,
        cerr: u8,
        avg_trb_len: u16,
        max_esit_payload: u32,
    ) -> Result<()> {
        if dci == 0 || dci > 31 {
            return Err(UsbError::UnsupportedEndpoint);
        }
        let context_entries = existing_max_dci.max(dci);
        // SAFETY: private input context, no command in flight.
        unsafe { self.input_ctx.zero() };
        self.write_icc_add(1 | (1 << dci));
        self.write_slot_ctx(1, speed, port, context_entries);
        self.write_ep_ctx(
            1 + dci as usize,
            ep_type,
            max_burst,
            max_packet,
            interval,
            cerr,
            (ring_phys & !0xf) | 1,
            avg_trb_len,
            max_esit_payload,
        );
        let control =
            (TRB_CONFIGURE_ENDPOINT << TRB_TYPE_SHIFT) | ((slot_id as u32) << 24);
        self.command(self.input_ctx.phys(), control)?;
        Ok(())
    }

    fn write_icc_add(&self, add_flags: u32) {
        // SAFETY: input context block is private and large enough for ICC.
        unsafe { self.input_ctx.write32(4, add_flags) };
    }

    fn write_slot_ctx(&self, context_version: usize, speed: u8, port: u8, entries: u8) {
        let offset = context_version * self.ctx_size;
        let dev_info = ((speed as u32 & 0xf) << 20) | ((entries as u32 & 0x1f) << 27);
        let dev_info2 = (port as u32) << 16;
        // SAFETY: context entry lies within the 4 KiB input context block.
        unsafe {
            self.input_ctx.write32(offset, dev_info);
            self.input_ctx.write32(offset + 4, dev_info2);
            self.input_ctx.write32(offset + 8, 0);
            self.input_ctx.write32(offset + 12, 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write_ep_ctx(
        &self,
        context_index: usize,
        ep_type: u32,
        max_burst: u8,
        max_packet: u16,
        interval: u8,
        cerr: u8,
        deq_dcs: u64,
        avg_trb_len: u16,
        max_esit_payload: u32,
    ) {
        let offset = context_index * self.ctx_size;
        let payload_hi = ((max_esit_payload >> 16) & 0xff) as u32;
        let dword0 = ((interval as u32) << 16) | (payload_hi << 24);
        let dword1 = ((max_packet as u32 & 0xffff) << 16)
            | ((max_burst as u32 & 0xff) << 8)
            | ((ep_type & 0x7) << 3)
            | ((cerr as u32 & 0x3) << 1);
        let payload_lo = (max_esit_payload & 0xffff) << 16;
        let dword4 = payload_lo | (avg_trb_len as u32 & 0xffff);
        // SAFETY: context entry lies within 4 KiB input context block.
        unsafe {
            self.input_ctx.write32(offset, dword0);
            self.input_ctx.write32(offset + 4, dword1);
            self.input_ctx.write32(offset + 8, deq_dcs as u32);
            self.input_ctx.write32(offset + 12, (deq_dcs >> 32) as u32);
            self.input_ctx.write32(offset + 16, dword4);
        }
    }

    fn slot_mut(&mut self, slot_id: u8) -> Option<&mut Slot> {
        self.slots
            .iter_mut()
            .flatten()
            .find(|slot| slot.id == slot_id)
    }

    // --- Control transport ----------------------------------------------

    /// Standard control IN transfer. Returns actual bytes copied into `out`.
    pub fn control_in(
        &mut self,
        slot_id: u8,
        bm_request_type: u8,
        b_request: u8,
        w_value: u16,
        w_index: u16,
        out: &mut [u8],
    ) -> Result<usize> {
        if out.len() > self.io_buf.len() {
            return Err(UsbError::BufferTooLarge);
        }
        let actual = self.control_in_io(
            slot_id,
            bm_request_type,
            b_request,
            w_value,
            w_index,
            out.len(),
        )?;
        for (index, byte) in out[..actual].iter_mut().enumerate() {
            // SAFETY: actual <= out.len() <= io_buf.len().
            *byte = unsafe { self.io_buf.read8(index) };
        }
        Ok(actual)
    }

    fn control_in_io(
        &mut self,
        slot_id: u8,
        bm_request_type: u8,
        b_request: u8,
        w_value: u16,
        w_index: u16,
        len: usize,
    ) -> Result<usize> {
        if len > self.io_buf.len() {
            return Err(UsbError::BufferTooLarge);
        }
        self.control_transfer(
            slot_id,
            bm_request_type,
            b_request,
            w_value,
            w_index,
            len,
            true,
        )
    }

    /// Standard control OUT (or no-data) transfer. Returns bytes transferred.
    pub fn control_out(
        &mut self,
        slot_id: u8,
        bm_request_type: u8,
        b_request: u8,
        w_value: u16,
        w_index: u16,
        data: &[u8],
    ) -> Result<usize> {
        if data.len() > self.io_buf.len() {
            return Err(UsbError::BufferTooLarge);
        }
        for (index, byte) in data.iter().enumerate() {
            // SAFETY: data.len() <= io_buf.len().
            unsafe { self.io_buf.write8(index, *byte) };
        }
        self.control_transfer(
            slot_id,
            bm_request_type,
            b_request,
            w_value,
            w_index,
            data.len(),
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn control_transfer(
        &mut self,
        slot_id: u8,
        bm_request_type: u8,
        b_request: u8,
        w_value: u16,
        w_index: u16,
        len: usize,
        data_in: bool,
    ) -> Result<usize> {
        let len_u16 = u16::try_from(len).map_err(|_| UsbError::BufferTooLarge)?;
        let setup = [
            bm_request_type,
            b_request,
            w_value as u8,
            (w_value >> 8) as u8,
            w_index as u8,
            (w_index >> 8) as u8,
            len_u16 as u8,
            (len_u16 >> 8) as u8,
        ];
        let mut setup_word = 0u64;
        for (index, byte) in setup.iter().enumerate() {
            setup_word |= (*byte as u64) << (index * 8);
        }
        let slot_index = self.slot_index(slot_id).ok_or(UsbError::NoDevice)?;
        let trt = if len == 0 {
            0
        } else if data_in {
            3
        } else {
            2
        };
        let setup_control =
            (TRB_SETUP << TRB_TYPE_SHIFT) | TRB_IDT | ((trt & 3) << 16);
        let data_control =
            (TRB_DATA << TRB_TYPE_SHIFT) | TRB_CH | if data_in { TRB_DIR_IN } else { 0 };
        let status_in = !data_in || len == 0;
        let status_control = (TRB_STATUS << TRB_TYPE_SHIFT)
            | TRB_IOC
            | if status_in { TRB_DIR_IN } else { 0 };
        {
            let slot = self.slots[slot_index].as_mut().ok_or(UsbError::NoDevice)?;
            slot.ctrl_ring.push(setup_word, 8, setup_control);
            if len > 0 {
                slot.ctrl_ring
                    .push(self.io_buf.phys(), len as u32, data_control);
            }
            slot.ctrl_ring.push(0, 0, status_control);
        }
        self.waiting_transfer = Some(TransferWait {
            slot_id,
            dci: 1,
        });
        self.last_transfer = None;
        self.ring_slot_doorbell(slot_id, 1);
        for _ in 0..POLL_TRANSFER {
            self.drain_events();
            if let Some(done) = self.last_transfer.take() {
                self.waiting_transfer = None;
                if done.completion != COMPLETION_SUCCESS
                    && done.completion != COMPLETION_SHORT_PACKET
                {
                    return Err(UsbError::TransferFailed(done.completion));
                }
                if data_in && len > 0 {
                    let residual = (done.residual as usize).min(len);
                    return Ok(len - residual);
                }
                return Ok(len);
            }
            core::hint::spin_loop();
        }
        self.waiting_transfer = None;
        Err(UsbError::Timeout)
    }

    // --- UVC class transport --------------------------------------------

    pub fn uvc_control_in(
        &mut self,
        slot_id: u8,
        control: UvcControl,
        data: &mut [u8],
    ) -> Result<usize> {
        self.control_in(
            slot_id,
            control.bm_request_type,
            control.b_request,
            control.w_value,
            control.w_index,
            data,
        )
    }

    pub fn uvc_control_out(
        &mut self,
        slot_id: u8,
        control: UvcControl,
        data: &[u8],
    ) -> Result<usize> {
        self.control_out(
            slot_id,
            control.bm_request_type,
            control.b_request,
            control.w_value,
            control.w_index,
            data,
        )
    }

    pub fn uvc_get_info(
        &mut self,
        slot_id: u8,
        interface: u8,
        entity_id: u8,
        selector: u8,
    ) -> Result<u8> {
        let mut byte = [0u8; 1];
        let control = UvcControl::interface(
            true,
            crate::uvc::UVC_GET_INFO,
            selector,
            entity_id,
            interface,
        );
        self.uvc_control_in(slot_id, control, &mut byte)?;
        Ok(byte[0])
    }

    pub fn uvc_set_interface(&mut self, slot_id: u8, interface: u8, alternate: u8) -> Result<()> {
        // Select the alternate setting first. Only after the device accepted
        // it do we publish/configure the streaming endpoint; on failure try to
        // restore alt 0 so the device is not left half-configured.
        self.control_out(
            slot_id,
            0x01,
            0x0b,
            alternate as u16,
            interface as u16,
            &[],
        )?;
        if alternate == 0 {
            if let Some(slot) = self.slot_mut(slot_id) {
                if let Some(iso) = slot.iso.as_mut() {
                    if iso.interface == interface {
                        iso.stream_active = false;
                    }
                }
            }
            return Ok(());
        }
        let endpoint = self
            .slot(slot_id)
            .and_then(|slot| slot.uvc.streaming_endpoint_info);
        if let Some(endpoint) = endpoint {
            let configured = self
                .slot(slot_id)
                .and_then(|slot| slot.iso)
                .is_some_and(|iso| iso.dci == endpoint.dci);
            if !configured {
                if let Err(error) = self.configure_isoch_in(slot_id, interface, endpoint) {
                    let _ = self.control_out(
                        slot_id,
                        0x01,
                        0x0b,
                        0,
                        interface as u16,
                        &[],
                    );
                    return Err(error);
                }
            }
        }
        if let Some(slot) = self.slot_mut(slot_id) {
            if let Some(iso) = slot.iso.as_mut() {
                if iso.interface == interface {
                    iso.stream_active = true;
                }
            }
        }
        Ok(())
    }

    /// Non-blocking UVC/MJPEG payload read over an armed isochronous stream.
    ///
    /// Returns `Ok(0)` when no payload has completed, otherwise one payload
    /// packet copied into `out`. The completed TRB's buffer is re-armed after
    /// its bytes are copied.
    pub fn uvc_read_payload(&mut self, slot_id: u8, out: &mut [u8]) -> Result<usize> {
        self.drain_events();
        self.arm_iso_stream(slot_id)?;
        self.drain_events();
        let Some(slot_index) = self.slot_index(slot_id) else {
            return Ok(0);
        };
        let mut rearm_doorbell = None;
        let result = {
            let Some(slot) = self.slots[slot_index].as_mut() else {
                return Ok(0);
            };
            let Some(iso) = slot.iso.as_mut() else {
                return Ok(0);
            };
            if !iso.stream_active || iso.completed_count == 0 {
                return Ok(0);
            }
            let done = iso.completed[0].take().ok_or(UsbError::InvalidReport)?;
            let actual = (iso.packet_size as usize)
                .saturating_sub((done.residual as usize).min(iso.packet_size as usize));
            if out.len() < actual {
                iso.completed[0] = Some(done);
                return Err(UsbError::BufferTooLarge);
            }
            for index in 1..iso.completed_count {
                iso.completed[index - 1] = iso.completed[index];
                iso.completed[index] = None;
            }
            iso.completed_count -= 1;
            let base = done.buffer as usize * ISO_BUFFER_STRIDE;
            for (byte_index, byte) in out[..actual].iter_mut().enumerate() {
                // SAFETY: buffer index < ISO_PACKETS and base+actual fits the
                // ISO_PACKETS * ISO_BUFFER_STRIDE DMA block.
                *byte = unsafe { iso.buffers.read8(base + byte_index) };
            }
            // Re-arm the consumed buffer.
            let param = iso.buffers.phys() + (done.buffer as usize * ISO_BUFFER_STRIDE) as u64;
            let control = (1 << 31) | (TRB_ISOC << TRB_TYPE_SHIFT) | TRB_IOC;
            let trb_index = iso.ring.push(param, iso.packet_size as u32, control);
            if trb_index < iso.buffer_for_trb.len() {
                iso.buffer_for_trb[trb_index] = done.buffer;
            }
            iso.stream_outstanding = iso.stream_outstanding.saturating_add(1);
            rearm_doorbell = Some((iso.dci, slot_id));
            actual
        };
        if let Some((dci, slot_id)) = rearm_doorbell {
            self.ring_slot_doorbell(slot_id, dci);
        }
        Ok(result)
    }

    fn arm_iso_stream(&mut self, slot_id: u8) -> Result<()> {
        let Some(slot_index) = self.slot_index(slot_id) else {
            return Ok(());
        };
        let mut dci = 0u8;
        {
            let Some(slot) = self.slots[slot_index].as_mut() else {
                return Ok(());
            };
            let Some(iso) = slot.iso.as_mut() else {
                return Ok(());
            };
            if !iso.stream_active || iso.stream_outstanding != 0 {
                return Ok(());
            }
            for packet in 0..ISO_PACKETS {
                let param = iso.buffers.phys() + (packet * ISO_BUFFER_STRIDE) as u64;
                let control = (1 << 31) | (TRB_ISOC << TRB_TYPE_SHIFT) | TRB_IOC;
                let trb_index = iso.ring.push(param, iso.packet_size as u32, control);
                if trb_index < iso.buffer_for_trb.len() {
                    iso.buffer_for_trb[trb_index] = packet as u8;
                }
            }
            iso.stream_outstanding = ISO_PACKETS as u8;
            dci = iso.dci;
        }
        if dci != 0 {
            self.ring_slot_doorbell(slot_id, dci);
        }
        Ok(())
    }

    pub fn uvc_probe_or_commit(
        &mut self,
        slot_id: u8,
        interface: u8,
        selector: u8,
        set: bool,
        value: &mut UvcProbeCommit,
        uvc15: bool,
    ) -> Result<()> {
        let mut buffer = [0u8; 48];
        let len = if set {
            value.encode(&mut buffer, uvc15)?
        } else {
            if uvc15 {
                UvcProbeCommit::UVC15_LEN
            } else {
                UvcProbeCommit::UVC11_LEN
            }
        };
        let control = UvcControl::streaming(
            !set,
            if set { crate::uvc::UVC_SET_CUR } else { crate::uvc::UVC_GET_CUR },
            selector,
            interface,
        );
        if set {
            self.uvc_control_out(slot_id, control, &buffer[..len])?;
        } else {
            let got = self.uvc_control_in(slot_id, control, &mut buffer[..len])?;
            if got < len {
                return Err(UsbError::InvalidDescriptor);
            }
            *value = UvcProbeCommit::decode(&buffer[..len])?;
        }
        Ok(())
    }

    /// Configure an isochronous IN endpoint from a UVC streaming descriptor.
    /// Caller is responsible for issuing SET_INTERFACE to the alternate
    /// setting that contains this endpoint.
    pub fn configure_isoch_in(
        &mut self,
        slot_id: u8,
        interface: u8,
        endpoint: EndpointInfo,
    ) -> Result<u8> {
        if endpoint.transfer_type != 1 || !endpoint.is_in() || endpoint.max_packet == 0 {
            return Err(UsbError::UnsupportedEndpoint);
        }
        if endpoint.max_packet as usize > MAX_ISO_PACKET {
            return Err(UsbError::BufferTooLarge);
        }
        let slot_index = self.slot_index(slot_id).ok_or(UsbError::NoDevice)?;
        let (speed, port, max_dci) = {
            let slot = self.slots[slot_index].as_ref().ok_or(UsbError::NoDevice)?;
            (slot.speed, slot.port, slot.max_dci)
        };
        let ring_mem = self.dma.alloc(ISO_RING_TRBS * 16, DMA_ALIGN)?;
        // SAFETY: fresh ring memory.
        unsafe { ring_mem.zero() };
        let ring = Ring::new(ring_mem.phys(), ring_mem.virt(), ISO_RING_TRBS);
        let buffers = self.dma.alloc(ISO_PACKETS * ISO_BUFFER_STRIDE, 4096)?;
        // SAFETY: fresh isoch buffers.
        unsafe { buffers.zero() };
        let interval = ep_interval(speed, endpoint.interval);
        let burst = endpoint.max_burst as u32;
        let max_esit = endpoint.max_packet as u32 * (burst + 1);
        self.configure_endpoint_raw(
            slot_id,
            speed,
            port,
            max_dci,
            endpoint.dci,
            EP_TYPE_ISOCH_IN,
            endpoint.max_packet,
            endpoint.max_burst,
            interval,
            ring.phys,
            0,
            endpoint.max_packet,
            max_esit,
        )?;
        let endpoint_state = IsoEndpoint {
            dci: endpoint.dci,
            interface,
            ring,
            buffers,
            packet_size: endpoint.max_packet,
            buffer_for_trb: [0xff; ISO_RING_TRBS],
            stream_active: false,
            stream_outstanding: 0,
            completed: [None; ISO_PACKETS],
            completed_count: 0,
        };
        let slot = self.slots[slot_index].as_mut().ok_or(UsbError::NoDevice)?;
        slot.iso = Some(endpoint_state);
        slot.max_dci = slot.max_dci.max(endpoint.dci);
        Ok(endpoint.dci)
    }

    /// Submit a bounded one-shot isochronous IN TD batch and copy completed
    /// packets consecutively into `out`. Per-packet byte counts are written to
    /// `lengths[..frames]`; returns total bytes copied.
    pub fn isoch_in_batch(
        &mut self,
        slot_id: u8,
        dci: u8,
        frames: u8,
        out: &mut [u8],
        lengths: &mut [u16],
    ) -> Result<usize> {
        let count = frames as usize;
        if count == 0 || count > ISO_PACKETS || lengths.len() < count {
            return Err(UsbError::BufferTooLarge);
        }
        let slot_index = self.slot_index(slot_id).ok_or(UsbError::NoDevice)?;
        let (ring_phys, packet_size, buffers_virt) = {
            let slot = self.slots[slot_index].as_ref().ok_or(UsbError::NoDevice)?;
            let iso = slot.iso.as_ref().ok_or(UsbError::NoEndpoint)?;
            if iso.dci != dci {
                return Err(UsbError::NoEndpoint);
            }
            (iso.ring.phys, iso.packet_size, iso.buffers.virt())
        };
        let needed = count * packet_size as usize;
        if out.len() < needed {
            return Err(UsbError::BufferTooLarge);
        }
        {
            let slot = self.slots[slot_index].as_mut().ok_or(UsbError::NoDevice)?;
            let iso = slot.iso.as_mut().ok_or(UsbError::NoEndpoint)?;
            for packet in 0..count {
                let param = iso.buffers.phys() + (packet * ISO_BUFFER_STRIDE) as u64;
                // SIA=1 starts ASAP, TLBPC/TBC=0 = one packet, IOC on every
                // packet so residual lengths are observable per service interval.
                let control = (1 << 31) | (TRB_ISOC << TRB_TYPE_SHIFT) | TRB_IOC;
                let index = iso
                    .ring
                    .push(param, iso.packet_size as u32, control);
                if index < iso.buffer_for_trb.len() {
                    iso.buffer_for_trb[index] = packet as u8;
                }
            }
        }
        self.waiting_iso = Some(IsoWait {
            slot_id,
            dci,
            expected: frames,
            received: 0,
            packet_size,
            events: [None; ISO_PACKETS],
            error: None,
        });
        self.ring_slot_doorbell(slot_id, dci);
        let mut completed = false;
        for _ in 0..POLL_TRANSFER {
            self.drain_events();
            if let Some(wait) = self.waiting_iso {
                if wait.received >= wait.expected || wait.error.is_some() {
                    completed = true;
                    break;
                }
            }
            core::hint::spin_loop();
        }
        let Some(wait) = self.waiting_iso.take() else {
            return Err(UsbError::Timeout);
        };
        if !completed {
            return Err(UsbError::Timeout);
        }
        if let Some(code) = wait.error {
            return Err(UsbError::TransferFailed(code));
        }
        let mut total = 0usize;
        for packet in 0..count {
            let Some(done) = wait.events[packet] else {
                return Err(UsbError::TransferFailed(34));
            };
            let actual = (wait.packet_size as usize)
                .saturating_sub((done.residual as usize).min(wait.packet_size as usize));
            lengths[packet] = actual as u16;
            // SAFETY: done.buffer < ISO_PACKETS and buffers_virt points to
            // ISO_PACKETS * ISO_BUFFER_STRIDE bytes.
            for byte in 0..actual {
                out[total + byte] = unsafe {
                    core::ptr::read_volatile(
                        buffers_virt.add((done.buffer as usize) * ISO_BUFFER_STRIDE + byte),
                    )
                };
            }
            total += actual;
        }
        let _ = ring_phys;
        Ok(total)
    }

    fn record_iso_event(&mut self, ptr: u64, completion: u8, residual: u32) {
        let Some(wait) = self.waiting_iso else {
            return;
        };
        let Some(slot_index) = self.slot_index(wait.slot_id) else {
            return;
        };
        let Some(slot) = self.slots[slot_index].as_mut() else {
            return;
        };
        let Some(iso) = slot.iso.as_mut() else {
            return;
        };
        let aligned = ptr & !0xf;
        let trb_index = if aligned >= iso.ring.phys {
            let delta = aligned - iso.ring.phys;
            if delta % 16 == 0 {
                let idx = (delta / 16) as usize;
                (idx < iso.ring.entries).then_some(idx)
            } else {
                None
            }
        } else {
            None
        };
        let Some(trb_index) = trb_index else {
            return;
        };
        let buffer = iso.buffer_for_trb[trb_index];
        if buffer == 0xff {
            return;
        }
        iso.buffer_for_trb[trb_index] = 0xff;
        let mut wait = self.waiting_iso.take().unwrap();
        if completion != COMPLETION_SUCCESS && completion != COMPLETION_SHORT_PACKET {
            wait.error = Some(completion);
        } else if wait.received < wait.expected {
            let slot_index = wait.received as usize;
            wait.events[slot_index] = Some(IsoDone {
                buffer,
                residual,
                completion,
            });
            wait.received += 1;
        }
        self.waiting_iso = Some(wait);
    }

    fn handle_iso_stream_event(
        &mut self,
        slot_id: u8,
        dci: u8,
        ptr: u64,
        completion: u8,
        residual: u32,
    ) -> bool {
        let Some(slot_index) = self.slot_index(slot_id) else {
            return false;
        };
        let Some(slot) = self.slots[slot_index].as_mut() else {
            return false;
        };
        let Some(iso) = slot.iso.as_mut() else {
            return false;
        };
        if iso.dci != dci {
            return false;
        }
        let aligned = ptr & !0xf;
        let trb_index = if aligned >= iso.ring.phys {
            let delta = aligned - iso.ring.phys;
            if delta % 16 == 0 {
                let idx = (delta / 16) as usize;
                (idx < iso.ring.entries).then_some(idx)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(trb_index) = trb_index {
            let buffer = iso.buffer_for_trb[trb_index];
            if buffer != 0xff {
                iso.buffer_for_trb[trb_index] = 0xff;
                iso.stream_outstanding = iso.stream_outstanding.saturating_sub(1);
                if completion != COMPLETION_SUCCESS && completion != COMPLETION_SHORT_PACKET {
                    iso.stream_active = false;
                    iso.completed = [None; ISO_PACKETS];
                    iso.completed_count = 0;
                } else if iso.stream_active && iso.completed_count < ISO_PACKETS {
                    iso.completed[iso.completed_count] = Some(IsoDone {
                        buffer,
                        residual,
                        completion,
                    });
                    iso.completed_count += 1;
                }
            }
        }
        true
    }

    // --- Polling ---------------------------------------------------------

    /// Process one pending event/port change and return a decoded HID event.
    pub fn poll_hid_event(&mut self) -> Option<HidEvent> {
        if let Some(event) = self.hid_queue.pop() {
            return Some(event);
        }
        self.drain_events();
        if let Some(event) = self.hid_queue.pop() {
            return Some(event);
        }
        if self.port_change_pending {
            self.service_port_changes();
            if let Some(event) = self.hid_queue.pop() {
                return Some(event);
            }
        } else if self.retry_delay > 0 {
            self.retry_delay -= 1;
        } else if self.needs_port_retry() {
            let _ = self.enumerate_ports();
            if let Some(event) = self.hid_queue.pop() {
                return Some(event);
            }
        }
        None
    }

    fn service_port_changes(&mut self) {
        self.port_change_pending = false;
        let mut disconnected_slots = [0u8; MAX_DEVICES];
        let mut disconnected_count = 0usize;
        for port in 1..=self.active_ports {
            let psc = self.read_portsc(port);
            let changes = psc & PORTSC_CHANGE_BITS;
            if changes != 0 {
                self.write_portsc(port, port_ctrl_base(psc) | changes);
            }
            let connected = psc & PORTSC_CCS != 0;
            let index = port as usize - 1;
            if connected != self.ports[index].connected {
                if connected {
                    self.ports[index].connected = true;
                    self.ports[index].enumerated = false;
                    self.ports[index].attempts = 0;
                    self.ports[index].slot_id = 0;
                } else {
                    self.ports[index].connected = false;
                    self.ports[index].enumerated = false;
                    self.ports[index].attempts = 0;
                    let slot = self.ports[index].slot_id;
                    self.ports[index].slot_id = 0;
                    if slot != 0 && disconnected_count < disconnected_slots.len() {
                        disconnected_slots[disconnected_count] = slot;
                        disconnected_count += 1;
                    }
                }
            }
        }
        for slot_id in disconnected_slots[..disconnected_count].iter().copied() {
            if let Some(index) = self.slot_index(slot_id) {
                self.cleanup_slot(index);
                self.hid_queue.clear();
                self.topology_revision = self.topology_revision.wrapping_add(1);
            }
        }
        self.retry_delay = 0;
        let _ = self.enumerate_ports();
    }

    // --- Status helpers --------------------------------------------------

    pub fn write_status<W: fmt::Write>(&self, out: &mut W) -> fmt::Result {
        let info = self.info();
        writeln!(
            out,
            "xHCI v{:04x} caplen={} slots={} ports={}/{} ctx={} ac64={} scratch={} dma={}KiB devices={} connected={} cmd={} events={} hid={}",
            info.hci_version,
            info.caplen,
            info.max_slots_enabled,
            info.active_ports,
            info.max_ports,
            info.context_size,
            info.ac64 as u8,
            info.scratchpads,
            info.dma_used / 1024,
            self.device_count(),
            self.connected_port_count(),
            self.command_count,
            self.transfer_event_count,
            self.hid_report_count
        )?;
        for slot in self.slots.iter().flatten() {
            let d = slot.info;
            writeln!(
                out,
                "  slot={} port={} speed={} id={:04x}:{:04x} class={:02x}/{:02x}/{:02x} cfg={} hid[kbd={} mouse={} abs={}] uvc={}",
                d.slot_id,
                d.port,
                speed_name(d.speed),
                d.vendor_id,
                d.product_id,
                d.class_code,
                d.subclass,
                d.protocol,
                d.config_value,
                d.has_keyboard as u8,
                d.has_mouse as u8,
                d.has_absolute_pointer as u8,
                d.has_uvc as u8
            )?;
            if slot.uvc.present() {
                if let Some((format, frame)) = slot.uvc.first_frame() {
                    writeln!(
                        out,
                        "    uvc vc={} vs={} endpoint={:02x} frame={}x{} fmt={} bpp={}",
                        slot.uvc.vc_interface.unwrap_or(0),
                        slot.uvc.vs_interface.unwrap_or(0),
                        slot.uvc.streaming_endpoint_address.unwrap_or(0),
                        frame.width,
                        frame.height,
                        format.format_index,
                        format.bits_per_pixel
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn stats(&self) -> (usize, usize, u32, u32, u32) {
        (
            self.connected_port_count(),
            self.device_count(),
            self.command_count,
            self.transfer_event_count,
            self.hid_report_count,
        )
    }

    pub fn controller_error(&self) -> Option<u32> {
        self.controller_error
    }

    pub fn mmio_len(&self) -> usize {
        self.mmio_len
    }
}

pub fn speed_name(speed: u8) -> &'static str {
    match speed {
        1 => "full",
        2 => "low",
        3 => "high",
        4 => "super",
        5 => "super+",
        _ => "unknown",
    }
}

fn default_ep0_mps(speed: u8) -> u16 {
    match speed {
        4 | 5 => 512,
        3 => 64,
        _ => 8,
    }
}

fn valid_ep0_mps(speed: u8, mps: u8) -> bool {
    match speed {
        4 | 5 => mps == 9, // USB3 advertises 2^9 = 512 as an exponent
        3 => mps == 64,
        2 => mps == 8,
        _ => matches!(mps, 8 | 16 | 32 | 64),
    }
}

fn ep_interval(speed: u8, b_interval: u8) -> u8 {
    if b_interval == 0 {
        return 0;
    }
    match speed {
        1 | 2 => {
            // Full/low-speed interrupt: floor(log2(bInterval * 8)), clamped 3..10.
            let microframes = (b_interval as u32) * 8;
            let exp = 31 - microframes.leading_zeros();
            exp.clamp(3, 10) as u8
        }
        _ => b_interval.saturating_sub(1).min(15),
    }
}

fn port_ctrl_base(portsc: u32) -> u32 {
    portsc & (PORTSC_PP | PORTSC_PIC_MASK | PORTSC_WAKE_BITS)
}

fn spin_until(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..POLL_RESET {
        if condition() {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

#[inline]
unsafe fn mmio_r32(base: *mut u8, offset: usize) -> u32 {
    // SAFETY: caller guarantees mapped MMIO and alignment.
    u32::from_le(unsafe {
        core::ptr::read_volatile(base.add(offset) as *const u32)
    })
}

#[inline]
unsafe fn mmio_w32(base: *mut u8, offset: usize, value: u32) {
    // SAFETY: caller guarantees mapped MMIO and alignment.
    unsafe {
        core::ptr::write_volatile(base.add(offset) as *mut u32, value.to_le());
    }
}

#[inline]
unsafe fn mmio_r64(base: *mut u8, offset: usize) -> u64 {
    // SAFETY: caller guarantees mapped MMIO.
    (unsafe { mmio_r32(base, offset) } as u64)
        | ((unsafe { mmio_r32(base, offset + 4) } as u64) << 32)
}

#[inline]
unsafe fn mmio_w64(base: *mut u8, offset: usize, value: u64) {
    // Split into two 32-bit writes (low first) for xHCI 64-bit registers.
    // SAFETY: caller guarantees mapped MMIO.
    unsafe {
        mmio_w32(base, offset, value as u32);
        mmio_w32(base, offset + 4, (value >> 32) as u32);
    }
}

#[inline]
unsafe fn write_trb(virt: *mut u8, index: usize, param: u64, status: u32, control: u32) {
    let offset = index * 16;
    // SAFETY: caller validates ring index; xHCI TRBs are 16-byte aligned.
    unsafe {
        core::ptr::write_volatile(virt.add(offset) as *mut u64, param.to_le());
        core::ptr::write_volatile(virt.add(offset + 8) as *mut u32, status.to_le());
        core::ptr::write_volatile(virt.add(offset + 12) as *mut u32, control.to_le());
    }
}

#[inline]
unsafe fn read_u32(virt: *mut u8, offset: usize) -> u32 {
    // SAFETY: caller validates DMA offset.
    u32::from_le(unsafe {
        core::ptr::read_volatile(virt.add(offset) as *const u32)
    })
}

#[inline]
unsafe fn read_u64(virt: *mut u8, offset: usize) -> u64 {
    // SAFETY: caller validates DMA offset.
    u64::from_le(unsafe {
        core::ptr::read_volatile(virt.add(offset) as *const u64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_conversion_matches_xhci_rules() {
        assert_eq!(ep_interval(1, 1), 3); // 8 microframes
        assert_eq!(ep_interval(1, 10), 6); // 80 -> 64 microframes
        assert_eq!(ep_interval(2, 1), 3);
        assert_eq!(ep_interval(3, 10), 9); // high-speed: bInterval - 1
        assert_eq!(ep_interval(4, 1), 0);
        assert_eq!(ep_interval(4, 16), 15);
    }

    #[test]
    fn ep0_default_mps_follows_speed_and_descriptor_encoding() {
        assert_eq!(default_ep0_mps(1), 8); // full-speed default
        assert_eq!(default_ep0_mps(2), 8); // low-speed only
        assert_eq!(default_ep0_mps(3), 64); // high-speed default
        assert_eq!(default_ep0_mps(4), 512); // super-speed default
        assert!(valid_ep0_mps(3, 64));
        assert!(!valid_ep0_mps(3, 8));
        assert!(valid_ep0_mps(1, 64));
        assert!(valid_ep0_mps(2, 8));
        assert!(!valid_ep0_mps(2, 64));
        // USB3 bMaxPacketSize0 encodes 2^9 = 512 as exponent 9.
        assert!(valid_ep0_mps(4, 9));
        assert!(!valid_ep0_mps(4, 64));
    }

    #[test]
    fn ring_link_trb_and_cycle_toggle() {
        #[repr(C, align(64))]
        struct Aligned([u8; 64]);
        let mut memory = Aligned([0u8; 64]);
        let ptr = memory.0.as_mut_ptr();
        let base_phys = 0x1000u64;
        let mut ring = Ring::new(base_phys, ptr, 4);
        assert_eq!(ring.push(0x11, 1, TRB_NORMAL << TRB_TYPE_SHIFT), 0);
        assert_eq!(ring.push(0x22, 2, TRB_NORMAL << TRB_TYPE_SHIFT), 1);
        // Entry 2 is the last usable slot; this write also publishes Link at 3.
        assert_eq!(ring.push(0x33, 3, TRB_NORMAL << TRB_TYPE_SHIFT), 2);
        assert_eq!((ring.tail, ring.cycle), (0, 0));
        let link_control = unsafe { read_u32(ptr, 3 * 16 + 12) };
        assert_eq!(link_control & 1, 1); // same cycle as just-written TRB 2
        assert_eq!((link_control >> 10) & 0x3f, TRB_LINK);
        assert_eq!(link_control & TRB_TC, TRB_TC);
        let link_param = unsafe { read_u64(ptr, 3 * 16) };
        assert_eq!(link_param, base_phys);
        assert_eq!(ring.push(0x44, 4, TRB_NORMAL << TRB_TYPE_SHIFT), 0);
        let control0 = unsafe { read_u32(ptr, 12) };
        assert_eq!(control0 & 1, 0);
        // tail=1, cycle=0 => dequeue points at entry 1 with DCS=0.
        assert_eq!(ring.next_deq_dcs(), base_phys + 16);
    }

    #[test]
    fn port_control_base_preserves_power_and_wake_only() {
        let value = PORTSC_CCS
            | PORTSC_PED
            | PORTSC_PP
            | PORTSC_CSC
            | PORTSC_PRC
            | PORTSC_PLS_MASK
            | PORTSC_WAKE_BITS;
        let base = port_ctrl_base(value);
        assert_ne!(base & PORTSC_PP, 0);
        assert_eq!(base & PORTSC_WAKE_BITS, PORTSC_WAKE_BITS);
        assert_eq!(base & (PORTSC_CCS | PORTSC_PED | PORTSC_PRC | PORTSC_PLS_MASK), 0);
    }

    #[test]
    fn hid_queue_bounded_fifo() {
        let mut q = HidQueue::new();
        for n in 0..(MAX_HID_EVENTS + 4) {
            q.push(HidEvent::Mouse {
                dx: n as i32,
                dy: 0,
                wheel: 0,
                buttons: 0,
            });
        }
        assert_eq!(q.len, MAX_HID_EVENTS);
        for n in 0..MAX_HID_EVENTS {
            match q.pop() {
                Some(HidEvent::Mouse { dx, .. }) => assert_eq!(dx as usize, n),
                _ => panic!("unexpected event"),
            }
        }
        assert!(q.pop().is_none());
    }

    #[test]
    fn hid_queue_clear_discards_events_from_removed_device() {
        let mut q = HidQueue::new();
        q.push(HidEvent::Key {
            key: crate::hid::HidKey::Char(b'x'),
            shift: false,
            ctrl: false,
            alt: false,
        });
        q.push(HidEvent::Mouse {
            dx: 1,
            dy: 0,
            wheel: 0,
            buttons: 0,
        });
        assert_eq!(q.len, 2);
        q.clear();
        assert_eq!(q.len, 0);
        assert!(q.pop().is_none());
        q.push(HidEvent::Mouse {
            dx: 2,
            dy: 0,
            wheel: 0,
            buttons: 0,
        });
        assert!(matches!(q.pop(), Some(HidEvent::Mouse { dx: 2, .. })));
    }
}
