//! RustOS console selftest.
//!
//! Boots as a UEFI application, captures GOP, leaves Boot Services, draws a
//! colourful test screen on the framebuffer, polls the PS/2 keyboard for a
//! while and echoes decoded keys to the screen and COM1, then powers off.

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::panic::PanicInfo;

use rustos_console::boot;
use rustos_console::gop::GopInfo;
use rustos_console::keyboard::Keyboard;
use rustos_console::port;
use rustos_console::power;
use rustos_console::serial;
use rustos_console::serial_println;
use rustos_console::text::{
    Style, BLACK, BRIGHT_CYAN, BRIGHT_GREEN, BRIGHT_MAGENTA, BRIGHT_RED, BRIGHT_YELLOW, CYAN,
    DARK_BLUE, GREEN, LIGHT_GRAY, MAGENTA, RED, WHITE, YELLOW,
};
use rustos_console::uefi::{Handle, Status, SystemTable, SYSTEM_TABLE_SIGNATURE};
use rustos_console::FramebufferConsole;

/// Maximum number of keys to echo before giving up.
const MAX_KEYS: usize = 16;

/// Assumed TSC frequency for the guest-side timeout (the timeout is only a
/// safety net; the QEMU driver has its own deadline).
const TSC_HZ: u64 = 3_000_000_000;
const KEY_TIMEOUT_SECONDS: u64 = 30;

fn rdtsc() -> u64 {
    // SAFETY: RDTSC is available on every x86_64 CPU.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// The UEFI entry point.
#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    serial::init();
    serial_println!();
    serial_println!(
        "[con] RustOS console selftest v{}",
        env!("CARGO_PKG_VERSION")
    );

    if system_table.is_null() {
        serial_println!("[boot] null UEFI system table");
        return 1;
    }
    // SAFETY: firmware passed the system table to the entry point.
    let table = unsafe { &*system_table };
    if table.hdr.signature != SYSTEM_TABLE_SIGNATURE || table.boot_services.is_null() {
        serial_println!("[boot] invalid UEFI system table");
        return 1;
    }
    let boot_services = table.boot_services;

    // SAFETY: valid Boot Services table, still before ExitBootServices.
    let watchdog = unsafe { boot::disable_watchdog(boot_services) };
    serial_println!("[boot] watchdog disabled (status {:#x})", watchdog);

    // SAFETY: valid system table, called before ExitBootServices.
    let gop = match unsafe { GopInfo::capture(boot_services) } {
        Ok(gop) => gop,
        Err(error) => {
            serial_println!("[gop] capture FAILED: {}", error);
            return 1;
        }
    };
    serial_println!(
        "[gop] {}x{} pitch={} layout={:?} base={:#x} size={} bytes stride={}",
        gop.width,
        gop.height,
        gop.pitch,
        gop.layout,
        gop.base as usize,
        gop.size,
        gop.stride_bytes()
    );
    if gop.width < 8 * 40 || gop.height < 16 * 12 {
        serial_println!("[gop] resolution too small for a usable console");
        return 1;
    }

    // The console draws into cached RAM and only blits dirty rectangles to
    // VRAM. The backbuffer must come from Boot Services (before the exit
    // below); the allocation lives for the rest of the run.
    let backbuffer_size = gop.stride_bytes() * gop.height as usize;
    // SAFETY: valid Boot Services table, called before ExitBootServices.
    let backbuffer = match unsafe { boot::allocate_pool(boot_services, backbuffer_size) } {
        Ok(memory) => memory,
        Err(status) => {
            serial_println!(
                "[con] AllocatePool({} bytes) FAILED: {:#x}",
                backbuffer_size,
                status
            );
            return 1;
        }
    };
    serial_println!(
        "[con] RAM backbuffer: {} bytes at {:#x} (drawing stays in RAM, dirty rects go to VRAM)",
        backbuffer_size,
        backbuffer as usize
    );
    // SAFETY: the pool allocation is `backbuffer_size` bytes and is never
    // freed, so a 'static slice is valid for the rest of the program.
    let backbuffer: &'static mut [u8] =
        unsafe { core::slice::from_raw_parts_mut(backbuffer, backbuffer_size) };

    // Point of no return: from here on there are no Boot Services.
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

    let mut console = match FramebufferConsole::from_gop(gop, backbuffer) {
        Ok(console) => console,
        Err(error) => {
            serial_println!("[con] console init FAILED: {}", error);
            power::halt_forever();
        }
    };
    console.set_mirror(Some(serial::console_mirror));
    draw_test_screen(&mut console);
    serial_println!(
        "[con] screen drawn: {}x{} characters, cursor at {:?}",
        console.cols(),
        console.rows(),
        console.cursor()
    );

    let mut keyboard = match Keyboard::init() {
        Ok(keyboard) => keyboard,
        Err(error) => {
            serial_println!("[kbd] init FAILED: {}", error);
            console.set_style(Style::new(BRIGHT_RED, DARK_BLUE));
            let _ = write!(console, "\n[kbd] init failed: {}\n", error);
            serial::flush();
            power::acpi_shutdown_q35();
        }
    };
    serial_println!("[kbd] i8042 initialized, polling (translation on, IRQ1 masked)");

    // Keyboard echo area at the bottom of the screen.
    console.set_style(Style::new(BRIGHT_YELLOW, DARK_BLUE));
    let prompt_row = console.rows().saturating_sub(4);
    console.move_to(0, prompt_row);
    let _ = write!(console, "{:-<width$}\n", "", width = console.cols());
    console.write_str("Keyboard echo (PS/2, scan code set 1). Type keys; Enter finishes.\n");
    console.set_style(Style::new(BRIGHT_GREEN, DARK_BLUE));
    console.write_str("> ");

    serial_println!("READY-FOR-KEYS");

    let deadline = rdtsc().saturating_add(KEY_TIMEOUT_SECONDS * TSC_HZ);
    let mut keys = 0usize;
    while keys < MAX_KEYS {
        if let Some(ch) = keyboard.read_char() {
            keys += 1;
            console.put_byte(ch);
            log_key(ch);
            if ch == b'\n' {
                break;
            }
        } else if rdtsc() > deadline {
            serial_println!("[kbd] timeout after {} key(s)", keys);
            break;
        }
    }

    serial_println!("KBD-DONE keys={}", keys);
    console.set_style(Style::new(LIGHT_GRAY, DARK_BLUE));
    let _ = write!(console, "\nkeys echoed: {} - powering off\n", keys);
    serial::flush();
    power::acpi_shutdown_q35();
}

fn log_key(ch: u8) {
    match ch {
        b'\n' => serial_println!("[kbd] Enter ({:#04x})", ch),
        0x08 => serial_println!("[kbd] Backspace ({:#04x})", ch),
        b'\t' => serial_println!("[kbd] Tab ({:#04x})", ch),
        b' ' => serial_println!("[kbd] Space ({:#04x})", ch),
        0x20..=0x7e => serial_println!("[kbd] '{}' ({:#04x})", ch as char, ch),
        _ => serial_println!("[kbd] control {:#04x}", ch),
    }
}

/// Draw the visible test screen: title, GOP facts, ASCII table, colours and a
/// scroll test (performed first so the final screen stays readable).
fn draw_test_screen(console: &mut FramebufferConsole) {
    // --- Scroll test: print more lines than the screen has rows. ---------
    console.set_style(Style::new(LIGHT_GRAY, DARK_BLUE));
    console.clear();
    let scroll_lines = console.rows() + 6;
    for i in 0..scroll_lines {
        let _ = write!(console, "scroll test line {:02} - this line should scroll away\n", i);
    }
    serial_println!(
        "[con] scroll test: {} lines printed on {} rows",
        scroll_lines,
        console.rows()
    );

    // --- Final screen ----------------------------------------------------
    console.clear();
    console.set_style(Style::new(BRIGHT_YELLOW, DARK_BLUE));
    console.write_str("RustOS visible console - selftest\n");
    console.set_style(Style::new(BRIGHT_CYAN, DARK_BLUE));
    console.write_str("GOP framebuffer + 8x16 bitmap font + PS/2 keyboard after ExitBootServices\n");
    console.write_str("\n");

    console.set_style(Style::new(WHITE, DARK_BLUE));
    let _ = write!(
        console,
        "GOP framebuffer: {}x{} pixels, pitch {} px, stride {} bytes\n",
        console.sink().width(),
        console.sink().height(),
        console.sink().pitch(),
        console.sink().stride_bytes()
    );
    console.write_str("Pixel layout: ");
    let _ = write!(console, "{:?}", console.sink().layout());
    console.write_str("   Framebuffer: ");
    let _ = write!(console, "{:#x}", console.sink().base_address());
    console.write_str("\n");
    let _ = write!(
        console,
        "Text grid: {} columns x {} rows, font 8x16\n\n",
        console.cols(),
        console.rows()
    );

    // ASCII table: 16 characters per line with their hex code.
    console.set_style(Style::new(BRIGHT_GREEN, DARK_BLUE));
    console.write_str("ASCII table 0x20-0x7e:\n");
    let colors = [BRIGHT_GREEN, BRIGHT_YELLOW, BRIGHT_CYAN, BRIGHT_MAGENTA, BRIGHT_RED, WHITE];
    let mut code = 0x20u8;
    let mut row = 0usize;
    while code <= 0x7e {
        console.set_style(Style::new(colors[row % colors.len()], DARK_BLUE));
        let _ = write!(console, "{:02x}  ", code);
        for _ in 0..16 {
            if code > 0x7e {
                break;
            }
            console.put_byte(code);
            code += 1;
        }
        console.write_str("\n");
        row += 1;
    }
    console.write_str("\n");

    // Colour lines.
    console.set_style(Style::new(WHITE, DARK_BLUE));
    console.write_str("Colours: ");
    for (name, color) in [
        ("red", BRIGHT_RED),
        ("green", BRIGHT_GREEN),
        ("yellow", BRIGHT_YELLOW),
        ("cyan", BRIGHT_CYAN),
        ("magenta", BRIGHT_MAGENTA),
        ("gray", LIGHT_GRAY),
    ] {
        console.set_style(Style::new(color, DARK_BLUE));
        console.write_str(name);
        console.write_str(" ");
    }
    console.write_str("\n");

    console.set_style(Style::new(YELLOW, DARK_BLUE));
    console.write_str("Scroll test: printed ");
    let _ = write!(console, "{}", console.rows() + 6);
    console.write_str(" lines before this screen (full-screen scroll executed).\n");
    console.set_style(Style::new(CYAN, DARK_BLUE));
    console.write_str("Dim colours: ");
    for (name, color) in [
        ("red", RED),
        ("green", GREEN),
        ("yellow", YELLOW),
        ("magenta", MAGENTA),
        ("white", WHITE),
        ("black-on-blue", BLACK),
    ] {
        console.set_style(Style::new(color, DARK_BLUE));
        console.write_str(name);
        console.write_str(" ");
    }
    console.write_str("\n");
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!();
    serial_println!("[con] PANIC: {}", info);
    power::halt_forever()
}
