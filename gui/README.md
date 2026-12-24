# rustos-gui

RustOS uses this `no_std` library for the desktop in `kernel-v3` and the
standalone UEFI selftest. Both use the same compositor, input decoders,
window manager, and widget state. The console, font, document, clipboard, viewer,
home filesystem and system monitor crates are local dependencies.

## Run the desktop

From this directory, launch the integrated OS in QEMU with

```sh
../kernel-v3/run-gui.sh
../kernel-v3/run-gui.sh --test
```

The integrated desktop starts with all windows closed. The terminal is
connected to the RustOS shell, the File Manager reads the mounted FAT32
volume, and `run demo.exe` executes the PE program in ring 3.

| Action | Controls |
| --- | --- |
| Open Start | Click Start or Search, press the Windows key or Ctrl+Esc, or type on an empty desktop |
| Find an app or file | Type in Start. Arrow keys select matching apps and up to three entries in the current folder. Enter opens the selection and Esc closes the menu. |
| Switch windows | Click a task button or use Tab and Shift+Tab. Task buttons stay in opening order. |
| Minimize | Press Ctrl+M, click the dash in the title bar or click the active task. Click the task again to restore the window. |
| Close a window | Press Ctrl+W or click the cross in the title bar. |
| Move or resize | Drag the title or bottom-right corner. The square button toggles maximize and restore. |
| Browse files | Double-click a row or select with the arrow keys and press Enter. Home, Up and the four sidebar shortcuts navigate folders. |
| Filter files | Type or press Ctrl+F. Esc clears the filter. Backspace edits a search or goes to the parent folder outside search. |
| Edit a command | Left, Right, Home, End, Backspace and Delete edit the line. Up and Down recall history. Enter submits. |
| Read earlier output | Scroll the wheel over the terminal or press Page Up and Page Down with the terminal focused. Typing or receiving output returns to the prompt. |
| Shut down | Ctrl+Q or Shut down in Start |

| Manage the desktop | Right-click empty space for New folder or New text file. Right-click an object to open, rename, delete, cut or copy it. |
| Edit text | Click to move the caret. Shift+arrows select, Ctrl+A selects all, Ctrl+Z/Y undo and redo. Ctrl+C/X/V share the text and file clipboard. Ctrl+S requests immediate persistence. |
| Task Manager | Ctrl+Shift+Esc, Tasks, the clock, or the Start footer. Enter switches to the selected application, Delete closes its window. |

The integrated desktop uses a virtio tablet when present, PS/2 otherwise,
and a US keyboard layout. Only the FAT32 listing shares the shell working
directory. See [persistent storage](../vm/README.md) for the Desktop tree.
The standalone selftest uses in-memory state.

## Verify the standalone UI

```sh
cargo test
cargo check --target x86_64-unknown-uefi
./run.sh --test
./run.sh
```

The launcher runs the host tests, checks the UEFI target, builds the
standalone application and starts QEMU. It needs `qemu-system-x86_64`,
OVMF at `/usr/share/ovmf/OVMF.fd` and Python 3. Interactive mode uses GTK.
The standalone application starts with three windows open, uses a fixed
file listing and implements a few test commands. Its `demo.exe` command
prints simulated output. File open and navigation requests are logged.

The headless test uses the QEMU monitor to drag Files over Terminal,
open Start, raise Terminal and type `help` and `demo.exe`. It verifies
serial markers, checks the captured pixels and requires ACPI shutdown
with status 0. The run recreates `selftest/esp/` and `artifacts/`.
Screenshots are P6 PPM files named `splash.ppm`, `desktop.ppm`,
`window-dragged.ppm`, `menu-open.ppm` and `terminal.ppm`. The guest
transcript is in `artifacts/serial.log`.

## Rendering

- `src/layout.rs` defines the work area, 48-pixel taskbar, menu and file
  controls. Painting and pointer hit tests share the same rectangles.
- `src/wm.rs` tracks window geometry, stacking, focus and dragging.
  `src/ui.rs` routes input and records changed rectangles, including
  hovered controls and the old and new shadow bounds. Pointer movement
  and dragging are compared with the last displayed positions so bursts
  of input skip intermediate repaints.
- `src/paint.rs` paints into a RAM backbuffer. Each damaged rectangle is
  reconstructed from the wallpaper, windows in stacking order, taskbar,
  menu and pointer. The host tests compare partial updates against a full
  redraw. Only the completed rectangles are copied to GOP VRAM.
- The terminal stores 96 logical lines in a circular buffer. Text wraps to
  the current width. A logical line and character anchor tracks the reading
  position across resizes. The thumb at the right and row counter refer
  to visual rows after wrapping. The input scrolls horizontally to keep
  the caret visible. Compact file lists hide the
  type column and preserve short extensions when clipping long names.
- `src/input.rs` decodes three- and four-byte mouse packets and scan-code
  set 1 keyboard events. The selftest polls the i8042 and calibrates its
  TSC with the PIT. The integrated kernel uses IRQ12 for the mouse and PIT
  ticks for uptime. Both read wall time from the CMOS clock.

## Tide artwork

See [the design brief](CONCEPT.ru.md). The image in `art/tide.png` is the
original. The compositor samples its 1600×900 RGB version with fixed-point
bilinear filtering, respecting dirty rectangles. To rebuild the RGB asset
run `magick art/tide.png -resize 1600x900! -depth 8 rgb:art/tide.rgb`.
The older landscape assets are retained for reference.
