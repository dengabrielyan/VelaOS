#!/usr/bin/env python3
"""Bake IBM Plex alpha atlases and the RustOS `rustos-type` const tables.

This is the self-contained, reproducible generator for the `type/` crate.  It
extends the original ASCII/UI-symbol bake with real Russian Cyrillic glyphs
(А-Я, а-я, Ё, ё) and Russian UI/FAT32 punctuation (№ « » ₽) in every baked
IBM Plex Sans / SemiBold / Mono face and size.

Usage:
    python3 gen_fonts.py [--font-dir /usr/share/fonts/truetype/ibm-plex]
    python3 gen_fonts.py --check

Outputs (all next to this script):
    src/font_data.rs                 compact no_std Rust tables (4-bit alpha)
    artifacts/atlases/<face>.png     8-bit grayscale alpha atlases
    artifacts/manifest.json          metrics, offsets, atlas rects, sizes,
                                     source hashes and legacy/dedup report

Requirements: Python 3 standard library + Pillow (FreeType rasterizer) and
the four OFL-licensed IBM Plex TTF files listed in FACES.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

from PIL import Image, ImageDraw, ImageFont


ROOT = Path(__file__).resolve().parent
ATLAS_DIR = ROOT / "artifacts" / "atlases"
MANIFEST_PATH = ROOT / "artifacts" / "manifest.json"
RUST_OUT = ROOT / "src" / "font_data.rs"

ASCII_START = 0x20
ASCII_END = 0x7E
ASCII_CHARS = [chr(c) for c in range(ASCII_START, ASCII_END + 1)]
ASCII_COUNT = len(ASCII_CHARS)

# The original UI symbol set.  These glyphs are kept byte-for-byte compatible
# with the pre-Cyrillic bake: same metrics, same 4-bit masks, same offsets.
LEGACY_SANS_EXTRA_CHARS = "·°×–—•…←↑→↓✓❯"
BOX_CHARS = "─│┌┐└┘├┤┬┴┼═║╔╗╚╝╠╣╦╩╬"

# Russian alphabet: 33 uppercase (А-Я plus Ё) and 33 lowercase (а-я plus ё).
RUSSIAN_ALPHABET = (
    "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ"
    "абвгдеёжзийклмнопрстуфхцчшщъыьэюя"
)
# Additional characters needed by Russian UI text and FAT32 long names.
RUSSIAN_PUNCTUATION = "№«»₽"
CYRILLIC_EXTRA_CHARS = RUSSIAN_ALPHABET + RUSSIAN_PUNCTUATION

SANS_EXTRA_CHARS = LEGACY_SANS_EXTRA_CHARS + CYRILLIC_EXTRA_CHARS
MONO_EXTRA_CHARS = SANS_EXTRA_CHARS + BOX_CHARS

# Legacy groups preserve the old generator's insertion order for data offsets.
LEGACY_SANS_EXTRA_SORTED = sorted(set(LEGACY_SANS_EXTRA_CHARS), key=ord)
LEGACY_MONO_EXTRA_SORTED = sorted(set(LEGACY_SANS_EXTRA_CHARS + BOX_CHARS), key=ord)
NEW_EXTRA_SORTED = sorted(set(CYRILLIC_EXTRA_CHARS), key=ord)

BOX_SINGLE_ARMS: Dict[str, Tuple[bool, bool, bool, bool]] = {
    # (up, down, left, right)
    "─": (False, False, True, True),
    "│": (True, True, False, False),
    "┌": (False, True, False, True),
    "┐": (False, True, True, False),
    "└": (True, False, False, True),
    "┘": (True, False, True, False),
    "├": (True, True, False, True),
    "┤": (True, True, True, False),
    "┬": (False, True, True, True),
    "┴": (True, False, True, True),
    "┼": (True, True, True, True),
}
BOX_DOUBLE_CHARS = set("═║╔╗╚╝╠╣╦╩╬")

ATLAS_WIDTH = 256
GLYPH_GAP = 1
GLYPH_MARGIN = 1


@dataclass(frozen=True)
class FaceCfg:
    ident: str
    font_file: str
    label: str
    px: int
    mono: bool
    bold: bool


FACES: List[FaceCfg] = [
    FaceCfg("SANS_12", "IBMPlexSans-Regular.ttf", "IBM Plex Sans Regular", 12, False, False),
    FaceCfg("SANS_14", "IBMPlexSans-Regular.ttf", "IBM Plex Sans Regular", 14, False, False),
    FaceCfg("SANS_16", "IBMPlexSans-Regular.ttf", "IBM Plex Sans Regular", 16, False, False),
    FaceCfg("SANS_20", "IBMPlexSans-Regular.ttf", "IBM Plex Sans Regular", 20, False, False),
    FaceCfg("SANS_SEMIBOLD_12", "IBMPlexSans-SemiBold.ttf", "IBM Plex Sans SemiBold", 12, False, True),
    FaceCfg("SANS_SEMIBOLD_14", "IBMPlexSans-SemiBold.ttf", "IBM Plex Sans SemiBold", 14, False, True),
    FaceCfg("SANS_SEMIBOLD_16", "IBMPlexSans-SemiBold.ttf", "IBM Plex Sans SemiBold", 16, False, True),
    FaceCfg("SANS_SEMIBOLD_20", "IBMPlexSans-SemiBold.ttf", "IBM Plex Sans SemiBold", 20, False, True),
    FaceCfg("MONO_12", "IBMPlexMono-Regular.ttf", "IBM Plex Mono Regular", 12, True, False),
    FaceCfg("MONO_13", "IBMPlexMono-Regular.ttf", "IBM Plex Mono Regular", 13, True, False),
    FaceCfg("MONO_SEMIBOLD_12", "IBMPlexMono-SemiBold.ttf", "IBM Plex Mono SemiBold", 12, True, True),
    FaceCfg("MONO_SEMIBOLD_13", "IBMPlexMono-SemiBold.ttf", "IBM Plex Mono SemiBold", 13, True, True),
]


@dataclass
class GlyphMask:
    ch: str
    width: int
    height: int
    x_off: int
    y_off: int
    advance: int
    alpha: bytes  # width * height bytes, 8-bit coverage
    source: str
    offset: int = 0
    packed: bytes = b""
    atlas_rect: Optional[Tuple[int, int]] = None
    added_bytes: int = 0
    shared_with: Optional[str] = None


@dataclass
class FaceBuild:
    cfg: FaceCfg
    ascent: int
    descent: int
    line_height: int
    extras: List[int]
    glyphs: List[GlyphMask]
    data: bytes
    bitmap_bytes_4: int
    bitmap_bytes_8: int
    legacy_bytes_4: int
    new_unique_bytes_4: int
    dedup_saved_bytes: int
    atlas_size: Tuple[int, int]
    atlas_path: str
    atlas_png: bytes


def quantize4(a: int) -> int:
    """Nearest 4-bit alpha; Rust expands nibbles as n * 17."""
    return (a * 15 + 127) // 255


def pack4(alpha: bytes, width: int, height: int) -> bytes:
    """Pack one glyph as 4-bit rows, high nibble first, odd width zero-padded."""
    if width == 0 or height == 0:
        return b""
    row_bytes = (width + 1) // 2
    out = bytearray(row_bytes * height)
    for y in range(height):
        base = y * width
        out_base = y * row_bytes
        for x in range(0, width, 2):
            hi = quantize4(alpha[base + x])
            lo = quantize4(alpha[base + x + 1]) if x + 1 < width else 0
            out[out_base + x // 2] = (hi << 4) | lo
    return bytes(out)


def rasterize_font_glyph(
    font: ImageFont.FreeTypeFont, ch: str, ascent: int
) -> GlyphMask:
    """Render one character with FreeType via Pillow and crop to its ink box."""
    canvas_size = 128
    origin_x, origin_y = 48, 88
    image = Image.new("L", (canvas_size, canvas_size), 0)
    ImageDraw.Draw(image).text(
        (origin_x, origin_y), ch, font=font, fill=255, anchor="ls"
    )
    bbox = image.getbbox()
    if bbox is None:
        return GlyphMask(ch, 0, 0, 0, 0, 0, b"", "font")
    x0, y0, x1, y1 = bbox
    assert 0 < x0 and x1 < canvas_size and 0 < y0 and y1 < canvas_size, (
        f"scratch canvas too small for {ch!r}"
    )
    width, height = x1 - x0, y1 - y0
    alpha = image.crop(bbox).tobytes()
    x_off = x0 - origin_x
    y_off = ascent + (y0 - origin_y)
    return GlyphMask(ch, width, height, x_off, y_off, 0, alpha, "font")


def synthesize_chevron(
    font: ImageFont.FreeTypeFont, ascent: int, mono_advance: Optional[int], bold: bool
) -> GlyphMask:
    """Retina-style 8x supersampled `❯`, aligned to cap height."""
    cap_height = -font.getbbox("H", anchor="ls")[1]
    height = cap_height
    width = max(4, int(height * 0.62 + 0.5))
    thickness = max(1.6, height * (0.29 if bold else 0.22))
    scale = 8
    image = Image.new("L", (width * scale, height * scale), 0)
    points = [
        (0.0, 0.0),
        (thickness, 0.0),
        (float(width), height / 2.0),
        (thickness, float(height)),
        (0.0, float(height)),
        (width - thickness, height / 2.0),
    ]
    ImageDraw.Draw(image).polygon(
        [(x * scale, y * scale) for x, y in points], fill=255
    )
    mask = image.resize((width, height), Image.Resampling.BOX)
    alpha = mask.tobytes()
    if mono_advance is not None:
        advance = mono_advance
        x_off = max(0, (advance - width) // 2)
    else:
        advance = width + max(2, int(height * 0.30 + 0.5))
        x_off = 1
    y_off = ascent - cap_height
    return GlyphMask(
        "❯", width, height, x_off, y_off, advance, alpha, "synth-chevron"
    )


def synthesize_box_glyph(ch: str, width: int, height: int) -> bytes:
    """Pixel-exact box-drawing mask filling a width x height terminal cell."""
    pixels = bytearray(width * height)

    def hline(y: int, x0: int, x1: int) -> None:
        for x in range(max(0, x0), min(width, x1)):
            pixels[y * width + x] = 255

    def vline(x: int, y0: int, y1: int) -> None:
        for y in range(max(0, y0), min(height, y1)):
            pixels[y * width + x] = 255

    if ch in BOX_SINGLE_ARMS:
        up, down, left, right = BOX_SINGLE_ARMS[ch]
        vx = (width - 1) // 2
        hy = (height - 1) // 2
        if left or right:
            hline(hy, 0 if left else vx, width if right else vx + 1)
        if up or down:
            vline(vx, 0 if up else hy, height if down else hy + 1)
        return bytes(pixels)

    assert ch in BOX_DOUBLE_CHARS, ch
    va = (width - 3) // 2
    vb = width - 1 - va
    ha = (height - 3) // 2
    hb = height - 1 - ha

    if ch == "═":
        hline(ha, 0, width)
        hline(hb, 0, width)
    elif ch == "║":
        vline(va, 0, height)
        vline(vb, 0, height)
    elif ch == "╔":  # right + down
        hline(ha, va, width)
        hline(hb, vb, width)
        vline(va, ha, height)
        vline(vb, hb, height)
    elif ch == "╗":  # left + down
        hline(ha, 0, vb + 1)
        hline(hb, 0, va + 1)
        vline(vb, ha, height)
        vline(va, hb, height)
    elif ch == "╚":  # right + up
        hline(hb, va, width)
        hline(ha, vb, width)
        vline(va, 0, hb + 1)
        vline(vb, 0, ha + 1)
    elif ch == "╝":  # left + up
        hline(hb, 0, vb + 1)
        hline(ha, 0, va + 1)
        vline(vb, 0, hb + 1)
        vline(va, 0, ha + 1)
    elif ch == "╠":  # up + down + right
        vline(va, 0, height)
        vline(vb, 0, ha + 1)
        vline(vb, hb, height)
        hline(ha, vb, width)
        hline(hb, vb, width)
    elif ch == "╣":  # up + down + left
        vline(vb, 0, height)
        vline(va, 0, ha + 1)
        vline(va, hb, height)
        hline(ha, 0, va + 1)
        hline(hb, 0, va + 1)
    elif ch == "╦":  # left + right + down
        hline(ha, 0, width)
        hline(hb, 0, va + 1)
        hline(hb, vb, width)
        vline(va, hb, height)
        vline(vb, hb, height)
    elif ch == "╩":  # left + right + up
        hline(ha, 0, va + 1)
        hline(ha, vb, width)
        hline(hb, 0, width)
        vline(va, 0, ha + 1)
        vline(vb, 0, ha + 1)
    elif ch == "╬":  # all four arms
        hline(ha, 0, va + 1)
        hline(ha, vb, width)
        hline(hb, 0, va + 1)
        hline(hb, vb, width)
        vline(va, 0, height)
        vline(vb, 0, height)
    else:  # pragma: no cover - guarded by BOX_DOUBLE_CHARS
        raise AssertionError(ch)
    return bytes(pixels)


def font_advance(font: ImageFont.FreeTypeFont, ch: str) -> int:
    return max(1, int(font.getlength(ch) + 0.5))


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 16), b""):
            digest.update(chunk)
    return digest.hexdigest()


def render_atlas_png(glyphs: List[GlyphMask]) -> Tuple[Tuple[int, int], bytes]:
    """Shelf-pack 8-bit alpha masks into a 256 px wide grayscale PNG."""
    sheet_pixels = Image.new("L", (ATLAS_WIDTH, 4096), 0)
    cursor_x = GLYPH_MARGIN
    cursor_y = GLYPH_MARGIN
    row_height = 0
    for glyph in glyphs:
        if glyph.width == 0 or glyph.height == 0:
            glyph.atlas_rect = None
            continue
        if cursor_x + glyph.width + GLYPH_MARGIN > ATLAS_WIDTH:
            cursor_x = GLYPH_MARGIN
            cursor_y += row_height + GLYPH_GAP
            row_height = 0
        glyph.atlas_rect = (cursor_x, cursor_y)
        sheet_pixels.paste(
            Image.frombytes("L", (glyph.width, glyph.height), glyph.alpha),
            (cursor_x, cursor_y),
        )
        cursor_x += glyph.width + GLYPH_GAP
        row_height = max(row_height, glyph.height)
    sheet_height = cursor_y + row_height + GLYPH_MARGIN
    assert sheet_height <= 4096, f"atlas height {sheet_height} exceeds 4096"
    sheet = sheet_pixels.crop((0, 0, ATLAS_WIDTH, sheet_height))
    buf = io.BytesIO()
    sheet.save(buf, format="PNG", optimize=True)
    return sheet.size, buf.getvalue()


def build_face(cfg: FaceCfg, font_dir: Path) -> FaceBuild:
    font_path = font_dir / cfg.font_file
    if not font_path.is_file():
        raise FileNotFoundError(f"missing font file: {font_path}")
    font = ImageFont.truetype(str(font_path), cfg.px)
    ascent, descent = font.getmetrics()
    line_height = ascent + descent
    mono_advance = font_advance(font, "M") if cfg.mono else None

    legacy_extras = LEGACY_MONO_EXTRA_SORTED if cfg.mono else LEGACY_SANS_EXTRA_SORTED
    all_extras = sorted(
        set(legacy_extras) | set(NEW_EXTRA_SORTED), key=ord
    )
    notdef = rasterize_font_glyph(font, "\U000F0000", ascent)

    data = bytearray()
    mask_owner: Dict[Tuple[int, int, bytes], GlyphMask] = {}
    generated: List[GlyphMask] = []
    dedup_saved_bytes = 0

    def make_glyph(ch: str) -> GlyphMask:
        if ch == "❯":
            glyph = synthesize_chevron(font, ascent, mono_advance, cfg.bold)
        elif ch in BOX_SINGLE_ARMS or ch in BOX_DOUBLE_CHARS:
            assert mono_advance is not None, "box drawing is Mono-only"
            alpha = synthesize_box_glyph(ch, mono_advance, line_height)
            glyph = GlyphMask(
                ch,
                mono_advance,
                line_height,
                0,
                0,
                mono_advance,
                alpha,
                "synth-box",
            )
        else:
            glyph = rasterize_font_glyph(font, ch, ascent)
            if (
                glyph.width > 0
                and glyph.alpha == notdef.alpha
                and (glyph.width, glyph.height) == (notdef.width, notdef.height)
            ):
                raise ValueError(
                    f"{cfg.font_file} {cfg.px}px has no glyph for "
                    f"{ch!r} (U+{ord(ch):04X})"
                )
            glyph.advance = font_advance(font, ch)
        if mono_advance is not None:
            glyph.advance = mono_advance

        glyph.packed = pack4(glyph.alpha, glyph.width, glyph.height)
        if glyph.width and glyph.height:
            assert glyph.y_off >= 0
            assert glyph.y_off + glyph.height <= line_height, (
                f"{cfg.ident}: {ch!r} leaves line box"
            )
        assert glyph.advance <= 0xFF and -128 <= glyph.x_off <= 127
        assert -128 <= glyph.y_off <= 127
        assert 0 <= glyph.width <= 255 and 0 <= glyph.height <= 255
        generated.append(glyph)
        return glyph

    # Legacy glyphs first, in the exact order of the original generator, so
    # their packed data and absolute offsets stay byte-identical.
    legacy_chars = ASCII_CHARS + legacy_extras
    for ch in legacy_chars:
        glyph = make_glyph(ch)
        glyph.offset = len(data)
        glyph.added_bytes = len(glyph.packed)
        data.extend(glyph.packed)
        if glyph.width and glyph.height:
            mask_owner.setdefault((glyph.width, glyph.height, glyph.packed), glyph)
    legacy_bytes_4 = len(data)

    # New Cyrillic/Russian glyphs: share a mask offset with an existing glyph
    # when the cropped 4-bit mask is pixel-identical (e.g. А/A, В/B, Е/E at
    # small sizes).  Only unique masks are appended; old bytes never move.
    new_chars = sorted(
        set(NEW_EXTRA_SORTED) - set(legacy_extras), key=ord
    )
    for ch in new_chars:
        glyph = make_glyph(ch)
        key = (glyph.width, glyph.height, glyph.packed)
        owner = mask_owner.get(key) if glyph.width and glyph.height else None
        if owner is not None:
            glyph.offset = owner.offset
            glyph.added_bytes = 0
            glyph.shared_with = owner.ch
            dedup_saved_bytes += len(glyph.packed)
        else:
            glyph.offset = len(data)
            glyph.added_bytes = len(glyph.packed)
            data.extend(glyph.packed)
            if glyph.width and glyph.height:
                mask_owner[key] = glyph
    new_unique_bytes_4 = len(data) - legacy_bytes_4

    assert len(data) <= 0xFFFF, f"{cfg.ident}: face data exceeds u16 offsets"
    for glyph in generated:
        assert glyph.offset <= 0xFFFF, f"{cfg.ident}: glyph offset overflows u16"

    # Public table order: ASCII, then all extras sorted by code point.
    by_char = {glyph.ch: glyph for glyph in generated}
    all_chars = ASCII_CHARS + all_extras
    assert len(by_char) == len(all_chars) == len(generated)
    glyphs = [by_char[ch] for ch in all_chars]
    extras = [ord(ch) for ch in all_extras]
    assert extras == sorted(set(extras))
    assert not (set(extras) & set(range(ASCII_START, ASCII_END + 1)))
    for required in set(RUSSIAN_ALPHABET) | set(RUSSIAN_PUNCTUATION):
        assert ord(required) in extras, f"{cfg.ident}: missing required {required!r}"

    bitmap_bytes_8 = sum(g.width * g.height for g in glyphs if g.width)
    atlas_size, atlas_png = render_atlas_png(glyphs)
    atlas_name = f"{cfg.ident.lower()}.png"

    return FaceBuild(
        cfg=cfg,
        ascent=ascent,
        descent=descent,
        line_height=line_height,
        extras=extras,
        glyphs=glyphs,
        data=bytes(data),
        bitmap_bytes_4=len(data),
        bitmap_bytes_8=bitmap_bytes_8,
        legacy_bytes_4=legacy_bytes_4,
        new_unique_bytes_4=new_unique_bytes_4,
        dedup_saved_bytes=dedup_saved_bytes,
        atlas_size=atlas_size,
        atlas_path=f"artifacts/atlases/{atlas_name}",
        atlas_png=atlas_png,
    )


def rust_byte_array(name: str, data: bytes) -> str:
    if not data:
        return f"static {name}: [u8; 0] = [];"
    lines = [f"static {name}: [u8; {len(data)}] = ["]
    per_line = 24
    for i in range(0, len(data), per_line):
        chunk = data[i : i + per_line]
        lines.append("    " + "".join(f"0x{b:02x}," for b in chunk))
    lines.append("];")
    return "\n".join(lines)


def label_char(ch: str) -> str:
    cp = ord(ch)
    if cp < 0x7F:
        return f"U+{cp:04X} {ch!r}"
    return f"U+{cp:04X} {ch}"


def compute_totals(builds: List[FaceBuild]) -> Dict[str, int]:
    total_glyphs = sum(len(b.glyphs) for b in builds)
    total_data4 = sum(b.bitmap_bytes_4 for b in builds)
    total_data8 = sum(b.bitmap_bytes_8 for b in builds)
    total_metrics = total_glyphs * 8
    total_extras = sum(len(b.extras) * 4 for b in builds)
    # Face is 72 bytes (16 B name + 4 u8 + 4 B pad + 3 fat slices of 16 B);
    # the FACES array adds one 8-byte reference per face.
    total_faces = len(builds) * 72 + len(builds) * 8
    return {
        "faces": len(builds),
        "glyphs": total_glyphs,
        "bitmap4": total_data4,
        "bitmap8": total_data8,
        "metrics": total_metrics,
        "extras": total_extras,
        "face_tables": total_faces,
        "total4": total_data4 + total_metrics + total_extras + total_faces,
        "total8": total_data8 + total_metrics + total_extras + total_faces,
        "legacy_bitmap4": sum(b.legacy_bytes_4 for b in builds),
        "new_bitmap4": sum(b.new_unique_bytes_4 for b in builds),
        "dedup_saved": sum(b.dedup_saved_bytes for b in builds),
        "shared_masks": sum(
            1 for b in builds for g in b.glyphs if g.shared_with is not None
        ),
    }


def emit_rust(builds: List[FaceBuild], totals: Dict[str, int]) -> str:
    out: List[str] = []
    out.append(
        "// Generated by gen_fonts.py - do not edit by hand.\n"
        "//\n"
        "// Fonts: IBM Plex Sans / IBM Plex Mono (SIL OFL 1.1, reserved font\n"
        "// name \"Plex\"; see LICENSE-IBM-PLEX.txt). Glyph bitmaps are cropped\n"
        "// to their ink boxes and stored as 4-bit alpha, high nibble first,\n"
        "// each row padded to whole bytes. The blitter expands a nibble n to\n"
        "// n * 17 (0..=255). The 8-bit source masks are in artifacts/atlases/*.png.\n"
        "//\n"
        "// Coverage: printable ASCII 0x20..=0x7E, UI symbols, Russian Cyrillic\n"
        "// А-Я, а-я, Ё, ё and Russian punctuation № « » ₽ in every face; Mono\n"
        "// adds pixel-exact box drawing. Legacy ASCII/UI masks and offsets are\n"
        "// preserved byte-for-byte; new masks may share identical old masks.\n"
        "//\n"
        f"// {totals['faces']} faces, {totals['glyphs']} glyphs: "
        f"{totals['bitmap4']} B bitmaps (4-bit) + {totals['metrics']} B metrics + "
        f"{totals['extras']} B symbol maps + {totals['face_tables']} B face tables\n"
        f"// = {totals['total4']} B embedded ({totals['total8']} B if 8-bit).\n"
        f"// Legacy bitmap bytes: {totals['legacy_bitmap4']} B; added unique bytes: "
        f"{totals['new_bitmap4']} B; dedup saved {totals['dedup_saved']} B "
        f"across {totals['shared_masks']} shared masks.\n"
        "\n"
        "use crate::{Face, Glyph};\n"
    )
    for b in builds:
        ident = b.cfg.ident
        out.append(f"\n// ---- {b.cfg.label} {b.cfg.px}px ({b.cfg.font_file}) ----")
        out.append(
            f"// glyphs={len(b.glyphs)} bitmap4={b.bitmap_bytes_4} B "
            f"(legacy={b.legacy_bytes_4}, new_unique={b.new_unique_bytes_4}, "
            f"dedup_saved={b.dedup_saved_bytes}) bitmap8={b.bitmap_bytes_8} B "
            f"atlas={b.atlas_path}"
        )
        out.append(rust_byte_array(f"{ident}_DATA", b.data))
        extra_vals = ", ".join(f"0x{v:04x}" for v in b.extras)
        out.append(f"static {ident}_EXTRAS: [u32; {len(b.extras)}] = [{extra_vals}];")
        out.append("#[rustfmt::skip]")
        out.append(f"static {ident}_GLYPHS: [Glyph; {len(b.glyphs)}] = [")
        for glyph in b.glyphs:
            suffix = ""
            if glyph.source != "font":
                suffix = f" [{glyph.source}]"
            elif glyph.shared_with is not None:
                suffix = f" [mask={glyph.shared_with}]"
            out.append(
                f"    Glyph::new({glyph.x_off}, {glyph.y_off}, {glyph.width}, "
                f"{glyph.height}, {glyph.advance}, {glyph.offset}), "
                f"// {label_char(glyph.ch)}{suffix}"
            )
        out.append("];")
        out.append(
            f"pub static {ident}: Face = Face {{\n"
            f"    name: \"{b.cfg.label} {b.cfg.px}\",\n"
            f"    px: {b.cfg.px},\n"
            f"    ascent: {b.ascent},\n"
            f"    descent: {b.descent},\n"
            f"    line_height: {b.line_height},\n"
            f"    glyphs: &{ident}_GLYPHS,\n"
            f"    extras: &{ident}_EXTRAS,\n"
            f"    data: &{ident}_DATA,\n"
            f"}};"
        )
    refs = ", ".join(f"&{b.cfg.ident}" for b in builds)
    out.append(
        f"\n/// Every baked face, in table order.\n"
        f"pub static FACES: [&Face; {len(builds)}] = [{refs}];\n"
    )
    return "\n".join(out)


def emit_manifest(
    builds: List[FaceBuild], totals: Dict[str, int], font_dir: Path
) -> str:
    font_files = sorted({cfg.font_file for cfg in FACES})
    font_sources = []
    for name in font_files:
        path = font_dir / name
        font_sources.append(
            {
                "file": name,
                "path": str(path),
                "sha256": sha256_file(path),
                "license": "SIL Open Font License 1.1 (Reserved Font Name 'Plex')",
                "copyright": "Copyright 2017-2018 IBM Corporation",
            }
        )
    faces_json = []
    for b in builds:
        glyphs_json = []
        for g in b.glyphs:
            glyphs_json.append(
                {
                    "code": ord(g.ch),
                    "char": g.ch,
                    "x_off": g.x_off,
                    "y_off": g.y_off,
                    "width": g.width,
                    "height": g.height,
                    "advance": g.advance,
                    "offset": g.offset,
                    "packed_bytes": len(g.packed),
                    "added_bytes": g.added_bytes,
                    "shared_with": g.shared_with,
                    "atlas_rect": list(g.atlas_rect) if g.atlas_rect else None,
                    "source": g.source,
                }
            )
        faces_json.append(
            {
                "id": b.cfg.ident,
                "name": f"{b.cfg.label} {b.cfg.px}",
                "font_file": b.cfg.font_file,
                "px": b.cfg.px,
                "ascent": b.ascent,
                "descent": b.descent,
                "line_height": b.line_height,
                "mono": b.cfg.mono,
                "glyph_count": len(b.glyphs),
                "bitmap_bytes_4bit": b.bitmap_bytes_4,
                "bitmap_bytes_8bit": b.bitmap_bytes_8,
                "legacy_bitmap_bytes_4bit": b.legacy_bytes_4,
                "new_unique_bitmap_bytes_4bit": b.new_unique_bytes_4,
                "dedup_saved_bytes": b.dedup_saved_bytes,
                "atlas": b.atlas_path,
                "atlas_size": list(b.atlas_size),
                "glyphs": glyphs_json,
            }
        )
    doc = {
        "generator": "type/gen_fonts.py",
        "description": (
            "IBM Plex alpha atlases for RustOS with real Russian Cyrillic "
            "(А-Я, а-я, Ё, ё) and Russian UI/FAT32 punctuation (№ « » ₽). "
            "PNGs are 8-bit coverage masks; Rust const tables store cropped "
            "4-bit alpha (nibble n -> n*17). Rows are padded to whole bytes, "
            "high nibble first."
        ),
        "font_license": "SIL Open Font License 1.1 (IBM Plex, reserved name 'Plex')",
        "font_dir": str(font_dir),
        "font_sources": font_sources,
        "ascii_range": [ASCII_START, ASCII_END],
        "required_coverage": {
            "russian_alphabet": RUSSIAN_ALPHABET,
            "russian_punctuation": RUSSIAN_PUNCTUATION,
            "alphabet_chars": len(RUSSIAN_ALPHABET),
        },
        "totals": totals,
        "faces": faces_json,
    }
    return json.dumps(doc, ensure_ascii=False, indent=1) + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--font-dir",
        type=Path,
        default=Path("/usr/share/fonts/truetype/ibm-plex"),
        help="directory holding the IBM Plex TTF files",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify checked-in outputs are byte-identical instead of writing",
    )
    args = parser.parse_args()

    builds = [build_face(cfg, args.font_dir) for cfg in FACES]
    totals = compute_totals(builds)
    rust_src = emit_rust(builds, totals)
    manifest = emit_manifest(builds, totals, args.font_dir)

    outputs: List[Tuple[Path, bytes]] = [
        (RUST_OUT, rust_src.encode("utf-8")),
        (MANIFEST_PATH, manifest.encode("utf-8")),
    ]
    for b in builds:
        outputs.append((ROOT / b.atlas_path, b.atlas_png))

    if args.check:
        failed = False
        for path, expected in outputs:
            if not path.is_file():
                print(f"MISSING {path.relative_to(ROOT)}", file=sys.stderr)
                failed = True
                continue
            actual = path.read_bytes()
            if actual != expected:
                print(
                    f"DIFF {path.relative_to(ROOT)}: on disk {len(actual)} B, "
                    f"regenerated {len(expected)} B",
                    file=sys.stderr,
                )
                failed = True
        if failed:
            raise SystemExit(1)
        print(
            f"check OK: {len(builds)} faces, {totals['glyphs']} glyphs, "
            f"{totals['total4']} B embedded (4-bit), "
            f"{totals['total8']} B if 8-bit"
        )
        return

    for path, data in outputs:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    print(f"font-dir: {args.font_dir}")
    for item in json.loads(manifest)["font_sources"]:
        print(f"source: {item['file']} sha256={item['sha256']}")
    print(f"{'face':<20} {'glyphs':>6} {'4-bit B':>8} {'new B':>6} "
          f"{'shared':>6} {'8-bit B':>8} {'atlas':>10} {'line':>4} "
          f"{'asc':>3} {'desc':>4} {'advA':>4}")
    for b in builds:
        mono_adv = b.glyphs[ord("A") - ASCII_START].advance
        shared = sum(1 for g in b.glyphs if g.shared_with is not None)
        print(
            f"{b.cfg.ident:<20} {len(b.glyphs):>6} {b.bitmap_bytes_4:>8} "
            f"{b.new_unique_bytes_4:>6} {shared:>6} {b.bitmap_bytes_8:>8} "
            f"{b.atlas_size[0]}x{b.atlas_size[1]:<5} {b.line_height:>4} "
            f"{b.ascent:>3} {b.descent:>4} {mono_adv:>4}"
        )
    print(
        f"TOTAL: {totals['faces']} faces, {totals['glyphs']} glyphs, "
        f"4-bit bitmaps {totals['bitmap4']} B "
        f"(legacy {totals['legacy_bitmap4']} B + new unique {totals['new_bitmap4']} B; "
        f"dedup saved {totals['dedup_saved']} B over {totals['shared_masks']} masks), "
        f"8-bit bitmaps {totals['bitmap8']} B, metrics {totals['metrics']} B, "
        f"symbol maps {totals['extras']} B, face tables {totals['face_tables']} B"
    )
    print(
        f"Embedded tables: {totals['total4']} B ({totals['total4']/1024:.1f} KiB) "
        f"at 4-bit; {totals['total8']} B ({totals['total8']/1024:.1f} KiB) at 8-bit"
    )
    print(f"wrote {RUST_OUT.relative_to(ROOT)} ({len(rust_src.encode())} B source)")
    print(f"wrote {MANIFEST_PATH.relative_to(ROOT)} and {len(builds)} atlas PNGs")


if __name__ == "__main__":
    main()
