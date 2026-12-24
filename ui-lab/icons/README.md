# RustOS UI Lab — Interface Icons

![RustOS icon set contact sheet](png/contact-sheet.png)

A cohesive 29-glyph icon system for the RustOS desktop (1024×768 framebuffer): clean 24 px SVG masters, tint-ready 8-bit alpha masks, native 16/20/24 px PNG references, a labeled high-resolution contact sheet, and a self-contained `no_std` Rust module with zero dependencies.

**Total glyph data: 16,704 bytes** — 29 glyphs × 24 × 24 pixels × 1 byte of alpha coverage (16.30 KiB). No RGB data is stored; every glyph is tinted by the caller. The Rust module's `GLYPHS` table and `masks/*.alpha` hold the same 16,704 bytes.

---

## Design language

- **Grid** — every SVG uses `viewBox="0 0 24 24"`, a top-left origin, and coordinates rounded to 0.01 px. The outermost 1 px ring is always transparent, so icons stay clear of pixel and clip edges.
- **Stroke** — rounded caps and rounded joins throughout; stroke width sits in the 1.75–2 px band. Simple symbols use 2 px, mid-weight containers use 1.9 px, and dense glyphs (gear, CPU pins, documents, trash, page folds) use 1.75–1.85 px to keep counters open at 16 px.
- **Ink** — one tintable colour per glyph via `currentColor` in SVG and 8-bit coverage in the masks. `#F4EFE6` (warm ivory) is used as the reference tint on the `#090E16` specimen background. In RustOS, pass `theme::TEXT`, `theme::MENU_ICON`, `theme::FM_DIR`, `theme::ACCENT`, etc.
- **Optical checks** — native 16 / 20 / 24 px rasters are rendered directly from the SVG masters (Chrome/Skia, 1× DPR) and inspected without smoothing in `png/optical-sizes.png`. The `launcher` glyph uses one solid tile as a small recurring brand signature; `desktop` is a workspace overview (top bar + sidebar + content card), distinct from the `display` monitor and the `app-window` chrome.
- **Tinting** — icons are monochrome by design. The contact sheet's per-group accent colours only tint the card glow, index and hairline; the glyph itself is always one ink.

---

## Files

```text
icons/
├── README.md
├── svg/                         29 clean SVG sources (24×24, currentColor)
├── png/
│   ├── contact-sheet.png        2400×1800 labeled specimen sheet (all 29 + spec card)
│   ├── optical-sizes.png        2400×1652 QA sheet: 16/20/24 px rasters at 4× nearest
│   ├── 16/                      29 × 16×16 RGBA PNGs, #F4EFE6 on transparent
│   ├── 20/                      29 × 20×20 RGBA PNGs, #F4EFE6 on transparent
│   ├── 24/                      29 × 24×24 RGBA PNGs, #F4EFE6 on transparent
│   └── hi-res/                  29 × 256×256 RGBA PNGs, #F4EFE6 on transparent
├── masks/
│   ├── manifest.json            indices, aliases, checksums, ink coverage, bboxes
│   └── *.alpha                  29 raw 576-byte 8-bit masks, row-major
├── rust/
│   ├── Cargo.toml               standalone host-buildable no_std crate
│   ├── icons.rs                 reusable module — copy this one file into the GUI
│   ├── src/lib.rs               #![no_std] wrapper around icons.rs
│   └── tests/api.rs             public-API integration tests
└── tools/
    └── build_icons.py           reproducible generator for every asset above
```

`png/16`, `png/20`, `png/24` and `png/hi-res` are tinted previews for reference; only `svg/`, `masks/` and `rust/icons.rs` are needed for integration. Regenerate everything with `python3 tools/build_icons.py` (requires Python 3, Pillow and Chrome/Chromium; see [Reproducing](#reproducing)).

---

## Glyph list (29)

Names match `svg/<name>.svg`, `masks/<name>.alpha` and `Icon::name()`. Slash alternatives from the brief are accepted by `Icon::from_name` via the aliases column.

| # | Glyph | Aliases in Rust API | Group | Stroke | Notes |
|---:|---|---|---|---:|---|
| 01 | `launcher` | `grid`, `apps` | core | 1.9 | 2×2 rounded tiles; top-right tile solid. Slash name: launcher/grid. |
| 02 | `files` | `folder`, `file-manager` | files | 1.85 | Rounded folder with a deep tab. Slash name: files/folder. |
| 03 | `terminal` | — | core | 2.0 | `>` prompt chevron plus cursor bar. |
| 04 | `settings` | `gear`, `preferences` | devices | 1.75 | Eight-tooth gear with softened roots and round bore. Slash name: settings/gear. |
| 05 | `about` | `info`, `information` | devices | 1.9 | Information ring with dot and stem. Slash name: about/info. |
| 06 | `search` | — | core | 2.0 | Magnifier circle, 45° handle. |
| 07 | `power` | — | core | 2.0 | Open power ring with a clear top gap and stem. |
| 08 | `volume` | — | core | 1.9 | Speaker cone plus two rounded sound waves. |
| 09 | `display` | `screen`, `monitor` | devices | 1.9 | Clean monitor panel on stem and foot. Slash name: display/screen. |
| 10 | `chevron-right` | — | nav | 2.0 | Right chevron, optically centered. |
| 11 | `chevron-down` | — | nav | 2.0 | Transpose of `chevron-right`. |
| 12 | `close` | `x` | nav | 2.0 | 45° cross, 13.5 px outer span. |
| 13 | `minimize` | — | nav | 2.0 | Single centered rule. |
| 14 | `maximize` | `maximise` | nav | 2.0 | Rounded square window outline. |
| 15 | `restore` | — | nav | 1.9 | Rear outline tucked behind a front rounded window. |
| 16 | `home` | — | files | 1.9 | Pitched roof, rounded body, arched doorway. |
| 17 | `documents` | — | files | 1.8 | Stacked pages with two text rules on the front sheet. |
| 18 | `downloads` | — | files | 2.0 | Down arrow entering a rounded inbox tray (tray 1.9). |
| 19 | `trash` | `delete`, `bin` | files | 1.9 | Tapered bin, separate lid and two ribs. |
| 20 | `file-text` | `file`, `document` | files | 1.85 | Folded-corner page with two text rules. |
| 21 | `cpu` | `chip`, `processor` | devices | 1.75 | Square package with twelve pins and a centered core (outer 1.8). Slash name: cpu/chip. |
| 22 | `mouse` | `pointer` | devices | 1.9 | Capsule body with one scroll-wheel rule. |
| 23 | `check` | `ok`, `tick` | nav | 2.0 | Long rising check mark. |
| 24 | `warning` | `alert`, `caution` | nav | 1.9 | Soft-cornered triangle, stem and dot. |
| 25 | `arrow-back` | `arrow-left`, `back` | nav | 2.0 | Left arrow. |
| 26 | `arrow-forward` | `arrow-right`, `forward` | nav | 2.0 | Right arrow; mirror of `arrow-back`. |
| 27 | `arrow-up` | — | nav | 2.0 | Up arrow; transpose of `arrow-back`. |
| 28 | `desktop` | `workspace`, `overview` | devices | 1.9 | Workspace overview: top bar, sidebar and content card. |
| 29 | `app-window` | `window`, `application` | devices | 1.9 | Window frame, title-bar rule and three title dots. |

Lookup is forgiving: `Icon::from_name` is ASCII case-insensitive, ignores leading/trailing ASCII whitespace, and treats `_` as `-` (so `"chevron_right"` and `"Chevron-Down"` work).

---

## Rust module (`rust/icons.rs`)

Copy **`rust/icons.rs`** into `outputs/rustos/gui/src/icons.rs`; it is self-contained (no `use` of external crates, no `unsafe`, no heap allocation, no floating point, no `std`). Add `pub mod icons;` to `gui/src/lib.rs`.

Alternatively, build the standalone host crate in this folder:

```sh
cargo test --manifest-path rust/Cargo.toml
cargo build --release --manifest-path rust/Cargo.toml
```

### Storage layout

`GLYPHS` is a `[[u8; 576]; 29]` static in read-only memory. Each glyph is 24 rows of 24 bytes, top-left origin, row-major: `coverage = mask[y * 24 + x]`. `0` is fully transparent, `255` is fully opaque; intermediate values are linear 8-bit alpha coverage.

```text
GLYPHS[Icon::Close as usize][y * 24 + x]
```

**Total data bytes: 16,704** = `DATA_BYTES` = 29 × 576. Name and alias strings are small `&'static str` tables, not bitmap data.

### Public API

```rust
// Constants
pub const SIZE: usize = 24;
pub const WIDTH: usize = 24;
pub const HEIGHT: usize = 24;
pub const GLYPH_COUNT: usize = 29;
pub const GLYPH_BYTES: usize = 576;
pub const DATA_BYTES: usize = 16_704;
pub static GLYPHS: [[u8; GLYPH_BYTES]; GLYPH_COUNT];

// Icon enum — variants in table order:
// Launcher, Files, Terminal, Settings, About, Search, Power, Volume, Display,
// ChevronRight, ChevronDown, Close, Minimize, Maximize, Restore, Home,
// Documents, Downloads, Trash, FileText, Cpu, Mouse, Check, Warning,
// ArrowBack, ArrowForward, ArrowUp, Desktop, AppWindow
impl Icon {
    pub const ALL: [Icon; 29];
    pub const fn index(self) -> usize;
    pub const fn name(self) -> &'static str;
    pub const fn aliases(self) -> &'static [&'static str];
    pub fn from_name(name: &str) -> Option<Icon>;
    pub const fn mask(self) -> &'static [u8; 576];
    pub const fn alpha(self, x: usize, y: usize) -> u8;  // bounds-safe, returns 0 outside 0..24
    pub const fn alpha_at(self, x: i32, y: i32) -> u8;  // negatives return 0
    pub fn has_ink(self) -> bool;
}

// Free functions
pub fn draw_icon<F: FnMut(i32, i32, u8)>(icon: Icon, x: i32, y: i32, plot: F);
pub fn draw_icon_sized<F: FnMut(i32, i32, u8)>(icon: Icon, x: i32, y: i32, size: usize, plot: F);
pub const fn blend_channel(fg: u8, bg: u8, coverage: u8) -> u8;
pub const fn blend_rgb(fg: [u8; 3], bg: [u8; 3], coverage: u8) -> [u8; 3];
```

### Drawing contract

- `draw_icon` calls `plot(px, py, coverage)` for every non-zero sample at native 24×24, with absolute coordinates (`saturating_add` protects against extreme origins). Fully transparent pixels are skipped. Clipping and writing are the caller's job.
- `draw_icon_sized` draws any square pixel size:
  - `size == 0` draws nothing;
  - `size == 24` is identical to `draw_icon`;
  - `size < 24` (e.g. 16 or 20) averages the source area covered by each destination pixel and rounds to nearest, preserving thin strokes and total ink;
  - `size > 24` replicates coverage by area, giving crisp integer upscales (2×, 3×, …) without adding blur.
- `Icon::alpha` / `alpha_at` are total and bounds-safe: out-of-range indices, huge `usize` values and negative `i32`s return `0`, never panic.
- `blend_channel` / `blend_rgb` perform rounded source-over alpha blending entirely in integer arithmetic: `(fg * a + bg * (255 - a) + 127) / 255`.
- `draw_icon` and `draw_icon_sized` are sink-agnostic: they know nothing about `Color`, `Surface` or `Painter`, which keeps the module zero-dependency. Coordinates emitted may be outside the clip; the caller's pixel sink must clip.

---

## Integration with `outputs/rustos/gui/src/paint.rs`

The GUI crate's `Painter` already has clipped `pixel(x, y, color)` and private `touches(x, y, w, h)`. After copying `icons.rs` into `gui/src/icons.rs` and adding `pub mod icons;` to `gui/src/lib.rs`, add these two methods inside `impl<'s, 'a> Painter<'s, 'a>` in `paint.rs`:

```rust
/// Draw a tinted RustOS icon at native 24x24, alpha-blended over a known
/// background colour and clipped to the current clip rectangle.
pub fn icon(&mut self, x: usize, y: usize, icon: crate::icons::Icon, fg: Color, bg: Color) {
    if !self.touches(x, y, crate::icons::SIZE, crate::icons::SIZE) {
        return;
    }
    let x0 = i32::try_from(x).unwrap_or(i32::MAX);
    let y0 = i32::try_from(y).unwrap_or(i32::MAX);
    crate::icons::draw_icon(icon, x0, y0, |px, py, coverage| {
        if px < 0 || py < 0 {
            return;
        }
        let color = Color::new(
            crate::icons::blend_channel(fg.r, bg.r, coverage),
            crate::icons::blend_channel(fg.g, bg.g, coverage),
            crate::icons::blend_channel(fg.b, bg.b, coverage),
        );
        self.pixel(px as usize, py as usize, color);
    });
}

/// Draw a square icon at an arbitrary pixel size. 16 and 20 px area-average
/// cleanly; 24 px is the lossless master.
pub fn icon_sized(
    &mut self,
    x: usize,
    y: usize,
    size: usize,
    icon: crate::icons::Icon,
    fg: Color,
    bg: Color,
) {
    if size == 0 || x >= self.clip.right() || y >= self.clip.bottom()
        || x.saturating_add(size) <= self.clip.x || y.saturating_add(size) <= self.clip.y
    {
        return;
    }
    let x0 = i32::try_from(x).unwrap_or(i32::MAX);
    let y0 = i32::try_from(y).unwrap_or(i32::MAX);
    crate::icons::draw_icon_sized(icon, x0, y0, size, |px, py, coverage| {
        if px < 0 || py < 0 {
            return;
        }
        let color = Color::new(
            crate::icons::blend_channel(fg.r, bg.r, coverage),
            crate::icons::blend_channel(fg.g, bg.g, coverage),
            crate::icons::blend_channel(fg.b, bg.b, coverage),
        );
        self.pixel(px as usize, py as usize, color);
    });
}
```

This helper pair was compile- and pixel-tested in a throwaway copy of `outputs/rustos/gui` (module + helper added there only; the real crate was not modified): **87 GUI tests passed**, including blended 24 px and 16 px draws inside a dirty clip.

### Drop-in call sites

Add `use crate::icons::Icon;` to `paint.rs` and replace the placeholder glyphs/text:

```rust
// Start button: the 24 px panel has room for a 16 px launcher glyph at y + 4.
p.icon_sized(start.x + 8, start.y + 4, 16, Icon::Launcher, theme::TEXT, theme::START_BG);

// Task button: 16 px glyph in the active/inactive text colour.
p.icon_sized(button.x + 8, button.y + 4, 16, Icon::AppWindow, fg, bg);

// Start menu rows (26 px high): replace `item.icon()` with a glyph lookup.
let glyph = match item.label() {
    "Terminal" => Icon::Terminal,
    "Files" => Icon::Files,
    "About" => Icon::About,
    _ => Icon::AppWindow,
};
p.icon_sized(row.x + 8, row.y + 5, 16, glyph, theme::MENU_ICON, bg);

// File rows (18 px high): folder vs. text file.
let glyph = if entry.dir { Icon::Files } else { Icon::FileText };
p.icon_sized(row.x + 8, row.y + 1, 16, glyph, fg, bg);

// Title-bar buttons are 14×14: Close / Restore / Maximize fit with ~2–3 px padding.
p.icon_sized(close.x, close.y, 14, Icon::Close, theme::CLOSE_FG, theme::CLOSE_BG);
p.icon_sized(
    max.x, max.y, 14,
    if window.restore_rect.is_some() { Icon::Restore } else { Icon::Maximize },
    theme::MAX_FG, theme::MAX_BG,
);
```

Notes for wiring into the existing compositor:

1. **Known background.** `Painter::icon` / `icon_sized` blend against the `bg` argument. That is exact wherever the glyph sits on a known flat fill — start button (`theme::START_BG`), panel task buttons, menu rows (`MENU_BG` / `MENU_HOVER`), file rows (`WINDOW_CLIENT` / `FM_SELECTED`), title-bar buttons (`CLOSE_BG` / `MAX_BG`) and dialog surfaces. On a gradient, draw a local solid backing first or pass the colour at that row; if you need arbitrary read-modify-write blending, add a `blend_pixel` helper around `Surface::read_word` / `write_word` using `blend_channel`. The alpha mask contains no background assumption.
2. **Clipping / dirty rects.** Both helpers early-out on `self.clip` and delegate to `Painter::pixel`, so they respect the compositor's dirty-rectangle clipping. No extra invalidation or redraw logic is needed.
3. **Exact sizes.** Use `icon(..)` for 24 px master pixels (taskbar tiles, start menu header, large buttons) and `icon_sized(.., 16, ..)` for compact rows and 14 px window buttons. `theme::TEXT` (`#e8e8e8`) or `theme::MENU_ICON` (`#ffb86b`) both tint cleanly because the masks store only coverage.
4. **Cost.** The whole icon table is 16,704 bytes of `.rodata` (16.3 KiB, about 1.6% of a 1 MiB framebuffer, with zero RAM allocation). A 16 px draw examines at most a few source pixels per destination pixel; 24 px native draws touch only non-zero samples.

---

## Verification and reproducibility

### Checks run

| Check | Result |
|---|---|
| `cargo test --manifest-path rust/Cargo.toml` | **14 passed** (11 module unit tests + 3 API integration tests); 2 doc-tests ignored by design |
| `cargo build --release --manifest-path rust/Cargo.toml` | Finished cleanly (`no_std`, zero dependencies) |
| Temporary copy of `gui` + `icons.rs` + `Painter::icon`/`icon_sized` | **87 passed**, 0 failed |
| SVG parse (29 files) | Well-formed XML, `viewBox="0 0 24 24"` |
| Mask checks | Every mask non-empty, distinct, 576 bytes, outer ring zero, exact 16,704 total |
| PNG integrity | Contact sheet 2400×1800; optical sheet 2400×1652; 29 PNGs per size folder |

The unit tests inside `icons.rs` cover: table shape/data-byte arithmetic, name and alias round-trips, mask distinctness and clear outer guard ring, bounds-safe `alpha`/`alpha_at` (out-of-range, negative, `usize::MAX`, `i32::MIN/MAX`), key glyph geometry (close X, minimize band, info dot/stem, warning body and mark), optical mirror/transpose consistency of the arrow family and chevrons, draw callback coordinate/coverage agreement, native 24 px identity, sized drawing (0, 1, 8, 16, 20, 32, 48 px), ink conservation under downsampling, nearest-block replication at 2×, and integer blend endpoints/midpoint.

### Reproducing

```sh
cd outputs/rustos/ui-lab/icons
cargo test --manifest-path rust/Cargo.toml
cargo build --release --manifest-path rust/Cargo.toml
python3 tools/build_icons.py       # regenerates svg/, png/, masks/ and rust/icons.rs
```

The generator needs Python 3 with Pillow and a `google-chrome`/`chromium` binary. Contact-sheet typography uses the system fonts `Space Grotesk` and `DM Mono` from `/usr/share/fonts/truetype/`; the icon PNGs and Rust masks do not depend on fonts. All binaries and metadata are deterministic.

### Scope notes

- No existing RustOS crate was modified; everything lives under `outputs/rustos/ui-lab/icons/`.
- The 16/20 PNGs and the `optical-sizes.png` sheet show direct vector rasterization at each size. `draw_icon_sized` reproduces the same optical sizes from the 24 px mask with area averaging, validated by ink conservation and visual comparison; it is slightly softer than fresh vector rasterization at 16 px but stays crisp and stroke-preserving (see tests).
- Tint colours and group accents in the contact sheet are specimen styling; production glyphs use the single-colour coverage masks.
