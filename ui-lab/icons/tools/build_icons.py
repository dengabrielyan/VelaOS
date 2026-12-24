#!/usr/bin/env python3
"""Build the RustOS UI Lab icon set.

Generates:
  svg/*.svg                 clean, tintable 24x24 SVG sources
  png/16|20|24/*.png        native-size RGBA reference rasters (ivory tint)
  png/hi-res/*.png          256x256 RGBA reference rasters (ivory tint)
  png/contact-sheet.png     2400x1800 labeled contact sheet
  png/optical-sizes.png     native 16/20/24 px rasters, zoomed 4x nearest
  masks/*.alpha             raw 24x24 8-bit coverage masks (576 bytes each)
  masks/manifest.json       per-glyph metadata, checksums and bounds
  rust/icons.rs             self-contained no_std module + unit tests

Requires: python3 + Pillow, and google-chrome/chromium for vector rasterization.
The Rust crate itself has zero dependencies.
"""

from __future__ import annotations

import base64
import hashlib
import io
import json
import math
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
GRID = 24
IVORY = (0xF4, 0xEF, 0xE6)
GROUP_LABEL = {
    "core": "CORE",
    "files": "FILES",
    "devices": "DISPLAY & DEVICES",
    "nav": "WINDOWS & NAV",
}
GROUP_ACCENT = {
    "core": "#FF8D5C",
    "files": "#82CBFF",
    "devices": "#7EE0BE",
    "nav": "#FFD37A",
}
# Spec alt-names surfaced on the specimen cards (the Rust API accepts all aliases).
PRIMARY_ALIAS = {
    "launcher": "grid",
    "files": "folder",
    "settings": "gear",
    "about": "info",
    "display": "screen",
    "cpu": "chip",
}


def fmt(value: float) -> str:
    return f"{value:.2f}".rstrip("0").rstrip(".")


def rounded_polygon(points: list[tuple[float, float]], radius: float) -> str:
    """Closed polygon with quadratic-rounded corners, formatted as an SVG path."""
    n = len(points)
    corners = []
    for i in range(n):
        prev_pt = points[(i - 1) % n]
        pt = points[i]
        next_pt = points[(i + 1) % n]
        v0 = (prev_pt[0] - pt[0], prev_pt[1] - pt[1])
        v1 = (next_pt[0] - pt[0], next_pt[1] - pt[1])
        l0 = math.hypot(*v0)
        l1 = math.hypot(*v1)
        d = min(radius, l0 * 0.4, l1 * 0.4)
        a = (pt[0] + v0[0] / l0 * d, pt[1] + v0[1] / l0 * d)
        b = (pt[0] + v1[0] / l1 * d, pt[1] + v1[1] / l1 * d)
        corners.append((a, pt, b))
    out = [f"M{fmt(corners[0][0][0])} {fmt(corners[0][0][1])}"]
    for i, (a, pt, b) in enumerate(corners):
        if i > 0:
            out.append(f"L{fmt(a[0])} {fmt(a[1])}")
        out.append(f"Q{fmt(pt[0])} {fmt(pt[1])} {fmt(b[0])} {fmt(b[1])}")
    out.append("Z")
    return " ".join(out)


def gear_path() -> str:
    cx = cy = 12.0
    outer_r = 8.45
    root_r = 6.35
    pts: list[tuple[float, float]] = []
    for k in range(8):
        base = k * 45.0 - 90.0
        for delta, radius in ((-14.0, root_r), (-7.0, outer_r), (7.0, outer_r), (14.0, root_r)):
            angle = math.radians(base + delta)
            pts.append((cx + radius * math.cos(angle), cy + radius * math.sin(angle)))
    return rounded_polygon(pts, 0.55)


def warning_triangle_path() -> str:
    return rounded_polygon([(12.0, 4.1), (20.85, 19.45), (3.15, 19.45)], 2.1)


@dataclass(frozen=True)
class Glyph:
    name: str
    aliases: tuple[str, ...]
    group: str
    body: str
    stroke: float = 2.0
    note: str = ""


def glyph(name: str, group: str, body: str, *, aliases: Iterable[str] = (), stroke: float = 2.0, note: str = "") -> Glyph:
    cleaned = "\n".join("  " + line.strip() for line in body.strip().splitlines() if line.strip())
    return Glyph(name, tuple(aliases), group, cleaned, stroke, note)


GLYPHS: list[Glyph] = [
    # ---------------------------------------------------------------- core 01-06
    glyph(
        "launcher",
        "core",
        """
        <rect x="3.55" y="3.55" width="6.5" height="6.5" rx="2.05"/>
        <rect x="13.95" y="3.55" width="6.5" height="6.5" rx="2.05"/>
        <rect x="3.55" y="13.95" width="6.5" height="6.5" rx="2.05"/>
        <rect x="13.95" y="13.95" width="6.5" height="6.5" rx="2.05"/>
        <rect x="13" y="2.6" width="8.4" height="8.4" rx="2.95" fill="currentColor" stroke="none"/>
        """,
        aliases=("grid", "apps"),
        stroke=1.9,
        note="One solid tile is the set's recurring launch signature.",
    ),
    glyph(
        "files",
        "files",
        """
        <path d="M3.25 7.45C3.25 6.1 4.35 5 5.7 5h3c.68 0 1.33.27 1.81.75l.89.89c.34.34.8.53 1.28.53h5.62c1.35 0 2.45 1.1 2.45 2.45v6.68c0 1.35-1.1 2.45-2.45 2.45H5.7c-1.35 0-2.45-1.1-2.45-2.45V7.45Z"/>
        """,
        aliases=("folder", "file-manager"),
        stroke=1.85,
        note="Rounded file folder with a deep tab and generous counter.",
    ),
    glyph(
        "terminal",
        "core",
        """
        <path d="M4.75 6.75 10.25 12l-5.5 5.25"/>
        <path d="M13 17.25h6.25"/>
        """,
        stroke=2,
        note="Prompt chevron with a horizontal cursor bar.",
    ),
    glyph(
        "settings",
        "devices",
        f"""
        <path d="{gear_path()}" stroke-width="1.75"/>
        <circle cx="12" cy="12" r="2.85" stroke-width="1.8"/>
        """,
        aliases=("gear", "preferences"),
        stroke=1.75,
        note="Eight-tooth gear with softened roots and a round bore.",
    ),
    glyph(
        "about",
        "devices",
        """
        <circle cx="12" cy="12" r="8.5"/>
        <circle cx="12" cy="8.15" r="1.05" fill="currentColor" stroke="none"/>
        <path d="M12 11.5v5" stroke-width="2"/>
        """,
        aliases=("info", "information"),
        stroke=1.9,
        note="Circular information mark; the dot is optically centered over the stem.",
    ),
    glyph(
        "search",
        "core",
        """
        <circle cx="10.5" cy="10.5" r="6.5"/>
        <path d="M15.3 15.3 20.25 20.25"/>
        """,
        stroke=2,
        note="Magnifier with a 45-degree handle.",
    ),
    # --------------------------------------------------------------- media 07-09
    glyph(
        "power",
        "core",
        """
        <path d="M12 3.25v8.25"/>
        <path d="M17.52 6.22A8.25 8.25 0 1 1 6.48 6.22"/>
        """,
        stroke=2,
        note="Open 276-degree ring with a stem that stops clear of the gap.",
    ),
    glyph(
        "volume",
        "core",
        """
        <path d="M3.25 10.5c0-.55.45-1 1-1H6c.4 0 .78-.16 1.07-.45L10.95 5.2c.62-.62 1.65-.18 1.65.7v12.2c0 .88-1.03 1.32-1.65.7L7.07 14.95c-.29-.29-.67-.45-1.07-.45H4.25c-.55 0-1-.45-1-1v-3Z"/>
        <path d="M15.1 9.3c1.7 0 2.6 1.15 2.6 2.7s-.9 2.7-2.6 2.7"/>
        <path d="M17.6 6.75c2.25 0 3.4 1.9 3.4 5.25s-1.15 5.25-3.4 5.25"/>
        """,
        stroke=1.9,
        note="Speaker cone with two rounded sound waves.",
    ),
    glyph(
        "display",
        "devices",
        """
        <rect x="3.25" y="3.75" width="17.5" height="12.5" rx="2.5"/>
        <path d="M12 16.25v4.25M8.5 20.5h7"/>
        """,
        aliases=("screen", "monitor"),
        stroke=1.9,
        note="Clean monitor panel on a centered stem and foot.",
    ),
    # ------------------------------------------------------------ window + chevrons
    glyph(
        "chevron-right",
        "nav",
        """
        <path d="m9 5.75 6.25 6.25L9 18.25"/>
        """,
        stroke=2,
        note="Optically centered right chevron.",
    ),
    glyph(
        "chevron-down",
        "nav",
        """
        <path d="m5.75 9 6.25 6.25L18.25 9"/>
        """,
        stroke=2,
        note="Exact transpose of chevron-right.",
    ),
    glyph(
        "close",
        "nav",
        """
        <path d="m6.25 6.25 11.5 11.5M17.75 6.25 6.25 17.75"/>
        """,
        aliases=("x",),
        stroke=2,
        note="Balanced 45-degree cross, 13.5 px outer span.",
    ),
    glyph(
        "minimize",
        "nav",
        """
        <path d="M5.5 12h13"/>
        """,
        stroke=2,
        note="Single centered rule; optical width matches the maximize square.",
    ),
    glyph(
        "maximize",
        "nav",
        """
        <rect x="5.25" y="5.25" width="13.5" height="13.5" rx="2.5"/>
        """,
        aliases=("maximise",),
        stroke=2,
        note="Rounded square window outline.",
    ),
    glyph(
        "restore",
        "nav",
        """
        <path d="M4.75 15V7.25C4.75 6.01 5.76 5 7 5h8"/>
        <rect x="8" y="8" width="11.25" height="11.25" rx="2.3"/>
        """,
        stroke=1.9,
        note="Rear outline tucked behind a front rounded window.",
    ),
    # -------------------------------------------------------------------- files
    glyph(
        "home",
        "files",
        """
        <path d="M3.5 10.5 12 3.75l8.5 6.75"/>
        <path d="M5.5 9.5v9c0 .97.78 1.75 1.75 1.75h9.5c.97 0 1.75-.78 1.75-1.75v-9"/>
        <path d="M9.5 20.25v-5.5c0-.69.56-1.25 1.25-1.25h2.5c.69 0 1.25.56 1.25 1.25v5.5"/>
        """,
        stroke=1.9,
        note="Pitched roof, rounded body and an arched doorway.",
    ),
    glyph(
        "documents",
        "files",
        """
        <path d="M8.5 6.75V5.75c0-1.24 1.01-2.25 2.25-2.25h6.5c1.24 0 2.25 1.01 2.25 2.25v9.75c0 1.24-1.01 2.25-2.25 2.25h-1.75"/>
        <rect x="4.5" y="6.75" width="10.75" height="13.5" rx="2.2"/>
        <path d="M7.4 11.25h5.4M7.4 15h3.8" stroke-width="1.75"/>
        """,
        stroke=1.8,
        note="Stacked sheets with two typographic rules on the front page.",
    ),
    glyph(
        "downloads",
        "files",
        """
        <path d="M12 3.75v10.25"/>
        <path d="m7.5 10.25 4.5 4.5 4.5-4.5"/>
        <path d="M4 16v2.25c0 1.24 1.01 2.25 2.25 2.25h11.5c1.24 0 2.25-1.01 2.25-2.25V16" stroke-width="1.9"/>
        """,
        stroke=2,
        note="Down arrow dropping into a rounded inbox tray.",
    ),
    glyph(
        "trash",
        "files",
        """
        <path d="M4.25 6.75h15.5"/>
        <path d="M9.25 6.75V5.5c0-.83.67-1.5 1.5-1.5h2.5c.83 0 1.5.67 1.5 1.5v1.25"/>
        <path d="M6.25 6.75 7.05 18.5c.08 1.15 1.03 2.05 2.18 2.05h5.54c1.15 0 2.1-.9 2.18-2.05l.8-11.75" stroke-width="1.85"/>
        <path d="M10.25 10.5v5.5M13.75 10.5v5.5" stroke-width="1.8"/>
        """,
        aliases=("delete", "bin"),
        stroke=1.9,
        note="Tapered bin with a separate lid and two fluted ribs.",
    ),
    glyph(
        "file-text",
        "files",
        """
        <path d="M13.5 3.75H7.25C6.01 3.75 5 4.76 5 6v12.25c0 1.24 1.01 2.25 2.25 2.25h9.5c1.24 0 2.25-1.01 2.25-2.25V9.25l-5.5-5.5Z"/>
        <path d="M13.5 3.75V7c0 1.24 1.01 2.25 2.25 2.25H19"/>
        <path d="M8.25 13h7.5M8.25 16.75h5.25"/>
        """,
        aliases=("file", "document"),
        stroke=1.85,
        note="Folded-corner page with two text rules.",
    ),
    # ------------------------------------------------------------------ devices
    glyph(
        "cpu",
        "devices",
        """
        <rect x="6.25" y="6.25" width="11.5" height="11.5" rx="2.6" stroke-width="1.8"/>
        <rect x="9.5" y="9.5" width="5" height="5" rx="1.25" stroke-width="1.75"/>
        <path d="M9 3.25v3M12 3.25v3M15 3.25v3M9 17.75v3M12 17.75v3M15 17.75v3M3.25 9h3M3.25 12h3M3.25 15h3M17.75 9h3M17.75 12h3M17.75 15h3" stroke-width="1.75"/>
        """,
        aliases=("chip", "processor"),
        stroke=1.75,
        note="Square die with twelve pin stubs and a centered core.",
    ),
    glyph(
        "mouse",
        "devices",
        """
        <rect x="6" y="3.25" width="12" height="17.5" rx="6"/>
        <path d="M12 6.75v3.25"/>
        """,
        aliases=("pointer",),
        stroke=1.9,
        note="Single capsule body with one short scroll-wheel rule.",
    ),
    glyph(
        "check",
        "nav",
        """
        <path d="m4.75 12.5 4.75 4.75L19.25 7.5"/>
        """,
        aliases=("ok", "tick"),
        stroke=2,
        note="Long rising check mark, optically weighted to the right.",
    ),
    glyph(
        "warning",
        "nav",
        f"""
        <path d="{warning_triangle_path()}"/>
        <path d="M12 9.2v4.1"/>
        <circle cx="12" cy="16.25" r="1.05" fill="currentColor" stroke="none"/>
        """,
        aliases=("alert", "caution"),
        stroke=1.9,
        note="Soft-cornered warning triangle with a dot-and-stem exclamation mark.",
    ),
    # -------------------------------------------------------------------- arrows
    glyph(
        "arrow-back",
        "nav",
        """
        <path d="M19.25 12H4.75"/>
        <path d="m10.25 6.5-5.5 5.5 5.5 5.5"/>
        """,
        aliases=("arrow-left", "back"),
        stroke=2,
        note="Left arrow; the forward and up variants are exact mirror/transpose.",
    ),
    glyph(
        "arrow-forward",
        "nav",
        """
        <path d="M4.75 12h14.5"/>
        <path d="m13.75 6.5 5.5 5.5-5.5 5.5"/>
        """,
        aliases=("arrow-right", "forward"),
        stroke=2,
        note="Exact horizontal mirror of arrow-back.",
    ),
    glyph(
        "arrow-up",
        "nav",
        """
        <path d="M12 19.25V4.75"/>
        <path d="m6.5 10.25 5.5-5.5 5.5 5.5"/>
        """,
        stroke=2,
        note="Exact diagonal transpose of arrow-back.",
    ),
    # ------------------------------------------------------------- desktop/window
    glyph(
        "desktop",
        "devices",
        """
        <rect x="3.25" y="4" width="17.5" height="16" rx="2.7" stroke-width="1.9"/>
        <path d="M3.25 8.25h17.5M8.75 8.25v11.75" stroke-width="1.9"/>
        <rect x="11.75" y="12.25" width="6.25" height="4.25" rx="1.3" stroke-width="1.75"/>
        """,
        aliases=("workspace", "overview"),
        stroke=1.9,
        note="Workspace overview: top bar, sidebar and a single content card.",
    ),
    glyph(
        "app-window",
        "devices",
        """
        <rect x="3.25" y="4.5" width="17.5" height="15" rx="2.6"/>
        <path d="M3.25 9.25h17.5"/>
        <circle cx="6.5" cy="6.9" r="0.85" fill="currentColor" stroke="none"/>
        <circle cx="9.5" cy="6.9" r="0.85" fill="currentColor" stroke="none"/>
        <circle cx="12.5" cy="6.9" r="0.85" fill="currentColor" stroke="none"/>
        """,
        aliases=("window", "application"),
        stroke=1.9,
        note="Window frame with title-bar rule and three title dots.",
    ),
]


def find_chrome() -> str:
    for candidate in (
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
    ):
        found = shutil.which(candidate)
        if found:
            return found
    raise RuntimeError("Chrome/Chromium not found; needed to rasterize SVG sources")


def chrome_screenshot(html: str, width: int, height: int, out_png: Path, workdir: Path) -> Image.Image:
    chrome = find_chrome()
    html_path = workdir / f"{out_png.stem}.html"
    html_path.write_text(html, encoding="utf-8")
    profile = workdir / f"profile-{out_png.stem}"
    profile.mkdir(exist_ok=True)
    # Chrome enforces a minimum headless viewport height; capture on a larger
    # viewport and crop the top-left `width x height` region (the page itself is
    # laid out at exactly `width x height`, anchored top-left).
    capture_w, capture_h = max(width, 900), max(height, 700)
    cmd = [
        chrome,
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu",
        "--hide-scrollbars",
        "--disable-extensions",
        "--force-device-scale-factor=1",
        "--default-background-color=00000000",
        f"--user-data-dir={profile}",
        f"--window-size={capture_w},{capture_h}",
        "--virtual-time-budget=1800",
        f"--screenshot={out_png}",
        html_path.as_uri(),
    ]
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0 or not out_png.exists():
        raise RuntimeError(f"Chrome screenshot failed for {out_png.name}:\n{proc.stderr[-2000:]}")
    image = Image.open(out_png).convert("RGB")
    if image.size[0] < width or image.size[1] < height:
        raise RuntimeError(f"Chrome produced {image.size}, smaller than {(width, height)} for {out_png.name}")
    if image.size != (width, height):
        image = image.crop((0, 0, width, height))
    return image


def svg_inline(g: Glyph, size: int, css_class: str = "") -> str:
    klass = f' class="{css_class}"' if css_class else ""
    return (
        f'<svg{klass} xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" '
        f'viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="{fmt(g.stroke)}" '
        f'stroke-linecap="round" stroke-linejoin="round" role="img" aria-label="{g.name}">\n'
        f"{g.body}\n</svg>"
    )


def svg_source(g: Glyph) -> str:
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        f'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" '
        f'fill="none" stroke="currentColor" stroke-width="{fmt(g.stroke)}" stroke-linecap="round" '
        f'stroke-linejoin="round" role="img" aria-label="{g.name}">\n'
        f"{g.body}\n"
        "</svg>\n"
    )


def render_coverage_grid(glyphs: list[Glyph], size: int, workdir: Path, label: str) -> dict[str, Image.Image]:
    """Render white-on-black glyph coverage at exact pixel size; returns 8-bit alpha images."""
    cols = 6
    rows = (len(glyphs) + cols - 1) // cols
    width, height = cols * size, rows * size
    cells = "\n".join(
        f'<div class="cell" style="color:#fff">{svg_inline(g, size)}</div>' for g in glyphs
    )
    html = f"""<!doctype html>
<meta charset="utf-8">
<style>
  html, body {{ margin: 0; width: {width}px; height: {height}px; overflow: hidden; background: #000; }}
  .grid {{ display: grid; grid-template-columns: repeat({cols}, {size}px); width: {width}px; }}
  .cell {{ width: {size}px; height: {size}px; overflow: hidden; background: #000; }}
  svg {{ display: block; }}
</style>
<div class="grid">{cells}</div>
"""
    shot = chrome_screenshot(html, width, height, workdir / f"coverage-{label}.png", workdir)
    out: dict[str, Image.Image] = {}
    for index, g in enumerate(glyphs):
        col, row = index % cols, index // cols
        crop = shot.crop((col * size, row * size, (col + 1) * size, (row + 1) * size))
        # White strokes on pure black: red channel is linear coverage.
        r, green, blue = crop.split()
        if r.tobytes() != green.tobytes() or r.tobytes() != blue.tobytes():
            max_delta = max(
                abs(a - b)
                for a, b in zip(r.tobytes(), green.tobytes())
            )
            if max_delta > 1:
                raise RuntimeError(f"Non-neutral coverage raster for {g.name} at {size}px")
        out[g.name] = r
    return out


def rgba_from_alpha(alpha: Image.Image, rgb: tuple[int, int, int]) -> Image.Image:
    rgba = Image.new("RGBA", alpha.size, (*rgb, 0))
    rgba.putalpha(alpha)
    return rgba


def png_bytes(image: Image.Image, optimize: bool = True) -> bytes:
    buffer = io.BytesIO()
    image.save(buffer, format="PNG", optimize=optimize)
    return buffer.getvalue()


def font_data_uri(path: str) -> str:
    raw = Path(path).read_bytes()
    return "data:font/ttf;base64," + base64.b64encode(raw).decode("ascii")


def build_contact_sheet(glyphs: list[Glyph], workdir: Path) -> Image.Image:
    width, height = 2400, 1800
    sg_bold = font_data_uri("/usr/share/fonts/truetype/space-grotesk/SpaceGrotesk-Bold.ttf")
    sg_medium = font_data_uri("/usr/share/fonts/truetype/space-grotesk/SpaceGrotesk-Medium.ttf")
    sg_regular = font_data_uri("/usr/share/fonts/truetype/space-grotesk/SpaceGrotesk-Regular.ttf")
    dm_mono = font_data_uri("/usr/share/fonts/truetype/dm-mono/DMMono-Medium.ttf")

    cards = []
    for index, g in enumerate(glyphs):
        accent = GROUP_ACCENT[g.group]
        alias = PRIMARY_ALIAS.get(g.name, "")
        alias_html = f'<span class="alias">{alias}</span>' if alias else ""
        cards.append(
            f"""
      <article class="card" style="--accent:{accent}">
        <div class="card-top"><span class="idx">{index + 1:02d}</span><span class="group">{GROUP_LABEL[g.group]}</span></div>
        <div class="stage">
          <div class="halo"></div>
          <div class="icon">{svg_inline(g, 96)}</div>
        </div>
        <div class="card-bottom"><span class="name">{g.name}</span>{alias_html}</div>
      </article>"""
        )

    cards.append(
        """
      <article class="card summary">
        <div class="card-top"><span class="idx">30</span><span class="group">SPECIMEN DATA</span></div>
        <div class="summary-main">
          <div class="big">29</div>
          <div class="summary-copy">
            <div class="sum-title">tint-ready glyphs</div>
            <div class="sum-sub">one 8-bit coverage mask per icon, rendered from the same 24 px vector master.</div>
          </div>
        </div>
        <div class="summary-foot">
          <div class="swatches">
            <span style="--c:#FF8D5C"></span><span style="--c:#82CBFF"></span><span style="--c:#7EE0BE"></span><span style="--c:#FFD37A"></span>
          </div>
          <div class="stat"><b>16,704 B</b><span>alpha data · 576 B / glyph</span></div>
        </div>
      </article>"""
    )

    optical_rows = []
    for size in (16, 20, 24):
        cells = "".join(
            f'<div class="opt-cell" style="height:{size + 10}px">{svg_inline(g, size)}</div>' for g in glyphs
        )
        optical_rows.append(
            f'<div class="opt-row"><div class="opt-size">{size}<small>px</small></div><div class="opt-icons">{cells}</div></div>'
        )

    html = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  @font-face {{ font-family: 'SG'; src: url('{sg_bold}') format('truetype'); font-weight: 700; }}
  @font-face {{ font-family: 'SG'; src: url('{sg_medium}') format('truetype'); font-weight: 500; }}
  @font-face {{ font-family: 'SG'; src: url('{sg_regular}') format('truetype'); font-weight: 400; }}
  @font-face {{ font-family: 'DM'; src: url('{dm_mono}') format('truetype'); font-weight: 500; }}
  * {{ box-sizing: border-box; }}
  html, body {{ margin: 0; width: {width}px; height: {height}px; overflow: hidden; }}
  body {{
    position: relative; color: #F4EFE6; font-family: 'SG', sans-serif; background: #090E16;
    -webkit-font-smoothing: antialiased;
  }}
  .bg {{
    position: absolute; inset: 0;
    background:
      radial-gradient(1050px 720px at 4% -8%, rgba(255,141,92,.19), transparent 62%),
      radial-gradient(1000px 760px at 102% 104%, rgba(126,224,190,.11), transparent 64%),
      radial-gradient(700px 500px at 80% 0%, rgba(130,203,255,.07), transparent 70%),
      linear-gradient(150deg, #0D141F 0%, #090E16 50%, #0B1019 100%);
  }}
  .grid-lines {{
    position: absolute; inset: 0;
    background-image:
      linear-gradient(rgba(244,239,230,.027) 1px, transparent 1px),
      linear-gradient(90deg, rgba(244,239,230,.027) 1px, transparent 1px);
    background-size: 48px 48px;
    -webkit-mask-image: linear-gradient(to bottom, transparent 0, #000 16%, #000 88%, transparent 100%);
    mask-image: linear-gradient(to bottom, transparent 0, #000 16%, #000 88%, transparent 100%);
  }}
  .grain {{
    position: absolute; inset: 0; opacity: .18; mix-blend-mode: soft-light;
    background-image: url("data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='160' height='160'><filter id='n'><feTurbulence type='fractalNoise' baseFrequency='.85' numOctaves='2' stitchTiles='stitch'/><feColorMatrix values='0 0 0 0 1 0 0 0 0 1 0 0 0 0 1 0 0 0 .5 0'/></filter><rect width='100%' height='100%' filter='url(%23n)'/></svg>");
  }}
  .page {{ position: relative; padding: 54px 84px 0; width: {width}px; height: {height}px; }}
  .overline {{
    display: flex; align-items: center; justify-content: space-between;
    font-family: 'DM'; font-size: 14px; letter-spacing: .22em; text-transform: uppercase;
    color: rgba(244,239,230,.50); padding-bottom: 16px; border-bottom: 1px solid rgba(244,239,230,.10);
  }}
  .overline .brand {{ display: inline-flex; align-items: center; gap: 12px; color: #FF9A6D; }}
  .overline .brand i {{ width: 9px; height: 9px; border-radius: 50%; background: #FF8D5C; box-shadow: 0 0 18px rgba(255,141,92,.8); }}
  .hero {{ display: flex; align-items: flex-end; justify-content: space-between; padding-top: 24px; height: 164px; }}
  h1 {{
    margin: 0; font-weight: 700; font-size: 86px; line-height: .96; letter-spacing: -.052em;
    color: #F7F3EB;
  }}
  h1 span {{ color: #FF8D5C; }}
  .hero-left p {{
    margin: 14px 0 0 4px; font-size: 19px; line-height: 1.42; color: rgba(244,239,230,.60); letter-spacing: -.01em;
    max-width: 1180px; white-space: nowrap;
  }}
  .spec-grid {{
    display: grid; grid-template-columns: repeat(4, auto); gap: 0; align-items: stretch;
    padding-bottom: 6px;
  }}
  .spec {{
    padding: 0 26px; border-left: 1px solid rgba(244,239,230,.12);
  }}
  .spec:last-child {{ padding-right: 0; }}
  .spec b {{ display: block; font-size: 27px; font-weight: 500; color: #F4EFE6; letter-spacing: -.025em; line-height: 1.1; }}
  .spec span {{ display: block; margin-top: 7px; font-family: 'DM'; font-size: 10.5px; letter-spacing: .14em; color: rgba(244,239,230,.44); text-transform: uppercase; white-space: nowrap; }}
  .cards {{
    margin-top: 24px; display: grid; grid-template-columns: repeat(6, 1fr); gap: 22px;
  }}
  .card {{
    position: relative; height: 224px; border-radius: 24px; padding: 18px 20px 16px;
    background: linear-gradient(152deg, rgba(26,36,53,.90), rgba(14,21,33,.92));
    border: 1px solid rgba(244,239,230,.075);
    box-shadow: inset 0 1px 0 rgba(255,255,255,.045), 0 22px 38px -26px rgba(0,0,0,.9);
    overflow: hidden;
  }}
  .card::after {{
    content: ''; position: absolute; left: 20px; right: 20px; bottom: 0; height: 1px;
    background: linear-gradient(90deg, transparent, color-mix(in srgb, var(--accent) 38%, transparent), transparent);
    opacity: .55;
  }}
  .card-top {{ display: flex; justify-content: space-between; align-items: center; font-family: 'DM'; font-size: 11px; letter-spacing: .16em; }}
  .idx {{ color: var(--accent); }}
  .group {{ color: rgba(244,239,230,.34); font-size: 10px; }}
  .stage {{ position: relative; height: 132px; display: flex; align-items: center; justify-content: center; }}
  .halo {{
    position: absolute; width: 114px; height: 114px; border-radius: 50%;
    background: radial-gradient(circle, color-mix(in srgb, var(--accent) 18%, transparent) 0%, transparent 68%);
    filter: blur(2px);
  }}
  .icon {{ position: relative; width: 98px; height: 98px; display: flex; align-items: center; justify-content: center; color: #F4EFE6; filter: drop-shadow(0 8px 17px rgba(0,0,0,.38)); }}
  .icon svg {{ display: block; overflow: visible; }}
  .card-bottom {{ display: flex; align-items: baseline; justify-content: space-between; gap: 10px; margin-top: 2px; }}
  .name {{ font-size: 25px; font-weight: 500; letter-spacing: -.025em; color: #F4EFE6; line-height: 1; white-space: nowrap; }}
  .alias {{ font-family: 'DM'; font-size: 10.5px; color: rgba(244,239,230,.36); letter-spacing: .02em; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }}
  .summary {{
    background:
      radial-gradient(300px 180px at 85% 0%, rgba(255,141,92,.17), transparent 70%),
      linear-gradient(152deg, rgba(31,39,54,.94), rgba(15,21,32,.94));
    border-color: rgba(255,141,92,.22);
  }}
  .summary::after {{ background: linear-gradient(90deg, transparent, rgba(255,141,92,.6), transparent); opacity: .8; }}
  .summary .idx {{ color: #FF9A6D; }}
  .summary-main {{ display: flex; align-items: center; gap: 18px; height: 136px; padding-top: 2px; }}
  .big {{ font-size: 98px; font-weight: 700; line-height: .9; letter-spacing: -.06em; color: #FF9A6D; }}
  .sum-title {{ font-size: 23px; font-weight: 500; letter-spacing: -.025em; line-height: 1.1; }}
  .sum-sub {{ margin-top: 8px; font-size: 13px; line-height: 1.36; color: rgba(244,239,230,.50); }}
  .summary-foot {{ display: flex; align-items: center; justify-content: space-between; margin-top: 2px; }}
  .swatches {{ display: flex; gap: 6px; }}
  .swatches span {{ width: 11px; height: 11px; border-radius: 50%; background: var(--c); box-shadow: 0 0 12px color-mix(in srgb, var(--c) 50%, transparent); }}
  .stat {{ text-align: right; }}
  .stat b {{ display: block; font-family: 'DM'; font-size: 12px; color: #F4EFE6; letter-spacing: .02em; }}
  .stat span {{ display: block; margin-top: 3px; font-family: 'DM'; font-size: 9.5px; color: rgba(244,239,230,.36); letter-spacing: .02em; }}
  .optical {{
    margin-top: 24px; height: 196px; border-radius: 26px; padding: 22px 26px 20px;
    background: linear-gradient(150deg, rgba(20,29,43,.82), rgba(11,17,27,.88));
    border: 1px solid rgba(244,239,230,.075);
    display: grid; grid-template-columns: 214px 1fr; gap: 22px;
    box-shadow: inset 0 1px 0 rgba(255,255,255,.035);
  }}
  .opt-head {{ display: flex; flex-direction: column; justify-content: center; border-right: 1px solid rgba(244,239,230,.09); padding-right: 22px; }}
  .opt-kicker {{ font-family: 'DM'; font-size: 10.5px; letter-spacing: .18em; color: #FF9A6D; text-transform: uppercase; }}
  .opt-head h2 {{ margin: 9px 0 7px; font-size: 27px; font-weight: 500; letter-spacing: -.03em; line-height: 1; }}
  .opt-head p {{ margin: 0; font-size: 12.5px; line-height: 1.42; color: rgba(244,239,230,.45); }}
  .opt-rows {{ display: flex; flex-direction: column; justify-content: center; gap: 3px; min-width: 0; }}
  .opt-row {{ display: flex; align-items: center; gap: 12px; height: 42px; }}
  .opt-size {{ width: 38px; flex: none; font-family: 'DM'; font-size: 12px; color: rgba(244,239,230,.55); text-align: right; }}
  .opt-size small {{ font-size: 9px; color: rgba(244,239,230,.30); margin-left: 2px; }}
  .opt-icons {{ flex: 1; display: grid; grid-template-columns: repeat(29, 1fr); align-items: center; justify-items: center; }}
  .opt-cell {{ display: flex; align-items: center; justify-content: center; color: #F4EFE6; }}
  .opt-cell svg {{ display: block; }}
  .footer {{
    margin-top: 16px; display: flex; justify-content: space-between; align-items: center;
    font-family: 'DM'; font-size: 10.5px; letter-spacing: .12em; color: rgba(244,239,230,.32); text-transform: uppercase;
  }}
  .footer b {{ color: rgba(244,239,230,.55); font-weight: 500; }}
</style>
</head>
<body>
  <div class="bg"></div>
  <div class="grid-lines"></div>
  <div class="grain"></div>
  <main class="page">
    <div class="overline">
      <span class="brand"><i></i>RustOS · UI Lab · Iconography</span>
      <span>Glyph specimen — rev 1.0</span>
    </div>
    <section class="hero">
      <div class="hero-left">
        <h1>RustOS icons<span>.</span></h1>
        <p>A cohesive 29-glyph system for the 1024 × 768 desktop.<br>Drawn on a 24 px grid with rounded 1.75–2 px strokes and a single tintable ink.</p>
      </div>
      <div class="spec-grid">
        <div class="spec"><b>24 px</b><span>Design grid</span></div>
        <div class="spec"><b>1.75–2 px</b><span>Rounded stroke</span></div>
        <div class="spec"><b>29</b><span>Tintable glyphs</span></div>
        <div class="spec"><b>16,704 B</b><span>Alpha data</span></div>
      </div>
    </section>
    <section class="cards">
      {''.join(cards)}
    </section>
    <section class="optical">
      <div class="opt-head">
        <div class="opt-kicker">Optical check</div>
        <h2>16 / 20 / 24 px</h2>
        <p>Native raster sizes, shown 1:1. Every glyph keeps an open counter and a recognizable silhouette.</p>
      </div>
      <div class="opt-rows">
        {''.join(optical_rows)}
      </div>
    </section>
    <div class="footer">
      <span><b>RustOS UI Lab · icons</b> — SVG masters · PNG references · no_std Rust masks</span>
      <span>Tint with currentColor / 8-bit alpha · 16,704 bytes total</span>
    </div>
  </main>
</body>
</html>
"""
    out_path = workdir / "contact-sheet.png"
    return chrome_screenshot(html, width, height, out_path, workdir)


def rust_source(glyphs: list[Glyph], masks: dict[str, bytes]) -> str:
    enum_names = {
        "launcher": "Launcher",
        "files": "Files",
        "terminal": "Terminal",
        "settings": "Settings",
        "about": "About",
        "search": "Search",
        "power": "Power",
        "volume": "Volume",
        "display": "Display",
        "chevron-right": "ChevronRight",
        "chevron-down": "ChevronDown",
        "close": "Close",
        "minimize": "Minimize",
        "maximize": "Maximize",
        "restore": "Restore",
        "home": "Home",
        "documents": "Documents",
        "downloads": "Downloads",
        "trash": "Trash",
        "file-text": "FileText",
        "cpu": "Cpu",
        "mouse": "Mouse",
        "check": "Check",
        "warning": "Warning",
        "arrow-back": "ArrowBack",
        "arrow-forward": "ArrowForward",
        "arrow-up": "ArrowUp",
        "desktop": "Desktop",
        "app-window": "AppWindow",
    }
    g = GRID
    count = len(glyphs)
    assert count == 29
    enum_variants = "\n".join(
        f"    {enum_names[x.name]} = {i}," for i, x in enumerate(glyphs)
    )
    all_list = ", ".join(f"Icon::{enum_names[x.name]}" for x in glyphs)
    name_arms = "\n".join(
        f'            Icon::{enum_names[x.name]} => "{x.name}",' for x in glyphs
    )
    alias_arms = []
    for x in glyphs:
        if x.aliases:
            joined = ", ".join(f'"{a}"' for a in x.aliases)
            alias_arms.append(f"            Icon::{enum_names[x.name]} => &[{joined}],")
        else:
            alias_arms.append(f"            Icon::{enum_names[x.name]} => &[],")
    alias_block = "\n".join(alias_arms)

    table_blocks = []
    for i, x in enumerate(glyphs):
        mask = masks[x.name]
        rows = []
        for y in range(g):
            rows.append("        " + ", ".join(f"{v:3d}" for v in mask[y * g : (y + 1) * g]) + ",")
        table_blocks.append(
            f"    // {i:02d}: {x.name}\n    [\n" + "\n".join(rows) + "\n    ],"
        )
    glyph_table = "\n".join(table_blocks)

    template = r'''//! RustOS interface icon set — 29 tint-ready 24x24 glyphs as 8-bit alpha masks.
//!
//! Self-contained, `no_std`, zero dependencies. Copy this file into
//! `outputs/rustos/gui/src/icons.rs`, add `mod icons;` to `gui/src/lib.rs`, and
//! call it from `paint.rs` (see the icon set's README for a ready-made helper).
//!
//! Storage: 29 glyphs x 24 x 24 one-byte coverage samples, row-major with the
//! origin at the top-left. Only coverage is stored; every glyph takes its colour
//! from the caller, so the same mask works on dark panels, light dialogs, accent
//! buttons and pressed/hover states.
//!
//! ```ignore
//! use crate::icons::{draw_icon, Icon};
//!
//! draw_icon(Icon::Terminal, x as i32, y as i32, |px, py, coverage| {
//!     // px/py are absolute pixel coordinates; coverage is 1..=255.
//!     // Clip to the surface and blend fg over bg with `blend_channel`.
//! });
//! ```
//!
//! Data size: `29 * 24 * 24 = 16,704` bytes of glyph coverage, plus the small
//! name table (kept in read-only memory; no heap allocation anywhere).

/// Width and height of the master icon grid in pixels.
pub const SIZE: usize = 24;
/// Height of the master icon grid in pixels (alias of [`SIZE`]).
pub const HEIGHT: usize = SIZE;
/// Width of the master icon grid in pixels (alias of [`SIZE`]).
pub const WIDTH: usize = SIZE;
/// Number of glyphs in the set.
pub const GLYPH_COUNT: usize = @@COUNT@@;
/// Bytes per glyph: `24 * 24` single-channel coverage samples.
pub const GLYPH_BYTES: usize = SIZE * SIZE;
/// Total glyph alpha data in bytes (`29 * 576 = 16,704`).
pub const DATA_BYTES: usize = GLYPH_COUNT * GLYPH_BYTES;

/// One glyph in the RustOS set, in canonical contact-sheet order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Icon {
@@ENUM_VARIANTS@@
}

impl Icon {
    /// Every glyph, in canonical order.
    pub const ALL: [Icon; GLYPH_COUNT] = [@@ALL_LIST@@];

    /// Stable index in `0..GLYPH_COUNT`, matching the mask table order.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Canonical lower-case glyph name (matches `svg/<name>.svg`).
    pub const fn name(self) -> &'static str {
        match self {
@@NAME_ARMS@@
        }
    }

    /// Alternative names accepted by [`Icon::from_name`].
    pub const fn aliases(self) -> &'static [&'static str] {
        match self {
@@ALIAS_ARMS@@
        }
    }

    /// Resolve a glyph by canonical name or alias.
    ///
    /// Lookup is ASCII case-insensitive, treats `_` and `-` as equivalent,
    /// and ignores leading/trailing ASCII whitespace. Returns `None` for an
    /// unknown name or non-ASCII input.
    pub fn from_name(name: &str) -> Option<Icon> {
        let needle = trim_ascii(name);
        for icon in Self::ALL {
            if name_eq(needle, icon.name()) {
                return Some(icon);
            }
            for alias in icon.aliases() {
                if name_eq(needle, alias) {
                    return Some(icon);
                }
            }
        }
        None
    }

    /// Raw 24x24 alpha mask in row-major order, 576 bytes.
    #[inline]
    pub const fn mask(self) -> &'static [u8; GLYPH_BYTES] {
        &GLYPHS[self as usize]
    }

    /// Bounds-safe coverage lookup at local grid coordinates `(x, y)`.
    ///
    /// Returns 0 for any coordinate outside `0..24`, including huge values,
    /// and never panics or uses unchecked indexing.
    #[inline]
    pub const fn alpha(self, x: usize, y: usize) -> u8 {
        if x < SIZE && y < SIZE {
            self.mask()[y * SIZE + x]
        } else {
            0
        }
    }

    /// Signed-coordinate variant of [`Icon::alpha`]; negatives return 0.
    #[inline]
    pub const fn alpha_at(self, x: i32, y: i32) -> u8 {
        if x < 0 || y < 0 {
            0
        } else {
            self.alpha(x as usize, y as usize)
        }
    }

    /// True when this glyph has at least one non-zero coverage sample.
    pub fn has_ink(self) -> bool {
        self.mask().iter().any(|&a| a != 0)
    }
}

/// All 29 masks, row-major, 24x24 bytes each. Total: 16,704 bytes.
pub static GLYPHS: [[u8; GLYPH_BYTES]; GLYPH_COUNT] = [
@@GLYPH_TABLE@@
];

#[inline]
fn trim_ascii(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut end = bytes.len();
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    match text.get(start..end) {
        Some(trimmed) => trimmed,
        None => "",
    }
}

fn name_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0usize;
    while i < a.len() {
        let ca = fold_byte(a[i]);
        let cb = fold_byte(b[i]);
        if ca != cb {
            return false;
        }
        i += 1;
    }
    true
}

#[inline]
fn fold_byte(byte: u8) -> u8 {
    match byte {
        b'_' => b'-',
        b'A'..=b'Z' => byte + 32,
        other => other,
    }
}

/// Blend one foreground/background channel using 8-bit coverage.
///
/// `coverage` is `0..=255` (`0` = background, `255` = foreground). The result
/// is rounded to the nearest integer and compiled without floating point, which
/// keeps it usable in kernels and `no_std` GUI code.
#[inline]
pub const fn blend_channel(fg: u8, bg: u8, coverage: u8) -> u8 {
    let a = coverage as u32;
    let inv = 255 - a;
    ((fg as u32 * a + bg as u32 * inv + 127) / 255) as u8
}

/// Blend an RGB triple over a background triple using one coverage byte.
#[inline]
pub const fn blend_rgb(fg: [u8; 3], bg: [u8; 3], coverage: u8) -> [u8; 3] {
    [
        blend_channel(fg[0], bg[0], coverage),
        blend_channel(fg[1], bg[1], coverage),
        blend_channel(fg[2], bg[2], coverage),
    ]
}

/// Draw a glyph at its native 24x24 size at absolute integer origin `(x, y)`.
///
/// `plot(px, py, coverage)` is called for every non-transparent sample with
/// absolute pixel coordinates (saturating at the `i32` limits) and coverage in
/// `1..=255`. Fully transparent samples are skipped. Clipping, alpha blending
/// and writing to the framebuffer are left to `plot` so this module stays
/// independent of the surface and colour types.
///
/// For example, to draw on a known background colour:
///
/// ```ignore
/// draw_icon(Icon::Search, x, y, |px, py, a| {
///     if px >= 0 && py >= 0 {
///         let c = blend_rgb([0xe8, 0xe8, 0xe8], [0x15, 0x19, 0x22], a);
///         painter.pixel(px as usize, py as usize, Color::new(c[0], c[1], c[2]));
///     }
/// });
/// ```
pub fn draw_icon<F>(icon: Icon, x: i32, y: i32, mut plot: F)
where
    F: FnMut(i32, i32, u8),
{
    let mask = icon.mask();
    let mut row = 0usize;
    while row < SIZE {
        let base = row * SIZE;
        let py = y.saturating_add(row as i32);
        let mut col = 0usize;
        while col < SIZE {
            let coverage = mask[base + col];
            if coverage != 0 {
                plot(x.saturating_add(col as i32), py, coverage);
            }
            col += 1;
        }
        row += 1;
    }
}

/// Draw a glyph at an arbitrary square pixel size using exact area coverage.
///
/// * `size == 0` draws nothing.
/// * `size == 24` is identical to [`draw_icon`] (native pixels, no resampling).
/// * Downscaling (e.g. 20 or 16 px) averages the source area covered by each
///   destination pixel and rounds to nearest, preserving thin strokes.
/// * Upscaling replicates source coverage by area, giving crisp integer
///   multiples (2x, 3x, ...) without introducing new blur.
///
/// The callback follows the same contract as [`draw_icon`]. The arithmetic uses
/// `u128` intermediates so even very large `size` values cannot overflow while
/// computing the sampling bounds.
pub fn draw_icon_sized<F>(icon: Icon, x: i32, y: i32, size: usize, mut plot: F)
where
    F: FnMut(i32, i32, u8),
{
    if size == 0 {
        return;
    }
    if size == SIZE {
        draw_icon(icon, x, y, plot);
        return;
    }
    let s = size as u128;
    let grid = SIZE as u128;
    let mask = icon.mask();
    let mut ty = 0usize;
    while ty < size {
        let y0 = ty as u128 * grid;
        let y1 = y0 + grid;
        let sy_start = (y0 / s) as usize;
        let sy_end = (((y1 + s - 1) / s) as usize).min(SIZE);
        let py = y.saturating_add(ty as i32);
        let mut tx = 0usize;
        while tx < size {
            let x0 = tx as u128 * grid;
            let x1 = x0 + grid;
            let sx_start = (x0 / s) as usize;
            let sx_end = (((x1 + s - 1) / s) as usize).min(SIZE);
            let mut sum = 0u32;
            let mut sy = sy_start;
            while sy < sy_end {
                let sy0 = sy as u128 * s;
                let sy1 = sy0 + s;
                let oy = y1.min(sy1) - y0.max(sy0);
                if oy != 0 {
                    let row_base = sy * SIZE;
                    let mut sx = sx_start;
                    while sx < sx_end {
                        let sx0 = sx as u128 * s;
                        let sx1 = sx0 + s;
                        let ox = x1.min(sx1) - x0.max(sx0);
                        if ox != 0 {
                            let alpha = mask[row_base + sx] as u128;
                            sum += (alpha * ox * oy) as u32;
                        }
                        sx += 1;
                    }
                }
                sy += 1;
            }
            // Each output pixel spans exactly SIZE*SIZE weighted sub-samples.
            let coverage = ((sum + 288) / 576) as u8;
            if coverage != 0 {
                plot(x.saturating_add(tx as i32), py, coverage);
            }
            tx += 1;
        }
        ty += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ink_sum(mask: &[u8; GLYPH_BYTES]) -> u32 {
        mask.iter().map(|&a| a as u32).sum()
    }

    #[test]
    fn table_shape_and_data_bytes() {
        assert_eq!(SIZE, 24);
        assert_eq!(WIDTH, 24);
        assert_eq!(HEIGHT, 24);
        assert_eq!(GLYPH_COUNT, 29);
        assert_eq!(Icon::ALL.len(), GLYPH_COUNT);
        assert_eq!(GLYPH_BYTES, 576);
        assert_eq!(DATA_BYTES, 16_704);
        assert_eq!(GLYPHS.len() * GLYPHS[0].len(), DATA_BYTES);
        assert_eq!(core::mem::size_of_val(&GLYPHS), DATA_BYTES);
        for (i, icon) in Icon::ALL.iter().enumerate() {
            assert_eq!(icon.index(), i);
            assert_eq!(icon.mask().len(), GLYPH_BYTES);
        }
    }

    #[test]
    fn names_are_unique_and_resolve_with_aliases() {
        for (i, icon) in Icon::ALL.iter().enumerate() {
            assert_eq!(Icon::from_name(icon.name()), Some(*icon));
            for other in Icon::ALL.iter().skip(i + 1) {
                assert_ne!(icon.name(), other.name());
            }
            for alias in icon.aliases() {
                assert_eq!(Icon::from_name(alias), Some(*icon), "alias {alias}");
            }
        }
        assert_eq!(Icon::from_name("  GRID  "), Some(Icon::Launcher));
        assert_eq!(Icon::from_name("chevron_right"), Some(Icon::ChevronRight));
        assert_eq!(Icon::from_name("Chevron_Down"), Some(Icon::ChevronDown));
        assert_eq!(Icon::from_name("Arrow_Left"), Some(Icon::ArrowBack));
        assert_eq!(Icon::from_name("file-text"), Some(Icon::FileText));
        assert_eq!(Icon::from_name("FileText"), None);
        assert_eq!(Icon::from_name(""), None);
        assert_eq!(Icon::from_name("not-an-icon"), None);
        assert_eq!(Icon::from_name("é"), None);
    }

    #[test]
    fn every_mask_is_non_empty_clear_of_edges_and_distinct() {
        for icon in Icon::ALL {
            let mask = icon.mask();
            assert!(icon.has_ink(), "{} is empty", icon.name());
            let ink = ink_sum(mask);
            // Balanced optical weight: no glyph is a speck or a solid block.
            assert!(
                (3_000..=80_000).contains(&ink),
                "{} has unexpected ink {ink}",
                icon.name()
            );
            // Keep a clear outer guard ring so masks never depend on a clipped edge.
            for i in 0..SIZE {
                assert_eq!(icon.alpha(i, 0), 0, "{} top edge at {i}", icon.name());
                assert_eq!(icon.alpha(i, SIZE - 1), 0, "{} bottom edge at {i}", icon.name());
                assert_eq!(icon.alpha(0, i), 0, "{} left edge at {i}", icon.name());
                assert_eq!(icon.alpha(SIZE - 1, i), 0, "{} right edge at {i}", icon.name());
            }
        }
        for (i, a) in Icon::ALL.iter().enumerate() {
            for b in Icon::ALL.iter().skip(i + 1) {
                assert_ne!(a.mask(), b.mask(), "{} duplicates {}", a.name(), b.name());
            }
        }
    }

    #[test]
    fn alpha_lookup_is_bounds_safe() {
        for icon in Icon::ALL {
            let mask = icon.mask();
            for y in 0..SIZE {
                for x in 0..SIZE {
                    assert_eq!(icon.alpha(x, y), mask[y * SIZE + x]);
                    assert_eq!(icon.alpha_at(x as i32, y as i32), mask[y * SIZE + x]);
                }
            }
            assert_eq!(icon.alpha(SIZE, 0), 0);
            assert_eq!(icon.alpha(0, SIZE), 0);
            assert_eq!(icon.alpha(SIZE, SIZE), 0);
            assert_eq!(icon.alpha(usize::MAX, 0), 0);
            assert_eq!(icon.alpha(0, usize::MAX), 0);
            assert_eq!(icon.alpha(usize::MAX, usize::MAX), 0);
            assert_eq!(icon.alpha_at(-1, 0), 0);
            assert_eq!(icon.alpha_at(0, -1), 0);
            assert_eq!(icon.alpha_at(i32::MIN, i32::MIN), 0);
            assert_eq!(icon.alpha_at(SIZE as i32, 0), 0);
            assert_eq!(icon.alpha_at(0, SIZE as i32), 0);
            assert_eq!(icon.alpha_at(i32::MAX, i32::MAX), 0);
        }
    }

    #[test]
    fn named_glyphs_match_their_intended_geometry() {
        // Close is an X: dense crossing, open above/below and ink on diagonals.
        assert!(Icon::Close.alpha(12, 12) > 200);
        assert_eq!(Icon::Close.alpha(12, 8), 0);
        assert_eq!(Icon::Close.alpha(8, 12), 0);
        assert!(Icon::Close.alpha(9, 9) > 128);
        assert!(Icon::Close.alpha(15, 9) > 128);
        // Minimize is one horizontal band and nothing outside it.
        for y in 0..SIZE {
            for x in 0..SIZE {
                let a = Icon::Minimize.alpha(x, y);
                if y == 11 || y == 12 {
                    if (5..=18).contains(&x) {
                        assert!(a > 0, "minimize gap at ({x},{y})");
                    }
                } else {
                    assert_eq!(a, 0, "minimize stray ink at ({x},{y})");
                }
            }
        }
        // Info dot sits above its stem with a low-coverage neck between them.
        assert!(Icon::About.alpha(12, 8) > 200);
        assert!(Icon::About.alpha(12, 10) < 128);
        assert!(Icon::About.alpha(12, 13) > 200);
        // Warning: hollow body beside the mark, solid exclamation stem and dot,
        // and continuous sides + base around them.
        assert_eq!(Icon::Warning.alpha(8, 15), 0);
        assert!(Icon::Warning.alpha(12, 11) > 200);
        assert!(Icon::Warning.alpha(12, 16) > 200);
        assert!(Icon::Warning.alpha(12, 19) > 200);
        assert!(Icon::Warning.alpha(5, 15) > 200);
        assert!(Icon::Warning.alpha(18, 15) > 200);
    }

    #[test]
    fn arrow_family_is_optically_mirror_and_transpose_consistent() {
        // Geometry is exact mirror/transpose. Scanline antialiasing in Skia can
        // move a few boundary coverage values by one subpixel step, so allow a
        // small per-sample delta while still catching any real shift or flip.
        let mut mirror_max = 0i32;
        let mut mirror_sum = 0i32;
        let mut up_max = 0i32;
        let mut up_sum = 0i32;
        let mut chev_max = 0i32;
        let mut chev_sum = 0i32;
        for y in 0..SIZE {
            for x in 0..SIZE {
                let back = Icon::ArrowBack.alpha(x, y) as i32;
                let mirror = (Icon::ArrowForward.alpha(SIZE - 1 - x, y) as i32 - back).abs();
                mirror_max = mirror_max.max(mirror);
                mirror_sum += mirror;
                let up = (Icon::ArrowUp.alpha(y, x) as i32 - back).abs();
                up_max = up_max.max(up);
                up_sum += up;
                let chev = (Icon::ChevronDown.alpha(x, y) as i32
                    - Icon::ChevronRight.alpha(y, x) as i32)
                    .abs();
                chev_max = chev_max.max(chev);
                chev_sum += chev;
            }
        }
        assert!(mirror_max <= 32 && mirror_sum <= 256, "mirror delta {mirror_max}/{mirror_sum}");
        assert!(up_max <= 32 && up_sum <= 256, "transpose delta {up_max}/{up_sum}");
        assert!(chev_max <= 32 && chev_sum <= 256, "chevron delta {chev_max}/{chev_sum}");
        let ink = |icon: Icon| -> u32 { icon.mask().iter().map(|&a| a as u32).sum() };
        assert!((ink(Icon::ArrowBack) as i32 - ink(Icon::ArrowForward) as i32).abs() <= 8);
        assert!((ink(Icon::ArrowBack) as i32 - ink(Icon::ArrowUp) as i32).abs() <= 32);
        assert!((ink(Icon::ChevronRight) as i32 - ink(Icon::ChevronDown) as i32).abs() <= 16);
    }

    #[test]
    fn draw_icon_reports_nonzero_samples_at_absolute_coordinates() {
        for icon in Icon::ALL {
            let mut seen = 0usize;
            draw_icon(icon, -3, 7, |px, py, coverage| {
                assert_ne!(coverage, 0);
                let x = px + 3;
                let y = py - 7;
                assert!((0..SIZE as i32).contains(&x));
                assert!((0..SIZE as i32).contains(&y));
                assert_eq!(icon.alpha(x as usize, y as usize), coverage);
                seen += 1;
            });
            let expected = icon.mask().iter().filter(|&&a| a != 0).count();
            assert_eq!(seen, expected, "{}", icon.name());
            assert!(seen > 0);
        }
        // Saturating origin arithmetic must not panic.
        let mut count = 0usize;
        draw_icon(Icon::Close, i32::MAX, i32::MIN, |_, _, _| count += 1);
        assert_eq!(count, Icon::Close.mask().iter().filter(|&&a| a != 0).count());
    }

    #[test]
    fn draw_icon_sized_native_matches_master_exactly() {
        for icon in Icon::ALL {
            let mut native = [0u8; GLYPH_BYTES];
            draw_icon_sized(icon, 10, 20, SIZE, |px, py, coverage| {
                let x = (px - 10) as usize;
                let y = (py - 20) as usize;
                native[y * SIZE + x] = coverage;
            });
            assert_eq!(&native, icon.mask(), "{}", icon.name());
        }
    }

    #[test]
    fn draw_icon_sized_handles_zero_small_and_large_sizes() {
        let mut calls = 0usize;
        draw_icon_sized(Icon::Launcher, 0, 0, 0, |_, _, _| calls += 1);
        assert_eq!(calls, 0);

        for size in [1usize, 8, 16, 20, 32, 48] {
            let mut total = 0u64;
            let mut inked = 0usize;
            let mut max_coverage = 0u8;
            draw_icon_sized(Icon::Launcher, 2, 4, size, |px, py, coverage| {
                assert_ne!(coverage, 0);
                let x = px - 2;
                let y = py - 4;
                assert!((0..size as i32).contains(&x));
                assert!((0..size as i32).contains(&y));
                total += coverage as u64;
                inked += 1;
                max_coverage = max_coverage.max(coverage);
            });
            assert!(inked > 0, "size {size} produced nothing");
            assert!(inked <= size * size);
            assert!(total > 0);
            assert!(max_coverage > 64, "size {size} lost solid coverage");
            if size == 1 {
                assert_eq!(inked, 1);
                let native_sum: u32 = Icon::Launcher.mask().iter().map(|&a| a as u32).sum();
                assert_eq!(total as u32, (native_sum + 288) / 576);
            }
        }

        // 2x nearest replication of a single pixel is exact.
        let mut block = [(0i32, 0i32, 0u8); 16];
        let mut n = 0;
        draw_icon_sized(Icon::Close, 0, 0, 48, |px, py, a| {
            if px == 16 && py == 16 {
                block[n] = (px, py, a);
                n += 1;
            }
        });
        assert_eq!(n, 1);
        assert_eq!(block[0].2, Icon::Close.alpha(8, 8));
    }

    #[test]
    fn sized_downsampling_preserves_ink_and_stays_in_grid() {
        for icon in Icon::ALL {
            let native_sum: u64 = icon.mask().iter().map(|&a| a as u64).sum();
            for size in [16usize, 20] {
                let mut sum = 0u64;
                let mut saw_ink = false;
                draw_icon_sized(icon, -5, 3, size, |px, py, coverage| {
                    saw_ink = true;
                    let x = px + 5;
                    let y = py - 3;
                    assert!((0..size as i32).contains(&x));
                    assert!((0..size as i32).contains(&y));
                    assert_ne!(coverage, 0);
                    sum += coverage as u64;
                });
                assert!(saw_ink, "{} {}px is blank", icon.name(), size);
                // Exact area averaging changes the total only by integer rounding.
                let expected = native_sum as f64 * (size as f64 / SIZE as f64).powi(2);
                let tolerance = (size * size) as f64;
                assert!(
                    (sum as f64 - expected).abs() <= tolerance,
                    "{} {}px ink changed: {sum} vs {expected}",
                    icon.name(),
                    size
                );
            }
        }
    }

    #[test]
    fn blend_helpers_are_exact_at_endpoints_and_rounded_in_between() {
        for fg in [0u8, 1, 64, 127, 128, 200, 254, 255] {
            for bg in [0u8, 1, 33, 127, 128, 211, 255] {
                assert_eq!(blend_channel(fg, bg, 0), bg);
                assert_eq!(blend_channel(fg, bg, 255), fg);
                let mid = blend_channel(fg, bg, 128);
                let lo = fg.min(bg);
                let hi = fg.max(bg);
                assert!((lo..=hi).contains(&mid));
            }
        }
        assert_eq!(blend_channel(255, 0, 128), 128);
        assert_eq!(blend_channel(255, 0, 127), 127);
        assert_eq!(blend_channel(200, 100, 128), 150);
        assert_eq!(blend_rgb([255, 0, 100], [0, 255, 200], 255), [255, 0, 100]);
        assert_eq!(blend_rgb([255, 0, 100], [0, 255, 200], 0), [0, 255, 200]);
        assert_eq!(blend_rgb([255, 255, 255], [0, 0, 0], 128), [128, 128, 128]);
    }
}
'''
    return (
        template.replace("@@COUNT@@", str(count))
        .replace("@@ENUM_VARIANTS@@", enum_variants)
        .replace("@@ALL_LIST@@", all_list)
        .replace("@@NAME_ARMS@@", name_arms)
        .replace("@@ALIAS_ARMS@@", alias_block)
        .replace("@@GLYPH_TABLE@@", glyph_table)
    )


def main() -> int:
    svg_dir = ROOT / "svg"
    png_dir = ROOT / "png"
    masks_dir = ROOT / "masks"
    rust_dir = ROOT / "rust"
    for d in (svg_dir, png_dir / "16", png_dir / "20", png_dir / "24", png_dir / "hi-res", masks_dir, rust_dir / "src", rust_dir / "tests"):
        d.mkdir(parents=True, exist_ok=True)

    # 1. Clean SVG sources.
    for g in GLYPHS:
        (svg_dir / f"{g.name}.svg").write_text(svg_source(g), encoding="utf-8")

    workdir = Path(tempfile.mkdtemp(prefix="rustos-icons-"))
    try:
        # 2. Exact-size vector rasterization: coverage masks and reference PNGs.
        cov16 = render_coverage_grid(GLYPHS, 16, workdir, "16")
        cov20 = render_coverage_grid(GLYPHS, 20, workdir, "20")
        cov24 = render_coverage_grid(GLYPHS, 24, workdir, "24")
        cov256 = render_coverage_grid(GLYPHS, 256, workdir, "256")

        masks: dict[str, bytes] = {}
        for g in GLYPHS:
            for size, cov in ((16, cov16), (20, cov20), (24, cov24)):
                rgba_from_alpha(cov[g.name], IVORY).save(png_dir / str(size) / f"{g.name}.png", optimize=True)
            rgba_from_alpha(cov256[g.name], IVORY).save(png_dir / "hi-res" / f"{g.name}.png", optimize=True)
            raw = bytes(cov24[g.name].tobytes())
            assert len(raw) == GRID * GRID
            (masks_dir / f"{g.name}.alpha").write_bytes(raw)
            masks[g.name] = raw

        # 3. Manifest with per-glyph checksums, bounds and coverage.
        manifest = {
            "name": "RustOS UI Lab icon set",
            "version": "1.0.0",
            "grid": [24, 24],
            "format": "8-bit coverage (alpha), row-major, top-left origin",
            "glyph_count": len(GLYPHS),
            "bytes_per_glyph": 576,
            "total_data_bytes": len(GLYPHS) * 576,
            "stroke_range_px": [1.75, 2.0],
            "reference_tint": "#F4EFE6",
            "groups": GROUP_ACCENT,
            "glyphs": [],
        }
        for index, g in enumerate(GLYPHS):
            mask_img = cov24[g.name]
            alpha = mask_img.tobytes()
            xs = [i % GRID for i, v in enumerate(alpha) if v > 0]
            ys = [i // GRID for i, v in enumerate(alpha) if v > 0]
            manifest["glyphs"].append(
                {
                    "index": index,
                    "name": g.name,
                    "aliases": list(g.aliases),
                    "primary_alias": PRIMARY_ALIAS.get(g.name),
                    "group": g.group,
                    "stroke_px": g.stroke,
                    "svg": f"svg/{g.name}.svg",
                    "mask": f"masks/{g.name}.alpha",
                    "png": {
                        "16": f"png/16/{g.name}.png",
                        "20": f"png/20/{g.name}.png",
                        "24": f"png/24/{g.name}.png",
                        "256": f"png/hi-res/{g.name}.png",
                    },
                    "bytes": 576,
                    "sha256": hashlib.sha256(alpha).hexdigest(),
                    "ink_sum": sum(alpha),
                    "ink_ratio": round(sum(alpha) / (255 * 576), 4),
                    "bbox": [min(xs), min(ys), max(xs), max(ys)],
                }
            )
        (masks_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

        # 4. Rust no_std module + standalone crate shells.
        (rust_dir / "icons.rs").write_text(rust_source(GLYPHS, masks), encoding="utf-8")
        (rust_dir / "Cargo.toml").write_text(
            '[package]\n'
            'name = "rustos-icons"\n'
            'version = "1.0.0"\n'
            'edition = "2021"\n'
            'description = "RustOS UI Lab icon set: 29 tintable 24x24 glyphs as 8-bit alpha masks (no_std, zero dependencies)"\n'
            'license = "MIT OR Apache-2.0"\n'
            'publish = false\n\n'
            '[lib]\n'
            'path = "src/lib.rs"\n\n'
            '[dependencies]\n\n'
            '[profile.release]\n'
            'opt-level = 2\n'
            'lto = true\n'
            'codegen-units = 1\n'
            'panic = "abort"\n'
            'strip = true\n',
            encoding="utf-8",
        )
        (rust_dir / "src" / "lib.rs").write_text(
            '//! Host-buildable `no_std` wrapper around the reusable icon module.\n'
            '//!\n'
            '//! When integrating into RustOS GUI, copy `icons.rs` from this folder to\n'
            '//! `outputs/rustos/gui/src/icons.rs` instead of copying this wrapper.\n\n'
            '#![no_std]\n\n'
            '#[path = "../icons.rs"]\n'
            'mod icons;\n\n'
            'pub use icons::*;\n',
            encoding="utf-8",
        )
        (rust_dir / "tests" / "api.rs").write_text(
            '//! Public-API smoke tests for the host-buildable `no_std` crate.\n\n'
            'use rustos_icons::{\n'
            '    blend_channel, blend_rgb, draw_icon, draw_icon_sized, Icon, DATA_BYTES, GLYPH_BYTES,\n'
            '    GLYPH_COUNT, GLYPHS, SIZE,\n'
            '};\n\n'
            '#[test]\n'
            'fn exports_cover_the_full_set() {\n'
            '    assert_eq!(SIZE, 24);\n'
            '    assert_eq!(GLYPH_COUNT, 29);\n'
            '    assert_eq!(GLYPH_BYTES, 576);\n'
            '    assert_eq!(DATA_BYTES, 16_704);\n'
            '    assert_eq!(GLYPHS.len(), 29);\n'
            '    assert_eq!(Icon::ALL.len(), 29);\n'
            '    assert_eq!(Icon::from_name("launcher"), Some(Icon::Launcher));\n'
            '    assert_eq!(Icon::from_name("folder"), Some(Icon::Files));\n'
            '    assert_eq!(Icon::from_name("screen"), Some(Icon::Display));\n'
            '    assert_eq!(Icon::from_name("chip"), Some(Icon::Cpu));\n'
            '    assert_eq!(Icon::from_name("none"), None);\n'
            '}\n\n'
            '#[test]\n'
            'fn drawing_and_blending_work_through_the_public_api() {\n'
            '    let mut native = Vec::new();\n'
            '    draw_icon(Icon::Check, 10, 20, |x, y, a| native.push((x, y, a)));\n'
            '    assert!(!native.is_empty());\n'
            '    assert!(native.iter().all(|&(x, y, a)| a > 0 && (10..34).contains(&x) && (20..44).contains(&y)));\n\n'
            '    let mut scaled = 0usize;\n'
            '    draw_icon_sized(Icon::Home, -4, 7, 16, |x, y, a| {\n'
            '        assert!(a > 0);\n'
            '        assert!((-4..12).contains(&x));\n'
            '        assert!((7..23).contains(&y));\n'
            '        scaled += 1;\n'
            '    });\n'
            '    assert!(scaled > 0);\n'
            '    assert_eq!(blend_channel(255, 0, 128), 128);\n'
            '    assert_eq!(blend_rgb([255, 0, 0], [0, 0, 255], 255), [255, 0, 0]);\n'
            '}\n\n'
            '#[test]\n'
            'fn bounds_are_safe_for_all_glyphs() {\n'
            '    for icon in Icon::ALL {\n'
            '        assert_eq!(icon.alpha(24, 0), 0);\n'
            '        assert_eq!(icon.alpha(usize::MAX, usize::MAX), 0);\n'
            '        assert_eq!(icon.alpha_at(-1, -1), 0);\n'
            '        assert!(icon.has_ink());\n'
            '    }\n'
            '}\n',
            encoding="utf-8",
        )

        # 5. Contact sheet and zoomed optical-size sheet.
        contact = build_contact_sheet(GLYPHS, workdir)
        contact.save(png_dir / "contact-sheet.png", optimize=True)

        # Build optical sheet from already-computed native rasters.
        optical = build_optical_sizes_sheet_with(GLYPHS, cov16, cov20, cov24, workdir)
        optical.save(png_dir / "optical-sizes.png", optimize=True)

        # Console summary.
        print(f"glyphs: {len(GLYPHS)}")
        print(f"alpha data: {len(GLYPHS) * 576} bytes ({len(GLYPHS)} x 576)")
        print(f"svg: {len(list(svg_dir.glob('*.svg')))} files")
        for size in (16, 20, 24, 256):
            folder = "hi-res" if size == 256 else str(size)
            print(f"png/{folder}: {len(list((png_dir / folder).glob('*.png')))} files")
        print(f"contact sheet: {contact.size[0]}x{contact.size[1]}")
        print(f"optical sheet: {optical.size[0]}x{optical.size[1]}")
        ratios = [(g["ink_ratio"], g["name"]) for g in manifest["glyphs"]]
        print("ink ratio range: %.3f (%s) .. %.3f (%s)" % (min(ratios)[0], min(ratios)[1], max(ratios)[0], max(ratios)[1]))
        return 0
    finally:
        shutil.rmtree(workdir, ignore_errors=True)


def build_optical_sizes_sheet_with(
    glyphs: list[Glyph],
    cov16: dict[str, Image.Image],
    cov20: dict[str, Image.Image],
    cov24: dict[str, Image.Image],
    workdir: Path,
) -> Image.Image:
    """Optical QA sheet: three stacked panels, native rasters zoomed 4x nearest."""
    native = {16: cov16, 20: cov20, 24: cov24}
    zoom = 4
    cols = 10
    rows = (len(glyphs) + cols - 1) // cols  # 3 rows
    page_w = 2400
    pad_x, pad_top = 84, 46
    row_h = 122
    panel_head_h = 58
    panel_pad_top, panel_pad_bottom = 16, 16
    panel_h = panel_pad_top + panel_head_h + rows * row_h + panel_pad_bottom
    panel_gap = 20
    header_h = 108
    top_gap = 22
    footer_h = 46
    page_h = pad_top + header_h + top_gap + 3 * panel_h + 2 * panel_gap + footer_h + 22
    dm = font_data_uri("/usr/share/fonts/truetype/dm-mono/DMMono-Medium.ttf")
    sg_b = font_data_uri("/usr/share/fonts/truetype/space-grotesk/SpaceGrotesk-Bold.ttf")
    sg_m = font_data_uri("/usr/share/fonts/truetype/space-grotesk/SpaceGrotesk-Medium.ttf")
    sg_r = font_data_uri("/usr/share/fonts/truetype/space-grotesk/SpaceGrotesk-Regular.ttf")
    notes = {
        16: "compact size · status rows, lists, inline actions",
        20: "toolbar size · buttons, menus, panel headers",
        24: "master grid · taskbar, tiles, primary actions",
    }

    panels = []
    for size in (16, 20, 24):
        cells = []
        for g in glyphs:
            rgba = rgba_from_alpha(native[size][g.name], IVORY)
            uri = "data:image/png;base64," + base64.b64encode(png_bytes(rgba)).decode("ascii")
            cells.append(
                f'<div class="z-cell"><div class="pix">'
                f'<img src="{uri}" width="{size * zoom}" height="{size * zoom}" alt="{g.name}"></div>'
                f'<div class="z-name">{g.name}</div></div>'
            )
        panels.append(
            f'<section class="panel"><div class="p-head">'
            f'<div class="p-title"><span class="p-size">{size}</span><span class="p-unit">px</span>'
            f'<span class="p-note">{notes[size]}</span></div>'
            f'<div class="p-meta">native raster · shown at {zoom}× nearest</div></div>'
            f'<div class="z-grid">{"".join(cells)}</div></section>'
        )
    html = f"""<!doctype html>
<meta charset="utf-8">
<style>
  @font-face {{ font-family:'DM'; src:url('{dm}') format('truetype'); }}
  @font-face {{ font-family:'SG'; src:url('{sg_b}') format('truetype'); font-weight:700; }}
  @font-face {{ font-family:'SG'; src:url('{sg_m}') format('truetype'); font-weight:500; }}
  @font-face {{ font-family:'SG'; src:url('{sg_r}') format('truetype'); font-weight:400; }}
  * {{ box-sizing: border-box; }}
  html, body {{ margin:0; width:{page_w}px; height:{page_h}px; overflow:hidden; }}
  body {{
    font-family:'SG', sans-serif; color:#F4EFE6;
    background:
      radial-gradient(1150px 560px at 2% -4%, rgba(255,141,92,.16), transparent 68%),
      radial-gradient(1100px 660px at 100% 104%, rgba(126,224,190,.10), transparent 68%),
      #090E16;
    padding: {pad_top}px {pad_x}px 0;
  }}
  .overline {{ display:flex; justify-content:space-between; align-items:center; padding-bottom:12px; border-bottom:1px solid rgba(244,239,230,.11); font-family:'DM', monospace; font-size:12px; letter-spacing:.2em; text-transform:uppercase; color:rgba(244,239,230,.44); }}
  .overline b {{ color:#FF9A6D; font-weight:500; }}
  .top {{ display:flex; justify-content:space-between; align-items:flex-end; padding-top:18px; height:{header_h}px; }}
  h1 {{ margin:0; font-size:48px; font-weight:700; letter-spacing:-.045em; line-height:1; }}
  .top p {{ margin:9px 0 0; font-family:'SG'; font-size:15px; line-height:1.35; color:rgba(244,239,230,.50); letter-spacing:.005em; }}
  .tag {{ font-family:'DM', monospace; font-size:10.5px; letter-spacing:.16em; text-transform:uppercase; color:rgba(244,239,230,.40); padding-bottom:4px; text-align:right; line-height:1.6; }}
  .panels {{ display:flex; flex-direction:column; gap:{panel_gap}px; margin-top:{top_gap}px; }}
  .panel {{ width:100%; height:{panel_h}px; flex:none; border:1px solid rgba(244,239,230,.085); border-radius:26px; background:linear-gradient(155deg, rgba(23,33,49,.86), rgba(12,19,30,.9)); padding:{panel_pad_top}px 24px {panel_pad_bottom}px; box-shadow: inset 0 1px 0 rgba(255,255,255,.035); }}
  .p-head {{ height:{panel_head_h}px; display:flex; justify-content:space-between; align-items:center; padding:0 4px; border-bottom:1px solid rgba(244,239,230,.075); }}
  .p-title {{ display:flex; align-items:baseline; }}
  .p-size {{ font-weight:700; font-size:36px; letter-spacing:-.05em; line-height:1; }}
  .p-unit {{ font-family:'DM', monospace; font-size:12px; color:#FF9A6D; margin-left:3px; }}
  .p-note {{ margin-left:18px; font-family:'SG', sans-serif; font-size:14px; font-weight:400; color:rgba(244,239,230,.44); letter-spacing:.005em; }}
  .p-meta {{ text-align:right; font-family:'DM', monospace; font-size:10px; letter-spacing:.1em; color:rgba(244,239,230,.36); text-transform:uppercase; }}
  .z-grid {{ display:grid; grid-template-columns:repeat({cols}, 1fr); }}
  .z-cell {{ height:{row_h}px; padding-top:5px; display:flex; flex-direction:column; align-items:center; justify-content:flex-start; gap:6px; }}
  .pix {{ width:106px; height:98px; display:flex; align-items:center; justify-content:center; background:rgba(255,255,255,.026); border-radius:14px; border:1px solid rgba(255,255,255,.045); }}
  .pix img {{ image-rendering: pixelated; image-rendering: crisp-edges; display:block; }}
  .z-name {{ font-family:'DM', monospace; font-size:9px; letter-spacing:-.01em; color:rgba(244,239,230,.46); white-space:nowrap; }}
  .foot {{ margin-top:14px; display:flex; justify-content:space-between; align-items:center; font-family:'DM', monospace; font-size:10px; letter-spacing:.12em; text-transform:uppercase; color:rgba(244,239,230,.30); }}
  .foot b {{ color:rgba(244,239,230,.50); font-weight:500; }}
</style>
<div class="overline"><span><b>RustOS · UI Lab</b> — optical QA</span><span>Native 1:1 rasters · 4× nearest zoom</span></div>
<div class="top">
  <div><h1>Optical sizes</h1><p>Exact 16 / 20 / 24 px raster coverage, enlarged without smoothing so each rendered pixel stays visible.</p></div>
  <div class="tag">Rasterized at 1× · Chrome / Skia<br>No hinting or post-processing</div>
</div>
<div class="panels">{''.join(panels)}</div>
<div class="foot"><span><b>Purpose</b> — verify open counters, stroke weight and silhouette at each supported UI size</span><span>29 glyphs × 3 sizes = 87 native rasters</span></div>
"""
    return chrome_screenshot(html, page_w, page_h, workdir / "optical-sizes.png", workdir)


if __name__ == "__main__":
    sys.exit(main())
