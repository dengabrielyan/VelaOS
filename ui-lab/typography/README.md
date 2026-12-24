# RustOS Typography Lab — IBM Plex atlases + `rustos-type`

An end-to-end bitmap typography pipeline for the RustOS GUI at 1024×768:
IBM Plex Sans at 12 / 14 / 16 / 20 px (Regular + SemiBold) and IBM Plex Mono
at 12 / 13 px (Regular + SemiBold), baked to anti-aliased 8-bit alpha atlases
and compact 4-bit Rust tables with an integer-only `no_std` blitter.

![1024×768 preview rendered with the Rust blitter](preview.png)

## Files

| Path | Purpose |
| --- | --- |
| `gen_fonts.py` | Deterministic generator (stdlib + Pillow only). Bakes `atlases/*.png`, `atlases/manifest.json` and `rustos-type/src/font_data.rs`. |
| `atlases/*.png` | 12 shelf-packed 8-bit grayscale alpha atlases (256 px wide, 1 px gaps). Inspection/editing source masks. |
| `atlases/manifest.json` | Per-face metrics, per-glyph offsets/advances, atlas rectangles, sources and byte totals. |
| `rustos-type/` | Standalone `#![no_std]` crate (zero dependencies): `src/lib.rs` blitter + generated `src/font_data.rs`, 18 host tests, preview example. |
| `preview.png` | 1024×768 contact sheet drawn entirely through the Rust blitter from the embedded 4-bit tables. |
| `rustos-type/examples/preview.rs` | Draws the preview into a raw RGBA8888 buffer using `draw_text` / `measure_text` / `RgbaCanvas`. |
| `png_from_raw.py` | Converts that raw buffer to `preview.png` (Pillow only). |
| `make_preview.sh` | Re-runs generator, builds the example, converts and checks with `magick`. |
| `LICENSE-IBM-PLEX.txt` | Short SIL OFL 1.1 note for IBM Plex (reserved name "Plex"). |

## Regenerate and test

Requirements: Python 3 + Pillow (built with 13.0.0 / FreeType 2.14.3), the IBM
Plex TTFs under `/usr/share/fonts/truetype/ibm-plex/` (override with
`--font-dir`), a Rust toolchain, and optionally ImageMagick.

```sh
cd outputs/rustos/ui-lab/typography
python3 gen_fonts.py                       # atlases + manifest + Rust tables
(cd rustos-type && cargo test)             # 18 host tests
./make_preview.sh                          # rebuild everything + preview.png
```

The generator is deterministic (same inputs → byte-identical outputs) and
fails loudly if a requested font glyph is missing (it compares each mask
against FreeType's `.notdef`).

## Coverage

* **Every face:** printable ASCII `0x20..=0x7E` (95 glyphs) plus 13 UI symbols:
  `· ° × – — • … ← ↑ → ↓ ✓ ❯` (all present in IBM Plex except `❯`, which is
  synthesized).
* **Mono faces add 22 box-drawing glyphs:** single `─ │ ┌ ┐ └ ┘ ├ ┤ ┬ ┴ ┼` and
  double `═ ║ ╔ ╗ ╚ ╝ ╠ ╣ ╦ ╩ ╬`.
* Glyph counts: **108** per Sans face (95 + 13), **130** per Mono face
  (95 + 13 + 22); **1,384** glyphs over 12 faces.

`❯` is drawn by supersampling an 8× chevron polygon and aligned to cap height
(IBM Plex has no U+276F). Box-drawing is synthesized as 1 px crisp lines on
Mono cells of `advance × line_height`: IBM Plex Mono does contain box glyphs,
but they assume its fractional advance (7.2 / 7.8 px) and do not tile cleanly
at integer cell sizes (visible 1 px gaps and misaligned corners). The
synthesized set tiles pixel-perfectly at 7×17 and 8×18 cells.

## Faces and sizes

Units are bytes; “8-bit” is the cropped mask size before 4-bit packing.

| Face (`Face.name`) | Rust static | px | asc | desc | line | glyphs | 4-bit bitmap | 8-bit bitmap | atlas |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| IBM Plex Sans Regular 12 | `SANS_12` | 12 | 13 | 4 | 17 | 108 | 2,561 | 4,699 | 256×37 |
| IBM Plex Sans Regular 14 | `SANS_14` | 14 | 15 | 4 | 19 | 108 | 3,456 | 6,486 | 256×54 |
| IBM Plex Sans Regular 16 | `SANS_16` | 16 | 17 | 5 | 22 | 108 | 4,332 | 8,074 | 256×62 |
| IBM Plex Sans Regular 20 | `SANS_20` | 20 | 21 | 6 | 27 | 108 | 6,523 | 12,507 | 256×91 |
| IBM Plex Sans SemiBold 12 | `SANS_SEMIBOLD_12` | 12 | 13 | 4 | 17 | 108 | 2,804 | 5,130 | 256×47 |
| IBM Plex Sans SemiBold 14 | `SANS_SEMIBOLD_14` | 14 | 15 | 4 | 19 | 108 | 3,643 | 6,869 | 256×56 |
| IBM Plex Sans SemiBold 16 | `SANS_SEMIBOLD_16` | 16 | 17 | 5 | 22 | 108 | 4,599 | 8,651 | 256×62 |
| IBM Plex Sans SemiBold 20 | `SANS_SEMIBOLD_20` | 20 | 21 | 6 | 27 | 108 | 7,098 | 13,588 | 256×95 |
| IBM Plex Mono Regular 12 | `MONO_12` | 12 | 13 | 4 | 17 | 130 | 4,158 | 7,441 | 256×61 |
| IBM Plex Mono Regular 13 | `MONO_13` | 13 | 14 | 4 | 18 | 130 | 4,600 | 8,886 | 256×60 |
| IBM Plex Mono SemiBold 12 | `MONO_SEMIBOLD_12` | 12 | 13 | 4 | 17 | 130 | 4,354 | 7,703 | 256×55 |
| IBM Plex Mono SemiBold 13 | `MONO_SEMIBOLD_13` | 13 | 14 | 4 | 18 | 130 | 4,775 | 9,262 | 256×79 |

Mono advances are uniform: **7 px** at 12 px (cells 7×17) and **8 px** at
13 px (cells 8×18). Sans advances are per-glyph integers rounded from
FreeType.

## Memory footprint

| Table | Bytes | Notes |
| --- | ---: | --- |
| Alpha bitmaps | **52,903** | 4-bit packed, rows byte-aligned, high nibble first (was 99,296 B at 8-bit) |
| Glyph descriptors | 11,072 | 1,384 × 8 B `Glyph` (`x_off`, `y_off`, `w`, `h`, `advance`, `u16` offset) |
| Extra code-point maps | 976 | 244 × `u32` (13 extras on 8 Sans faces, 35 on 4 Mono faces) |
| Face statics + `FACES` refs | 960 | 12 × 72 B `Face` + 12 × 8 B refs (x86-64) |
| **Embedded read-only total** | **65,911 B (64.4 KiB)** | **112,304 B (109.7 KiB)** if bitmaps stayed 8-bit |

`font_data.rs` source is 357,417 B; the 12 PNG atlases total 59,351 B;
`manifest.json` is 356,540 B. Runtime puts the tables in read-only data; no
allocation or decompression is needed.

4-bit quantization is nearest: `nibble = (a8 * 15 + 127) / 255`, expanded as
`nibble * 17` (maximum alpha error 8/255). The 8-bit masks are preserved in
`atlases/*.png` (8-bit grayscale) for inspection or re-packing.

## Crate API (`rustos_type`)

```rust
pub struct Rgb { pub r: u8, pub g: u8, pub b: u8 }     // const new/from_hex/to_u32
pub struct Glyph { x_off: i8, y_off: i8, width: u8, height: u8,
                   advance: u8, offset: u16 }          // 8 bytes
pub struct Face  { name: &'static str, px: u8, ascent: u8, descent: u8,
                   line_height: u8, glyphs: &'static [Glyph],
                   extras: &'static [u32], data: &'static [u8] }

pub trait Canvas {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8);
}
```

* `measure_text(face, text) -> i32` — sum of integer advances (control chars
  contribute 0; unsupported printable chars use the `?` advance).
* `draw_text(canvas, face, x, y, text, color, alpha) -> i32` — draws one line
  with `y` = top of the line box; returns the end pen x. `alpha` scales glyph
  coverage (0 skips pixel work, 255 is opaque). `color` is the tint.
* `draw_char(canvas, face, ch, x, y, color, alpha) -> i32` — one glyph, returns
  its advance. `blit_glyph`, `glyph_coverage`, `blend_over(dst, src, alpha)`
  and `scale_alpha(coverage, alpha)` are public for custom blitters.
* `RgbaCanvas` implements `Canvas` over an `&mut [u8]` RGBA8888 buffer
  (stride-aware), with `fill`, `fill_rect`, `blend_rect`, `get_pixel`; used by
  tests and the preview.
* Lookup: `face.glyph_index(ch)` and `face.glyph(ch)`; `Face::extras` is sorted
  for binary search. `ASCII_FIRST/LAST/COUNT`, `FALLBACK_GLYPH` and `FACES`
  are exported.

All blending is integer: `out = (dst * (255 - a) + src * a + 127) / 255` per
channel; glyph coverage is `glyph_alpha * text_alpha / 255` with the same
rounding. There are **no floating-point types, literals or operations** in
the crate (verified by grep and by disassembling the `x86_64-unknown-uefi`
release object: zero XMM/YMM/ZMM references).

## Replacing the 8×16 bitmap font in `outputs/rustos/gui/src/paint.rs`

> Status note: while this lab was being built, the GUI branch adopted a
> byte-identical copy of this crate at `outputs/rustos/type` and
> `outputs/rustos/gui/Cargo.toml` now depends on `rustos-type = { path =
> "../type" }`. The steps below are what that integration does (and what a
> fresh 8×16 `paint.rs` needs); this lab does not edit the GUI itself.

### 1. Add the crate

Either copy `rustos-type/src/lib.rs` and `font_data.rs` to
`outputs/rustos/type/src/` or depend on this lab copy:

```toml
# outputs/rustos/gui/Cargo.toml
[dependencies]
rustos-console = { path = "../console" }
rustos-type = { path = "../ui-lab/typography/rustos-type" } # or "../type"
```

Remove `use rustos_console::font::{glyph, FONT_HEIGHT, FONT_WIDTH};` from
`paint.rs` (other console/firmware users of the old 8×16 font can stay).

### 2. Make `Painter` a `Canvas`

`Painter` already has `surface`, `clip` and `pixel_alpha` (clip-aware opaque
or alpha pixel write); the adapter is just:

```rust
use rustos_type::{draw_text, measure_text, Face, Rgb};

impl rustos_type::Canvas for Painter<'_, '_> {
    fn width(&self) -> i32 { self.surface.width() as i32 }
    fn height(&self) -> i32 { self.surface.height() as i32 }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Rgb, alpha: u8) {
        if x >= 0 && y >= 0 {
            self.pixel_alpha(
                x as usize, y as usize,
                Color::new(color.r, color.g, color.b), alpha,
            );
        }
    }
}
```

If working from the older `paint.rs` that only had `pixel()` and
`surface.put_pixel()`: add a small `pixel_alpha` that checks `clip`, reads
the destination pixel (`surface.read_word` decoded per `PixelLayout` —
`Bgrx32`/`Bgr24`: `(word>>16, word>>8, word)`; `Rgbx32`/`Rgb24`:
`(word, word>>8, word>>16)`), calls `rustos_type::blend_over`, then writes
the result with `surface.put_pixel`. If the surface provides
`blend_pixel`/`blend_rect` (as the current console does), delegate to it.

### 3. Replace the text helpers

```rust
const SANS_12: &Face = &rustos_type::SANS_12;
const SANS_14: &Face = &rustos_type::SANS_14;
const SANS_SEMIBOLD_12: &Face = &rustos_type::SANS_SEMIBOLD_12;
const SANS_SEMIBOLD_16: &Face = &rustos_type::SANS_SEMIBOLD_16;
const SANS_SEMIBOLD_20: &Face = &rustos_type::SANS_SEMIBOLD_20;
const MONO_12: &Face = &rustos_type::MONO_12;   // 7×17 cells
const MONO_13: &Face = &rustos_type::MONO_13;   // 8×18 cells

pub fn text(&mut self, face: &Face, x: i32, y: i32, text: &str,
            color: Color, alpha: u8) -> i32 {
    draw_text(self, face, x, y, text, Rgb::new(color.r, color.g, color.b), alpha)
}

pub fn text_width(face: &Face, text: &str) -> i32 { measure_text(face, text) }

pub fn text_centered(&mut self, face: &Face, cx: i32, y: i32, text: &str,
                     color: Color, alpha: u8) {
    let x = cx - measure_text(face, text) / 2;
    self.text(face, x, y, text, color, alpha);
}
```

Keep thin compatibility wrappers if call sites still pass an opaque
background:

```rust
pub fn text_bg(&mut self, face: &Face, x: usize, y: usize, s: &str,
               fg: Color, bg: Color) -> usize {
    let w = measure_text(face, s).max(0) as usize;
    self.fill_rect(Rect::new(x, y, w, face.line_height as usize), bg);
    draw_text(self, face, x as i32, y as i32, s,
              Rgb::new(fg.r, fg.g, fg.b), 255) as usize
}
```

Old-to-new mapping:

| Old 8×16 API | Replacement |
| --- | --- |
| `FONT_WIDTH = 8`, `FONT_HEIGHT = 16` | `glyph.advance`, `face.line_height` (17–27 px) |
| `glyph(x, y, ch: u8, fg, bg)` / `glyph_fg` | `fill_rect` if opaque + `draw_char(self, face, ch as char, x, y, rgb(fg), 255)` |
| `text(x, y, s, fg, bg)` / `text_fg` | `fill_rect` + `draw_text(self, face, x, y, s, rgb(fg), 255)` |
| `text_scaled(x, y, s, scale, fg)` | no integer scaling: use `SANS_SEMIBOLD_20` (`SANS_20` for body display) |
| `text_width(text, scale)` | `measure_text(face, text)` |
| `text_centered(w, y, s, scale, fg)` | center with `measure_text(face, s) / 2` |

### 4. Pick faces for the UI roles

* **Titles / headings / branding:** `SANS_SEMIBOLD_20` (line 27) for splash
  or hero titles, `SANS_SEMIBOLD_16` (22) for large headings, and
  `SANS_SEMIBOLD_12` or `SANS_SEMIBOLD_14` (17 / 19) for 24–28 px window
  title bars and taskbar buttons. This replaces `text_scaled(..., 2, ...)`.
* **Body text:** `SANS_14` (line 19) for dialogs, settings and labels;
  `SANS_16` (22) for roomier body copy; `SANS_12` (17) for captions, status
  lines, menus and the panel clock. File-manager rows (`ROW_H = 18`) fit
  `SANS_12`; using `SANS_14` needs a row height of at least 19.
* **Terminal:** `MONO_13` (8 px advance, line 18) is the most readable; use
  `MONO_12` (7 px advance, line 17) for dense 1024×768 terminals or to stay
  close to the old 8×16 row count. `MONO_SEMIBOLD_12/13` is for the prompt,
  headings and emphasis. Replace row math such as
  `(client.h - 8) / FONT_HEIGHT` with `(client.h - 8) / face.line_height as usize`,
  advance the pen by the measured width/advance, and use the cell width
  (`measure_text(face, "M")` on Mono) for the block cursor. Box-drawing
  glyphs (`╔═╗ ║ ╚╝ ┌─┐`) can be mixed into any Mono string and tile exactly
  when lines advance by `line_height` and glyphs by `advance`.
* **Symbols:** strings may contain `→ ← ↑ ↓ ❯ ✓ · × … — – °` directly;
  `text.chars()` handles UTF-8, unlike the old byte-per-glyph loop. Unknown
  characters render as `?` (never a tofu box). Windows still pass `&str`.

Terminal cursor and prompt segments can use the return value of `draw_text`
(the end pen x) so chained colored segments line up without manual padding.

## Verification

* `python3 gen_fonts.py` — 12 faces, 1,384 glyphs, 52,903 B 4-bit bitmaps,
  65,911 B embedded tables; re-running produces identical SHA-256 hashes.
* `cd rustos-type && cargo test` — **18 passed, 0 failed** (plus doc-test
  ignored). Tests cover golden measurements, ASCII/extra lookup, monospace
  uniformity, table bounds, nibble expansion, exact integer blend values,
  glyph-vs-coverage pixel comparison, alpha scaling, tinting, box-drawing
  tiling and tee/cross geometry, clipping against a reference canvas, stride
  handling, fallback/control characters, synthesized symbols and reported
  memory sizes.
* `cargo build --lib --release --target x86_64-unknown-uefi` — succeeds
  (`#![no_std]`, no dependencies); disassembly of the release object contains
  no XMM/YMM/ZMM register references.
* `./make_preview.sh` — renders through `examples/preview.rs` (4-bit tables,
  real `draw_text`/`blend_over`, no PIL text rendering), converts to PNG, and
  runs `magick identify`: `preview.png 1024×768`, 8-bit sRGB TrueColor,
  96,110 B. All 12 atlas PNGs are 256-px-wide 8-bit Grayscale.

## Limitations

* **No kerning or ligatures**, and proportional advances are rounded per
  glyph to integers; a proportional word can differ from a motion-engine
  layout by a few pixels (e.g. `SANS_16 "RustOS Desktop"` measures 117 px
  here). `measure_text` is always consistent with `draw_text`.
* **Single line only:** `draw_text` skips control characters (including
  `\n`, `\t`); callers handle line breaks, wrapping, tabs and scrolling.
  Unsupported printable characters render as `?`; there is no ellipsis
  fallback or combining-mark/RTL support.
* **Coverage is Latin UI only:** printable ASCII plus the 13 listed symbols;
  Mono adds 22 single/double box-drawing glyphs. No italic, no Bold
  (SemiBold is used), no light/thin weights, no block/shade elements,
  rounded corners (`╭╮╰╯`) or braille, no CJK, no emoji.
* **Synthesized glyphs:** `❯` is a supersampled chevron (not IBM Plex);
  Mono box-drawing is pixel-exact synthesized line art (not IBM Plex
  outlines) so it tiles at integer cells. `✓` is IBM Plex's own glyph and
  looks small/V-like at 12–13 px.
* **4-bit alpha** introduces at most 8/255 coverage error; 8-bit originals
  remain in `atlases/`. Blending is done in sRGB channel space, not linear
  light, and rounds with `+127` (≤1 LSB error).
* **Mono 12 px** packs IBM Plex Mono's 7.2 px advance into 7 px cells, so a
  few glyphs whose ink is 8 px wide (`#`, `%`, `&`, `A`, `—`, `✓`, etc.) can
  overhang 1 px into the next cell; nothing is clipped, but tight strings may
  look dense. Mono 13 px (8 px cells) has no overhang.
* **Sizes are fixed pixel em sizes** hinted by FreeType at 96 DPI; there is
  no dynamic scaling/DPI support (pick 20 px for large titles instead of
  scaling 12/14/16). `Face`/`Glyph` byte counts in this README assume a
  64-bit target (x86-64/UEFI), where the 18 host tests assert them.
* **Not modified here:** `outputs/rustos/gui` and existing crates were left
  untouched per ownership; the live GUI's typography integration lives in
  `outputs/rustos/gui/src/paint.rs` and `outputs/rustos/type`. The generator
  needs the system IBM Plex TTFs and Pillow; the preview conversion needs
  Pillow.
