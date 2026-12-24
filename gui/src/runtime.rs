// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Multi-threaded shell handoff: bounded queues and a per-frame GUI budget.
//!
//! The GUI thread is a *consumer* only. Hardware input workers, network /
//! browser / storage completion workers and the output worker publish ready
//! descriptors here; none of those subsystems may be polled by `Ui` directly.
//! Every queue has fixed capacity, explicit full/empty/closed results and
//! visible drop/overflow counters. No heap is used.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use rustos_console::Rect;

use crate::clock::WallTime;
use crate::input::{Buttons, Key, MousePacket};
use crate::system::{
    AudioInfo, CaptureInfo, CpuInfo, DeviceRegistry, FixedStr, MemoryInfo, NetworkInfo,
};
use crate::ui::Ui;
use crate::wm::WindowKind;

pub const INPUT_QUEUE_CAP: usize = 128;
pub const COMMAND_QUEUE_CAP: usize = 16;
pub const RENDER_EVENT_QUEUE_CAP: usize = 64;
pub const RENDER_REQUEST_QUEUE_CAP: usize = 64;

pub const MAX_EVENTS_PER_FRAME: u16 = 32;
pub const MAX_RENDER_REQUESTS_PER_FRAME: u16 = 8;
pub const MAX_FRAME_TIME_US: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    Empty,
    Full,
    Closed,
}

struct RingInner<T: Copy, const N: usize> {
    slots: [Option<T>; N],
    head: usize,
    tail: usize,
    len: usize,
    closed: bool,
    dropped: u32,
}

impl<T: Copy, const N: usize> RingInner<T, N> {
    fn new() -> Self {
        Self {
            slots: [None; N],
            head: 0,
            tail: 0,
            len: 0,
            closed: false,
            dropped: 0,
        }
    }
}

/// Bounded multiple-producer/multiple-consumer ring with a tiny TAS spinlock.
/// All operations are bounded, copy descriptors instead of borrowing heap
/// objects, and never spin on a disabled interrupt source inside the GUI
/// consumer (workers must not hold the lock while doing I/O).
pub struct BoundedRing<T: Copy, const N: usize> {
    inner: UnsafeCell<RingInner<T, N>>,
    lock: AtomicBool,
}

// SAFETY: every access to `inner` is bracketed by `lock` (acquire/release).
unsafe impl<T: Copy + Send, const N: usize> Sync for BoundedRing<T, N> {}

impl<T: Copy, const N: usize> BoundedRing<T, N> {
    pub fn new() -> Self {
        Self {
            inner: UnsafeCell::new(RingInner::new()),
            lock: AtomicBool::new(false),
        }
    }

    fn acquire(&self) {
        while self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
    }

    fn release(&self) {
        self.lock.store(false, Ordering::Release);
    }

    pub const fn capacity(&self) -> usize {
        N
    }

    pub fn push(&self, item: T) -> Result<(), (QueueError, T)> {
        self.acquire();
        // SAFETY: lock is held and no reference escapes this block.
        let inner = unsafe { &mut *self.inner.get() };
        if inner.closed {
            self.release();
            return Err((QueueError::Closed, item));
        }
        if N == 0 || inner.len == N {
            inner.dropped = inner.dropped.saturating_add(1);
            self.release();
            return Err((QueueError::Full, item));
        }
        inner.slots[inner.tail] = Some(item);
        inner.tail = (inner.tail + 1) % N;
        inner.len += 1;
        self.release();
        Ok(())
    }

    pub fn pop(&self) -> Result<T, QueueError> {
        self.acquire();
        // SAFETY: lock is held and no reference escapes this block.
        let inner = unsafe { &mut *self.inner.get() };
        if inner.len == 0 {
            let error = if inner.closed {
                QueueError::Closed
            } else {
                QueueError::Empty
            };
            self.release();
            return Err(error);
        }
        let Some(item) = inner.slots[inner.head].take() else {
            self.release();
            return Err(QueueError::Empty);
        };
        inner.head = (inner.head + 1) % N;
        inner.len -= 1;
        self.release();
        Ok(item)
    }

    pub fn close(&self) {
        self.acquire();
        // SAFETY: lock is held for the whole mutation.
        let inner = unsafe { &mut *self.inner.get() };
        inner.closed = true;
        self.release();
    }

    pub fn is_closed(&self) -> bool {
        self.acquire();
        // SAFETY: only reading under the lock.
        let closed = unsafe { (&*self.inner.get()).closed };
        self.release();
        closed
    }

    pub fn is_empty(&self) -> bool {
        self.acquire();
        // SAFETY: only reading under the lock.
        let empty = unsafe { (&*self.inner.get()).len == 0 };
        self.release();
        empty
    }

    pub fn is_full(&self) -> bool {
        self.acquire();
        // SAFETY: only reading under the lock.
        let full = N == 0 || unsafe { (&*self.inner.get()).len == N };
        self.release();
        full
    }

    pub fn len(&self) -> usize {
        self.acquire();
        // SAFETY: only reading under the lock.
        let len = unsafe { (&*self.inner.get()).len };
        self.release();
        len
    }

    /// Number of pushes rejected with `Full` since creation.
    pub fn dropped(&self) -> u32 {
        self.acquire();
        // SAFETY: only reading under the lock.
        let dropped = unsafe { (&*self.inner.get()).dropped };
        self.release();
        dropped
    }
}

impl<T: Copy, const N: usize> Default for BoundedRing<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Ready semantic input from a driver/input worker. Workers decode raw
/// hardware bytes and scale absolute axes; the GUI never polls a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Pointer(MousePacket),
    PointerAbsolute {
        x: u32,
        y: u32,
        buttons: Buttons,
        wheel: i8,
    },
    SyncDropped,
    Key { key: Key, shift: bool, ctrl: bool },
}

/// Completed system snapshot from a provider worker. Only small fixed-size
/// snapshots are copied; the worker keeps ownership of its hardware state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemUpdate {
    Cpu(CpuInfo),
    Memory(MemoryInfo),
    Network(NetworkInfo),
    Audio(AudioInfo),
    Capture(CaptureInfo),
    Devices(DeviceRegistry),
    Os {
        name: FixedStr<24>,
        version: FixedStr<24>,
        kernel: FixedStr<32>,
    },
}

/// Commands delivered to the GUI consumer by service/dispatcher threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiCommand {
    Tick {
        ticks: u64,
        uptime_ms: u64,
        wall: WallTime,
    },
    System(SystemUpdate),
    Open(WindowKind),
    Shutdown,
}

/// Events from the output/compositor worker back to the GUI state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderEvent {
    /// Invalidate a rectangle in Ui state (window/content worker invalidation).
    Damage(Rect),
    /// The output worker presented this frame rectangle successfully.
    Presented { frame: u32, rect: Rect },
    /// The output worker could not present this frame; GUI may retry later.
    Failed { frame: u32 },
    /// Kernel/GOP rejected a requested mode; roll Settings pref back honestly.
    ModeRejected { width: u16, height: u16 },
    /// Force a full work-area/desktop invalidation (display or theme worker).
    FullRedraw,
}

/// Damage descriptor sent by the GUI consumer to the output worker. The
/// output worker is the sole owner of the backbuffer/Surface and VRAM; the
/// GUI never waits for its paint or present operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderRequest {
    pub frame: u32,
    pub sequence: u32,
    pub rect: Rect,
}

/// Per-frame work limits. Event count always bounds the loop; time is sampled
/// through the caller-supplied monotonic `now_us` clock so a burst cannot
/// consume more than the budget even when queues stay non-empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameLimits {
    pub max_events: u16,
    pub max_render_requests: u16,
    pub max_time_us: u64,
}

impl FrameLimits {
    pub const DEFAULT: Self = Self {
        max_events: MAX_EVENTS_PER_FRAME,
        max_render_requests: MAX_RENDER_REQUESTS_PER_FRAME,
        max_time_us: MAX_FRAME_TIME_US,
    };

    pub const fn new(max_events: u16, max_render_requests: u16, max_time_us: u64) -> Self {
        Self {
            max_events,
            max_render_requests,
            max_time_us,
        }
    }
}

impl Default for FrameLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameReport {
    pub frame: u32,
    pub events: u16,
    pub input_events: u16,
    pub render_events: u16,
    pub commands: u16,
    pub render_requests: u16,
    pub render_requests_dropped: u32,
    pub input_dropped: u32,
    pub render_events_dropped: u32,
    pub commands_dropped: u32,
    pub has_pending_damage: bool,
    pub event_budget_hit: bool,
    pub time_budget_hit: bool,
    pub queue_full: bool,
    pub shutdown: bool,
    pub rendered_acked: u16,
    pub render_failed: u16,
}

/// Fixed-capacity queues shared by worker threads and the GUI consumer.
pub struct GuiQueues {
    pub input: BoundedRing<InputEvent, INPUT_QUEUE_CAP>,
    pub commands: BoundedRing<GuiCommand, COMMAND_QUEUE_CAP>,
    pub render_events: BoundedRing<RenderEvent, RENDER_EVENT_QUEUE_CAP>,
    pub render_requests: BoundedRing<RenderRequest, RENDER_REQUEST_QUEUE_CAP>,
    next_frame: AtomicU32,
    shutdown: AtomicBool,
}

impl Default for GuiQueues {
    fn default() -> Self {
        Self::new()
    }
}

impl GuiQueues {
    pub fn new() -> Self {
        Self {
            input: BoundedRing::new(),
            commands: BoundedRing::new(),
            render_events: BoundedRing::new(),
            render_requests: BoundedRing::new(),
            next_frame: AtomicU32::new(0),
            shutdown: AtomicBool::new(false),
        }
    }

    pub fn push_input(&self, event: InputEvent) -> Result<(), (QueueError, InputEvent)> {
        self.input.push(event)
    }

    pub fn push_command(&self, command: GuiCommand) -> Result<(), (QueueError, GuiCommand)> {
        self.commands.push(command)
    }

    pub fn push_render_event(&self, event: RenderEvent) -> Result<(), (QueueError, RenderEvent)> {
        self.render_events.push(event)
    }

    pub fn pop_render_request(&self) -> Result<RenderRequest, QueueError> {
        self.render_requests.pop()
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    /// Stop accepting new work and wake/close all consumer states. Calls are
    /// idempotent; queued items remain available for diagnostic draining.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        self.input.close();
        self.commands.close();
        self.render_events.close();
        self.render_requests.close();
    }

    fn apply_input(ui: &mut Ui, event: InputEvent) {
        match event {
            InputEvent::Pointer(packet) => {
                let _ = ui.handle_mouse(packet);
            }
            InputEvent::PointerAbsolute {
                x,
                y,
                buttons,
                wheel,
            } => {
                let px = x.min(i32::MAX as u32) as i32;
                let py = y.min(i32::MAX as u32) as i32;
                let _ = ui.handle_mouse(MousePacket {
                    dx: px.saturating_sub(ui.cursor.x),
                    dy: py.saturating_sub(ui.cursor.y),
                    wheel,
                    buttons,
                    overflow: false,
                });
            }
            InputEvent::SyncDropped => ui.cancel_pointer(),
            InputEvent::Key { key, shift, ctrl } => {
                let _ = ui.handle_key(key, shift, ctrl);
            }
        }
    }

    fn apply_render_event(ui: &mut Ui, event: RenderEvent) -> (u16, u16) {
        let mut acked = 0u16;
        let mut failed = 0u16;
        match event {
            RenderEvent::Damage(rect) => ui.damage(rect),
            RenderEvent::Presented { .. } => acked = 1,
            RenderEvent::Failed { .. } => failed = 1,
            RenderEvent::ModeRejected { width, height } => {
                ui.display_resolution_failed(width, height);
            }
            RenderEvent::FullRedraw => {
                let full = ui.screen_rect();
                ui.damage(full);
            }
        }
        (acked, failed)
    }

    fn apply_command(ui: &mut Ui, command: GuiCommand, report: &mut FrameReport) {
        match command {
            GuiCommand::Tick {
                ticks,
                uptime_ms,
                wall,
            } => ui.tick(ticks, uptime_ms, wall),
            GuiCommand::System(update) => match update {
                SystemUpdate::Cpu(cpu) => {
                    let _ = ui.set_cpu(cpu);
                }
                SystemUpdate::Memory(memory) => {
                    let _ = ui.set_memory(memory);
                }
                SystemUpdate::Network(network) => {
                    let _ = ui.set_network(network);
                }
                SystemUpdate::Audio(audio) => {
                    let _ = ui.set_audio(audio);
                }
                SystemUpdate::Capture(capture) => {
                    let _ = ui.set_capture(capture);
                }
                SystemUpdate::Devices(devices) => {
                    let _ = ui.set_devices(devices);
                }
                SystemUpdate::Os {
                    name,
                    version,
                    kernel,
                } => {
                    let _ = ui.set_os(name.as_str(), version.as_str(), kernel.as_str());
                }
            },
            GuiCommand::Open(kind) => {
                let _ = ui.open_window(kind);
            }
            GuiCommand::Shutdown => report.shutdown = true,
        }
    }

    /// Consume ready input/render events and system commands for one frame.
    /// No driver, network, browser, capture, audio or disk routine is called
    /// here: only already-decoded descriptors and dirty rectangles move
    /// through bounded queues. `now_us` must be a monotonic microsecond clock
    /// supplied by the caller; no time source is polled from inside Ui.
    pub fn step<F: FnMut() -> u64>(
        &self,
        ui: &mut Ui,
        mut now_us: F,
        limits: FrameLimits,
    ) -> FrameReport {
        let frame = self.next_frame.fetch_add(1, Ordering::Relaxed);
        let mut report = FrameReport {
            frame,
            shutdown: self.shutdown.load(Ordering::Acquire),
            ..FrameReport::default()
        };
        let start = now_us();
        let time_limit = limits.max_time_us.max(1);
        let max_events = limits.max_events as usize;
        let mut selector = (frame as usize) % 3;
        while (report.events as usize) < max_events && !report.shutdown {
            if now_us().saturating_sub(start) >= time_limit {
                report.time_budget_hit = true;
                break;
            }
            let mut handled = false;
            for offset in 0..3usize {
                match (selector + offset) % 3 {
                    0 => {
                        if let Ok(event) = self.input.pop() {
                            Self::apply_input(ui, event);
                            report.input_events = report.input_events.saturating_add(1);
                            report.events = report.events.saturating_add(1);
                            handled = true;
                        }
                    }
                    1 => {
                        if let Ok(event) = self.render_events.pop() {
                            let (acked, failed) = Self::apply_render_event(ui, event);
                            report.rendered_acked = report.rendered_acked.saturating_add(acked);
                            report.render_failed = report.render_failed.saturating_add(failed);
                            report.render_events = report.render_events.saturating_add(1);
                            report.events = report.events.saturating_add(1);
                            handled = true;
                        }
                    }
                    _ => {
                        if let Ok(command) = self.commands.pop() {
                            Self::apply_command(ui, command, &mut report);
                            report.commands = report.commands.saturating_add(1);
                            report.events = report.events.saturating_add(1);
                            handled = true;
                        }
                    }
                }
                if handled {
                    selector = (selector + 1) % 3;
                    break;
                }
            }
            if !handled {
                break;
            }
        }
        if (report.events as usize) >= max_events
            && (!self.input.is_empty()
                || !self.render_events.is_empty()
                || !self.commands.is_empty())
        {
            report.event_budget_hit = true;
        }
        if report.shutdown {
            self.shutdown.store(true, Ordering::Release);
        }

        // Publish at most `max_render_requests` damage descriptors. If the
        // output queue is full the rectangle is put back into Ui state, so
        // no dirty pixels are silently lost.
        let max_requests = limits.max_render_requests as usize;
        for _ in 0..max_requests {
            let Some(rect) = ui.take_damage() else {
                break;
            };
            let request = RenderRequest {
                frame,
                sequence: report.render_requests as u32,
                rect,
            };
            match self.render_requests.push(request) {
                Ok(()) => report.render_requests = report.render_requests.saturating_add(1),
                Err((_, request)) => {
                    ui.damage(request.rect);
                    report.render_requests_dropped =
                        report.render_requests_dropped.saturating_add(1);
                    report.queue_full = true;
                    break;
                }
            }
        }
        report.has_pending_damage = ui.damage_count() > 0;
        report.input_dropped = self.input.dropped();
        report.render_events_dropped = self.render_events.dropped();
        report.commands_dropped = self.commands.dropped();
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Buttons;
    use crate::system::{MemoryInfo, NetworkKind};

    #[test]
    fn bounded_ring_reports_empty_full_and_closed_without_loss_of_accounting() {
        let ring = BoundedRing::<u32, 2>::new();
        assert_eq!(ring.pop(), Err(QueueError::Empty));
        assert!(ring.push(10).is_ok());
        assert!(ring.push(20).is_ok());
        match ring.push(30) {
            Err((QueueError::Full, value)) => assert_eq!(value, 30),
            _ => panic!("full ring must return the item"),
        }
        assert_eq!(ring.dropped(), 1);
        assert_eq!(ring.pop(), Ok(10));
        ring.close();
        assert_eq!(ring.pop(), Ok(20));
        assert_eq!(ring.pop(), Err(QueueError::Closed));
        match ring.push(40) {
            Err((QueueError::Closed, value)) => assert_eq!(value, 40),
            _ => panic!("closed ring must reject pushes"),
        }
    }

    #[test]
    fn gui_consumer_respects_event_budget_and_does_not_poll_devices() {
        let queues = GuiQueues::new();
        let mut ui = Ui::new(800, 600);
        while ui.take_damage().is_some() {}
        for _ in 0..6 {
            queues
                .push_input(InputEvent::Pointer(MousePacket {
                    dx: 1,
                    dy: 0,
                    ..MousePacket::default()
                }))
                .unwrap();
        }
        let report = queues.step(&mut ui, || 0, FrameLimits::new(2, 0, 1_000));
        assert_eq!(report.input_events, 2);
        assert_eq!(report.events, 2);
        assert!(report.event_budget_hit);
        assert_eq!(queues.input.len(), 4);
        assert!(report.shutdown == false);

        // A frozen clock that immediately exhausts the time budget stops the
        // loop after zero extra events, even with items still queued.
        let tick = core::cell::Cell::new(0u64);
        let report = queues.step(
            &mut ui,
            || {
                tick.set(tick.get() + 1);
                if tick.get() == 1 { 500 } else { 1_600 }
            },
            FrameLimits::new(32, 0, 1_000),
        );
        assert!(report.time_budget_hit || report.events == 1);
        assert!(report.events <= 32);
    }

    #[test]
    fn render_events_update_ui_and_damage_requests_preserve_pending_on_full() {
        let queues = GuiQueues::new();
        let mut ui = Ui::new(1280, 800);
        while ui.take_damage().is_some() {}
        queues
            .push_render_event(RenderEvent::Damage(Rect::new(10, 20, 30, 40)))
            .unwrap();
        let report = queues.step(&mut ui, || 0, FrameLimits::new(1, 2, 1_000));
        assert_eq!(report.render_events, 1);
        assert_eq!(report.render_requests, 1);
        let request = queues.pop_render_request().unwrap();
        assert_eq!(request.rect, Rect::new(10, 20, 30, 40));
        assert_eq!(request.frame, report.frame);

        // Mode rejection is routed to the real Settings rollback API.
        ui.system.prefs.resolution = 1;
        queues
            .push_render_event(RenderEvent::ModeRejected {
                width: 1600,
                height: 900,
            })
            .unwrap();
        let _ = queues.step(&mut ui, || 0, FrameLimits::new(1, 0, 1_000));
        assert_eq!(ui.system.prefs.resolution, 0);
        assert_eq!(ui.system.settings_status.as_str(), "Resolution unavailable");

        // Fill output queue: the consumer must put damage back into Ui.
        while queues.render_requests.push(RenderRequest {
            frame: 0,
            sequence: 0,
            rect: Rect::new(0, 0, 1, 1),
        }).is_ok() {}
        ui.damage(Rect::new(5, 6, 7, 8));
        let report = queues.step(&mut ui, || 0, FrameLimits::new(0, 1, 1_000));
        assert_eq!(report.render_requests_dropped, 1);
        assert!(report.queue_full);
        assert!(ui.damage_count() > 0);
    }

    #[test]
    fn commands_deliver_fixed_snapshots_and_shutdown_is_explicit() {
        let queues = GuiQueues::new();
        let mut ui = Ui::new(800, 600);
        while ui.take_damage().is_some() {}
        queues
            .push_command(GuiCommand::System(SystemUpdate::Memory(MemoryInfo {
                valid: true,
                total_bytes: 1024,
                free_bytes: 512,
                heap_used_bytes: 10,
                heap_total_bytes: 20,
            })))
            .unwrap();
        queues
            .push_command(GuiCommand::System(SystemUpdate::Network(NetworkInfo::no_interface())))
            .unwrap();
        let report = queues.step(&mut ui, || 0, FrameLimits::new(2, 0, 1_000));
        assert_eq!(report.commands, 2);
        assert!(ui.system.memory.valid);
        assert_eq!(ui.system.network.kind, NetworkKind::NoInterface);
        queues.push_command(GuiCommand::Shutdown).unwrap();
        let report = queues.step(&mut ui, || 0, FrameLimits::new(1, 0, 1_000));
        assert_eq!(report.commands, 1);
        assert!(report.shutdown);
        queues.shutdown();
        assert!(queues.is_shutdown());
        assert!(matches!(
            queues.push_input(InputEvent::Key { key: Key::Escape, shift: false, ctrl: false }),
            Err((QueueError::Closed, _))
        ));
    }
}
