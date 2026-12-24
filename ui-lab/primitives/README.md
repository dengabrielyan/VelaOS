# rustos-ui-primitives

Integer-only 2D pixel raster primitives for the RustOS GUI compositor.

- `#![no_std]`, zero external dependencies, no heap allocation, no `unsafe`.
- No floating-point arithmetic anywhere in the library: gradients use Q16
  fixed point, shape coverage uses a Q8.8 signed-distance field with an
  integer square root, and the drop shadow uses a fixed-point smoothstep.
- Caller-owned buffers: a `Surface` wraps `&mut [u32]` BGRX words; an
  `AlphaMask` wraps `&mut [u8]` coverage bytes.
- Every drawing primitive is clipped to the active clip rectangle and bounded
  to its backing buffer; only `clear` intentionally covers the full surface
  (and it preserves the clip). Stride padding is never modified.
- Built and tested with stable Rust 1.98.1, edition 2024.

![Test card](test-card.png)

The 960x600 test card is rendered by `examples/test_card.rs` to
`test-card.ppm` and converted to `test-card.png` with ImageMagick.

## Commands

Run from this directory (`outputs/rustos/ui-lab/primitives`):

```sh
cargo test
cargo run --example test_card
magick test-card.ppm PNG24:test-card.png
```

`cargo test` runs the host unit tests and doctest compilation. The test suite
covers clipping, stride padding, alpha-over rounding (opaque and translucent
destinations), gradient endpoints and clip independence, rounded-corner
coverage and per-corner radii, border compositing, mask layouts, exact
separable box blur, drop-shadow falloff, and out-of-bounds/saturation cases.

## Pixel format

`Surface` stores one pixel per `u32`. On the little-endian x86-64 RustOS
target the memory bytes are `[B, G, R, 0]`, so the numeric word is
`0x00RRGGBB`. This matches `rustos-console`'s `PixelLayout::Bgrx32` encoding
and `Surface::read_word`/`write_word`.

- `Rgb::to_bgrx_word()` / `Rgb::from_bgrx_word()` convert between `Rgb` and
  this word representation.
- The top byte of a surface word is ignored on reads and written as zero when
  a pixel is replaced or blended.
- Surfaces are always treated as opaque destinations. RGB colour is blended
  source-over with an 8-bit source alpha (optionally multiplied by coverage).

## API summary

### Colours (`src/color.rs`)

`Rgb { r, g, b }` and straight-alpha `Rgba { r, g, b, a }`.

- Construction/conversion: `new`, `from_hex`, `Rgba::from_rgb_hex`,
  `Rgba::opaque`, `to_hex`, `to_u24`/`from_u24`, `to_bgrx_word`/
  `from_bgrx_word`, `rgb()`, `with_alpha`, `scale_alpha`.
- Mixing: `Rgb::mix`, `Rgba::mix` (rounded `t = 0..=255`).
- Blending:
  - `Rgba::blend_over_rgb(dst)` composites over an opaque RGB destination:
    `(src * a + dst * (255 - a) + 127) / 255` per channel.
  - `Rgba::blend_over(dst)` performs exact 8-bit straight-alpha source-over
    for translucent destinations as well, with nearest rounding for alpha and
    colour channels.

### Geometry (`src/geom.rs`)

- `Rect { x, y, w, h }` uses half-open extents (`x..x+w`, `y..y+h`) with
  saturating `right()`, `bottom()`, and `area()`, plus `contains`,
  `intersect`, `union`, and `inset`.
- `CornerRadii { top_left, top_right, bottom_right, bottom_left }` supports
  uniform (`all`) or per-corner (`new`) radii. `normalized(rect)` performs
  CSS-style uniform scaling when adjacent corner arcs would overlap; drawing
  methods apply this automatically.

### Surface and drawing (`src/surface.rs`)

`Surface<'a>` wraps `&'a mut [u32]` with `width`, `height`, a row `stride` in
pixels, and an active clip rectangle.

- Construction: `Surface::new(words, width, height, stride)` (explicit
  stride), `Surface::from_buffer(words, width, height)` (tight stride).
  Constructors return `None` for `stride < width`, insufficient storage, or
  arithmetic overflow.
- State/readback: `width`, `height`, `stride`, `bounds`, `clip`, `set_clip`,
  `reset_clip`, `get_pixel`, `raw_word`.
- Primitives:
  - `clear(color)` composites over the whole surface, ignores the clip, and
    preserves the clip and stride padding.
  - `put_pixel(x, y, color)` and `fill_rect(rect, color)` alpha-blend within
    the clip.
  - `fill_vertical_gradient(rect, top, bottom)` puts `top` exactly on the
    first row and `bottom` exactly on the last row.
  - `fill_horizontal_gradient(rect, left, right)` does the same per column.
  - `fill_linear_gradient(rect, start, end, from, to)` projects pixel centres
    onto the signed `start -> end` segment (Q16 direction), clamping before
    `start` to `from` and after `end` to `to`.
  - `fill_rounded_rect(rect, radii, color)` fills an anti-aliased rounded
    rectangle.
  - `fill_rounded_rect_bordered(rect, radii, fill, border_width, border)`
    draws an inside border followed by the fill; `border_width = 1` is the
    crisp 1px case.
  - `stroke_rounded_rect(rect, radii, width, color)` draws only the inside
    border.
  - `draw_mask(origin_x, origin_y, &AlphaMask, color)` composites a typed
    8-bit mask at an origin, multiplying `color.a` by each mask byte.
  - `fill_mask(target, bytes, mask_stride, color) -> bool` composites a raw
    row-major 8-bit mask; returns `false` without drawing when the layout does
    not fit.
  - `fill_drop_shadow(rect, radii, Shadow)` draws an analytic soft shadow.

Gradient colours and alpha are interpolated independently in Q16 fixed point.
Vertical and horizontal gradient endpoints are exact. Clipping only limits
which pixels are written; it never shifts or restarts a gradient.

### Rounded corner coverage

Rounded rectangles use an analytic per-corner signed distance in Q8.8 pixels:

```text
coverage_256 = clamp(signed_distance_q8 + 128, 0, 256)
```

Thus coverage is `0` at half a pixel outside, `128` at the boundary, and
full at half a pixel inside. The stored/blended coverage is the mapped
`0..=255` value. Circle distances use `floor(sqrt(dx^2 + dy^2))` with an
integer Newton square root. Same-shape border and fill bands share the
distance, so the inner border edge is also anti-aliased.

### Alpha mask (`src/mask.rs`)

`AlphaMask<'a>` wraps `&'a mut [u8]` with `width`, `height`, and `stride`.

- Construction/access: `new`, `from_buffer`, `width`, `height`, `stride`,
  `is_empty`, `as_slice`, `get`, `set`.
- Building: `clear(value)`, `fill_rect(rect, value)`,
  `fill_rounded_rect(rect, radii, value)` (same SDF coverage as the surface
  primitive).
- Blur: `blur_box(radius, scratch) -> bool` applies an exact separable
  `(2*radius+1) x (2*radius+1)` box blur in place with zero padding outside
  the mask. `scratch` must be at least `width * height` bytes; on failure the
  mask is untouched. Running sums and rounded integer division keep this
  allocation-free after the caller supplies scratch.
- Composite with `Surface::draw_mask` or `Surface::fill_mask`.

### Drop shadow (`Shadow` in `src/surface.rs`)

`Shadow::new(offset_x, offset_y, blur_radius, color)` describes a shadow
copied from the rounded rectangle at a signed offset. With a non-zero blur it
uses an analytic smoothstep falloff on the signed distance:

- half strength on the translated outline,
- full strength `blur_radius / 2` pixels inside it,
- zero strength `blur_radius / 2` pixels outside it.

A zero blur produces a crisp anti-aliased edge. `Shadow::bounds(rect)` returns
a conservative drawing/dirty rectangle; `Shadow::pad_px()` is its margin.
`Surface::fill_drop_shadow` clips to the active clip and surface bounds.

## Integration with `outputs/rustos/gui/src/paint.rs`

The existing compositor's `Painter<'s, 'a>` holds
`&'s mut rustos_console::surface::Surface<'a>` and a `Rect` clip. That console
surface currently stores bytes with a runtime `PixelLayout`; on QEMU/OVMF it is
`PixelLayout::Bgrx32` (`[B, G, R, 0]` bytes), so `read_word()` yields
`0x00RRGGBB`. That is exactly the word format used by
`rustos_ui_primitives::Surface`. This standalone crate does not modify
`rustos-console` or `gui`, so wiring is a deliberate follow-up.

### Preferred: word-oriented BGRX RAM backbuffer (zero copy)

When the GUI RAM backbuffer is held as `&mut [u32]` (or an aligned `u32` view
of the existing BGRX32 buffer), construct one raster surface per dirty paint:

```rust
use rustos_ui_primitives::{
    CornerRadii, Rect as PRect, Rgba, Shadow, Surface as Raster,
};

fn raster_for_dirty<'a>(
    words: &'a mut [u32],
    width: usize,
    height: usize,
    stride_words: usize,
    dirty: PRect,
) -> Raster<'a> {
    let mut g = Raster::new(words, width, height, stride_words)
        .expect("word backbuffer covers stride * height");
    g.set_clip(dirty);
    g
}
```

Concrete mapping from the current `paint.rs` code:

1. **Clip/dirty rectangles.** `PRect` uses the same half-open pixel extents as
   `rustos_console::Rect`; pass the dirty rect to `set_clip`. The raster
   surface intersects it with surface bounds. Unlike `Painter`, do not wrap
   each operation in another clip intersection; every primitive clips itself.
2. **Colours.** Convert `rustos_console::text::Color` with
   `Rgba::new(c.r, c.g, c.b, 255)`. Do not swap red/blue:
   `Rgb::to_bgrx_word()` already places red in bits 16..23 and blue in bits
   0..7, matching BGRX32 words read by `console::Surface::read_word`.
3. **Rect fills and gradients.** Replace `p.fill_rect` with
   `g.fill_rect(PRect::new(r.x, r.y, r.w, r.h), color)`. Replace
   `Painter::gradient_v` with `g.fill_vertical_gradient(rect, top, bottom)`.
   The new gradient uses Q16 interpolation instead of the current 8-bit `t`
   formula: endpoint rows are identical, intermediate rows can differ by one
   channel step. Keep `gradient_v` temporarily if golden screenshots require
   bit-for-bit parity.
4. **Window decoration.** A direct replacement for the current square window
   body/border is:

   ```rust
   let radii = CornerRadii::all(10);
   let shadow = Shadow::new(3, 5, 18, Rgba::new(0, 0, 0, 150));
   // Draw the shadow before raising/painting the window body.
   g.fill_drop_shadow(r, radii, shadow);
   g.fill_rounded_rect_bordered(
       r,
       radii,
       Rgba::opaque(rgb(theme::WINDOW_BG)),
       1,
       Rgba::opaque(rgb(if focused {
           theme::BORDER_ACTIVE
       } else {
           theme::BORDER_INACTIVE
       })),
   );
   ```

   Here `rgb(c)` is a small helper returning
   `Rgb::new(c.r, c.g, c.b)`. For a rounded top-only title band, use
   `CornerRadii::new(10, 10, 0, 0)` with a solid rounded fill. Gradients fill
   rectangular regions only; if the title bar must be both gradient-filled
   and rounded, keep the gradient in an inset rectangular band or composite a
   solid rounded fill for now (see Limitations).
5. **Damage bounds.** `Shadow` blur extends beyond the old 4px
   `theme::SHADOW_OFFSET` footprint. Use
   `r.union(&shadow.bounds(r))` when recording damage for a window/menu, and
   union old and new rectangles when moving. `Shadow::bounds` already includes
   the full half-blur penumbra plus a conservative 1px cushion.
6. **Text and cursor.** Existing `rustos_console` glyph/bitmap code writes
   opaque pixels. It can keep drawing into the same RAM words through
   `write_word`/a word sink, or draw into the shared buffer before/after
   raster effects. `Rgba::new(0, 0, 0, 255)` etc. convert cleanly.
7. **Background repaint.** `Surface::clear` ignores the clip and is only for
   full-surface clears. Inside a dirty-clipped repaint, use `fill_rect` or a
   vertical gradient over the visible region; both respect the clip and
   compute gradients against the original rect.

### Keeping the current byte-backed `console::Surface`

`rustos_console::surface::Surface` owns its `&mut [u8]` privately and supports
several pixel layouts. You cannot safely hand that byte slice directly to
`rustos_ui_primitives::Surface`:

- do not `transmute` an arbitrary `&mut [u8]`; it must be 4-byte aligned,
  length/stride divisible by four, and actually `Bgrx32`;
- inside `rustos-console` (where the fields are visible), add a checked
  accessor such as `as_bgrx_words_mut() -> Option<(&mut [u32], usize)>` that
  returns `None` unless `layout == PixelLayout::Bgrx32`, `stride % 4 == 0`,
  pointer alignment is 4, and the length covers `stride / 4 * height`; then
  pass that word slice and `stride / 4` to `Surface::new`;
- or keep a GUI-owned `u32` RAM backbuffer for raster drawing and add a bulk
  word copy into the console surface (per-pixel `write_word` is a correct but
  slower fallback).

Non-BGRX layouts (`Rgbx32`, `Mask32`, 24-bit `Bgr24`/`Rgb24`) need conversion
at the boundary; this crate's surface is specifically BGRX32 words on a
little-endian target.

## Verification status

Confirmed in this directory:

- `cargo test` passes on the host (38 library unit tests, doc tests, example
  compilation).
- `cargo run --example test_card` produces the 960x600 P6 PPM.
- `magick test-card.ppm PNG24:test-card.png` converts it to the checked-in PNG.
- No external crates (`cargo tree` lists only `rustos-ui-primitives`).
- `src/` and `examples/` contain no floating-point primitive types.

Not performed here: QEMU/kernel boot testing or edits to `rustos-console` /
`rustos-gui`; integration notes above are for the follow-up wiring in those
crates.

## Limitations

- Only 32-bit BGRX words (`0x00RRGGBB` on little-endian) are supported
  directly. Other framebuffer layouts require an adapter.
- Two-stop gradients only: vertical, horizontal, and arbitrary linear. No
  radial/sweep/multi-stop gradients, dithering, or gradient clipping to
  rounded/arbitrary shapes. Constant-colour shapes can be masked with
  `AlphaMask`/`fill_mask`.
- Rounded-rectangle anti-aliasing uses an analytic signed-distance coverage
  ramp, not exact analytic area integration or supersampling; a pixel can
  differ by roughly 1/255 from an area-exact rasterizer.
- The drop shadow is a distance-based smoothstep approximation, not a true
  Gaussian blur of the shape, so it is not pixel-identical to CSS
  `box-shadow`. `AlphaMask::fill_rounded_rect` plus `AlphaMask::blur_box`
  provides an exact separable box-blur path when a real mask blur is desired;
  `blur_box` requires caller-provided scratch of `width * height` bytes.
- Borders are inside strokes only; there is no outside/centred stroke.
- Blending is performed directly on 8-bit sRGB-style channels (like the
  existing RustOS console), without linear-light gamma conversion.
- No text/font stack is included in the library; the test card carries a tiny
  demo-only 5x7 font.
- Shape coordinates are clamped to +/-1,000,000 px for SDF overflow safety,
  and corner radii are capped at `2^30` px; ordinary screen-sized inputs are
  unaffected.
- The crate performs no allocation. Surfaces, masks, and box-blur scratch are
  caller-owned buffers.
