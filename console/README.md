# rustos-console

A real visible text console and PS/2 keyboard for RustOS after
`ExitBootServices`: instead of a serial cable, the OS draws on the UEFI GOP
framebuffer and reads keys from the i8042 controller.

`no_std`, zero external dependencies, stable Rust 1.98.1, UEFI target
`x86_64-unknown-uefi`.

## What is in the box

- `src/gop.rs` - `EFI_GRAPHICS_OUTPUT_PROTOCOL` capture through Boot Services
  `LocateProtocol`: resolution, `PixelsPerScanLine`, `FrameBufferBase/Size`,
  pixel format. The firmware's current mode is used; `SetMode` is not called.
- `src/framebuffer.rs` - the framebuffer console: 8x16 glyphs, colours,
  full-screen scrolling and an underscore cursor, all drawn into a cached RAM
  backbuffer and presented to GOP memory as dirty rectangles. Implements
  `TextSink`.
- `src/surface.rs` - reusable 2D layer: `Surface` (a RAM pixel buffer with
  `fill_rect`, `draw_glyph`, `scroll_up`, `blit_to`), `Rect` and
  `DirtyRegion` (bounded, coalescing dirty-rectangle set). This is the part a
  future GUI reuses: draw into RAM, present only what changed.
- `src/text.rs` - display-independent console semantics: `\n`, `\r`,
  backspace, tab, wrapping, scrolling, UTF-8 `write_str` (non-ASCII renders as
  `?`), optional serial mirror callback.
- `src/font.rs` - self-contained 8x16 bitmap font for ASCII 0x20-0x7e
  (95 glyphs, Terminus-derived, OFL).
- `src/keyboard.rs` - i8042/PS/2 keyboard: controller configuration, scan code
  set 1 decoding, Shift/Caps/Ctrl, non-blocking `read_char`, blocking
  `read_line`.
- `src/boot.rs` - `ExitBootServices` with a fresh memory map, map-key retries
  and watchdog disable.
- `src/serial.rs` - COM1 mirror (115200 8N1), also usable after
  `ExitBootServices`.
- `src/power.rs` - ACPI S5 poweroff for QEMU q35 (`outw 0x604, 0x2000`) with a
  halt fallback.
- `selftest/` - UEFI application that exercises all of the above in QEMU.
- `run.sh` - host tests + UEFI check + the QEMU video/keyboard test.

## Kernel integration API

The intended sequence in a kernel stub is: capture GOP while Boot Services are
still alive, leave Boot Services, then use the framebuffer console and the
keyboard.

```rust
use rustos_console::boot;
use rustos_console::gop::GopInfo;
use rustos_console::keyboard::Keyboard;
use rustos_console::serial;
use rustos_console::FramebufferConsole;

// Before ExitBootServices (system_table from efi_main):
let gop = unsafe { GopInfo::capture(system_table.boot_services) }?;
// The console needs a RAM backbuffer, allocated while Boot Services exist:
let backbuffer = unsafe { boot::allocate_pool(system_table.boot_services, gop.stride_bytes() * gop.height as usize) }?;

// Point of no return:
let exit_info = unsafe { boot::exit_boot_services(image_handle, system_table.boot_services) }?;

// After ExitBootServices:
let backbuffer: &'static mut [u8] = unsafe {
    core::slice::from_raw_parts_mut(backbuffer, gop.stride_bytes() * gop.height as usize)
};
let mut console = FramebufferConsole::from_gop(gop, backbuffer)?;
console.set_mirror(Some(serial::console_mirror)); // optional COM1 mirror
console.write_str("RustOS kernel console\n");

let mut keyboard = Keyboard::init()?;
if let Some(ch) = keyboard.read_char() { // non-blocking, Option<u8>
    console.put_byte(ch);
}
```

### Key types

- `GopInfo` - `width`, `height`, `pitch` (pixels), `base: *mut u8`, `size`,
  `layout: PixelLayout`; `GopInfo::capture(boot_services)` and
  `GopInfo::capture_from_system_table(system_table)`.
- `Surface<'a>` - `Surface::new(&mut [u8], width, height, stride, layout)`,
  `put_pixel`, `read_word`/`write_word`, `fill`, `fill_rect`, `draw_glyph`,
  `scroll_up`, `blit_to(vram, vram_stride, rect)`.
- `Rect` / `DirtyRegion` - rectangles and a coalescing damage set
  (`add`, `take`, `rects`, `clear`).
- `FrameBuffer` - implements `TextSink`; `FrameBuffer::new(info, backbuffer)`,
  `present()` (the only VRAM write), `fill(color)`, `surface()`, `width()`,
  `height()`, `pitch()`, `stride_bytes()`, `layout()`, `base_address()`.
- `FramebufferConsole` (= `Console<FrameBuffer>`) -
  `FramebufferConsole::from_gop(info, backbuffer)`, `write_str(&str)`, `put_byte(u8)`,
  `put_char(char)`, `set_style(Style)`, `set_mirror(Option<fn(u8)>)`,
  `clear()`, `move_to(col, row)`, `cols()`, `rows()`, `cursor()`. It also
  implements `core::fmt::Write`, so `write!(console, "{}", value)` works.
- `Keyboard` - `Keyboard::init()`, `read_char() -> Option<u8>`,
  `read_line(&mut [u8]) -> usize`, `state() -> &KeyState`.
- `boot::exit_boot_services(image_handle, boot_services) -> Result<ExitInfo, Status>`,
  `boot::disable_watchdog(boot_services)`,
  `boot::allocate_pool(boot_services, size) -> Result<*mut u8, Status>`.
- `power::acpi_shutdown_q35() -> !`, `power::halt_forever() -> !`.

`Style` is a foreground/background pair of `Color` values
(`Style::new(fg, bg)`; `Style::DEFAULT` is light gray on dark blue).

## Build and test

Host logic tests and the UEFI target check:

```sh
cd outputs/rustos/console
cargo test                                  # 61 host tests
cargo check --target x86_64-unknown-uefi
```

The full hardware-in-the-loop test (builds the selftest, runs QEMU headless,
injects keys, captures the screen, checks everything):

```sh
./run.sh
```

It needs `qemu-system-x86_64`, OVMF at `/usr/share/ovmf/OVMF.fd` and Python 3
(standard library only).

## The QEMU selftest

`selftest/` is a UEFI application that:

1. initialises COM1 and disables the watchdog;
2. captures GOP and logs resolution, stride, layout, framebuffer address;
3. calls `ExitBootServices`;
4. draws a colourful screen: title, GOP facts, the full ASCII table, colour
   lines and a scroll test (it prints more lines than the screen has rows
   before redrawing the final screen);
5. initialises the PS/2 keyboard, echoes keys to the screen and COM1, and
   exits on Enter (or after 16 keys / a timeout);
6. powers off with ACPI S5.

`selftest/drive_qemu.py` runs it with both the serial port and the QEMU
monitor on unix sockets (`-display none`), waits for `READY-FOR-KEYS`,
injects keys with the monitor, takes `screendump`s and verifies the results.
The exact command it runs is:

```sh
qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:selftest/esp,if=ide,index=0 \
  -net none -display none \
  -serial unix:/tmp/rustos-console-serial.sock,server,nowait \
  -monitor unix:/tmp/rustos-console-monitor.sock,server,nowait \
  -no-reboot
```

Monitor commands used: `sendkey h`, `sendkey i`, `sendkey shift-1`,
`screendump <path>.ppm`, `sendkey ret`.

### Observed result (QEMU 10.2.1, OVMF, q35)

Serial (see `selftest/artifacts/serial.log`):

```
[gop] 1280x800 pitch=1280 layout=BGRX32 base=0x80000000 size=4096000 bytes stride=5120
[con] RAM backbuffer: 4096000 bytes at 0x... (drawing stays in RAM, dirty rects go to VRAM)
[boot] ExitBootServices OK: map 5568 bytes, descriptor 48 bytes, version 1
[con] screen drawn: 160x50 characters, cursor at (0, 18)
[kbd] i8042 initialized, polling (translation on, IRQ1 masked)
READY-FOR-KEYS
h[kbd] 'h' (0x68)
i[kbd] 'i' (0x69)
![kbd] '!' (0x21)
[kbd] Enter (0x0a)
KBD-DONE keys=4
```

Screenshots (`selftest/artifacts/screen-before.ppm`, `screen-after.ppm`,
1280x800 P6): 14 unique colours, ~1,023,790 non-black pixels, the dark blue
console background covers ~1,013,000 pixels, and the two captures differ in
73 pixels (the echoed glyphs and the cursor). QEMU exits with status 0 after
the ACPI S5 poweroff.

## Verified vs not verified

Verified in this environment:

- QEMU/OVMF default GOP mode 1280x800 BGRX32, text drawing, colours,
  scrolling, cursor.
- Backbuffer/dirty-rect presentation: unit tests prove VRAM stays untouched
  until `present()`, that only the damaged rectangle is copied, and that the
  `Surface` + `DirtyRegion` path works for arbitrary GUI-style rectangles, not
  just text cells.
- PS/2 key injection (`h`, `i`, Shift+1, Enter) decoded and echoed after
  `ExitBootServices`.
- ACPI S5 poweroff on q35 (QEMU exits 0).
- Host unit tests for text semantics, UTF-8 handling, font data, pixel
  layouts, scan code decoding and cursor save/restore.

Not verified:

- Real hardware, USB-only keyboards, 24-bit GOP modes, `PixelBitMask` modes
  other than via unit tests, and ACPI shutdown on non-q35 machines.
- IRQ-driven keyboard input (the driver polls with IRQ1 masked).

A USB-only machine may not have a PS/2 keyboard at all; in that case
`EFI_SIMPLE_TEXT_INPUT_PROTOCOL` must be used before `ExitBootServices` (the
UEFI firmware still owns the USB stack then). QEMU and many PCs with legacy
emulation do provide the i8042 path.
