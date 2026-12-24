// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Owned xHCI/USB worker for SMP and single-core boots.
//!
//! The xHCI controller, HID reports and UVC state stay behind one
//! [`SpinLock`]. An AP `WorkItem` performs a bounded HID poll and publishes
//! normalized events through an [`InputChannel`] into [`GuiQueues`], then
//! prefetches at most a few UVC payloads into a bounded payload ring for the
//! capture adapter. The BSP only consumes already-decoded descriptors and
//! performs synchronized UVC control calls; it never owns a raw `UsbService`
//! pointer and never polls xHCI directly.
//!
//! Single-core boots execute the same bounded worker turn inline from
//! [`poll_inline`]. Exactly one logical owner always touches the hardware.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use rustos_capture::uvc_camera::PAYLOAD_SCRATCH;
use rustos_cpu::smp::WorkItem;
use rustos_cpu::smp::sync::SpinLock;
use rustos_drivers::input::{
    INPUT_BUTTON_LEFT, INPUT_BUTTON_MIDDLE, INPUT_BUTTON_RIGHT, InputChannel, InputConsumer,
    InputEvent, InputEventKind, InputKey, InputProducer, InputSource, QueueError,
};
use rustos_gui::input::{Buttons, Key, MousePacket};
use rustos_gui::runtime::{GuiQueues, InputEvent as GuiInputEvent};
use rustos_usb::UsbError;

use crate::usb::{Event as UsbEvent, UsbService};

const CHANNEL_CAP: usize = 128;
const HID_POLL_BUDGET: usize = 32;
const DRAIN_BUDGET: usize = 64;
const UVC_PAYLOAD_CAP: usize = 16;
const UVC_POLL_BUDGET: usize = 4;

/// A `UsbService` is safe to move between CPUs under the module lock: all
/// access to its MMIO/DMA state goes through [`with_service`] / the locked
/// worker turn, and no borrowed reference escapes a locked operation.
struct OwnedUsbService(UsbService);

// SAFETY: the wrapper is only constructed during `init` and every access
// after publication is serialized by `SERVICE: SpinLock<Option<...>>`.
unsafe impl Send for OwnedUsbService {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbTopology {
    pub attached: bool,
    pub slot: Option<u8>,
    pub descriptor_bytes: usize,
}

impl UsbTopology {
    const EMPTY: Self = Self {
        attached: false,
        slot: None,
        descriptor_bytes: 0,
    };
}

#[derive(Clone, Copy)]
struct UvcPayloadSlot {
    len: u16,
    bytes: [u8; PAYLOAD_SCRATCH],
}

struct UvcPayloadRing {
    slots: [UvcPayloadSlot; UVC_PAYLOAD_CAP],
    head: usize,
    tail: usize,
    len: usize,
    slot_id: u8,
}

impl UvcPayloadRing {
    const fn new() -> Self {
        Self {
            slots: [UvcPayloadSlot {
                len: 0,
                bytes: [0; PAYLOAD_SCRATCH],
            }; UVC_PAYLOAD_CAP],
            head: 0,
            tail: 0,
            len: 0,
            slot_id: 0,
        }
    }

    fn clear(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.len = 0;
        self.slot_id = 0;
    }

    fn free_capacity(&self) -> usize {
        UVC_PAYLOAD_CAP.saturating_sub(self.len)
    }

    fn push(&mut self, slot_id: u8, data: &[u8]) -> bool {
        if data.is_empty() || data.len() > PAYLOAD_SCRATCH || self.len >= UVC_PAYLOAD_CAP {
            return false;
        }
        if self.len == 0 {
            self.slot_id = slot_id;
        } else if self.slot_id != slot_id {
            return false;
        }
        let slot = &mut self.slots[self.tail];
        slot.len = data.len() as u16;
        slot.bytes[..data.len()].copy_from_slice(data);
        self.tail = (self.tail + 1) % UVC_PAYLOAD_CAP;
        self.len += 1;
        true
    }

    fn pop_into(&mut self, slot_id: u8, out: &mut [u8]) -> Result<usize, UsbError> {
        if self.len == 0 || self.slot_id != slot_id {
            return Ok(0);
        }
        let slot = &self.slots[self.head];
        let len = usize::from(slot.len);
        if out.len() < len {
            return Err(UsbError::BufferTooLarge);
        }
        out[..len].copy_from_slice(&slot.bytes[..len]);
        self.head = (self.head + 1) % UVC_PAYLOAD_CAP;
        self.len -= 1;
        Ok(len)
    }
}

static SERVICE: SpinLock<Option<OwnedUsbService>> = SpinLock::new(None);
static CHANNEL: InputChannel<CHANNEL_CAP> = InputChannel::new();
static PRODUCER: SpinLock<Option<InputProducer<'static, CHANNEL_CAP>>> = SpinLock::new(None);
static CONSUMER: SpinLock<Option<InputConsumer<'static, CHANNEL_CAP>>> = SpinLock::new(None);
static QUEUES: SpinLock<Option<&'static GuiQueues>> = SpinLock::new(None);
static TOPOLOGY: SpinLock<UsbTopology> = SpinLock::new(UsbTopology::EMPTY);
static UVC_RING: SpinLock<UvcPayloadRing> = SpinLock::new(UvcPayloadRing::new());
static UVC_PREFETCH_ERROR: SpinLock<Option<UsbError>> = SpinLock::new(None);
static UVC_STREAM_SLOT: AtomicU32 = AtomicU32::new(u32::MAX);

static ACTIVE: AtomicBool = AtomicBool::new(false);
static INFLIGHT: AtomicBool = AtomicBool::new(false);
static KEYBOARD_ENABLED: AtomicBool = AtomicBool::new(true);
static POINTER_ENABLED: AtomicBool = AtomicBool::new(true);
static HAS_KEYBOARD: AtomicBool = AtomicBool::new(false);
static HAS_POINTER: AtomicBool = AtomicBool::new(false);
static HAS_MOUSE: AtomicBool = AtomicBool::new(false);
static HAS_UVC: AtomicBool = AtomicBool::new(false);
static DROPPED_PRODUCER_FULL: AtomicU64 = AtomicU64::new(0);
static AP_TURNS: AtomicU64 = AtomicU64::new(0);
static EVENTS_DELIVERED: AtomicU64 = AtomicU64::new(0);

fn buttons_mask(buttons: Buttons) -> u8 {
    let mut mask = 0u8;
    if buttons.left {
        mask |= INPUT_BUTTON_LEFT;
    }
    if buttons.right {
        mask |= INPUT_BUTTON_RIGHT;
    }
    if buttons.middle {
        mask |= INPUT_BUTTON_MIDDLE;
    }
    mask
}

fn buttons_from_mask(mask: u8) -> Buttons {
    Buttons {
        left: mask & INPUT_BUTTON_LEFT != 0,
        right: mask & INPUT_BUTTON_RIGHT != 0,
        middle: mask & INPUT_BUTTON_MIDDLE != 0,
    }
}

fn input_key(key: Key) -> InputKey {
    match key {
        Key::Char(byte) => InputKey::Char(byte),
        Key::Enter => InputKey::Enter,
        Key::Escape => InputKey::Escape,
        Key::Start => InputKey::Start,
        Key::Tab => InputKey::Tab,
        Key::Backspace => InputKey::Backspace,
        Key::Up => InputKey::Up,
        Key::Down => InputKey::Down,
        Key::Left => InputKey::Left,
        Key::Right => InputKey::Right,
        Key::PageUp => InputKey::PageUp,
        Key::PageDown => InputKey::PageDown,
        Key::Home => InputKey::Home,
        Key::End => InputKey::End,
        Key::Delete => InputKey::Delete,
    }
}

fn gui_key(key: InputKey) -> Option<Key> {
    Some(match key {
        InputKey::Char(byte) => Key::Char(byte),
        InputKey::Enter => Key::Enter,
        InputKey::Escape => Key::Escape,
        InputKey::Start => Key::Start,
        InputKey::Tab => Key::Tab,
        InputKey::Backspace => Key::Backspace,
        InputKey::Up => Key::Up,
        InputKey::Down => Key::Down,
        InputKey::Left => Key::Left,
        InputKey::Right => Key::Right,
        InputKey::PageUp => Key::PageUp,
        InputKey::PageDown => Key::PageDown,
        InputKey::Home => Key::Home,
        InputKey::End => Key::End,
        InputKey::Delete => Key::Delete,
        InputKey::Other(_) => return None,
    })
}

fn event_kind(event: UsbEvent) -> InputEventKind {
    match event {
        UsbEvent::Key { key, shift, ctrl } => InputEventKind::Key {
            key: input_key(key),
            pressed: true,
            shift,
            ctrl,
            alt: false,
        },
        UsbEvent::Mouse(packet) => {
            if packet.overflow {
                InputEventKind::SyncDropped
            } else {
                InputEventKind::PointerRelative {
                    dx: packet.dx,
                    dy: packet.dy,
                    wheel: i32::from(packet.wheel),
                    buttons: buttons_mask(packet.buttons),
                }
            }
        }
        UsbEvent::Absolute {
            x,
            y,
            buttons,
            wheel,
        } => InputEventKind::PointerAbsolute {
            x,
            y,
            wheel: i32::from(wheel),
            buttons: buttons_mask(buttons),
        },
    }
}

fn publish_to_gui(queues: &GuiQueues, event: InputEvent) {
    let mapped = match event.kind {
        InputEventKind::Key {
            key,
            pressed: _,
            shift,
            ctrl,
            alt: _,
        } => gui_key(key).map(|key| GuiInputEvent::Key { key, shift, ctrl }),
        InputEventKind::PointerRelative {
            dx,
            dy,
            wheel,
            buttons,
        } => Some(GuiInputEvent::Pointer(MousePacket {
            dx,
            dy,
            wheel: wheel.clamp(i8::MIN as i32, i8::MAX as i32) as i8,
            buttons: buttons_from_mask(buttons),
            overflow: false,
        })),
        InputEventKind::PointerAbsolute {
            x,
            y,
            wheel,
            buttons,
        } => Some(GuiInputEvent::PointerAbsolute {
            x: x.max(0) as u32,
            y: y.max(0) as u32,
            buttons: buttons_from_mask(buttons),
            wheel: wheel.clamp(i8::MIN as i32, i8::MAX as i32) as i8,
        }),
        InputEventKind::SyncDropped => Some(GuiInputEvent::SyncDropped),
    };
    if let Some(event) = mapped {
        // Full GuiQueues is explicit backpressure; BoundedRing counts drops.
        if queues.push_input(event).is_ok() {
            EVENTS_DELIVERED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn record_producer_result(result: Result<(), QueueError>) {
    match result {
        Ok(()) | Err(QueueError::Closed) => {}
        Err(QueueError::Full) => {
            DROPPED_PRODUCER_FULL.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {}
    }
}

fn drain_to_gui() {
    let queues = *QUEUES.lock();
    let Some(queues) = queues else {
        return;
    };
    let mut consumer = CONSUMER.lock();
    if let Some(consumer) = consumer.as_mut() {
        let _ = consumer.take_wake();
        consumer.drain_budget(DRAIN_BUDGET, |event| publish_to_gui(queues, event));
    }
}

fn publish_topology(service: &UsbService) {
    HAS_KEYBOARD.store(service.has_keyboard(), Ordering::Release);
    HAS_POINTER.store(service.has_pointer(), Ordering::Release);
    HAS_MOUSE.store(service.has_mouse(), Ordering::Release);
    HAS_UVC.store(service.has_uvc(), Ordering::Release);
    let slot = service.uvc_slot();
    let descriptor_bytes = slot
        .and_then(|slot| service.uvc_config_descriptor(slot))
        .map(|bytes| bytes.len())
        .unwrap_or(0);
    *TOPOLOGY.lock() = UsbTopology {
        attached: true,
        slot,
        descriptor_bytes,
    };
}

fn prefetch_uvc(service: &mut UsbService) {
    let raw_slot = UVC_STREAM_SLOT.load(Ordering::Acquire);
    if raw_slot == u32::MAX {
        return;
    }
    let slot = raw_slot as u8;
    let mut payload = [0u8; PAYLOAD_SCRATCH];
    for _ in 0..UVC_POLL_BUDGET {
        if UVC_RING.lock().free_capacity() == 0 {
            break;
        }
        match service.uvc_read_payload(slot, &mut payload) {
            Ok(0) => break,
            Ok(len) if len <= payload.len() => {
                if !UVC_RING.lock().push(slot, &payload[..len]) {
                    break;
                }
            }
            Ok(_) => break,
            Err(error) => {
                *UVC_PREFETCH_ERROR.lock() = Some(error);
                break;
            }
        }
    }
}

fn usb_poll_job(arg: usize) {
    if arg != 0 {
        AP_TURNS.fetch_add(1, Ordering::Relaxed);
    }
    {
        let mut service_guard = SERVICE.lock();
        let mut producer_guard = PRODUCER.lock();
        if let Some(owned) = service_guard.as_mut() {
            let service = &mut owned.0;
            let keyboard_enabled = KEYBOARD_ENABLED.load(Ordering::Acquire);
            let pointer_enabled = POINTER_ENABLED.load(Ordering::Acquire);
            for _ in 0..HID_POLL_BUDGET {
                let Some(event) = service.poll() else {
                    break;
                };
                let enabled = match event {
                    UsbEvent::Key { .. } => keyboard_enabled,
                    UsbEvent::Mouse(_) | UsbEvent::Absolute { .. } => pointer_enabled,
                };
                if enabled {
                    if let Some(producer) = producer_guard.as_mut() {
                        record_producer_result(producer.publish(event_kind(event)));
                    }
                }
            }
            publish_topology(service);
            prefetch_uvc(service);
        }
    }
    drain_to_gui();
    INFLIGHT.store(false, Ordering::Release);
}

fn install(mut service: UsbService, queues: Option<&'static GuiQueues>) -> bool {
    if SERVICE.lock().is_some() {
        return false;
    }
    // Capture keeps only copied topology state; its UVC transport calls the
    // synchronized functions below instead of retaining a raw pointer.
    crate::capture::bind_usb(&mut service);
    publish_topology(&service);

    if queues.is_some() {
        match CHANNEL.split(InputSource::UsbHid, 0) {
            Ok((producer, consumer)) => {
                *PRODUCER.lock() = Some(producer);
                *CONSUMER.lock() = Some(consumer);
            }
            Err(error) => {
                rustos_console::serial_println!("[input] USB HID channel unavailable: {}", error);
                *TOPOLOGY.lock() = UsbTopology::EMPTY;
                crate::capture::unbind_usb();
                return false;
            }
        }
    }
    *QUEUES.lock() = queues;
    UVC_STREAM_SLOT.store(u32::MAX, Ordering::Release);
    UVC_RING.lock().clear();
    *UVC_PREFETCH_ERROR.lock() = None;
    KEYBOARD_ENABLED.store(true, Ordering::Release);
    POINTER_ENABLED.store(true, Ordering::Release);
    INFLIGHT.store(false, Ordering::Release);
    *SERVICE.lock() = Some(OwnedUsbService(service));
    ACTIVE.store(true, Ordering::Release);
    true
}

/// Take ownership of the probed USB service and install the bounded HID/UVC
/// worker. Returns whether the worker is active.
pub fn init(service: UsbService, queues: &'static GuiQueues) -> bool {
    install(service, Some(queues))
}

/// Variant for tests/diagnostics where no GUI input queue is attached. HID
/// reports are still consumed and counted, while UVC operations remain
/// available through the synchronized functions.
pub fn init_without_queues(service: UsbService) -> bool {
    install(service, None)
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub fn has_keyboard() -> bool {
    HAS_KEYBOARD.load(Ordering::Acquire)
}

pub fn has_pointer() -> bool {
    HAS_POINTER.load(Ordering::Acquire)
}

pub fn has_mouse() -> bool {
    HAS_MOUSE.load(Ordering::Acquire)
}

pub fn has_uvc() -> bool {
    HAS_UVC.load(Ordering::Acquire)
}

pub fn producer_dropped() -> u64 {
    DROPPED_PRODUCER_FULL.load(Ordering::Relaxed)
}

pub fn set_keyboard_enabled(enabled: bool) {
    KEYBOARD_ENABLED.store(enabled, Ordering::Release);
}

pub fn set_pointer_enabled(enabled: bool) {
    POINTER_ENABLED.store(enabled, Ordering::Release);
}

pub fn keyboard_enabled() -> bool {
    KEYBOARD_ENABLED.load(Ordering::Acquire)
}

pub fn pointer_enabled() -> bool {
    POINTER_ENABLED.load(Ordering::Acquire)
}

/// Snapshot of copied UVC topology; never leaks a reference into the locked
/// `UsbService`.
pub fn topology() -> Option<UsbTopology> {
    let topology = *TOPOLOGY.lock();
    topology.attached.then_some(topology)
}

/// Queue one bounded USB worker turn on an online AP. Returns `true` when it
/// is queued/running (or already in flight); `false` asks the caller to run
/// [`poll_inline`] as the single-core/queue-full fallback.
pub fn schedule_on_ap() -> bool {
    if !is_active() {
        return false;
    }
    if !rustos_kernel_v3::smp::ap_workers_available() {
        return false;
    }
    if INFLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return true;
    }
    if rustos_kernel_v3::smp::submit_work(WorkItem::new(usb_poll_job, 1)) {
        true
    } else {
        INFLIGHT.store(false, Ordering::Release);
        false
    }
}

/// Single-core / queue-full fallback: execute exactly one bounded turn inline.
pub fn poll_inline() {
    if !is_active() {
        return;
    }
    if INFLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    usb_poll_job(0);
}

/// Stop the worker, release the owned service and detach capture topology.
pub fn disable() {
    while INFLIGHT.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    ACTIVE.store(false, Ordering::Release);
    if PRODUCER.lock().is_some() {
        CHANNEL.close();
    }
    *QUEUES.lock() = None;
    drop(CONSUMER.lock().take());
    drop(PRODUCER.lock().take());
    UVC_STREAM_SLOT.store(u32::MAX, Ordering::Release);
    UVC_RING.lock().clear();
    *UVC_PREFETCH_ERROR.lock() = None;
    drop(SERVICE.lock().take());
    *TOPOLOGY.lock() = UsbTopology::EMPTY;
    HAS_KEYBOARD.store(false, Ordering::Release);
    HAS_POINTER.store(false, Ordering::Release);
    HAS_MOUSE.store(false, Ordering::Release);
    HAS_UVC.store(false, Ordering::Release);
    INFLIGHT.store(false, Ordering::Release);
    crate::capture::unbind_usb();
}

pub fn log_status() {
    let guard = SERVICE.lock();
    if let Some(owned) = guard.as_ref() {
        owned.0.log_status();
    }
}

pub fn set_display_size(width: u32, height: u32) -> bool {
    let mut guard = SERVICE.lock();
    if let Some(owned) = guard.as_mut() {
        owned.0.set_display_size(width, height);
        true
    } else {
        false
    }
}

/// Copy the UVC configuration descriptor out of the locked service. The
/// caller owns the bounded buffer and can parse it without retaining a
/// reference into DMA memory.
pub fn copy_uvc_config_descriptor(slot_id: u8, out: &mut [u8]) -> Option<usize> {
    let guard = SERVICE.lock();
    let bytes = guard.as_ref()?.0.uvc_config_descriptor(slot_id)?;
    if bytes.len() > out.len() {
        return None;
    }
    out[..bytes.len()].copy_from_slice(bytes);
    Some(bytes.len())
}

pub fn uvc_control_in(
    slot_id: u8,
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    data: &mut [u8],
) -> Result<usize, UsbError> {
    let mut guard = SERVICE.lock();
    guard.as_mut().ok_or(UsbError::NoDevice)?.0.uvc_control_in(
        slot_id,
        request_type,
        request,
        value,
        index,
        data,
    )
}

pub fn uvc_control_out(
    slot_id: u8,
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    data: &[u8],
) -> Result<usize, UsbError> {
    let mut guard = SERVICE.lock();
    guard.as_mut().ok_or(UsbError::NoDevice)?.0.uvc_control_out(
        slot_id,
        request_type,
        request,
        value,
        index,
        data,
    )
}

pub fn uvc_set_interface(slot_id: u8, interface: u8, alternate: u8) -> Result<(), UsbError> {
    let result = {
        let mut guard = SERVICE.lock();
        guard
            .as_mut()
            .ok_or(UsbError::NoDevice)?
            .0
            .uvc_set_interface(slot_id, interface, alternate)
    };
    if result.is_ok() {
        if alternate == 0 {
            if UVC_STREAM_SLOT
                .compare_exchange(
                    u32::from(slot_id),
                    u32::MAX,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                UVC_RING.lock().clear();
                *UVC_PREFETCH_ERROR.lock() = None;
            }
        } else if UVC_STREAM_SLOT.swap(u32::from(slot_id), Ordering::AcqRel) != u32::from(slot_id) {
            UVC_RING.lock().clear();
            *UVC_PREFETCH_ERROR.lock() = None;
        }
    }
    result
}

/// Pop one already-prefetched UVC payload. The worker polls the device on an
/// AP (or inline fallback); returning `Ok(0)` means no payload is ready yet.
pub fn uvc_read_payload(slot_id: u8, out: &mut [u8]) -> Result<usize, UsbError> {
    let result = UVC_RING.lock().pop_into(slot_id, out);
    match result {
        Ok(0) => {
            if let Some(error) = UVC_PREFETCH_ERROR.lock().take() {
                Err(error)
            } else {
                Ok(0)
            }
        }
        other => other,
    }
}

/// Stop prefetching and discard queued payloads when capture releases its
/// camera session.
pub fn clear_uvc_stream() {
    UVC_STREAM_SLOT.store(u32::MAX, Ordering::Release);
    UVC_RING.lock().clear();
    *UVC_PREFETCH_ERROR.lock() = None;
}

pub fn ap_turns() -> u64 {
    AP_TURNS.load(Ordering::Relaxed)
}

pub fn events_delivered() -> u64 {
    EVENTS_DELIVERED.load(Ordering::Relaxed)
}
