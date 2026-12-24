//! RustOS GUI foundation selftest.
//!
//! A UEFI application that captures GOP, allocates a RAM backbuffer, leaves
//! Boot Services, takes over the PS/2 controller, shows a boot splash and
//! then runs the pokeable desktop. Every paint is clipped to a dirty
//! rectangle and only those rectangles are copied to VRAM.

#![no_std]
#![no_main]

mod clock;
mod ps2;

use core::panic::PanicInfo;

use rustos_console::boot;
use rustos_console::gop::GopInfo;
use rustos_console::port;
use rustos_console::power;
use rustos_console::serial;
use rustos_console::serial_println;
use rustos_console::surface::{Rect, Surface};
use rustos_console::uefi::{Handle, Status, SystemTable, SYSTEM_TABLE_SIGNATURE};
use rustos_gui::input::MouseMode;
use rustos_gui::paint::{paint_scene, paint_splash, splash_progress_rect};
use rustos_gui::ui::{Effect, Ui};

/// How long the splash stays up before the desktop appears.
const SPLASH_MS: u64 = 2000;

/// UEFI entry point.
#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    serial::init();
    serial_println!();
    serial_println!(
        "[gui] RustOS GUI foundation v{} - UEFI selftest",
        rustos_gui::theme::VERSION
    );
    run(image, system_table)
}

fn run(image: Handle, system_table: *mut SystemTable) -> Status {
    if system_table.is_null() {
        serial_println!("[gui] null UEFI system table");
        return 1;
    }
    // SAFETY: firmware passed the system table to the entry point.
    let table = unsafe { &*system_table };
    if table.hdr.signature != SYSTEM_TABLE_SIGNATURE || table.boot_services.is_null() {
        serial_println!("[gui] invalid UEFI system table");
        return 1;
    }
    let boot_services = table.boot_services;

    // SAFETY: valid Boot Services table, still before ExitBootServices.
    let watchdog = unsafe { boot::disable_watchdog(boot_services) };
    serial_println!("[boot] watchdog disabled ({:#x})", watchdog);

    // SAFETY: valid Boot Services table, called before ExitBootServices.
    let gop = match unsafe { GopInfo::capture(boot_services) } {
        Ok(gop) => gop,
        Err(error) => {
            serial_println!("[gop] capture FAILED: {}", error);
            return 1;
        }
    };
    serial_println!(
        "[gop] {}x{} pitch={} layout={:?} base={:#x} size={} stride={}",
        gop.width,
        gop.height,
        gop.pitch,
        gop.layout,
        gop.base as usize,
        gop.size,
        gop.stride_bytes()
    );
    if gop.width < 640 || gop.height < 400 {
        serial_println!("[gop] resolution too small for the desktop");
        return 1;
    }

    let stride = gop.stride_bytes();
    let backbuffer_size = stride * gop.height as usize;
    // SAFETY: valid Boot Services table, before ExitBootServices.
    let backbuffer = match unsafe { boot::allocate_pool(boot_services, backbuffer_size) } {
        Ok(memory) => memory,
        Err(status) => {
            serial_println!(
                "[gui] AllocatePool({} bytes) FAILED: {:#x}",
                backbuffer_size,
                status
            );
            return 1;
        }
    };
    serial_println!(
        "[gui] RAM backbuffer: {} bytes at {:#x} (all drawing is cached RAM; only dirty rects reach VRAM)",
        backbuffer_size,
        backbuffer as usize
    );
    // SAFETY: the pool allocation is `backbuffer_size` bytes, never freed, so
    // a 'static slice is valid for the rest of the program.
    let backbuffer: &'static mut [u8] =
        unsafe { core::slice::from_raw_parts_mut(backbuffer, backbuffer_size) };

    // Point of no return.
    // SAFETY: valid Boot Services table and image handle from efi_main.
    match unsafe { boot::exit_boot_services(image, boot_services) } {
        Ok(info) => serial_println!(
            "[boot] ExitBootServices OK: map {} bytes, descriptor {} bytes, version {}",
            info.memory_map_len,
            info.descriptor_size,
            info.descriptor_version
        ),
        Err(status) => {
            serial_println!("[boot] ExitBootServices FAILED: {:#x}", status);
            return 1;
        }
    }
    // The firmware IDT is still loaded; mask interrupts until we own them.
    port::cli();

    // The foreground state can exceed the remaining OVMF stack. Keep
    // the captured GOP parameters on it, and run the desktop on its own.
    #[repr(align(16))]
    struct Stack([u8; 1024 * 1024]);
    static mut STACK: Stack = Stack([0; 1024 * 1024]);
    let mut args = Desktop { gop, backbuffer, stride };
    // SAFETY: after ExitBootServices there is one CPU and interrupts are
    // masked. Use an aligned stack with 32 bytes of Win64 home space.
    unsafe {
        let top = core::ptr::addr_of_mut!(STACK.0).cast::<u8>().add(1024 * 1024);
        core::arch::asm!("mov rsp, {top}", "sub rsp, 32", "call {entry}", "ud2",
            top=in(reg) top, entry=sym desktop, in("rcx") &mut args, options(noreturn));
    }
}

struct Desktop {
    gop: GopInfo,
    backbuffer: &'static mut [u8],
    stride: usize,
}

extern "win64" fn desktop(args: &mut Desktop) -> ! {
    let gop = &args.gop;
    let backbuffer = &mut *args.backbuffer;
    let stride = args.stride;

    // SAFETY: `backbuffer` is `stride * height` bytes and `stride` covers the
    // full GOP pitch, so the Surface invariants hold.
    let mut surface = unsafe {
        Surface::new(
            backbuffer,
            gop.width as usize,
            gop.height as usize,
            stride,
            gop.layout,
        )
    };

    let mut ps2 = match ps2::init() {
        Ok(ps2) => ps2,
        Err(error) => {
            serial_println!("[ps2] init FAILED: {:?}", error);
            power::halt_forever();
        }
    };
    serial_println!(
        "[ps2] keyboard + mouse ready, mouse packets: {}",
        match ps2.mode() {
            MouseMode::ThreeByte => "3-byte",
            MouseMode::FourByte => "4-byte (wheel)",
        }
    );
    serial_println!("[ps2] polling, IRQ1/IRQ12 masked, translation on");

    let clock = clock::Clock::new();
    serial_println!(
        "[clock] TSC {} MHz (calibrated against PIT), CMOS RTC read",
        clock.hz() / 1_000_000
    );

    let screen = (gop.width as usize, gop.height as usize);
    let mut ui = Ui::new(screen.0, screen.1);

    // ---- Boot splash ------------------------------------------------------
    let splash_start = clock.uptime_ms();
    paint_splash(&mut surface, Rect::new(0, 0, screen.0, screen.1), screen, 0);
    present(&surface, gop.base, stride, Rect::new(0, 0, screen.0, screen.1));
    // Announce only after the pixels are visible, so a driver that reacts to
    // the marker captures the splash and not the previous screen.
    serial_println!("[gui] splash");
    let mut shown = 0u32;
    loop {
        let elapsed = clock.uptime_ms().saturating_sub(splash_start);
        if elapsed >= SPLASH_MS {
            break;
        }
        // Input during the splash is drained (keeping the controller fresh)
        // but ignored.
        let _ = ps2.poll();
        let progress = ((elapsed * 1000) / SPLASH_MS).min(1000) as u32;
        if progress >= shown + 50 {
            shown = progress;
            let rect = splash_progress_rect(screen);
            paint_splash(&mut surface, rect, screen, progress);
            present(&surface, gop.base, stride, rect);
        }
        core::hint::spin_loop();
    }

    // ---- Desktop ----------------------------------------------------------
    serial_println!(
        "[gui] desktop ready: {}x{}, work area {}x{} above the {}-px panel",
        screen.0,
        screen.1,
        ui.work.w,
        ui.work.h,
        rustos_gui::theme::PANEL_H
    );
    while let Some(rect) = ui.take_damage() {
        paint_scene(&mut surface, rect, &ui);
        present(&surface, gop.base, stride, rect);
    }
    serial_println!("[gui] ready - poke with mouse/keys, Ctrl+Q quits");

    let mut last_tick = clock.uptime_ms() / 100;
    loop {
        while let Some(event) = ps2.poll() {
            let effect = match event {
                ps2::Event::Mouse(packet) => {
                    let effect = ui.handle_mouse(packet);
                    if packet.dx != 0 || packet.dy != 0 {
                        serial_println!("[mouse] cursor {},{}", ui.cursor.x, ui.cursor.y);
                    }
                    effect
                }
                ps2::Event::Key(key) => ui.handle_key(key, ps2.shift(), ps2.ctrl()),
            };
            log_effect(&ui, effect);
            if ui.quit {
                break;
            }
        }
        if ui.quit {
            break;
        }

        let now = clock.uptime_ms();
        if now / 100 != last_tick {
            last_tick = now / 100;
            ui.tick(clock.ticks(), now, clock::read_wall_time());
        }

        while let Some(rect) = ui.take_damage() {
            paint_scene(&mut surface, rect, &ui);
            present(&surface, gop.base, stride, rect);
        }
        core::hint::spin_loop();
    }

    serial_println!("[gui] exit requested");
    serial::flush();
    power::acpi_shutdown_q35()
}

/// Copy one finished rectangle from the RAM backbuffer to GOP VRAM.
fn present(surface: &Surface, vram: *mut u8, stride: usize, rect: Rect) {
    // SAFETY: `rect` is inside the surface (damage is clipped to the screen)
    // and GOP VRAM is `stride * height` bytes (validated during capture).
    unsafe { surface.blit_to(vram, stride, rect) };
}

fn log_effect(ui: &Ui, effect: Effect) {
    match effect {
        Effect::None => {}
        Effect::Quit => serial_println!("[gui] quit requested"),
        Effect::MenuOpened => serial_println!("[menu] open"),
        Effect::MenuClosed => serial_println!("[menu] closed"),
        Effect::WindowOpened(kind) => serial_println!("[wm] open {}", kind.name()),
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
            let rect = ui.wm.find_kind(kind).map(|w| w.rect);
            serial_println!("[wm] drag end {} rect {:?}", kind.name(), rect);
        }
        Effect::TerminalCommand => {
            serial_println!("[term] cmd={}", ui.terminal.last_command().as_str())
        }
        Effect::Navigate(path) => serial_println!("[fm] navigate {}", path),
        Effect::FileOpen => serial_println!("[fm] open selected"),
        Effect::FileSelected => serial_println!(
            "[fm] select {}",
            ui.files.selected().map(|entry| entry.name()).unwrap_or("?")
        ),
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!();
    serial_println!("[gui] PANIC: {}", info);
    power::halt_forever()
}
