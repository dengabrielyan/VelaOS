//! Render the real RustOS Lumen desktop to 1024x768 PPM images on the host.
//!
//! This binary uses the same `rustos-gui` state and compositor as the guest,
//! wrapped in a BGRX32 RAM `Surface`, so layout and visual changes can be
//! inspected without building or booting the UEFI/QEMU image.

use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use rustos_console::gop::PixelLayout;
use rustos_console::surface::Surface;
use rustos_console::Rect;
use rustos_gui::apps::TERM_ROWS;
use rustos_gui::clock::WallTime;
use rustos_gui::geom::Point;
use rustos_gui::paint::{paint_scene, paint_splash};
use rustos_gui::ui::Ui;
use rustos_gui::wm::WindowKind;

const SCREEN_W: usize = 1024;
const SCREEN_H: usize = 768;
const STRIDE: usize = SCREEN_W * 4;

const TERMINAL_TRANSCRIPT: &[&str] = &[
    "RustOS Desktop MVP - kernel-v3",
    "type 'help' for shell commands",
    "rustos> dir",
    "Volume is RUSTOS",
    "Directory of /",
    "  <DIR>  EFI",
    "  <DIR>  TESTDATA",
    "rustos> run demo.exe",
    "[pe-kernel] int 0x80: syscall 1 from CPL=3 (CS=0x1b)",
    "Hello from a real PE32+ .exe running on bare metal!",
    "PE-KERNEL: demo.exe exited with code 0 (ExitProcess=Some(0))",
    "rustos> ",
];

fn main() -> io::Result<()> {
    let out_dir = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    fs::create_dir_all(&out_dir)?;

    render_desktop(&out_dir.join("desktop.ppm"))?;
    render_menu(&out_dir.join("menu.ppm"))?;
    render_terminal(&out_dir.join("terminal.ppm"))?;
    render_splash(&out_dir.join("splash.ppm"), 500)?;

    for name in ["desktop.ppm", "menu.ppm", "terminal.ppm", "splash.ppm"] {
        println!("{}", out_dir.join(name).display());
    }
    Ok(())
}

fn populate_terminal(ui: &mut Ui) {
    // `Terminal::new()` starts with two demo banner lines and exposes no
    // clear method. Saturating the 32-line ring with empty rows gives the
    // preview a clean scrollback while keeping all writes public-API only.
    for _ in 0..TERM_ROWS {
        ui.terminal.push("");
    }
    for line in TERMINAL_TRANSCRIPT {
        ui.terminal.push(line);
    }
}

fn populate_files(ui: &mut Ui) {
    ui.files.clear();
    ui.files.set_cwd("/EFI/RustOS");
    for (name, size, is_dir) in [
        ("TESTDATA", 0u64, true),
        ("HELLO.TXT", 38, false),
        ("README.TXT", 38, false),
        ("demo.exe", 2560, false),
        ("kernel.efi", 167936, false),
    ] {
        let _ = ui.files.push(name, size, is_dir);
    }
}

fn resize_window(ui: &mut Ui, kind: WindowKind, width: usize, height: usize) {
    let Some(window) = ui.wm.find_kind(kind) else {
        return;
    };
    let id = window.id;
    let old = window.rect;
    if window.restore_rect.is_some() || (old.w == width && old.h == height) {
        return;
    }
    let grip = window.resize_grip_rect();
    let start = Point::new((grip.x + grip.w / 2) as i32, (grip.y + grip.h / 2) as i32);
    if !ui.wm.begin_resize(id, start) {
        return;
    }
    let target = Point::new(
        start.x + width as i32 - old.w as i32,
        start.y + height as i32 - old.h as i32,
    );
    let _ = ui.wm.drag_to(target, ui.work);
    ui.wm.end_drag();
}

fn move_window(ui: &mut Ui, kind: WindowKind, x: usize, y: usize) {
    let Some(window) = ui.wm.find_kind(kind) else {
        return;
    };
    let id = window.id;
    let old = window.rect;
    let grab = Point::new(old.x as i32 + 24, old.y as i32 + 8);
    if !ui.wm.begin_drag(id, grab) {
        return;
    }
    let target = Point::new(x as i32 + 24, y as i32 + 8);
    let _ = ui.wm.drag_to(target, ui.work);
    ui.wm.end_drag();
}

fn make_ui(cursor: Point) -> Ui {
    let mut ui = Ui::new(SCREEN_W, SCREEN_H);
    populate_terminal(&mut ui);
    populate_files(&mut ui);

    // 284 px outer height gives the terminal 248 px of client area: 13 text
    // rows, i.e. the full 12-line transcript above the live input row.
    resize_window(&mut ui, WindowKind::Terminal, 460, 284);
    if let Some(id) = ui.wm.find_kind(WindowKind::Terminal).map(|w| w.id) {
        ui.wm.raise(id);
    }
    ui.menu.close();
    ui.cursor = cursor;
    ui.tick(42_000, 420_000, WallTime::new(14, 32, 8));
    ui
}

fn render_desktop(path: &Path) -> io::Result<()> {
    let ui = make_ui(Point::new(832, 520));
    render_scene(path, &ui)
}

fn render_terminal(path: &Path) -> io::Result<()> {
    let mut ui = make_ui(Point::new(898, 312));
    ui.menu.close();
    if let Some(id) = ui.wm.find_kind(WindowKind::Terminal).map(|w| w.id) {
        ui.wm.raise(id);
    }
    render_scene(path, &ui)
}

fn render_menu(path: &Path) -> io::Result<()> {
    let mut ui = make_ui(Point::new(844, 520));
    ui.menu.close();

    // Leave Files and About unobstructed by the centered Start menu.
    if let Some(id) = ui.wm.find_kind(WindowKind::Terminal).map(|w| w.id) {
        ui.wm.close(id);
    }
    move_window(&mut ui, WindowKind::About, 642, 56);
    if let Some(id) = ui.wm.find_kind(WindowKind::Files).map(|w| w.id) {
        ui.wm.raise(id);
    }
    ui.menu.open();
    render_scene(path, &ui)
}

fn render_splash(path: &Path, progress: u32) -> io::Result<()> {
    let mut bgrx = vec![0u8; SCREEN_W * SCREEN_H * 4];
    {
        // SAFETY: `bgrx` is exactly stride * height bytes and BGRX32 is
        // four bytes per pixel.
        let mut surface =
            unsafe { Surface::new(&mut bgrx, SCREEN_W, SCREEN_H, STRIDE, PixelLayout::Bgrx32) };
        paint_splash(
            &mut surface,
            Rect::new(0, 0, SCREEN_W, SCREEN_H),
            (SCREEN_W, SCREEN_H),
            progress,
        );
    }
    write_ppm(path, &bgrx)
}

fn render_scene(path: &Path, ui: &Ui) -> io::Result<()> {
    let mut bgrx = vec![0u8; SCREEN_W * SCREEN_H * 4];
    {
        // SAFETY: `bgrx` is exactly stride * height bytes and BGRX32 is
        // four bytes per pixel.
        let mut surface =
            unsafe { Surface::new(&mut bgrx, SCREEN_W, SCREEN_H, STRIDE, PixelLayout::Bgrx32) };
        paint_scene(&mut surface, Rect::new(0, 0, SCREEN_W, SCREEN_H), ui);
    }
    write_ppm(path, &bgrx)
}

fn write_ppm(path: &Path, bgrx: &[u8]) -> io::Result<()> {
    if bgrx.len() != SCREEN_W * SCREEN_H * 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pixel buffer has an unexpected length",
        ));
    }

    let mut out = BufWriter::new(File::create(path)?);
    write!(out, "P6\n{SCREEN_W} {SCREEN_H}\n255\n")?;

    let mut rgb_row = Vec::with_capacity(SCREEN_W * 3);
    for row in bgrx.chunks_exact(STRIDE) {
        rgb_row.clear();
        for pixel in row.chunks_exact(4) {
            // BGRX32 bytes are blue, green, red, unused.
            rgb_row.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
        out.write_all(&rgb_row)?;
    }
    out.flush()
}
