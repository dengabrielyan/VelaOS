# Lumen Bloom — RustOS light wallpaper pack

Original 4:3 wallpaper art for the **Lumen** Fluent-inspired visual direction.
It combines a pale blue-white high-key background (`#e6efff` → `#f8ecf7`) with a
right-weighted bloom of translucent, folded glass/silk ribbons in azure
`#5f93ff`, indigo-violet `#7c5cff`, sky `#6fb9ff`, and a coral-pink accent.
The left third and centre stay quiet for desktop icons, light frosted windows,
and a centred Start menu. Wallpaper files contain no text, logos, or UI.

## Deliverables

| File | Purpose | Dimensions | Mode | Bytes | SHA-256 |
|---|---|---:|---|---:|---|
| `lumen-bloom.png` | Primary wallpaper | 1024×768 | RGB | 909,685 | `f197be4f15f9139878d8d000a4f7cdb84d62b1da515421ad130361ea4612a037` |
| `lumen-bloom-soft.png` | Soft/airy intensity option | 1024×768 | RGB | 811,444 | `6f5568a3cd8b05cf59408824e0cc92a4a9f5444e431a64491dd782a5fac6d940` |
| `lumen-bloom-vivid.png` | Vivid intensity option | 1024×768 | RGB | 962,116 | `e2e4ac8d5f8addd222821d164e14c9d0d84ef9a09f09ef75bb0d58ae4773212c` |
| `contact-sheet.png` | Labelled three-up intensity review | 1792×556 | RGB | 749,434 | `75fb2abcda995133a8063f48b3fd4ba856dd5438555c0bc258f90baceefcb918` |
| `lumen-bloom.rle` | Binary LMB1 palette-indexed RLE for the primary | 1024×768 decoded | 8-bit indexed | 369,338 | `b446fce0111036f47d4815c25dca1dd315ddad747e5e7d62128d7be700adbb96` |
| `lumen_wallpaper.rs` | `no_std`-compatible Rust constants + helpers | 1024×768 | integer | 1,754,839 | `140bb325fedfdfd551b54ae71e2bb4a4f9fcc232932ba779d00d2a2aa0ffea91` |
| `generate_lumen.py` | Reproducible SVG → PNG → RLE/Rust generator | — | Python 3 | 49,985 | `47e034e5eb37ae72cffc92c2b21e8d3253964a3309ad5ee4bd2ce384bd47b5ac` |

The three wallpaper PNGs are opaque 1024×768 sRGB-style RGB images. The contact
sheet is a review aid only; its labels and metadata are not part of the artwork.

## Art-direction palette

Key source colours used by the generator (the quantised 256-colour RLE palette
is listed separately below):

| Role | Hex values |
|---|---|
| Background gradient | `#e6efff`, `#edf3ff`, `#f3f1ff`, `#f8ecf7` |
| Atmosphere glows | `#ffffff`, `#b8ddff`, `#ffd2e7`, `#d9d5ff`, `#c9f0ff`, `#badcff`, `#ffc6dd`, `#bcb9ff` |
| Azure / blue ribbons | `#4b79ed`, `#4f88f2`, `#5083f0`, `#587af0`, `#5f93ff`, `#62a9ff`, `#68a0ff`, `#72a7ff`, `#90c7ff`, `#96c3ff`, `#a2c6ff`, `#c4e5ff` |
| Indigo / violet ribbons | `#5968ef`, `#5b54ee`, `#684cf2`, `#735dff`, `#7884ff`, `#7c5cff`, `#9a85ff`, `#9f8bff`, `#a3b5ff` |
| Sky highlights | `#62a9ff`, `#6fb9ff`, `#72a7ff`, `#90c7ff`, `#a2c6ff`, `#c4e5ff`, `#d7ebff` |
| Coral / pink accent | `#ff7698`, `#ff819f`, `#ff8baa`, `#ff9ab4`, `#ff9db7`, `#ffa1c2`, `#ffafc7`, `#ffbcd4`, `#ffd1df`, `#ffe1ed`, `#ffe7f0`, `#fff4f8` |
| Fold / shadow tints | `#4568c2`, `#4a6cc4`, `#4a74c0`, `#4e40b3`, `#4f55b5`, `#503cb4`, `#c95680`, `#cf5d89` |

## Framebuffer embedding

### Binary format (`lumen-bloom.rle`)

`LMB1` is a tiny little-endian container, decoded with integer arithmetic only:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | ASCII magic `LMB1` |
| 4 | 2 | `u16` width = 1024 |
| 6 | 2 | `u16` height = 768 |
| 8 | 2 | `u16` palette count = 256 |
| 10 | 768 | palette: 256 × RGB888 bytes |
| 778 | 368,560 | RLE payload: 184,280 pairs of `(palette_index: u8, run_length: u8)` |

Total container size = `10 + 768 + 2 × 184,280 = 369,338` bytes.

Decoding rules:

1. Read palette entries in RGB order; `0 <= palette_index < palette_count`.
2. Walk the payload two bytes at a time as `(index, run)`.
3. Emit `run` pixels of colour `PALETTE[index]` (`run` is 1–255), advancing
   left-to-right, top-to-bottom in a single continuous row-major stream. A run
   is allowed to continue across a scanline boundary.
4. Stop after exactly `1024 × 768 = 786,432` pixels. A valid file has no trailing
   bytes and no zero-length runs.

The RLE is quantised from the **clean, pre-grain** primary render. The PNG adds
fine deterministic grain afterwards, so the RLE reconstruction is slightly
cleaner than the PNG (noise-level differences). Measured against the final
`lumen-bloom.png`: **PSNR 39.82 dB**, MAE 1.74 / 255, max channel error 24.
Against the clean render before grain: PSNR 40.75 dB. No dithering is used, to
keep runs compact; the PNG remains the 24-bit visual reference.

### Rust module (`lumen_wallpaper.rs`)

The generated module uses only `core`-level Rust and no external crates:

- `pub const WIDTH: usize = 1024;`
- `pub const HEIGHT: usize = 768;`
- `pub const PALETTE_COUNT: usize = 256;`
- `pub const PALETTE: [[u8; 3]; 256]`
- `pub const RLE: &[(u8, u8)]` — 184,280 `(palette_index, run)` pairs
- `pub fn draw_rgb<F: FnMut(usize, usize, u8, u8, u8)>(put_pixel: F)` — invokes
  the closure for every pixel in row-major order with final RGB bytes.
- `pub fn draw_bgrx(framebuffer: &mut [u32], stride: usize)` — direct blit to a
  little-endian 32-bit framebuffer. In memory the bytes are `[B, G, R, X]` with
  `X = 0xFF` (integer word `0xFFRRGGBB`); `stride` is the row pitch in `u32`
  words and must be at least 1024.

The helper is deterministic, allocation-free, and uses integer code only. Add
the file as `mod lumen_wallpaper;` (or include it in the framebuffer crate).

### Size comparison

| Representation | Bytes | Relative to RGB24 | Relative to this representation |
|---|---:|---:|---:|
| 1024×768 RGB24 raw | 2,359,296 | 100% | 6.40× larger |
| 1024×768 RGB565 raw | 1,572,864 | 66.7% | 4.27× larger |
| 1024×768 BGRX8888 raw | 3,145,728 | 133.3% | 8.54× larger |
| 1024×768 8-bit indexed raw | 786,432 | 33.3% | 2.13× larger |
| **RLE payload** (`184,280 × 2 B`) | **368,560** | **15.6%** | **1.00×** |
| `.rle` container (header + palette + payload) | 369,338 | 15.7% | 1.002× |
| Rust `RLE` const data in `.rodata` | 368,560 | 15.6% | 1.00× |
| Rust source text size | 1,754,839 | 74.4% | 4.76× larger as text |

The binary payload is **6.4× smaller than RGB24**, **4.3× smaller than RGB565**,
and **2.1× smaller than raw 8-bit indexed pixels**. The generated Rust file's
text is naturally larger than the binary because each pair is written as a
decimal tuple; keep `lumen-bloom.rle` as the compact build artifact and generate
the `.rs` from it if source size matters.

### Decode verification performed

- Independent Python decode of `lumen-bloom.rle`: 256 palette entries, 184,280
  pairs, exactly 786,432 pixels, all indices valid.
- Rust checked with `rustc 1.98.1` in both default and `-O` builds:
  `draw_rgb` and `draw_bgrx` produced FNV-1a hashes
  `rgb=0b3e7fdbff767519` and `bgrx=545869e0a12f93d1`, matching the Python
  reference; `size_of_val(RLE) == 368,560` bytes.
- `no_std` library compile of the module succeeded with `rustc`.

## Quantised RLE palette (256 colours)

These are the exact RGB888 entries stored in `lumen-bloom.rle` and
`lumen_wallpaper.rs`, ordered by luminance then RGB tuple:

```text
#7b6beb #8374ea #727ee5 #857de3 #6986e1 #7087ec #977dea #7d88ec
#6d8ee8 #8987e0 #6d92ec #d57bb2 #bf80c5 #9688ef #7e8ff2 #6e96eb
#8a91ea #da7fb5 #709aed #759cef #9394ec #d586bb #b98cd3 #8a99f0
#dd87ba #74a1f0 #a794ee #77a4f0 #919def #81a3f2 #b896df #93a0f1
#aa9bf2 #81a8f0 #98a3ef #d197c7 #7fabf3 #91a6f4 #b49ded #85acf0
#aea1f4 #9ca8eb #87aef2 #8caeef #b3a2f5 #9ba9f8 #81b1f7 #e39bbf
#86b2f4 #b4a6f5 #8db2f3 #9fadf3 #92b2f1 #b9a8f4 #c8a6dd #9eb1f4
#8ab7f7 #e4a4c4 #eaa3c2 #93b8f5 #a8b2f4 #99b8f1 #93bbf8 #bdaff7
#eba8c5 #aab7f6 #e4abcb #9ebcf3 #c6b2ee #a1bef4 #ebadc9 #98c1fa
#a8bef2 #afbcf7 #f2adc8 #e2b1d3 #b7bdf8 #ebb2cd #a1c4f9 #c7b9f7
#a7c4f5 #f2b2cc #d4bae7 #a8c7f8 #aec7f5 #e6bad8 #eeb9d2 #bac6f8
#cec1f3 #a8ccfa #adcbf8 #aeccf9 #b2ccf8 #dbc2ea #aecffa #e7c2df
#b2d0fa #b7cff8 #f1c2d9 #bfcef8 #b2d2fb #dbc8ef #c9cdf7 #b6d3fb
#bbd4fa #bdd4fa #c0d4f9 #e8cae8 #bbd6fb #f1c9df #bfd7fb #cbd4f8
#bed8fc #dcd1f2 #c1d9fc #c0dafd #c7d9fa #d0d7f9 #c2dbfd #c2dcfd
#e9d2ee #c5ddfd #c6ddfd #f2d2e9 #d8d9f8 #c9defd #cfddfc #cae0fe
#d6ddf9 #e7d9f2 #cde1fe #f3d8ed #dbdefa #d1e1fd #cee2fe #d1e3fe
#e6def6 #d1e4fe #fadaed #d4e4fd #dce2fc #d2e5fd #d6e4fd #f2ddf2
#d2e6fe #fbdced #e2e2fc #fcdced #d5e6fd #f9ddef #e6e2f9 #fbddee
#d6e7fd #fadeef #e4e4fc #d7e8fc #f2e1f5 #d9e8fe #ece3fa #dae8fe
#e1e6fe #e7e5fc #dde8fd #e7e6fb #f4e3f5 #e4e7fd #f0e4f8 #dbeafe
#eee5fa #e3e8fe #e8e7ff #e6e8fc #ddebfe #ebe7fd #e8e8fc #e7e8ff
#f4e5f7 #deebfe #eae8fb #e1ebfd #ddecff #e8e9ff #eae9ff #e8eafc
#e8eaff #e5ebfe #ede9fd #dfedff #e7ebfe #e1edfe #dfeeff #e6ecff
#eaebff #e1eefd #e1eeff #e8edfc #e2efff #e9edff #e1f0ff #e5effe
#e9eeff #e4f0ff #e2f1ff #eaeffd #eaefff #e1f2ff #e6f1ff #edefff
#e3f2ff #ebf0fd #ebf0ff #ecf0fd #e8f1ff #e5f2ff #edf0ff #e8f2fd
#e6f3ff #eef1fd #ebf2fd #eef1ff #e5f4ff #edf2fd #e9f3ff #f0f1ff
#eef2fd #e7f4ff #ebf3ff #eff2ff #ecf3ff #e9f4ff #ebf4ff #f0f3fd
#f1f3ff #eff4fd #f2f3ff #f0f4fd #edf5ff #f1f4ff #eef5ff #edf6ff
#eff6ff #f3f5ff #f4f5ff #f0f7ff #f5f6ff #f3f7ff #f1f8ff #f6f7ff
#f3f8ff #f5f8ff #f6f9ff #f8f9ff #f5faff #f7faff #f8faff #fafbff
```

## Generation

```bash
python3 outputs/rustos/ui-lab/wallpapers/generate_lumen.py
# PNGs only, keep existing .rle / .rs:
python3 outputs/rustos/ui-lab/wallpapers/generate_lumen.py --skip-embed
```

Requirements: Python 3.10+ (tested 3.14), Pillow 13 (tested 13.0.0), NumPy, and
Google Chrome/Chromium for deterministic headless SVG rasterisation. The script
is self-contained and paths resolve relative to its own directory:

1. Builds a data-driven SVG scene for `primary`, `soft`, and `vivid` variants
   from shared geometry and variant grading parameters.
2. Rasterises at 2× (2048×1536) in headless Chrome, downsamples to 1024×768 with
   Lanczos, and adds deterministic seeded luminance/chroma/coarse grain.
3. Builds the labelled contact sheet with Pillow (DejaVu/Liberation fallback).
4. Quantises the clean primary render to 256 colours with `MEDIANCUT` and no
   dithering, sorts the palette by luminance, emits `lumen-bloom.rle` and
   `lumen_wallpaper.rs`, and verifies the on-disk RLE by decoding it again.

All pseudo-random values use seed `0x4C554D45`; repeated runs are deterministic
on the same Pillow/NumPy/Chrome stack.

## Limitations and procedural fallback

- **Fixed resolution only:** the embedded asset is exactly 1024×768. Scaling,
  cropping to other aspect ratios, or alpha compositing is the compositor's job.
- **No dithering in the RLE:** the 256-colour indexed decode is compact and
  PSNR ~39.8 dB, but fine gradient contours can be visible if compared
  pixel-by-pixel with the 24-bit PNG. Use the PNG for full-fidelity UI surfaces.
- **Source size:** the `.rle` binary payload is compact (368,560 bytes), while
  its generated Rust literal text is 1.75 MB. For a small kernel image, ship the
  `.rle` bytes directly or generate `.rs` during build.
- **Honest fallback:** the current RustOS compositor may also approximate this
  wallpaper procedurally if roughly 369 KB of embedded art is too large for the
  image/boot budget. A faithful-enough fallback is: a diagonal `#e6efff` →
  `#f8ecf7` gradient, a few large soft radial colour clouds, 7–9 translucent
  offset Bezier/ellipse petals in `#5f93ff` / `#7c5cff` / `#6fb9ff` / coral with
  white rim highlights and low-opacity shadows, and ±1 LSB ordered grain. That
  fallback captures the Lumen palette and mood but will not reproduce the
  exact folded highlights or the authored negative-space balance of this asset.
- The contact sheet uses font labels for review; the three wallpaper PNGs and
  decoded wallpaper contain no text, logos, or watermarks.
