#!/usr/bin/env python3
"""Convert a raw RGBA8888 frame to RGB PNG using only the Python stdlib.

Usage:
    python3 tools/raw_to_png.py <in.rgba> <width> <height> <out.png>
"""

from __future__ import annotations

import struct
import sys
import zlib
from pathlib import Path


def chunk(kind: bytes, data: bytes) -> bytes:
    return (
        struct.pack(">I", len(data))
        + kind
        + data
        + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    )


def main() -> None:
    if len(sys.argv) != 5:
        raise SystemExit(__doc__)
    raw_path = Path(sys.argv[1])
    width = int(sys.argv[2])
    height = int(sys.argv[3])
    out_path = Path(sys.argv[4])
    raw = raw_path.read_bytes()
    expected = width * height * 4
    if len(raw) != expected:
        raise SystemExit(f"{raw_path}: {len(raw)} bytes, expected {expected}")

    rows = bytearray()
    stride = width * 4
    for y in range(height):
        rows.append(0)  # PNG filter type 0 (None)
        row = raw[y * stride : (y + 1) * stride]
        for x in range(width):
            i = x * 4
            rows.extend(row[i : i + 3])

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(rows), 9))
        + chunk(b"IEND", b"")
    )
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(png)
    print(f"wrote {out_path} ({width}x{height}, {len(png)} B)")


if __name__ == "__main__":
    main()
