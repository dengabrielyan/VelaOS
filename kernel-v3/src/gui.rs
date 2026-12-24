// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS Desktop MVP: the GUI desktop inside kernel-v3.
//!
//! The `rustos-gui` foundation (compositor, window manager, widgets, PS/2
//! decoders) is used unchanged; this module supplies the kernel side:
//!
//! * the boot splash and the dirty-rectangle present loop over the GOP
//!   framebuffer, using a RAM backbuffer separate from the text console's;
//! * IRQ12-driven PS/2 mouse bytes and polled keyboard bytes;
//! * a terminal window bridged to the real `rustos-shell` dispatcher and
//!   [`KernelHandler`] (VFS `dir`/`cd`/`type`, ring-3 `run demo.exe`, ...);
//! * a File Manager window that lists the mounted FAT32 volume.
//!
//! The text console remains the boot log; [`crate::sink::enter_gui`] switches
//! later output to the terminal window plus COM1.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use core::cell::RefCell;
use core::fmt::{self, Write as _};

use rustos_console::Rect;
use rustos_console::gop::{GopInfo, PixelLayout};
use rustos_console::serial;
use rustos_console::serial_println;
use rustos_console::surface::Surface;
use rustos_cpu::{pic, pit};
use rustos_gui::apps::LINE_MAX;
use rustos_gui::input::{Key, MouseMode};
use rustos_gui::paint::{paint_scene, paint_splash, splash_progress_rect};
use rustos_gui::runtime::{GuiQueues, InputEvent as GuiInputEvent};
use rustos_gui::theme;
use rustos_gui::ui::{Effect, Ui};
use rustos_gui::wm::WindowKind;
use rustos_gui::exchange::ExchangeRoot;
use rustos_kernel_v3::gui_term::{Edit, TerminalSession};
use rustos_shell::{Command, CommandHandler, CommandResult, ConsoleSink, parse};

use crate::kernel::{self, KernelHandler};
use crate::{BootInfo, arch, sink};

#[cfg(feature = "gui")]
use crate::{ps2, ps2_irq, rtc};

/// Splash hold time in 100 Hz PIT ticks (0.7 s).
const SPLASH_TICKS: u64 = 70;
/// Terminal scrollback width in characters (matches `rustos-gui`'s Line).
const TERM_COLS: usize = LINE_MAX;
/// A second click on the same File Manager row within this many ticks opens.
const DOUBLE_CLICK_TICKS: u64 = 50;

/// Enter the desktop, or fall back to the text shell when the framebuffer or
/// its backbuffer is missing.
pub fn run(mut handler: KernelHandler<'_, '_>, boot_info: &BootInfo) -> ! {
    let Some(mut gop) = boot_info.gop else {
        kprintln!("GUI: no GOP framebuffer; falling back to the text shell");
        kernel::run_shell(handler);
    };
    let needed = gop.stride_bytes() * gop.height as usize;
    if boot_info.gui_backbuffer.is_null() || boot_info.gui_backbuffer_len < needed {
        kprintln!("GUI: no compositor backbuffer; falling back to the text shell");
        kernel::run_shell(handler);
    }
    // SAFETY: the UEFI stub allocated this EfiLoaderData pool block through
    // Boot Services, it is `needed` bytes and it lives for the machine.
    let backbuffer: &'static mut [u8] =
        unsafe { core::slice::from_raw_parts_mut(boot_info.gui_backbuffer, needed) };
    // SAFETY: the slice is stride*height bytes, so every Surface invariant
    // holds (stride covers the full GOP pitch).
    let mut surface = unsafe {
        Surface::new(
            backbuffer,
            gop.width as usize,
            gop.height as usize,
            gop.stride_bytes(),
            gop.layout,
        )
    };

    serial_println!(
        "[gui] RustOS Desktop MVP on kernel-v3: {}x{} {:?}",
        gop.width,
        gop.height,
        gop.layout
    );
    splash(&mut surface, gop);

    // PS/2 mouse: aux port + IRQ12 in the existing IDT/PIC. A failure keeps
    // the keyboard-only desktop alive.
    let input = match ps2::init() {
        Ok(pump) => {
            let mode = pump.mode().expect("initialized mouse");
            let previous = ps2_irq::install(mode);
            // SAFETY: the IRQ12 stub is installed; unmask only this line
            // (the slave reaches the CPU through master IRQ2).
            unsafe { pic::unmask(ps2_irq::MOUSE_IRQ) };
            serial_println!(
                "[ps2] mouse ready, packets: {}, IRQ12 enabled (vector {}, gate was {:#x})",
                match mode {
                    MouseMode::ThreeByte => "3-byte",
                    MouseMode::FourByte => "4-byte (wheel)",
                },
                ps2_irq::MOUSE_VECTOR,
                previous
            );
            pump
        }
        Err(error) => {
            serial_println!("[ps2] mouse init failed: {:?}; keyboard only", error);
            ps2::Ps2::keyboard_only()
        }
    };

    let mut ui = Ui::new(gop.width as usize, gop.height as usize);
    // Hosted Win64 windows use the live GOP size for GetSystemMetrics/GDI.
    rustos_gui::winapps::set_screen_size(gop.width as usize, gop.height as usize);
    // Start with a clean desktop: the Start menu opens each window on demand.
    for kind in WindowKind::ALL {
        if let Some(window) = ui.wm.find_kind(kind) {
            ui.wm.close(window.id);
        }
    }
    let mut disk = handler
        .home_disk()
        .and_then(|d| crate::home::mount(d, &mut ui.desk.home));
    ui.desk.persistent = disk.is_some();
    serial_println!(
        "[home] persistent={} items={}",
        ui.desk.persistent,
        ui.desk.home.children(0).count()
    );
    ui.load_settings();
    // A saved resolution preference is a real mode request at startup too:
    // apply it before probing display-sized input devices and before the
    // first desktop frame is painted.
    if let Some((width, height)) = drain_system_actions(&mut ui) {
        if apply_display_request(width, height, boot_info, &mut gop, &mut ui) {
            if let Some(new_surface) = create_surface_for_gop(boot_info, gop) {
                surface = new_surface;
            } else {
                serial_println!("[display] backbuffer unavailable after startup mode switch");
            }
        }
    }
    let exchange = Rc::new(RefCell::new(handler.exchange_mount()));
    let downloads = crate::web_client::kernel_downloads(exchange.clone());
    let mut browser_driver = match crate::web_client::kernel_browser_driver(downloads) {
        Ok(driver) => Some(driver),
        Err(error) => {
            serial_println!("[browser] driver unavailable: {:?}", error);
            None
        }
    };
    exchange
        .borrow_mut()
        .show_root(&mut ui.exchange, ExchangeRoot::Downloads);
    let gui_queues: &'static GuiQueues = Box::leak(Box::new(GuiQueues::new()));
    let ps2_has_mouse = input.mode().is_some();
    let ps2_active = crate::ps2_worker::init(input, gui_queues);
    if ps2_active {
        serial_println!(
            "[smp] ps2 input worker active ap={} mouse={}",
            rustos_kernel_v3::smp::ap_workers_available() as u8,
            ps2_has_mouse as u8
        );
    }
    let tablet_device = handler.tablet(gop.width, gop.height);
    crate::drivers::set_tablet_ready(tablet_device.is_some());
    if tablet_device.is_some() {
        serial_println!("[input] absolute tablet ready");
    }
    let mut tablet_active = crate::tablet_worker::init(tablet_device, gui_queues);
    if tablet_active {
        serial_println!(
            "[smp] tablet input worker active ap={}",
            rustos_kernel_v3::smp::ap_workers_available() as u8
        );
    }
    let usb = handler.usb_service(gop.width, gop.height);
    let usb_active = crate::usb_worker::init(usb, gui_queues);
    if usb_active {
        crate::usb_worker::log_status();
        serial_println!(
            "[smp] usb input worker active ap={}",
            rustos_kernel_v3::smp::ap_workers_available() as u8
        );
    }
    let mut usb_pointer = crate::usb_worker::has_pointer();
    let mut usb_keyboard = crate::usb_worker::has_keyboard();
    ui.mouse_available = tablet_active || (ps2_active && ps2_has_mouse) || usb_pointer;
    crate::ps2_worker::set_keyboard_enabled(!usb_keyboard);
    crate::ps2_worker::set_mouse_enabled(!tablet_active && !usb_pointer);
    ui.terminal.clear();
    ui.terminal.push("RustOS Desktop");
    ui.terminal
        .push("Type 'help' for commands or 'native.exe' to start a Win64 app.");
    ui.damage(ui.screen_rect());

    reload_files(&mut handler, &mut ui);
    let mut session = TerminalSession::new();
    let mut pending = PendingLine::new();
    let tsc = || unsafe { core::arch::x86_64::_rdtsc() };
    let mut idle = 0u64;
    let mut last_sample = pit::ticks();
    let mut last_system_refresh = 0u64;
    handler.sample(&mut ui.desk.monitor, tsc(), 0);
    let mut last_clock = pit::ticks();
    ui.tick(last_clock, last_clock.saturating_mul(10), rtc::wall_time());
    refresh_system_ui(&handler, &mut ui);
    last_system_refresh = pit::ticks();
    let mut last_click = (0u64, usize::MAX);
    let mut serial_cr = false;
    // Lightweight external profiling: report aggregate loop cost through COM1
    // once per second. Cycle counts are deliberately relative; the host also
    // samples QEMU CPU/RSS in perf-host.log. No timing work runs per event.
    let mut perf_start = tsc();
    let mut perf_ticks = pit::ticks();
    let mut perf_loops = 0u64;
    let mut perf_slow = 0u64;
    let mut perf_max = 0u64;
    let mut perf_paint_sum = 0u64;
    let mut perf_paint_max = 0u64;
    let mut perf_net_sum = 0u64;
    let mut perf_net_max = 0u64;
    let mut perf_input_sum = 0u64;
    let mut perf_input_max = 0u64;

    paint_and_present(&mut surface, gop, &mut ui);
    serial_println!(
        "[gui] desktop ready: {}x{}, work area {}x{} above the {}-px panel",
        gop.width,
        gop.height,
        ui.work.w,
        ui.work.h,
        theme::PANEL_H
    );
    sink::enter_gui();

    loop {
        let perf_iter = tsc();
        let perf_net_start = tsc();
        // Prefer a bounded network poll on an AP worker. When SMP is absent
        // or the shared queue is full, fall back to the BSP pump so a
        // single-core boot keeps working.
        if !crate::net_stack::schedule_poll_on_ap() {
            let _net_report = crate::net_stack::poll();
        }
        let perf_net_cycles = tsc().saturating_sub(perf_net_start);
        perf_net_sum = perf_net_sum.saturating_add(perf_net_cycles);
        perf_net_max = perf_net_max.max(perf_net_cycles);
        poll_browser(browser_driver.as_mut(), &exchange, &mut ui);
        // A tablet reports complete absolute positions. Never apply PS/2
        // deltas a second time while the tablet owns the pointer.
        let perf_input_start = tsc();
        usb_keyboard = crate::usb_worker::has_keyboard();
        usb_pointer = crate::usb_worker::has_pointer();
        crate::usb_worker::set_pointer_enabled(!tablet_active);
        crate::ps2_worker::set_keyboard_enabled(!usb_keyboard);
        crate::ps2_worker::set_mouse_enabled(!tablet_active && !usb_pointer);
        if tablet_active {
            // The driver is polled on an AP when SMP is available; the
            // single-core path executes the same bounded turn inline.
            if !crate::tablet_worker::schedule_on_ap() {
                crate::tablet_worker::poll_inline();
            }
        }
        if ps2_active {
            if !crate::ps2_worker::schedule_on_ap() {
                crate::ps2_worker::poll_inline();
            }
        }
        if usb_active {
            if !crate::usb_worker::schedule_on_ap() {
                crate::usb_worker::poll_inline();
            }
        }
        drain_gui_inputs(
            gui_queues,
            &mut ui,
            &mut handler,
            &mut pending,
            &mut last_click,
            &mut surface,
            gop,
            &mut session,
            64,
        );
        if tablet_active {
            if let Some(error) = crate::tablet_worker::take_failed_error() {
                serial_println!("[input] tablet stopped: {}", error);
                let _ = crate::tablet_worker::disable();
                tablet_active = false;
                ui.cancel_pointer();
                last_click.1 = usize::MAX;
                ui.mouse_available = (ps2_active && ps2_has_mouse) || usb_pointer;
            }
        }
        usb_keyboard = crate::usb_worker::has_keyboard();
        usb_pointer = crate::usb_worker::has_pointer();
        crate::usb_worker::set_pointer_enabled(!tablet_active);
        crate::ps2_worker::set_keyboard_enabled(!usb_keyboard);
        crate::ps2_worker::set_mouse_enabled(!tablet_active && !usb_pointer);
        ui.mouse_available =
            tablet_active || (ps2_active && ps2_has_mouse) || usb_pointer;
        session.move_to(ui.terminal.cursor());
        let perf_input_cycles = tsc().saturating_sub(perf_input_start);
        perf_input_sum = perf_input_sum.saturating_add(perf_input_cycles);
        perf_input_max = perf_input_max.max(perf_input_cycles);

        // COM1 input fallback: edits the terminal line like a keyboard.
        while let Some(byte) = serial::try_read_byte() {
            let skip_lf = serial_cr && byte == b'\n';
            serial_cr = byte == b'\r';
            if skip_lf {
                continue;
            }
            match byte {
                b'\r' | b'\n' => submit(&mut handler, &mut ui, &mut session, &mut pending),
                0x08 | 0x7f => {
                    session.feed(byte);
                    sync_terminal_input(&mut ui, &session);
                    damage_terminal(&mut ui);
                }
                0x20..=0x7e => {
                    session.feed(byte);
                    sync_terminal_input(&mut ui, &session);
                    damage_terminal(&mut ui);
                }
                _ => {}
            }
        }

        if let Some((width, height)) = drain_system_actions(&mut ui) {
            if apply_display_request(width, height, boot_info, &mut gop, &mut ui) {
                if let Some(new_surface) = create_surface_for_gop(boot_info, gop) {
                    // The previous Surface borrows the same RAM backbuffer
                    // with the old stride; replace it before the next paint.
                    surface = new_surface;
                } else {
                    serial_println!("[display] backbuffer unavailable after mode switch");
                }
                if tablet_active {
                    match crate::tablet_worker::set_display_size(gop.width, gop.height) {
                        Ok(()) => {
                            if let Some((x, y)) = crate::tablet_worker::current_position() {
                                ui.cursor = rustos_gui::Point::new(
                                    x.min(gop.width.saturating_sub(1)) as i32,
                                    y.min(gop.height.saturating_sub(1)) as i32,
                                );
                            }
                        }
                        Err(error) => {
                            serial_println!(
                                "[input] tablet resize failed: {}; disabling absolute tablet",
                                error
                            );
                            let _ = crate::tablet_worker::disable();
                            tablet_active = false;
                        }
                    }
                }
                if usb_active {
                    let _ = crate::usb_worker::set_display_size(gop.width, gop.height);
                }
                usb_pointer = crate::usb_worker::has_pointer();
                usb_keyboard = crate::usb_worker::has_keyboard();
                crate::usb_worker::set_pointer_enabled(!tablet_active);
                crate::ps2_worker::set_keyboard_enabled(!usb_keyboard);
                crate::ps2_worker::set_mouse_enabled(!tablet_active && !usb_pointer);
                ui.mouse_available =
                    tablet_active || (ps2_active && ps2_has_mouse) || usb_pointer;
                last_click.1 = usize::MAX;
                session.move_to(ui.terminal.cursor());
            }
        }
        poll_exchange(
            &mut handler,
            &exchange,
            &mut ui,
            &mut pending,
        );

        if ui.desk.dirty && (ui.quit || pit::ticks() >= ui.desk.save_after) {
            ui.desk.dirty = false;
            if let Some(w) = ui.wm.find_kind(WindowKind::Editor) {
                ui.damage(w.client_rect());
            }
            if let Some(store) = disk.as_mut() {
                if !store.commit(&ui.desk.home) {
                    ui.desk.failed = true;
                    ui.desk.persistent = false;
                    disk = None;
                    ui.damage(ui.screen_rect());
                }
            }
            serial_println!(
                "[home] saved={} items={}",
                ui.desk.persistent,
                ui.desk.home.children(0).count()
            );
        }
        if ui.quit {
            crate::ps2_worker::disable();
            let _ = crate::tablet_worker::disable();
            crate::usb_worker::disable();
            if ui.desk.reboot {
                kernel::reboot();
            }
            kernel::shutdown();
        }
        if pit::ticks().saturating_sub(last_sample) >= 100 {
            last_sample = pit::ticks();
            handler.sample(&mut ui.desk.monitor, tsc(), idle);
            idle = 0;
            ui.refresh_tasks();
        }
        if pit::ticks().saturating_sub(last_system_refresh) >= 100 {
            last_system_refresh = pit::ticks();
            refresh_system_ui(&handler, &mut ui);
            refresh_exchange_if_changed(&exchange, &mut ui);
        }
        crate::audio::poll();
        crate::capture::poll();
        // Clock / About refresh at 10 Hz.
        let ticks = pit::ticks();
        if ticks / 10 != last_clock / 10 {
            last_clock = ticks;
            ui.tick(ticks, ticks.saturating_mul(10), rtc::wall_time());
        }

        drain_pending(&mut ui, &mut pending);
        let perf_active_start = tsc().saturating_sub(perf_iter);
        let perf_paint_start = tsc();
        paint_and_present(&mut surface, gop, &mut ui);
        let perf_paint_cycles = tsc().saturating_sub(perf_paint_start);
        perf_paint_sum = perf_paint_sum.saturating_add(perf_paint_cycles);
        perf_paint_max = perf_paint_max.max(perf_paint_cycles);
        let perf_active_cycles = perf_active_start.saturating_add(tsc().saturating_sub(perf_paint_start));
        let start = tsc();
        ps2_irq::idle();
        idle = idle.saturating_add(tsc().saturating_sub(start));
        perf_loops = perf_loops.saturating_add(1);
        perf_max = perf_max.max(perf_active_cycles);
        if perf_active_cycles >= 5_200_000 {
            perf_slow = perf_slow.saturating_add(1);
        }
        let perf_now = pit::ticks();
        if perf_now.saturating_sub(perf_ticks) >= 100 {
            let elapsed_ticks = perf_now.saturating_sub(perf_ticks).max(1);
            let elapsed_cycles = tsc().saturating_sub(perf_start).max(1);
            serial_println!(
                "[perf] ticks={} loops={} slow2m={} active_max={} paint_avg={} paint_max={} net_avg={} net_max={} net_ap_jobs={} ps2_ap={} ps2_ev={} tablet_ap={} tablet_ev={} usb_ap={} usb_ev={} input_avg={} input_max={} cycles_per_tick={}",
                elapsed_ticks,
                perf_loops,
                perf_slow,
                perf_max,
                perf_paint_sum / perf_loops.max(1),
                perf_paint_max,
                perf_net_sum / perf_loops.max(1),
                perf_net_max,
                crate::net_stack::ap_poll_jobs_done(),
                crate::ps2_worker::ap_turns(),
                crate::ps2_worker::events_delivered(),
                crate::tablet_worker::ap_turns(),
                crate::tablet_worker::events_delivered(),
                crate::usb_worker::ap_turns(),
                crate::usb_worker::events_delivered(),
                perf_input_sum / perf_loops.max(1),
                perf_input_max,
                elapsed_cycles / elapsed_ticks
            );
            perf_ticks = perf_now;
            perf_start = tsc();
            perf_loops = 0;
            perf_slow = 0;
            perf_max = 0;
            perf_paint_sum = 0;
            perf_paint_max = 0;
            perf_net_sum = 0;
            perf_net_max = 0;
            perf_input_sum = 0;
            perf_input_max = 0;
        }
    }
}

fn route_pointer(
    packet: rustos_gui::MousePacket,
    ui: &mut Ui,
    handler: &mut KernelHandler<'_, '_>,
    pending: &mut PendingLine,
    last_click: &mut (u64, usize),
    surface: &mut Surface,
    gop: GopInfo,
) {
    let transition = packet.buttons.left != ui.buttons.left;
    let effect = ui.handle_mouse(packet);
    apply_effect(handler, ui, effect, pending);
    if transition && !packet.buttons.left && effect == Effect::FileSelected {
        handle_files_click(handler, ui, last_click, pending);
    } else if (transition && !packet.buttons.left) || packet.wheel != 0 {
        last_click.1 = usize::MAX;
    }
    // Commit button transitions even when both edges arrived
    // during the previous repaint. Motion stays batched.
    if transition {
        paint_and_present(surface, gop, ui);
    }
}

/// Consume already-decoded input descriptors produced by AP workers. This is
/// the only place where the GUI turns `GuiQueues::InputEvent` into window and
/// shell effects; no hardware driver is called here.
fn drain_gui_inputs(
    queues: &GuiQueues,
    ui: &mut Ui,
    handler: &mut KernelHandler<'_, '_>,
    pending: &mut PendingLine,
    last_click: &mut (u64, usize),
    surface: &mut Surface,
    gop: GopInfo,
    session: &mut TerminalSession,
    budget: usize,
) {
    for _ in 0..budget {
        let Ok(event) = queues.input.pop() else {
            break;
        };
        match event {
            GuiInputEvent::PointerAbsolute {
                x,
                y,
                buttons,
                wheel,
            } => {
                let px = x.min(i32::MAX as u32) as i32;
                let py = y.min(i32::MAX as u32) as i32;
                let packet = rustos_gui::MousePacket {
                    dx: px.saturating_sub(ui.cursor.x),
                    dy: py.saturating_sub(ui.cursor.y),
                    wheel,
                    buttons,
                    overflow: false,
                };
                route_pointer(
                    packet,
                    ui,
                    handler,
                    pending,
                    last_click,
                    surface,
                    gop,
                );
            }
            GuiInputEvent::Pointer(packet) => {
                route_pointer(
                    packet,
                    ui,
                    handler,
                    pending,
                    last_click,
                    surface,
                    gop,
                );
            }
            GuiInputEvent::SyncDropped => {
                ui.cancel_pointer();
                last_click.1 = usize::MAX;
            }
            GuiInputEvent::Key { key, shift, ctrl } => {
                last_click.1 = usize::MAX;
                session.move_to(ui.terminal.cursor());
                handle_key(
                    key, shift, ctrl, handler, ui, session, pending,
                );
            }
        }
    }
}

/// Show the splash for [`SPLASH_TICKS`], presenting only the progress bar.
fn splash(surface: &mut Surface, gop: GopInfo) {
    let screen = (gop.width as usize, gop.height as usize);
    let full = Rect::new(0, 0, screen.0, screen.1);
    paint_splash(surface, full, screen, 0);
    present(surface, gop, full);
    serial_println!("[gui] splash");

    let start = pit::ticks();
    let mut shown = 0u32;
    loop {
        let elapsed = pit::ticks().saturating_sub(start);
        if elapsed >= SPLASH_TICKS {
            break;
        }
        let progress = (elapsed * 1000 / SPLASH_TICKS) as u32;
        if progress >= shown + 50 {
            shown = progress;
            let rect = splash_progress_rect(screen);
            paint_splash(surface, rect, screen, progress);
            present(surface, gop, rect);
        }
        arch::hlt();
    }
}

/// Repaint every damaged rectangle and copy it to VRAM.
fn paint_and_present(surface: &mut Surface, gop: GopInfo, ui: &mut Ui) {
    while let Some(rect) = ui.take_damage() {
        paint_scene(surface, rect, ui);
        present(surface, gop, rect);
    }
}

/// Copy one finished rectangle from the RAM backbuffer to GOP VRAM.
fn present(surface: &Surface, gop: GopInfo, rect: Rect) {
    // SAFETY: `rect` is inside the surface (damage is clipped to the screen)
    // and the GOP mapping is `stride * height` bytes, captured before
    // ExitBootServices and identity mapped by the kernel.
    unsafe { surface.blit_to(gop.base, gop.stride_bytes(), rect) };
}

fn cpu_snapshot() -> rustos_gui::system::CpuInfo {
    use core::arch::x86_64::__cpuid;
    use rustos_gui::system::{CpuInfo, FixedStr};

    let leaf0 = __cpuid(0);
    let mut vendor_bytes = [0u8; 12];
    vendor_bytes[0..4].copy_from_slice(&leaf0.ebx.to_le_bytes());
    vendor_bytes[4..8].copy_from_slice(&leaf0.edx.to_le_bytes());
    vendor_bytes[8..12].copy_from_slice(&leaf0.ecx.to_le_bytes());
    let vendor = core::str::from_utf8(&vendor_bytes).unwrap_or("").trim();

    let leaf1 = __cpuid(1);
    let logical_cores = (((leaf1.ebx >> 16) & 0xff).max(1)) as u16;

    let max_extended = __cpuid(0x8000_0000).eax;
    let mut brand_bytes = [0u8; 48];
    if max_extended >= 0x8000_0004 {
        for (slot, leaf) in [0x8000_0002u32, 0x8000_0003, 0x8000_0004]
            .into_iter()
            .enumerate()
        {
            let value = __cpuid(leaf);
            let base = slot * 16;
            brand_bytes[base..base + 4].copy_from_slice(&value.eax.to_le_bytes());
            brand_bytes[base + 4..base + 8].copy_from_slice(&value.ebx.to_le_bytes());
            brand_bytes[base + 8..base + 12].copy_from_slice(&value.ecx.to_le_bytes());
            brand_bytes[base + 12..base + 16].copy_from_slice(&value.edx.to_le_bytes());
        }
    }
    for byte in &mut brand_bytes {
        if *byte == 0 {
            *byte = b' ';
        }
    }
    let brand = core::str::from_utf8(&brand_bytes).unwrap_or("").trim();

    let mut info = CpuInfo::new();
    info.vendor = FixedStr::new(vendor);
    info.model = FixedStr::new(if brand.is_empty() { vendor } else { brand });
    info.logical_cores = logical_cores;
    info.known = !info.vendor.is_empty();
    info
}

fn network_snapshot() -> rustos_gui::system::NetworkInfo {
    use core::fmt::Write as _;
    use rustos_gui::system::{FixedStr, Ipv4, NetworkInfo, NetworkKind};
    use rustos_net_stack::LinkState;

    let status = crate::net_stack::snapshot();
    let available = crate::net_device::is_available();
    let mut info = NetworkInfo::new();
    info.interface = FixedStr::new("eth0");
    if available {
        info.has_mac = true;
        info.mac = status.mac.octets();
    }
    let link_up = available && status.link == LinkState::Up;
    crate::wifi::apply_ethernet_transport(
        &mut info,
        link_up,
        rustos_wifi::EthernetCarrier::Unknown,
    );
    if !available {
        info.kind = NetworkKind::NoInterface;
        info.detail = FixedStr::new("no Ethernet NIC detected");
        return info;
    }
    let configured = status.config.is_some();
    if let Some(config) = status.config {
        info.ipv4 = Some(Ipv4(config.ip.octets()));
        info.netmask = Some(Ipv4(config.netmask().octets()));
        info.gateway = config.gateway.map(|ip| Ipv4(ip.octets()));
        info.dns = [
            config.dns[0].map(|ip| Ipv4(ip.octets())),
            config.dns[1].map(|ip| Ipv4(ip.octets())),
        ];
    }
    if let Some(lease) = status.dhcp_lease {
        let _ = write!(info.lease, "{} s", lease.lease_ms / 1000);
    }
    if !link_up {
        info.detail = FixedStr::new("Ethernet link down");
    } else if !configured {
        if let Some(error) = status.dhcp_error {
            let _ = write!(info.detail, "DHCP failed: {}", error);
        } else {
            info.detail = FixedStr::new("DHCP pending");
        }
    } else if info.detail.is_empty() {
        info.detail = FixedStr::new("DHCP configured");
    }
    info
}

fn device_snapshot() -> rustos_gui::system::DeviceRegistry {
    use core::fmt::Write as _;
    use rustos_gui::system::{DeviceClass, DeviceEntry, DeviceRegistry, FixedStr};

    let mut registry = DeviceRegistry::new();
    registry.initialized = crate::drivers::is_initialized();
    crate::drivers::for_each_snapshot(|device| {
        let bus_label = match device.bus.as_str() {
            "pci" => "PCI",
            "acpi" => "ACPI",
            "usb" => "USB",
            "platform" => "Platform",
            "ps2" => "PS/2",
            "legacy" => "Legacy",
            other => other,
        };
        let class = if device.owner == "input-ps2" || device.owner == "input" {
            DeviceClass::Input
        } else {
            match (device.bus.as_str(), device.class, device.subclass) {
                ("pci", 0x01, _) => DeviceClass::Storage,
                ("pci", 0x02, _) => DeviceClass::Network,
                ("pci", 0x03, _) => DeviceClass::Display,
                ("pci", 0x04, _) => DeviceClass::Audio,
                ("pci", 0x06, _) => DeviceClass::Platform,
                ("pci", 0x09, _) => DeviceClass::Input,
                ("pci", 0x0c, 0x03) => DeviceClass::Usb,
                ("pci", _, _) => DeviceClass::Pci,
                ("usb", 0x0e, _) => DeviceClass::Capture,
                ("usb", 0x03, _) => DeviceClass::Input,
                ("usb", _, _) => DeviceClass::Usb,
                ("acpi", _, _) => DeviceClass::Platform,
                _ => DeviceClass::Other,
            }
        };
        let mut name = FixedStr::<40>::empty();
        if device.has_ids {
            let _ = write!(
                name,
                "{:04x}:{:04x} {}",
                device.vendor_id,
                device.device_id,
                class.label()
            );
        } else if !device.driver.is_empty() {
            let _ = write!(name, "{} {}", bus_label, device.driver);
        } else {
            let _ = write!(name, "{} {}", bus_label, class.label());
        }
        let mut entry = DeviceEntry::new(name.as_str(), bus_label, class);
        entry.vendor_id = device.vendor_id;
        entry.device_id = device.device_id;
        entry.has_ids = device.has_ids;
        entry.driver = FixedStr::new(if device.driver.is_empty() {
            "No driver"
        } else {
            device.driver
        });
        let mut state = FixedStr::<18>::empty();
        let _ = write!(state, "{}", device.state.as_str());
        if device.state.as_str() == "active" && !device.owner.is_empty() {
            let _ = write!(state, " {}", device.owner);
        }
        entry.state = state;
        registry.push(entry);
    });
    // The WLAN implementation is a clearly labelled virtual model until a
    // physical radio is supported; these rows never claim a real adapter.
    crate::wifi::append_virtual_device_entries(&mut registry);
    registry
}

fn refresh_system_ui(handler: &KernelHandler<'_, '_>, ui: &mut Ui) {
    ui.set_os("RustOS", crate::KERNEL_VERSION, "kernel-v3");
    ui.set_cpu(cpu_snapshot());
    ui.set_memory(handler.system_memory());
    ui.set_network(network_snapshot());
    ui.set_audio(crate::audio::system_audio_info());
    ui.set_capture(crate::capture::system_capture_info());
    ui.set_devices(device_snapshot());
}

fn apply_system_action(action: rustos_gui::system::SystemAction) {
    use rustos_gui::system::SystemAction;
    if crate::audio::apply_system_action(action) {
        return;
    }
    match action {
        SystemAction::SetMicrophoneEnabled(enabled) => {
            match crate::capture::set_microphone(enabled) {
                Ok(()) => serial_println!("[capture] microphone enabled={}", enabled as u8),
                Err(error) => {
                    serial_println!("[capture] microphone enable failed: {:?}", error)
                }
            }
        }
        SystemAction::SetCameraEnabled(enabled) => {
            match crate::capture::set_camera_preview(enabled) {
                Ok(()) => serial_println!("[capture] camera enabled={}", enabled as u8),
                Err(error) => serial_println!("[capture] camera enable failed: {:?}", error),
            }
        }
        SystemAction::SelectMicrophone(index) => {
            if let Some(index) = index {
                serial_println!("[capture] microphone preference={}", index);
            }
        }
        SystemAction::SelectCamera(index) => {
            if let Some(index) = index {
                serial_println!("[capture] camera preference={}", index);
            }
        }
        // The shell applies theme and wallpaper from its persisted prefs and
        // repaints itself; there is no extra hardware state for the kernel.
        SystemAction::SetTheme(_) | SystemAction::SetWallpaper(_) => {}
        // Resolution changes are collected by drain_system_actions because
        // they also need the framebuffer/Surface context.
        SystemAction::SetResolution(_, _) => {}
        _ => {}
    }
}

fn drain_system_actions(ui: &mut Ui) -> Option<(u16, u16)> {
    let mut resolution = None;
    while let Some(action) = ui.take_system_action() {
        match action {
            rustos_gui::system::SystemAction::SetResolution(width, height) => {
                resolution = Some((width, height));
            }
            other => apply_system_action(other),
        }
    }
    resolution
}

/// Build a compositor surface for `gop` from the persistent GUI backbuffer.
/// The caller must drop any previous Surface before using the returned one.
fn create_surface_for_gop(boot_info: &BootInfo, gop: GopInfo) -> Option<Surface<'static>> {
    let needed = gop.stride_bytes().checked_mul(gop.height as usize)?;
    if boot_info.gui_backbuffer.is_null()
        || needed == 0
        || needed > boot_info.gui_backbuffer_len
    {
        return None;
    }
    // SAFETY: the UEFI stub allocated gui_backbuffer for
    // gui_backbuffer_len bytes of cached EfiLoaderData; the kernel identity
    // map keeps it reachable for the whole machine lifetime.
    let buffer: &'static mut [u8] =
        unsafe { core::slice::from_raw_parts_mut(boot_info.gui_backbuffer, needed) };
    // SAFETY: buffer holds stride * height bytes for this mode, so every
    // Surface pixel access is in bounds.
    Some(unsafe {
        Surface::new(
            buffer,
            gop.width as usize,
            gop.height as usize,
            gop.stride_bytes(),
            gop.layout,
        )
    })
}

/// Apply a SystemAction::SetResolution request through the real Bochs VBE
/// backend and reconfigure the shell geometry. Returns true only when the
/// adapter accepted the mode and the GUI state was updated.
fn apply_display_request(
    width: u16,
    height: u16,
    boot_info: &BootInfo,
    gop: &mut GopInfo,
    ui: &mut Ui,
) -> bool {
    if gop.layout != PixelLayout::Bgrx32 {
        serial_println!(
            "[display] mode {}x{} rejected: layout {:?} is not BGRX32",
            width,
            height,
            gop.layout
        );
        ui.display_resolution_failed(width, height);
        return false;
    }
    if boot_info.gui_backbuffer.is_null() {
        serial_println!("[display] mode {}x{} rejected: no GUI backbuffer", width, height);
        ui.display_resolution_failed(width, height);
        return false;
    }
    if let Err(error) = rustos_kernel_v3::vbe::validate_request(
        width,
        height,
        gop.size,
        boot_info.gui_backbuffer_len,
    ) {
        serial_println!("[display] mode {}x{} rejected: {}", width, height, error);
        ui.display_resolution_failed(width, height);
        return false;
    }
    // SAFETY: the GUI controller runs in ring 0; program_mode checks the
    // Bochs VBE ID/LFB state before writing and rolls back rejected modes.
    let mode = match unsafe {
        rustos_kernel_v3::vbe::set_mode(
            width,
            height,
            gop.size,
            boot_info.gui_backbuffer_len,
        )
    } {
        Ok(mode) => mode,
        Err(error) => {
            serial_println!("[display] mode {}x{} rejected: {}", width, height, error);
            ui.display_resolution_failed(width, height);
            return false;
        }
    };
    let needed = match mode.stride_bytes.checked_mul(mode.height as usize) {
        Some(bytes) => bytes,
        None => {
            serial_println!("[display] mode {}x{} rejected: size overflow", width, height);
            ui.display_resolution_failed(width, height);
            return false;
        }
    };
    if needed > boot_info.gui_backbuffer_len {
        // validate_request/set_mode already enforce this; keep the guard so a
        // future backend change cannot index beyond the backbuffer.
        serial_println!(
            "[display] mode {}x{} rejected: backbuffer {} < {}",
            width,
            height,
            boot_info.gui_backbuffer_len,
            needed
        );
        ui.display_resolution_failed(width, height);
        return false;
    }
    let new_gop = GopInfo {
        width: mode.width as u32,
        height: mode.height as u32,
        pitch: mode.pitch_pixels,
        // The linear framebuffer BAR/base must stay unchanged across the
        // mode switch; only geometry and pitch change.
        base: gop.base,
        size: gop.size,
        layout: PixelLayout::Bgrx32,
    };
    let changed = ui.apply_display_size(width as usize, height as usize);
    *gop = new_gop;
    serial_println!(
        "[display] mode {}x{} applied pitch={} lfb={:#x} full_repaint=1 ui_changed={}",
        width,
        height,
        new_gop.pitch,
        new_gop.base as usize,
        changed as u8
    );
    true
}

fn poll_browser(
    driver: Option<&mut crate::web_client::KernelBrowserDriver>,
    exchange: &Rc<RefCell<crate::exchange::ExchangeService>>,
    ui: &mut Ui,
) {
    if let Some(driver) = driver {
        if ui.browser.poll(driver) {
            if let Some(window) = ui.wm.find_kind(WindowKind::Browser) {
                if !window.minimized {
                    ui.damage(window.client_rect());
                }
            }
        }
    }
    while let Some(request) = ui.browser.take_open_in_files() {
        serial_println!("[browser] open_files path={}", request.path.as_str());
        let effect = ui.open_window(WindowKind::Exchange);
        log_effect(ui, effect);
        exchange
            .borrow_mut()
            .show_downloads(&mut ui.exchange, Some(request.file.as_str()));
        if let Some(window) = ui.wm.find_kind(WindowKind::Exchange) {
            if !window.minimized {
                ui.damage(window.client_rect());
            }
        }
    }
}

fn poll_exchange(
    handler: &mut KernelHandler<'_, '_>,
    exchange: &Rc<RefCell<crate::exchange::ExchangeService>>,
    ui: &mut Ui,
    pending: &mut PendingLine,
) {
    let had_action = ui.exchange.has_pending_action();
    let activated = exchange.borrow_mut().handle_ui_actions(&mut ui.exchange);
    if had_action {
        if let Some(window) = ui.wm.find_kind(WindowKind::Exchange) {
            if !window.minimized {
                ui.damage(window.client_rect());
            }
        }
    }
    if let Some(id) = activated {
        open_exchange_activated(handler, exchange, ui, pending, id);
    }
}

fn refresh_exchange_if_changed(
    exchange: &Rc<RefCell<crate::exchange::ExchangeService>>,
    ui: &mut Ui,
) {
    let Some(window) = ui.wm.find_kind(WindowKind::Exchange) else {
        return;
    };
    if window.minimized {
        return;
    }
    let rect = window.client_rect();
    let root = ui.exchange.root();
    let directory = ui.exchange.directory();
    let changed = {
        let service = exchange.borrow();
        let children = service.store().children(directory).count();
        children != ui.exchange.len() || service.persistent() != ui.exchange.persistent()
    };
    if changed {
        exchange
            .borrow_mut()
            .show_directory(&mut ui.exchange, root, directory);
        ui.damage(rect);
    }
}

fn open_exchange_activated(
    handler: &mut KernelHandler<'_, '_>,
    exchange: &Rc<RefCell<crate::exchange::ExchangeService>>,
    ui: &mut Ui,
    pending: &mut PendingLine,
    id: u16,
) {
    let (name, size, directory) = {
        let service = exchange.borrow();
        let Some(entry) = service.entry(id) else {
            return;
        };
        (String::from(entry.name), entry.size, entry.dir)
    };
    if directory {
        return;
    }
    serial_println!("[exchange] activate name={} bytes={}", name, size);
    if name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
    {
        if let Err(error) =
            rustos_kernel_v3::pe_image::checked_program_size(u64::from(size))
        {
            serial_println!("[exchange] program rejected name={} error={}", name, error);
            return;
        }
        let mut image = vec![0u8; size as usize];
        let read = exchange.borrow_mut().read_file_into(id, &mut image);
        match read {
            Ok(read) => {
                let mut echo = TextBuf::new();
                let _ = write!(echo, "rustos> run {}", name);
                ui.terminal.push(echo.as_str());
                let effect = ui.open_window(WindowKind::Terminal);
                log_effect(ui, effect);
                let mut sink = BufferedSink::new();
                let start = pit::ticks();
                let code = handler.run_image(&name, &image[..read], &mut sink);
                ui.desk.monitor.record_exit(
                    &name,
                    code,
                    pit::ticks().saturating_sub(start).saturating_mul(10),
                );
                ui.refresh_tasks();
                sink.finish();
                drain_pending(ui, pending);
                if pending.len > 0 {
                    pending.end_line(ui);
                }
                sink.flush_into(&mut ui.terminal);
                damage_terminal(ui);
            }
            Err(error) => {
                serial_println!("[exchange] read failed name={} error={:?}", name, error);
            }
        }
        return;
    }

    let limit = rustos_gui::viewer::MAX_FILE_BYTES;
    let wanted = (size as usize).min(limit);
    let mut buffer = vec![0u8; wanted.max(1)];
    let read = exchange
        .borrow_mut()
        .read_at(id, 0, &mut buffer[..wanted]);
    match read {
        Ok(read) => {
            if size as usize > limit {
                ui.viewer.reset_limit(size as usize);
            } else {
                ui.viewer.reset(&buffer[..read]);
            }
            ui.viewed_file = Some(rustos_gui::apps::FileEntry::new(&name, size as u64, false));
            serial_println!(
                "[viewer] {:?} {} bytes",
                ui.viewer.mode(),
                ui.viewer.total_bytes()
            );
            let effect = ui.open_window(WindowKind::Viewer);
            log_effect(ui, effect);
        }
        Err(error) => {
            serial_println!("[exchange] read failed name={} error={:?}", name, error);
        }
    }
}

/// Route one semantic key: terminal editing first, then the widget state
/// machine (menu, focus cycling, window shortcuts).
fn handle_key(
    key: Key,
    shift: bool,
    ctrl: bool,
    handler: &mut KernelHandler<'_, '_>,
    ui: &mut Ui,
    session: &mut TerminalSession,
    pending: &mut PendingLine,
) {
    if !ui.has_overlay()
        && !(ctrl && shift)
        && !ui.menu.open
        && ui
            .wm
            .focused_window()
            .is_some_and(|w| w.kind == WindowKind::Terminal)
    {
        let edit = match key {
            Key::Char(byte) if !ctrl => session.feed(byte),
            Key::Backspace => session.feed(8),
            Key::Delete => session.delete(),
            Key::Home => session.move_to(0),
            Key::End => session.move_to(session.line().len()),
            Key::Left => session.move_to(session.cursor().saturating_sub(1)),
            Key::Right => session.move_to(session.cursor() + 1),
            Key::Up => session.history_up(),
            Key::Down => session.history_down(),
            Key::Enter => return submit(handler, ui, session, pending),
            Key::Char(0x11 | 0x0d | 0x17) if ctrl => Edit::Ignored,
            Key::Char(_) => return,
            _ => Edit::Ignored,
        };
        if edit != Edit::Ignored {
            sync_terminal_input(ui, session);
            damage_terminal(ui);
            return;
        }
        if matches!(
            key,
            Key::Left | Key::Right | Key::Up | Key::Down | Key::Backspace | Key::Char(32..=126)
        ) {
            return;
        }
    }
    let effect = ui.handle_key(key, shift, ctrl);
    apply_effect(handler, ui, effect, pending);
}

fn apply_effect(
    handler: &mut KernelHandler<'_, '_>,
    ui: &mut Ui,
    effect: Effect,
    pending: &mut PendingLine,
) {
    log_effect(ui, effect);
    match effect {
        Effect::Quit => {
            serial_println!("[gui] exit requested");
            ui.quit = true;
        }
        Effect::Navigate(path) => navigate(handler, ui, path),
        Effect::FileOpen => open_selected(handler, ui, pending),
        _ => {}
    }
}

fn sync_terminal_input(ui: &mut Ui, session: &TerminalSession) {
    ui.terminal.set_input(session.line().as_str());
    ui.terminal.set_cursor(session.cursor());
}

fn navigate(handler: &mut KernelHandler<'_, '_>, ui: &mut Ui, path: &str) {
    if ui.navigate_home(path) {
        return;
    }
    let mut echo = TextBuf::new();
    let _ = write!(echo, "rustos> cd {}", path);
    ui.terminal.push(echo.as_str());
    let mut sink = TerminalSink::new(&mut ui.terminal);
    let ok = handler.fs_mut().cd(path, &mut sink);
    sink.finish();
    if ok {
        reload_files(handler, ui);
        damage_files(ui);
    } else {
        ui.open_window(WindowKind::Terminal);
    }
    damage_terminal(ui);
}

/// Execute the terminal's current line through the real shell dispatcher.
fn submit(
    handler: &mut KernelHandler<'_, '_>,
    ui: &mut Ui,
    session: &mut TerminalSession,
    pending: &mut PendingLine,
) {
    let command_line = session.take_command();
    sync_terminal_input(ui, session);
    let text = command_line.as_str();
    let mut echo = TextBuf::new();
    let _ = write!(echo, "rustos> {}", text);
    ui.terminal.push(echo.as_str());
    if text.trim().is_empty() {
        damage_terminal(ui);
        return;
    }
    serial_println!("[term] cmd={}", text);
    match parse(text) {
        Ok(command) => {
            let changes_cwd = matches!(&command, Command::Cd { .. });
            let is_run = matches!(&command, Command::Run { .. });
            let result = if is_run {
                execute_program(handler, ui, command, pending)
            } else {
                let mut sink = TerminalSink::new(&mut ui.terminal);
                let result = handler.execute(command, &mut sink);
                sink.finish();
                result
            };
            if changes_cwd {
                reload_files(handler, ui);
            }
            damage_terminal(ui);
            if changes_cwd {
                damage_files(ui);
            }
            match result {
                CommandResult::Shutdown => ui.quit = true,
                CommandResult::Reboot => {
                    ui.desk.reboot = true;
                    ui.quit = true;
                }
                CommandResult::Continue | CommandResult::Exit => {}
            }
        }
        Err(error) => {
            let mut line = TextBuf::new();
            let _ = write!(line, "{}", error);
            ui.terminal.push(line.as_str());
            damage_terminal(ui);
        }
    }
}

/// Handle a left-button press inside the File Manager client: select the real
/// row and open it on a double click.
fn handle_files_click(
    handler: &mut KernelHandler<'_, '_>,
    ui: &mut Ui,
    last_click: &mut (u64, usize),
    pending: &mut PendingLine,
) {
    let Some(index) = ui.file_row_at_cursor() else {
        last_click.1 = usize::MAX;
        return;
    };
    let now = pit::ticks();
    let double = now.saturating_sub(last_click.0) <= DOUBLE_CLICK_TICKS && last_click.1 == index;
    *last_click = (now, index);
    if double {
        last_click.1 = usize::MAX;
        open_selected(handler, ui, pending);
    }
}

/// PE diagnostics use the global console while the command result goes
/// through the shell sink. Flush them in chronological order.
fn execute_program(
    handler: &mut KernelHandler<'_, '_>,
    ui: &mut Ui,
    command: Command<'_>,
    pending: &mut PendingLine,
) -> CommandResult {
    let mut sink = BufferedSink::new();
    let name = match &command {
        Command::Run { path } => path.rsplit(['/', '\\']).next().unwrap_or(path),
        _ => "",
    };
    let start = pit::ticks();
    let result = handler.execute(command, &mut sink);
    ui.desk.monitor.record_exit(
        name,
        handler.last_exit,
        pit::ticks().saturating_sub(start).saturating_mul(10),
    );
    ui.refresh_tasks();
    sink.finish();
    drain_pending(ui, pending);
    if pending.len > 0 {
        pending.end_line(ui);
    }
    sink.flush_into(&mut ui.terminal);
    result
}

fn open_selected(handler: &mut KernelHandler<'_, '_>, ui: &mut Ui, pending: &mut PendingLine) {
    let Some(entry) = ui.files.selected().copied() else {
        return;
    };
    let name = entry.name();
    serial_println!("[fm] open {}", name);
    if entry.dir || ui.desk.folder.is_some() {
        navigate(handler, ui, name);
    } else {
        if name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        {
            let mut echo = TextBuf::new();
            let _ = write!(echo, "rustos> run {}", name);
            ui.terminal.push(echo.as_str());
            ui.open_window(WindowKind::Terminal);
            execute_program(handler, ui, Command::Run { path: name }, pending);
        } else {
            match handler.preview(&entry, &mut ui.viewer) {
                Ok(()) => {
                    ui.viewed_file = Some(entry);
                    serial_println!(
                        "[viewer] {:?} {} bytes",
                        ui.viewer.mode(),
                        ui.viewer.total_bytes()
                    );
                    let effect = ui.open_window(WindowKind::Viewer);
                    log_effect(ui, effect);
                    return;
                }
                Err(err) => {
                    ui.open_window(WindowKind::Terminal);
                    let mut message = TextBuf::new();
                    let _ = write!(message, "open {}: {}", name, err);
                    ui.terminal.push(message.as_str());
                }
            }
        }
        damage_terminal(ui);
    }
}

/// Rebuild the File Manager listing from the mounted FAT32 volume.
fn reload_files(handler: &mut KernelHandler<'_, '_>, ui: &mut Ui) {
    ui.desk.folder = None;
    let cwd_str = handler
        .fs_mut()
        .cwd()
        .map(|path| path.as_str())
        .unwrap_or("/");
    ui.files.clear();
    ui.files.set_cwd(cwd_str);
    if cwd_str != "/" {
        ui.files.push("..", 0, true);
    }
    handler.fs_mut().list_dir(None, |entry| {
        ui.files.push(entry.name, entry.size, entry.is_dir);
    });
}

fn damage_terminal(ui: &mut Ui) {
    if let Some(window) = ui.wm.find_kind(WindowKind::Terminal) {
        ui.damage(window.client_rect());
    }
}

fn damage_files(ui: &mut Ui) {
    if let Some(window) = ui.wm.find_kind(WindowKind::Files) {
        ui.damage(window.client_rect());
    }
}

/// Move queued kernel / PE text into the terminal scrollback.
fn drain_pending(ui: &mut Ui, pending: &mut PendingLine) {
    let mut changed = false;
    while let Some(byte) = sink::pop_text() {
        changed = true;
        match byte {
            sink::CLEAR_MARKER => {
                pending.len = 0;
                ui.terminal.clear();
            }
            b'\n' => pending.end_line(ui),
            b'\r' => {}
            b'\t' => pending.push(ui, b' '),
            0x20..=0x7e | 0x80..=0xff => pending.push(ui, byte),
            _ => pending.push(ui, b'.'),
        }
    }
    if changed {
        damage_terminal(ui);
    }
}

/// One unterminated output line waiting for its newline.
struct PendingLine {
    bytes: [u8; TERM_COLS],
    len: usize,
}

impl PendingLine {
    const fn new() -> Self {
        Self {
            bytes: [0; TERM_COLS],
            len: 0,
        }
    }

    fn push(&mut self, ui: &mut Ui, byte: u8) {
        // Reserve room for multi-byte UTF-8 scalars before their lead byte.
        if self.len == TERM_COLS || (byte >= 0xc0 && TERM_COLS - self.len < 4) {
            self.end_line(ui);
        }
        self.bytes[self.len] = byte;
        self.len += 1;
    }

    fn end_line(&mut self, ui: &mut Ui) {
        let text = core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?");
        ui.terminal.push(text);
        self.len = 0;
    }
}

/// Shell output adapter: terminal scrollback + COM1 mirror.
struct TerminalSink<'a> {
    terminal: &'a mut rustos_gui::apps::Terminal,
    line: [u8; TERM_COLS],
    len: usize,
}

impl<'a> TerminalSink<'a> {
    fn new(terminal: &'a mut rustos_gui::apps::Terminal) -> Self {
        Self {
            terminal,
            line: [0; TERM_COLS],
            len: 0,
        }
    }

    fn push_byte(&mut self, byte: u8) {
        if self.len == TERM_COLS {
            self.end_line();
        }
        self.line[self.len] = byte;
        self.len += 1;
    }

    fn end_line(&mut self) {
        let text = core::str::from_utf8(&self.line[..self.len]).unwrap_or("?");
        self.terminal.push(text);
        self.len = 0;
    }

    /// Flush a partial last line (a command normally ends with a newline).
    fn finish(&mut self) {
        if self.len > 0 {
            self.end_line();
        }
    }
}

impl ConsoleSink for TerminalSink<'_> {
    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == b'\r' {
                continue; // the COM1 mirror expands LF to CRLF itself
            }
            serial::console_mirror(byte);
            match byte {
                b'\n' => self.end_line(),
                0x08 => {
                    if self.len > 0 {
                        self.len -= 1;
                    }
                }
                b'\t' => self.push_byte(b' '),
                0x20..=0x7e => self.push_byte(byte),
                _ => self.push_byte(b'.'),
            }
        }
    }

    fn clear(&mut self) {
        self.len = 0;
        self.terminal.clear();
        serial::write_str("\x1b[2J\x1b[H");
    }
}

/// Deferred shell output for `run`: the PE's global-sink lines are drained
/// first, then this buffer is flushed, so the terminal keeps the real order.
struct BufferedSink {
    bytes: [u8; 2048],
    len: usize,
    truncated: bool,
}

impl BufferedSink {
    const fn new() -> Self {
        Self {
            bytes: [0; 2048],
            len: 0,
            truncated: false,
        }
    }

    fn push(&mut self, byte: u8) {
        if self.len == self.bytes.len() {
            self.truncated = true;
            return;
        }
        self.bytes[self.len] = byte;
        self.len += 1;
    }

    fn finish(&mut self) {
        if self.truncated {
            let marker = b"\n<output truncated>";
            self.len = self.bytes.len() - marker.len();
            self.bytes[self.len..].copy_from_slice(marker);
            self.len = self.bytes.len();
        }
    }

    /// Push the buffered text into the terminal one line at a time.
    fn flush_into(&mut self, terminal: &mut rustos_gui::apps::Terminal) {
        let mut start = 0usize;
        for index in 0..self.len {
            if self.bytes[index] == b'\n' {
                let text = core::str::from_utf8(&self.bytes[start..index]).unwrap_or("?");
                terminal.push(text);
                start = index + 1;
            }
        }
        if start < self.len {
            let text = core::str::from_utf8(&self.bytes[start..self.len]).unwrap_or("?");
            terminal.push(text);
        }
        self.len = 0;
        self.truncated = false;
    }
}

impl ConsoleSink for BufferedSink {
    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == b'\r' {
                continue;
            }
            serial::console_mirror(byte);
            match byte {
                b'\n' => self.push(b'\n'),
                0x08 => {
                    if self.len > 0 {
                        self.len -= 1;
                    }
                }
                b'\t' => self.push(b' '),
                0x20..=0x7e => self.push(byte),
                _ => self.push(b'.'),
            }
        }
    }

    fn clear(&mut self) {
        self.len = 0;
        serial::write_str("\x1b[2J\x1b[H");
    }
}

/// Log widget effects to COM1 (the automation transcript).
fn log_effect(ui: &Ui, effect: Effect) {
    match effect {
        Effect::None => {}
        Effect::Quit => serial_println!("[gui] quit requested"),
        Effect::MenuOpened => serial_println!("[menu] open"),
        Effect::MenuClosed => serial_println!("[menu] closed"),
        Effect::WindowOpened(kind) => {
            serial_println!("[wm] open {}", kind.name());
            match kind {
                WindowKind::Browser => serial_println!("[browser] open"),
                WindowKind::Exchange => serial_println!("[exchange] open"),
                _ => {}
            }
        }
        Effect::WindowMinimized(kind) => serial_println!("[wm] minimize {}", kind.name()),
        Effect::WindowClosed(kind) => serial_println!("[wm] close {}", kind.name()),
        Effect::WindowFocused(kind) => serial_println!("[wm] focus {}", kind.name()),
        Effect::DragStarted(kind) => serial_println!(
            "[wm] drag start {} cursor {},{}",
            kind.name(),
            ui.cursor.x,
            ui.cursor.y
        ),
        Effect::DragEnded(kind) => {
            let rect = ui.wm.find_kind(kind).map(|window| window.rect);
            serial_println!("[wm] drag end {} rect {:?}", kind.name(), rect)
        }
        Effect::TerminalCommand => serial_println!("[term] widget command"),
        Effect::Navigate(path) => serial_println!("[fm] navigate {}", path),
        Effect::FileOpen => {}
        Effect::FileSelected => serial_println!(
            "[fm] widget select {}",
            ui.files.selected().map(|entry| entry.name()).unwrap_or("?")
        ),
    }
}

/// Fixed-capacity formatter for short UI strings.
struct TextBuf {
    bytes: [u8; 320],
    len: usize,
}

impl TextBuf {
    const fn new() -> Self {
        Self {
            bytes: [0; 320],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }
}

impl fmt::Write for TextBuf {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if self.len == self.bytes.len() {
                return Err(fmt::Error);
            }
            self.bytes[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}
