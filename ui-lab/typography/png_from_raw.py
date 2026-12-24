#!/usr/bin/env python3
"""Convert a raw RGBA8888 buffer produced by the preview example to PNG.

Usage: python3 png_from_raw.py <in.rgba> <width> <height> <out.png>
"""

import sys
from pathlib import Path

from PIL import Image


def main() -> None:
    if len(sys.argv) != 5:
        raise SystemExit(__doc__)
    raw_path = Path(sys.argv[1])
    width = int(sys.argv[2])
    height = int(sys.argv[3])
    out_path = Path(sys.argv[4])
    data = raw_path.read_bytes()
    expected = width * height * 4
    if len(data) != expected:
        raise SystemExit(f"{raw_path}: {len(data)} bytes, expected {expected}")
    image = Image.frombytes("RGBA", (width, height), data).convert("RGB")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    image.save(out_path, optimize=True)
    print(f"wrote {out_path} ({width}x{height}, {len(data)} raw bytes)")


if __name__ == "__main__":
    main()
