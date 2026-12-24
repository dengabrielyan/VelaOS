// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Owned virtio-tablet producer on an AP worker.
//!
//! The tablet driver has exclusive ownership of its virtqueue and DMA. The
//! GUI never polls it directly: an SMP `WorkItem` runs `poll_into` on an AP,
//! drains the bounded input channel and publishes already-decoded descriptors
//! into `GuiQueues`. On a single-core boot `poll_inline` performs the same
//! bounded turn on the BSP, so there is exactly one owner either way.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustos_cpu::smp::WorkItem;
use rustos_cpu::smp::sync::SpinLock;
use rustos_drivers::input::{
    InputChannel, InputConsumer, InputEvent, InputEventKind, InputProducer, InputSource,
};
use rustos_gui::input::{Buttons, MousePacket};
use rustos_gui::runtime::{GuiQueues, InputEvent as GuiInputEvent};
use rustos_virtio_input::{Error as TabletError, VirtioInput};

const CHANNEL_CAP: usize = 128;
const DRAIN_BUDGET: usize = 64;

static CHANNEL: InputChannel<CHANNEL_CAP> = InputChannel::new();
static PRODUCER: SpinLock<Option<InputProducer<'static, CHANNEL_CAP>>> = SpinLock::new(None);
static CONSUMER: SpinLock<Option<InputConsumer<'static, CHANNEL_CAP>>> = SpinLock::new(None);
static DEVICE: SpinLock<Option<VirtioInput>> = SpinLock::new(None);
static QUEUES: SpinLock<Option<&'static GuiQueues>> = SpinLock::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static INFLIGHT: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
static AP_TURNS: AtomicU64 = AtomicU64::new(0);
static EVENTS_DELIVERED: AtomicU64 = AtomicU64::new(0);
static FAILED_ERROR: SpinLock<Option<TabletError>> = SpinLock::new(None);

fn buttons_from_mask(mask: u8) -> Buttons {
    Buttons {
        left: mask & 1 != 0,
        right: mask & 2 != 0,
        middle: mask & 4 != 0,
    }
}

fn publish_to_gui(queues: &GuiQueues, event: InputEvent) {
    let mapped = match event.kind {
        InputEventKind::PointerAbsolute {
            x,
            y,
            wheel,
            buttons,
        } => Some(GuiInputEvent::PointerAbsolute {
            x: x.max(0) as u32,
            y: y.max(0) as u32,
            buttons: buttons_from_mask(buttons),
            wheel: wheel.clamp(-127, 127) as i8,
        }),
        InputEventKind::PointerRelative {
            dx,
            dy,
            wheel,
            buttons,
        } => Some(GuiInputEvent::Pointer(MousePacket {
            dx,
            dy,
            wheel: wheel.clamp(-127, 127) as i8,
            buttons: buttons_from_mask(buttons),
            overflow: false,
        })),
        InputEventKind::SyncDropped => Some(GuiInputEvent::SyncDropped),
        // The tablet exposes pointer axes only. Keyboard producers map their
        // own events before reaching the GUI queue.
        InputEventKind::Key { .. } => None,
    };
    if let Some(event) = mapped {
        // Full GuiQueues is backpressure; BoundedRing tracks dropped count.
        if queues.push_input(event).is_ok() {
            EVENTS_DELIVERED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn record_failure(error: TabletError) {
    if *FAILED_ERROR.lock() == None {
        *FAILED_ERROR.lock() = Some(error);
    }
    FAILED.store(true, Ordering::Release);
    ACTIVE.store(false, Ordering::Release);
}

fn tablet_poll_job(arg: usize) {
    if arg != 0 {
        AP_TURNS.fetch_add(1, Ordering::Relaxed);
    }
    let error = {
        let mut device = DEVICE.lock();
        let mut producer = PRODUCER.lock();
        match (device.as_mut(), producer.as_mut()) {
            (Some(device), Some(producer)) => match device.poll_into(producer) {
                Ok(_) => None,
                // Backpressure is explicitly reported by the driver after it
                // has recycled every descriptor. Keep the worker alive and
                // let the next bounded turn try again.
                Err(TabletError::EventQueueFull) => None,
                Err(error) => Some(error),
            },
            _ => None,
        }
    };
    if let Some(error) = error {
        record_failure(error);
    }

    let queues = *QUEUES.lock();
    let mut consumer = CONSUMER.lock();
    if let (Some(queues), Some(consumer)) = (queues, consumer.as_mut()) {
        consumer.drain_budget(DRAIN_BUDGET, |event| publish_to_gui(queues, event));
    }
    drop(consumer);
    INFLIGHT.store(false, Ordering::Release);
}

/// Split the bounded input channel and install the uniquely owned tablet.
/// Returns whether a real tablet is active.
pub fn init(device: Option<VirtioInput>, queues: &'static GuiQueues) -> bool {
    *QUEUES.lock() = Some(queues);
    let Some(mut device) = device else {
        ACTIVE.store(false, Ordering::Release);
        return false;
    };
    match CHANNEL.split(InputSource::VirtioTablet, 0) {
        Ok((producer, consumer)) => {
            *PRODUCER.lock() = Some(producer);
            *CONSUMER.lock() = Some(consumer);
            *DEVICE.lock() = Some(device);
            *FAILED_ERROR.lock() = None;
            FAILED.store(false, Ordering::Release);
            INFLIGHT.store(false, Ordering::Release);
            ACTIVE.store(true, Ordering::Release);
            true
        }
        Err(error) => {
            rustos_console::serial_println!(
                "[input] tablet channel unavailable: {}",
                error
            );
            let _ = device.shutdown();
            false
        }
    }
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// Queue one bounded tablet poll on an online AP. Returns `true` when the job
/// is queued/running or when another poll is already in flight. Returns
/// `false` when no AP is online so the caller runs `poll_inline` as fallback.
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
    if rustos_kernel_v3::smp::submit_work(WorkItem::new(tablet_poll_job, 1)) {
        true
    } else {
        INFLIGHT.store(false, Ordering::Release);
        false
    }
}

/// Single-core / queue-full fallback: perform exactly one worker turn inline.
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
    tablet_poll_job(0);
}

/// Non-blocking inspect of an AP-reported fatal device error. While the job
/// is still finishing its consumer drain the error remains hidden so the BSP
/// never tears down state concurrently with the AP.
pub fn take_failed_error() -> Option<TabletError> {
    if !FAILED.load(Ordering::Acquire) || INFLIGHT.load(Ordering::Acquire) {
        return None;
    }
    *FAILED_ERROR.lock()
}

/// Stop the worker and release the device. Must only be called after any
/// in-flight job has finished (`take_failed_error` guarantees this, and the
/// display-resize path runs while no poll is active).
pub fn disable() -> Option<TabletError> {
    while INFLIGHT.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    ACTIVE.store(false, Ordering::Release);
    CHANNEL.close();
    drop(CONSUMER.lock().take());
    drop(PRODUCER.lock().take());
    let mut device = DEVICE.lock().take();
    let shutdown_error = device.as_mut().and_then(|device| device.shutdown().err());
    drop(device);
    FAILED.store(false, Ordering::Release);
    let recorded = FAILED_ERROR.lock().take();
    recorded.or(shutdown_error)
}

pub fn set_display_size(width: u32, height: u32) -> Result<(), TabletError> {
    let mut device = DEVICE.lock();
    device
        .as_mut()
        .ok_or(TabletError::NotReady)?
        .set_display_size(width, height)
}

pub fn current_position() -> Option<(u32, u32)> {
    let device = DEVICE.lock();
    device.as_ref().map(|device| {
        let current = device.current();
        (current.x, current.y)
    })
}

pub fn ap_turns() -> u64 {
    AP_TURNS.load(Ordering::Relaxed)
}

pub fn events_delivered() -> u64 {
    EVENTS_DELIVERED.load(Ordering::Relaxed)
}
