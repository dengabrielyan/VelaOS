# rustos-ui-preview

Host-side screenshot renderer for the real RustOS Lumen desktop. It links the
normal host build of `rustos-gui` (`../../gui`) and `rustos-console`
(`../../console`), creates a 1024x768 BGRX32 RAM `Surface`, populates `Ui`
with realistic terminal and File Manager state, and calls the same
`paint_scene` / `paint_splash` entry points used by the guest compositor.

No QEMU boot or UEFI build is needed.

## Run

```sh
cd outputs/rustos/ui-lab/preview
cargo run --release

for f in desktop menu terminal splash; do
  magick "$f.ppm" "$f.png"
done
```

`cargo run --release` writes four binary P6 PPMs into the crate directory by
default. To choose another already-writable location:

```sh
cargo run --release -- /path/to/output-dir
```

PNG conversion uses ImageMagick 7 (`magick`); on ImageMagick 6, replace it
with `convert`.

## Rendered states

All desktop states use 1024x768, a fixed `WallTime` of 14:32:08,
`ticks = 42000`, `uptime_ms = 420000`, and a File Manager listing at
`/EFI/RustOS`:

| File | State |
| --- | --- |
| `desktop.ppm` | Start menu closed, the three default windows open. Files is at top-left, Terminal at top-right (resized to 460x284 so all 12 transcript rows and the live prompt are visible), and About below them. Terminal is focused. |
| `menu.ppm` | Start menu open. Terminal is closed, About is moved to the top-right, and Files is raised/focused so both Files and About stay completely visible around the centered menu. |
| `terminal.ppm` | Terminal focused, menu closed, with the full kernel-v3 / PE demo scrollback and a live prompt. |
| `splash.ppm` | `paint_splash` at progress 500 (50%). |

The terminal transcript is flushed to a clean 12-line demo history using
public `ui.terminal.push(...)` calls. The File Manager uses
`clear()`, `set_cwd("/EFI/RustOS")`, and `push(...)` for `TESTDATA`,
`HELLO.TXT` (38 B), `README.TXT` (38 B), `demo.exe` (2560 B), and
`kernel.efi` (167936 B).

## Observations while rendering

These are issues in the current `rustos-gui` code observed in the generated
images; the preview crate does not modify `gui`:

1. **File Manager toolbar is partly overwritten.** In `paint_files`,
   `layout::file_list_rect(client)` starts at `client.y` and has the full
   client height. It is filled with `WINDOW_CLIENT` after the toolbar is
   painted, so the file-list column erases the toolbar to the right of the
   132-px sidebar. At 1024x768 this cuts the `/EFI/RustOS` breadcrumb after
   `EFI > R` and completely hides the toolbar search pill in `desktop`,
   `menu`, and `terminal`.
2. **Version labels disagree.** The panel left label and Start menu footer
   say `RustOS 0.4`, while `theme::VERSION` is `0.3.0`, so About says
   `version 0.3.0 · kernel-v3`, the splash says
   `v0.3.0 · kernel-v3 UEFI application`, and the taskbar right label says
   `RustOS 0.3.0`.
3. **Terminal reset API gap (workaround in this preview).** `Terminal::new()`
   inserts two starter banner lines and exposes no `clear()` method, so the
   preview fills the 32-line ring with empty rows before pushing the requested
   transcript. A public clear/load-lines helper would avoid that workaround.
