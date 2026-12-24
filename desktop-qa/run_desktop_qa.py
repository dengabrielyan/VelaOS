#!/usr/bin/env python3
"""Independent headless QEMU/QMP QA for the ready RustOS kernel-v3 GUI image.

The suite never boots the source image in place: it copies it into a unique
temporary directory, opens the copy with snapshot=on, and drives QEMU only
through a temporary QMP socket and a temporary COM1 unix socket.  It uses
Python's standard library only and keeps at most one QEMU process alive at a
time (also enforced with an advisory lock across concurrent suite runs).
"""

from __future__ import annotations

import argparse
import dataclasses
import fcntl
import hashlib
import json
import os
import re
import select
import shlex
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import traceback
import zlib
from pathlib import Path
from typing import Any, Callable, Optional


HERE = Path(__file__).resolve().parent
REPO = HERE.parent
DEFAULT_IMAGE = REPO / "kernel-v3" / "build" / "kernel-v3-gui.img"
DEFAULT_ARTIFACTS = HERE / "artifacts"
DEFAULT_QEMU = os.environ.get("QEMU", "qemu-system-x86_64")
DEFAULT_OVMF_CANDIDATES = [
    os.environ.get("OVMF", ""),
    "/usr/share/ovmf/OVMF.fd",
    "/usr/share/OVMF/OVMF.fd",
]

# Tide theme values from gui/src/theme.rs, paint.rs, layout.rs.
PANEL_H = 48
START_W = 36
START_H = 34
SEARCH_W = 170
SEARCH_GAP = 6
MENU_W = 400
MENU_H = 340
MENU_PAD_X = 20
MENU_SEARCH_Y = 18
MENU_SEARCH_H = 34
MENU_TILES_Y = 86
MENU_TILE_H = 58
BORDER_W = 1
TITLE_H = 34
CURSOR_W = 12
CURSOR_H = 19

RGB_START_TOP = (0x16, 0xB3, 0xAC)
RGB_START_BOTTOM = (0x07, 0x6F, 0x79)
RGB_CURSOR_OUTLINE = (0x13, 0x1C, 0x31)
RGB_CURSOR_FILL = (0xFF, 0xFF, 0xFF)
RGB_TERM_BG = (0x0B, 0x1C, 0x2B)
RGB_MENU_BG = (0xF6, 0xF9, 0xFC)

CURSOR_OUTLINE = bytes(RGB_CURSOR_OUTLINE)
CURSOR_FILL = bytes(RGB_CURSOR_FILL)
TERM_BG = bytes(RGB_TERM_BG)
MENU_BG = bytes(RGB_MENU_BG)

# Reference paths expressed in sixteenths of a pixel. Sample the 8x8
# subpixel grid using scan-line intersections, independently of the guest.
OUTLINE = [(2,1), (186,179), (113,179), (149,259), (91,284), (55,205), (2,258)]
INTERIOR = [(21,46), (139,160), (84,160), (124,249), (100,259), (61,172), (21,212)]


def cursor_samples(path, dx, dy):
    hits = 0
    for y in range(dy * 16 + 1, dy * 16 + 16, 2):
        crossings = sorted(
            (ax + (y - ay) * (bx - ax) / (by - ay), by < ay)
            for (ax, ay), (bx, by) in zip(path, path[1:] + path[:1])
            if min(ay, by) <= y < max(ay, by)
        )
        for x in range(dx * 16 + 1, dx * 16 + 16, 2):
            hits += sum(v > x or (v == x and upward) for v, upward in crossings) % 2
    return hits


FRAME_RE = re.compile(
    r"MEM: frames managed=(\d+) free=(\d+) allocated=(\d+) "
    r"alloc_calls=(\d+) free_calls=(\d+)"
)
HEAP_RE = re.compile(
    r"MEM: heap total=(\d+) KiB free=(\d+) KiB used=(\d+) KiB "
    r"allocs=(\d+) frees=(\d+)"
)
GOP_RE = re.compile(r"\[gop\] (\d+)x(\d+) pitch=(\d+) layout=(\w+)")
DESKTOP_RE = re.compile(r"\[gui\] desktop ready: (\d+)x(\d+),")


class QAError(RuntimeError):
    pass


class CheckFailed(QAError):
    pass


@dataclasses.dataclass(frozen=True)
class ScenarioSpec:
    name: str
    ram_mb: int
    kind: str
    description: str
    machine_extra: tuple[str, ...] = ()
    vgamem_mb: Optional[int] = None
    expected_gop: Optional[tuple[int, int]] = None


SCENARIOS: list[ScenarioSpec] = [
    ScenarioSpec(
        name="core-512m-1280x800",
        ram_mb=512,
        kind="core",
        description="512 MiB RAM, -device VGA,vgamem_mb=4 -> 1280x800; full interactive scenario",
        vgamem_mb=4,
        expected_gop=(1280, 800),
    ),
    ScenarioSpec(
        name="core-256m-800x600",
        ram_mb=256,
        kind="core",
        description="256 MiB RAM, -device VGA,vgamem_mb=2 -> 800x600; full interactive scenario",
        vgamem_mb=2,
        expected_gop=(800, 600),
    ),
    ScenarioSpec(
        name="core-768m-1920x1080",
        ram_mb=768,
        kind="core",
        description="768 MiB RAM, -device VGA,vgamem_mb=8 -> 1920x1080; full interactive scenario",
        vgamem_mb=8,
        expected_gop=(1920, 1080),
    ),
    ScenarioSpec(
        name="no-ps2-512m",
        ram_mb=512,
        kind="no_ps2",
        description=(
            "512 MiB RAM, QEMU q35 with i8042=off (no PS/2 mouse or keyboard); "
            "boot fallback and COM1 keyboard input"
        ),
        machine_extra=("i8042=off",),
        vgamem_mb=4,
        expected_gop=(1280, 800),
    ),
]


def utc_now() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def clamp(value: int, low: int, high: int) -> int:
    return max(low, min(high, value))


def work_area(width: int, height: int) -> tuple[int, int]:
    return width, max(0, height - PANEL_H)


def start_rect(width: int, height: int) -> tuple[int, int, int, int]:
    work_w, work_h = work_area(width, height)
    cluster = START_W + SEARCH_GAP + SEARCH_W
    return ((work_w - cluster) // 2, work_h + 7, START_W, START_H)


def start_center(width: int, height: int) -> tuple[int, int]:
    x, y, w, h = start_rect(width, height)
    return x + w // 2, y + h // 2


def menu_rect(width: int, height: int) -> tuple[int, int, int, int]:
    work_w, work_h = work_area(width, height)
    w = min(MENU_W, work_w)
    h = min(MENU_H, work_h)
    x = (work_w - w) // 2
    y = max(0, work_h - h - 10)
    return x, y, w, h


def menu_search_rect(width: int, height: int) -> tuple[int, int, int, int]:
    mx, my, mw, _ = menu_rect(width, height)
    return mx + MENU_PAD_X, my + MENU_SEARCH_Y, mw - 2 * MENU_PAD_X, MENU_SEARCH_H


def place_rect(rect: tuple[int, int, int, int], width: int, height: int) -> tuple[int, int, int, int]:
    work_w, work_h = work_area(width, height)
    x, y, w, h = rect
    w = min(w, work_w)
    h = min(h, work_h)
    x = max(0, min(x, max(0, work_w - w)))
    y = max(0, min(y, max(0, work_h - h)))
    return x, y, w, h


def terminal_rect(width: int, height: int) -> tuple[int, int, int, int]:
    work_w, work_h = work_area(width, height)
    w = clamp(work_w * 45 // 100, 420, 900)
    h = clamp(work_h * 37 // 100, 250, 520)
    x = max(0, work_w - w - 36)
    y = 56
    return place_rect((x, y, w, h), width, height)


def terminal_client_rect(width: int, height: int) -> tuple[int, int, int, int]:
    x, y, w, h = terminal_rect(width, height)
    return (
        x + BORDER_W,
        y + BORDER_W + TITLE_H,
        max(0, w - BORDER_W * 2),
        max(0, h - BORDER_W * 2 - TITLE_H),
    )


def region_contains(region: tuple[int, int, int, int], x: int, y: int) -> bool:
    rx, ry, rw, rh = region
    return rx <= x < rx + rw and ry <= y < ry + rh


def parse_ppm(path: Path) -> tuple[int, int, bytes]:
    data = path.read_bytes()
    tokens: list[bytes] = []
    pos = 0
    length = len(data)
    while len(tokens) < 4:
        while pos < length and data[pos:pos + 1].isspace():
            pos += 1
        if pos < length and data[pos:pos + 1] == b"#":
            while pos < length and data[pos:pos + 1] != b"\n":
                pos += 1
            continue
        start = pos
        while pos < length and not data[pos:pos + 1].isspace():
            pos += 1
        if start == pos:
            raise QAError(f"invalid PPM header in {path}")
        tokens.append(data[start:pos])
    if tokens[0] != b"P6":
        raise QAError(f"{path}: unsupported PPM magic {tokens[0]!r}")
    width, height, maxval = int(tokens[1]), int(tokens[2]), int(tokens[3])
    if maxval != 255:
        raise QAError(f"{path}: unsupported maxval {maxval}")
    if pos >= length or not data[pos:pos + 1].isspace():
        raise QAError(f"{path}: missing header terminator")
    if data[pos:pos + 2] == b"\r\n":
        pos += 2
    else:
        pos += 1
    pixels = data[pos:pos + width * height * 3]
    if len(pixels) != width * height * 3:
        raise QAError(
            f"{path}: truncated pixel data ({len(pixels)} != {width * height * 3})"
        )
    return width, height, pixels


def encode_png(width: int, height: int, pixels: bytes) -> bytes:
    stride = width * 3
    raw = bytearray((stride + 1) * height)
    out = 0
    for y in range(height):
        raw[out] = 0
        out += 1
        start = y * stride
        raw[out:out + stride] = pixels[start:start + stride]
        out += stride
    compressed = zlib.compress(bytes(raw), level=6)

    def chunk(kind: bytes, payload: bytes) -> bytes:
        return (
            struct.pack(">I", len(payload))
            + kind
            + payload
            + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)
        )

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", compressed)
        + chunk(b"IEND", b"")
    )


def png_dimensions(path: Path) -> tuple[int, int]:
    data = path.read_bytes()
    if len(data) < 33 or data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
        raise QAError(f"{path}: invalid PNG header")
    width, height = struct.unpack(">II", data[16:24])
    return width, height


@dataclasses.dataclass
class Shot:
    name: str
    path: Path
    width: int
    height: int
    pixels: bytes
    png_bytes: int
    sha256: str

    def pixel(self, x: int, y: int) -> bytes:
        if not (0 <= x < self.width and 0 <= y < self.height):
            raise CheckFailed(f"pixel ({x},{y}) outside {self.width}x{self.height}")
        offset = (y * self.width + x) * 3
        return self.pixels[offset:offset + 3]

    def color_count(
        self,
        color: bytes,
        region: Optional[tuple[int, int, int, int]] = None,
    ) -> int:
        if len(color) != 3:
            raise ValueError("color must be three RGB bytes")
        if region is None:
            x0, y0, x1, y1 = 0, 0, self.width, self.height
        else:
            rx, ry, rw, rh = region
            x0 = max(0, rx)
            y0 = max(0, ry)
            x1 = min(self.width, rx + rw)
            y1 = min(self.height, ry + rh)
        count = 0
        row_bytes = self.width * 3
        for y in range(y0, y1):
            row_start = y * row_bytes + x0 * 3
            row = self.pixels[row_start:row_start + (x1 - x0) * 3]
            pos = 0
            while True:
                idx = row.find(color, pos)
                if idx < 0:
                    break
                if idx % 3 == 0:
                    count += 1
                    pos = idx + 3
                else:
                    pos = idx + 1
        return count

    def summary(self) -> dict[str, Any]:
        total = self.width * self.height
        black = self.color_count(b"\x00\x00\x00")
        sampled_colors: set[bytes] = set()
        step = max(1, total // 120_000)
        for index in range(0, total, step):
            offset = index * 3
            sampled_colors.add(self.pixels[offset:offset + 3])
        return {
            "file": self.path.name,
            "width": self.width,
            "height": self.height,
            "bytes": self.png_bytes,
            "sha256": self.sha256,
            "non_black_fraction": round((total - black) / total, 6),
            "sampled_unique_colors": len(sampled_colors),
        }


def verify_shot(shot: Shot, expected: Optional[tuple[int, int]] = None) -> dict[str, Any]:
    if expected is not None and (shot.width, shot.height) != expected:
        raise CheckFailed(
            f"{shot.name}: screenshot {shot.width}x{shot.height}, expected {expected[0]}x{expected[1]}"
        )
    png_w, png_h = png_dimensions(shot.path)
    if (png_w, png_h) != (shot.width, shot.height):
        raise CheckFailed(f"{shot.name}: PNG header is {png_w}x{png_h}")
    summary = shot.summary()
    if summary["non_black_fraction"] < 0.80:
        raise CheckFailed(
            f"{shot.name}: mostly black ({summary['non_black_fraction']:.3f} non-black)"
        )
    if summary["sampled_unique_colors"] < 12:
        raise CheckFailed(
            f"{shot.name}: only {summary['sampled_unique_colors']} sampled colours"
        )
    return (
        f"{summary['width']}x{summary['height']}, "
        f"{summary['non_black_fraction']:.3f} non-black, "
        f"{summary['sampled_unique_colors']} sampled colours, {summary['bytes']} bytes"
    )


def count_diff(
    first: Shot,
    second: Shot,
    region: Optional[tuple[int, int, int, int]] = None,
    stop_at: Optional[int] = None,
) -> int:
    if (first.width, first.height) != (second.width, second.height):
        raise CheckFailed("cannot diff screenshots of different dimensions")
    if region is None:
        x0, y0, x1, y1 = 0, 0, first.width, first.height
    else:
        rx, ry, rw, rh = region
        x0 = max(0, rx)
        y0 = max(0, ry)
        x1 = min(first.width, rx + rw)
        y1 = min(first.height, ry + rh)
    diff = 0
    row_bytes = first.width * 3
    a = first.pixels
    b = second.pixels
    for y in range(y0, y1):
        start = y * row_bytes + x0 * 3
        end = y * row_bytes + x1 * 3
        row_a = a[start:end]
        row_b = b[start:end]
        if row_a == row_b:
            continue
        for offset in range(0, len(row_a), 3):
            if row_a[offset:offset + 3] != row_b[offset:offset + 3]:
                diff += 1
                if stop_at is not None and diff >= stop_at:
                    return diff
    return diff


def require(condition: bool, message: str) -> None:
    if not condition:
        raise CheckFailed(message)


def require_diff(
    first: Shot,
    second: Shot,
    minimum: int,
    label: str,
    region: Optional[tuple[int, int, int, int]] = None,
) -> str:
    diff = count_diff(first, second, region=region, stop_at=minimum)
    if diff < minimum:
        raise CheckFailed(f"{label}: only {diff} pixels differ (need {minimum})")
    return f"{diff} >= {minimum} differing pixels ({label})"


def verify_cursor_mask(shot: Shot, x: int, y: int, background=None) -> str:
    checked = 0
    for dy in range(min(CURSOR_H, shot.height - y)):
        for dx in range(min(CURSOR_W, shot.width - x)):
            total = cursor_samples(OUTLINE, dx, dy)
            # Only fully covered pixels are independent of the background.
            # At the clipped screen corner the desktop is the exact reference.
            if not total or (total < 64 and background is None):
                continue
            white = cursor_samples(INTERIOR, dx, dy)
            fill = (white * 255 + total // 2) // total
            expected = bytes((c * (255 - fill) + 255 * fill) // 255 for c in CURSOR_OUTLINE)
            px, py = x + dx, y + dy
            if total < 64:
                alpha = (total * 255 + 32) // 64
                expected = bytes((c * alpha + base * (255-alpha) + 127) // 255
                                 for c, base in zip(expected, background.pixel(px, py)))
            got = shot.pixel(px, py)
            if got != expected:
                raise CheckFailed(
                    f"{shot.name}: cursor pixel ({px},{py}) is "
                    f"#{got.hex()}, expected #{expected.hex()} for hotspot ({x},{y})"
                )
            checked += 1
    if checked == 0:
        raise CheckFailed(f"{shot.name}: no visible cursor pixels for hotspot ({x},{y})")
    return f"hotspot ({x},{y}), {checked} antialiased cursor pixel(s) matched"


def verify_start_button_gradient(shot: Shot) -> str:
    sx, sy, sw, sh = start_rect(shot.width, shot.height)
    if sw <= 4 or sh <= 17:
        raise CheckFailed("Start button cannot be tested at this resolution")
    t = (17 * 255) // (sh - 1) if sh > 1 else 0
    expected = bytes(
        (a * (255 - t) + b * t) // 255
        for a, b in zip(RGB_START_TOP, RGB_START_BOTTOM)
    )
    got = shot.pixel(sx + 4, sy + 17)
    if got != expected:
        raise CheckFailed(
            f"{shot.name}: Start gradient at ({sx + 4},{sy + 17}) is "
            f"#{got.hex()}, expected #{expected.hex()}"
        )
    return f"Start gradient matched at ({sx + 4},{sy + 17})"


def _connect_unix(path: Path, timeout: float) -> socket.socket:
    deadline = time.monotonic() + timeout
    last_error: Optional[OSError] = None
    while time.monotonic() < deadline:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            sock.connect(str(path))
            sock.setblocking(False)
            return sock
        except OSError as exc:
            last_error = exc
            sock.close()
            time.sleep(0.02)
    raise QAError(f"timed out connecting to unix socket {path}: {last_error}")


class SerialClient:
    def __init__(self, path: Path, timeout: float, log_path: Path, proc: subprocess.Popen[bytes]):
        self.sock = _connect_unix(path, timeout)
        self.log_path = log_path
        self.log = log_path.open("wb")
        self.data = bytearray()
        self.eof = False
        self.proc = proc

    def pump(self) -> None:
        while True:
            ready, _, _ = select.select([self.sock], [], [], 0)
            if not ready:
                break
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                break
            except OSError:
                self.eof = True
                break
            if not chunk:
                self.eof = True
                break
            self.data.extend(chunk)
            self.log.write(chunk)
            self.log.flush()

    def mark(self) -> int:
        self.pump()
        return len(self.data)

    def send(self, payload: bytes) -> None:
        _, writable, _ = select.select([], [self.sock], [], 2.0)
        if not writable:
            raise QAError("COM1 serial socket is not writable")
        self.sock.sendall(payload)

    def text(self) -> str:
        self.pump()
        return bytes(self.data).decode("utf-8", "replace")

    def text_since(self, mark: int) -> str:
        self.pump()
        return bytes(self.data[mark:]).decode("utf-8", "replace")

    def _exit_context(self) -> str:
        tail = bytes(self.data[-1800:]).decode("utf-8", "replace")
        rc = self.proc.poll()
        return f"QEMU rc={rc}, serial tail:\n{tail}"

    def wait_for(self, needle: str | bytes, timeout: float, start: int = 0) -> str:
        if isinstance(needle, str):
            needle_bytes = needle.encode("utf-8")
        else:
            needle_bytes = needle
        deadline = time.monotonic() + timeout
        while True:
            self.pump()
            if needle_bytes in self.data[start:]:
                return needle if isinstance(needle, str) else needle_bytes.decode("utf-8", "replace")
            if self.proc.poll() is not None:
                self.pump()
                if needle_bytes in self.data[start:]:
                    return needle if isinstance(needle, str) else needle_bytes.decode("utf-8", "replace")
                raise QAError(
                    f"timed out waiting for {needle!r} (QEMU exited); {self._exit_context()}"
                )
            if time.monotonic() >= deadline:
                raise QAError(
                    f"timed out after {timeout:.1f}s waiting for {needle!r}; {self._exit_context()}"
                )
            time.sleep(0.005)

    def wait_regex(self, pattern: str, timeout: float, start: int = 0) -> str:
        deadline = time.monotonic() + timeout
        regex = re.compile(pattern)
        while True:
            self.pump()
            match = regex.search(bytes(self.data[start:]).decode("utf-8", "replace"))
            if match:
                return match.group(0)
            if self.proc.poll() is not None:
                self.pump()
                match = regex.search(bytes(self.data[start:]).decode("utf-8", "replace"))
                if match:
                    return match.group(0)
                raise QAError(
                    f"timed out waiting for regex {pattern!r} (QEMU exited); {self._exit_context()}"
                )
            if time.monotonic() >= deadline:
                raise QAError(
                    f"timed out after {timeout:.1f}s waiting for regex {pattern!r}; "
                    f"{self._exit_context()}"
                )
            time.sleep(0.005)

    def close(self) -> None:
        self.pump()
        try:
            self.sock.close()
        except OSError:
            pass
        try:
            self.log.flush()
            self.log.close()
        except OSError:
            pass


class QMPClient:
    def __init__(self, path: Path, timeout: float, log_path: Path):
        self.sock = _connect_unix(path, timeout)
        self.buffer = bytearray()
        self.log = log_path.open("w", encoding="utf-8", errors="replace")
        self.next_id = 1
        self.events: list[dict[str, Any]] = []
        greeting_line = self._readline(timeout)
        self._log_in(greeting_line)
        greeting = json.loads(greeting_line)
        if "QMP" not in greeting:
            raise QAError(f"unexpected QMP greeting: {greeting_line!r}")
        self.greeting = greeting
        self.execute("qmp_capabilities", timeout=timeout)

    def _log_out(self, line: str) -> None:
        self.log.write("C: " + line.rstrip("\n") + "\n")
        self.log.flush()

    def _log_in(self, line: str) -> None:
        self.log.write("S: " + line.rstrip("\n") + "\n")
        self.log.flush()

    def _readline(self, timeout: float) -> str:
        deadline = time.monotonic() + timeout
        while True:
            newline = self.buffer.find(b"\n")
            if newline >= 0:
                line = bytes(self.buffer[:newline + 1])
                del self.buffer[:newline + 1]
                return line.decode("utf-8", "replace")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise QAError("timed out reading QMP response")
            ready, _, _ = select.select([self.sock], [], [], remaining)
            if not ready:
                raise QAError("timed out reading QMP response")
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                continue
            if not chunk:
                raise QAError("QMP socket closed by QEMU")
            self.buffer.extend(chunk)

    def execute(
        self,
        command: str,
        arguments: Optional[dict[str, Any]] = None,
        timeout: float = 15.0,
    ) -> Any:
        request_id = str(self.next_id)
        self.next_id += 1
        request: dict[str, Any] = {"execute": command, "id": request_id}
        if arguments is not None:
            request["arguments"] = arguments
        line = json.dumps(request, separators=(",", ":")) + "\n"
        self._log_out(line.strip())
        try:
            self.sock.sendall(line.encode("utf-8"))
        except OSError as exc:
            raise QAError(f"failed sending QMP {command}: {exc}") from exc
        deadline = time.monotonic() + timeout
        while True:
            response_line = self._readline(max(0.1, deadline - time.monotonic()))
            self._log_in(response_line)
            response = json.loads(response_line)
            if "event" in response:
                self.events.append(response)
                continue
            if response.get("id") not in (None, request_id):
                continue
            if "error" in response:
                raise QAError(f"QMP {command} failed: {response['error']}")
            if "return" in response:
                return response["return"]
            raise QAError(f"unexpected QMP response for {command}: {response}")

    def send_key(self, qcodes: list[str], hold_ms: int = 20, post_ms: int = 30) -> None:
        keys = [{"type": "qcode", "data": code} for code in qcodes]
        self.execute("send-key", {"keys": keys, "hold-time": hold_ms})
        time.sleep((hold_ms + post_ms) / 1000.0)

    def key_tap(self, qcode: str, hold_ms: int = 20, post_ms: int = 30) -> None:
        self.send_key([qcode], hold_ms=hold_ms, post_ms=post_ms)

    def type_text(self, text: str) -> None:
        simple = {
            " ": "spc",
            ".": "dot",
            "/": "slash",
            "\\": "backslash",
            "-": "minus",
            "_": "shift_minus",
        }
        for char in text:
            if char.isalpha():
                if char.isupper():
                    self.send_key(["shift", char.lower()], hold_ms=16, post_ms=26)
                else:
                    self.key_tap(char, hold_ms=16, post_ms=26)
            elif char.isdigit():
                self.key_tap(char, hold_ms=16, post_ms=26)
            elif char == "_":
                self.send_key(["shift", "minus"], hold_ms=16, post_ms=26)
            elif char in simple:
                self.key_tap(simple[char], hold_ms=16, post_ms=26)
            else:
                raise QAError(f"no QKeyCode mapping for {char!r}")

    def mouse_rel(self, dx: int, dy: int, chunk: int = 80, pause_s: float = 0.012) -> None:
        remaining_x = int(dx)
        remaining_y = int(dy)
        while remaining_x != 0 or remaining_y != 0:
            step_x = max(-chunk, min(chunk, remaining_x))
            step_y = max(-chunk, min(chunk, remaining_y))
            events: list[dict[str, Any]] = []
            if step_x:
                events.append({"type": "rel", "data": {"axis": "x", "value": step_x}})
            if step_y:
                events.append({"type": "rel", "data": {"axis": "y", "value": step_y}})
            self.execute("input-send-event", {"events": events})
            remaining_x -= step_x
            remaining_y -= step_y
            if remaining_x or remaining_y:
                time.sleep(pause_s)

    def mouse_click_left(self) -> None:
        self.execute(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"button": "left", "down": True}}]},
        )
        time.sleep(0.06)
        self.execute(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"button": "left", "down": False}}]},
        )
        time.sleep(0.10)

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass
        try:
            self.log.flush()
            self.log.close()
        except OSError:
            pass


class QEMUSession:
    def __init__(
        self,
        args: argparse.Namespace,
        spec: ScenarioSpec,
        image_copy: Path,
        ovmf: Path,
        scenario_dir: Path,
        runtime_dir: Path,
        qemu_version: str,
    ):
        self.args = args
        self.spec = spec
        self.image_copy = image_copy
        self.ovmf = ovmf
        self.scenario_dir = scenario_dir
        self.runtime_dir = runtime_dir
        self.qemu_version = qemu_version
        self.shots_dir = scenario_dir / "shots"
        self.shots_dir.mkdir(parents=True, exist_ok=True)
        self.runtime_dir.mkdir(parents=True, exist_ok=True)
        self.qmp_path = runtime_dir / "qmp.sock"
        self.serial_path = runtime_dir / "com1.sock"
        self.serial_log = scenario_dir / "serial.log"
        self.qemu_log = scenario_dir / "qemu.log"
        self.qmp_log = scenario_dir / "qmp.log"
        self.qemu_argv: list[str] = []
        self.proc: Optional[subprocess.Popen[bytes]] = None
        self.serial: Optional[SerialClient] = None
        self.qmp: Optional[QMPClient] = None
        self.qemu_log_file = None
        self.t0 = 0.0
        self.machine = "q35" + (
            "," + ",".join(spec.machine_extra) if spec.machine_extra else ""
        )

    def build_argv(self) -> list[str]:
        argv = [
            self.args.qemu,
            "-machine", self.machine,
            "-m", f"{self.spec.ram_mb}M",
            "-bios", str(self.ovmf),
        ]
        if self.spec.vgamem_mb is not None:
            argv += [
                "-vga", "none",
                "-device",
                f"VGA,vgamem_mb={self.spec.vgamem_mb}",
            ]
        argv += [
            "-drive",
            f"file={self.image_copy},format=raw,if=ide,index=0,snapshot=on",
            "-net", "none",
            "-display", "none",
            "-qmp", f"unix:{self.qmp_path},server=on,wait=off",
            "-serial", f"unix:{self.serial_path},server=on,wait=off",
            "-no-reboot",
        ]
        return argv

    def start(self) -> None:
        self.qemu_argv = self.build_argv()
        self.qemu_log_file = self.qemu_log.open("wb")
        self.qemu_log_file.write(
            (
                f"qemu: {self.qemu_version}\n"
                f"argv: {' '.join(shlex.quote(arg) for arg in self.qemu_argv)}\n"
            ).encode("utf-8")
        )
        self.qemu_log_file.flush()
        self.t0 = time.monotonic()
        self.proc = subprocess.Popen(
            self.qemu_argv,
            stdin=subprocess.DEVNULL,
            stdout=self.qemu_log_file,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        self.serial = SerialClient(
            self.serial_path, self.args.event_timeout, self.serial_log, self.proc
        )
        self.qmp = QMPClient(self.qmp_path, self.args.event_timeout, self.qmp_log)

    def elapsed(self) -> float:
        return round(time.monotonic() - self.t0, 3)

    def screenshot(self, name: str, settle_s: float = 0.15) -> Shot:
        if self.qmp is None:
            raise QAError("QMP is not connected")
        if settle_s > 0:
            time.sleep(settle_s)
        counter = len(list(self.shots_dir.glob("*.png"))) + 1
        ppm_path = self.runtime_dir / f"shot-{counter:02d}.ppm"
        self.qmp.execute("screendump", {"filename": str(ppm_path)}, timeout=self.args.event_timeout)
        if not ppm_path.is_file():
            raise QAError(f"QEMU did not create screendump {ppm_path}")
        width, height, pixels = parse_ppm(ppm_path)
        png = encode_png(width, height, pixels)
        png_path = self.shots_dir / name
        png_path.write_bytes(png)
        ppm_path.unlink(missing_ok=True)
        if png_dimensions(png_path) != (width, height):
            raise QAError(f"encoded PNG header mismatch for {name}")
        return Shot(
            name=name,
            path=png_path,
            width=width,
            height=height,
            pixels=pixels,
            png_bytes=len(png),
            sha256=hashlib.sha256(png).hexdigest(),
        )

    def cleanup(self) -> dict[str, Any]:
        info: dict[str, Any] = {
            "process_running_before_cleanup": False,
            "terminated_by_cleanup": False,
            "killed_by_cleanup": False,
            "returncode": None,
        }
        if self.qmp is not None:
            self.qmp.close()
            self.qmp = None
        if self.serial is not None:
            self.serial.close()
            self.serial = None
        if self.proc is not None:
            alive = self.proc.poll() is None
            info["process_running_before_cleanup"] = alive
            if alive:
                try:
                    self.proc.terminate()
                    self.proc.wait(timeout=4.0)
                    info["terminated_by_cleanup"] = True
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    try:
                        self.proc.wait(timeout=4.0)
                    except subprocess.TimeoutExpired:
                        pass
                    info["killed_by_cleanup"] = True
            info["returncode"] = self.proc.poll()
        if self.qemu_log_file is not None:
            try:
                self.qemu_log_file.flush()
                self.qemu_log_file.close()
            except OSError:
                pass
            self.qemu_log_file = None
        if not self.args.keep_temp:
            shutil.rmtree(self.runtime_dir, ignore_errors=True)
        return info


class ScenarioRun:
    def __init__(self, spec: ScenarioSpec, scenario_dir: Path):
        self.spec = spec
        self.scenario_dir = scenario_dir
        self.checks: list[dict[str, Any]] = []
        self.timings: dict[str, float] = {}
        self.durations: dict[str, float] = {}
        self.shots_meta: list[dict[str, Any]] = []
        self.memory_samples: list[dict[str, Any]] = []
        self.gop: Optional[tuple[int, int]] = None
        self.extra: dict[str, Any] = {}
        self.error: Optional[str] = None
        self.error_traceback: Optional[str] = None
        self.status = "failed"
        self.wall_start = 0.0
        self.wall_end = 0.0
        self.cleanup_info: dict[str, Any] = {}
        self.wall_utc_start = utc_now()
        self.wall_utc_end = ""
        self.start_mono = 0.0

    def check(self, name: str, function: Callable[[], Any]) -> Any:
        started = time.monotonic()
        try:
            result = function()
            if result is False:
                raise CheckFailed("check returned False")
            detail = "ok" if result is None else str(result)
            self.checks.append(
                {
                    "name": name,
                    "status": "pass",
                    "detail": detail,
                    "elapsed_s": round(time.monotonic() - started, 3),
                }
            )
            return result
        except Exception as exc:
            if isinstance(exc, CheckFailed):
                detail = str(exc)
            else:
                detail = f"{type(exc).__name__}: {exc}"
            self.checks.append(
                {
                    "name": name,
                    "status": "fail",
                    "detail": detail,
                    "elapsed_s": round(time.monotonic() - started, 3),
                }
            )
            raise CheckFailed(f"{name}: {detail}") from exc

    def milestone(self, name: str, vm: QEMUSession) -> None:
        self.timings[name] = vm.elapsed()

    def duration(self, name: str, started: float) -> None:
        self.durations[name] = round(time.monotonic() - started, 3)

    def shot(self, vm: QEMUSession, name: str, settle_s: float = 0.15) -> Shot:
        shot = vm.screenshot(name, settle_s=settle_s)
        self.shots_meta.append(shot.summary())
        return shot


def parse_mem_segment(text: str) -> dict[str, Any]:
    frames = FRAME_RE.findall(text)
    heap = HEAP_RE.findall(text)
    if len(frames) != 1 or len(heap) != 1:
        raise CheckFailed(
            f"expected exactly one frames+heap MEM pair, got {len(frames)} frames and "
            f"{len(heap)} heap lines; segment={text[-600:]!r}"
        )
    f = [int(v) for v in frames[0]]
    h = [int(v) for v in heap[0]]
    return {
        "frames": {
            "managed": f[0],
            "free": f[1],
            "allocated": f[2],
            "alloc_calls": f[3],
            "free_calls": f[4],
        },
        "heap": {
            "total_kib": h[0],
            "free_kib": h[1],
            "used_kib": h[2],
            "allocs": h[3],
            "frees": h[4],
        },
    }


def run_terminal_command(
    vm: QEMUSession,
    sc: ScenarioRun,
    command: str,
    expect_regex: str,
) -> tuple[int, str]:
    assert vm.serial is not None and vm.qmp is not None
    mark = vm.serial.mark()
    vm.qmp.type_text(command)
    vm.qmp.key_tap("ret", hold_ms=22, post_ms=35)
    vm.serial.wait_for(f"[term] cmd={command}", vm.args.event_timeout, start=mark)
    vm.serial.wait_regex(expect_regex, vm.args.event_timeout, start=mark)
    return mark, vm.serial.text_since(mark)


def capture_mem_sample(
    vm: QEMUSession,
    sc: ScenarioRun,
    label: str,
    screenshot_name: str,
) -> tuple[Shot, dict[str, Any]]:
    assert vm.serial is not None
    _, segment = run_terminal_command(
        vm,
        sc,
        "mem",
        r"MEM: heap total=\d+ KiB free=\d+ KiB used=\d+ KiB allocs=\d+ frees=\d+",
    )
    sample = parse_mem_segment(segment)
    sample["label"] = label
    sc.memory_samples.append(sample)
    time.sleep(0.12)
    shot = sc.shot(vm, screenshot_name, settle_s=0.10)
    return shot, sample


def run_demo_once(
    vm: QEMUSession,
    sc: ScenarioRun,
    label: str,
    screenshot_name: str,
) -> Shot:
    assert vm.serial is not None
    mark, segment = run_terminal_command(
        vm,
        sc,
        "run demo.exe",
        r"PE-KERNEL: demo\.exe exited with code 0",
    )
    # Make sure all three salient lines for this launch are present in this
    # exact serial segment, not merely somewhere earlier in the boot log.
    required = [
        "[pe] image source: FAT32",
        "Hello from a real PE32+ .exe running on bare metal",
        "PE-KERNEL: demo.exe exited with code 0",
    ]
    for needle in required:
        if segment.count(needle) != 1:
            raise CheckFailed(
                f"{label}: expected exactly one {needle!r}, found {segment.count(needle)}; "
                f"segment tail={segment[-700:]!r}"
            )
    forbidden = [
        "embedded fallback",
        "demo.exe failed",
        "frame imbalance",
        "unsupported image",
    ]
    for needle in forbidden:
        if needle in segment:
            raise CheckFailed(f"{label}: forbidden log marker {needle!r} present")
    time.sleep(0.15)
    return sc.shot(vm, screenshot_name, settle_s=0.10)


def run_core_scenario(vm: QEMUSession, sc: ScenarioRun) -> None:
    assert vm.serial is not None and vm.qmp is not None
    serial = vm.serial
    qmp = vm.qmp
    spec = sc.spec
    boot_timeout = vm.args.boot_timeout
    event_timeout = vm.args.event_timeout

    sc.milestone("serial_connected", vm)
    sc.milestone("qmp_connected", vm)

    def check_gop() -> str:
        match_text = serial.wait_regex(
            r"\[gop\] (\d+)x(\d+) pitch=(\d+) layout=(\w+)", boot_timeout
        )
        sc.milestone("gop_selected", vm)
        match = GOP_RE.search(match_text)
        if not match:
            raise CheckFailed(f"could not parse GOP line {match_text!r}")
        gop = (int(match.group(1)), int(match.group(2)))
        sc.gop = gop
        if spec.expected_gop is not None and gop != spec.expected_gop:
            raise CheckFailed(
                f"GOP is {gop[0]}x{gop[1]}, expected {spec.expected_gop[0]}x{spec.expected_gop[1]} "
                f"from emulated VGA parameters"
            )
        return f"{gop[0]}x{gop[1]} ({match_text})"

    sc.check("gop_mode_from_emulated_video_device", check_gop)
    assert sc.gop is not None
    gop = sc.gop
    width, height = gop

    sc.check(
        "boot_splash_marker",
        lambda: serial.wait_for("[gui] splash", boot_timeout),
    )
    sc.milestone("splash", vm)
    splash = sc.shot(vm, "01-splash.png", settle_s=0.0)
    sc.check("splash_screenshot_png", lambda: verify_shot(splash, expected=gop))

    def wait_desktop() -> str:
        match_text = serial.wait_regex(
            r"\[gui\] desktop ready: (\d+)x(\d+)", boot_timeout
        )
        sc.milestone("desktop_ready", vm)
        match = DESKTOP_RE.search(match_text + ",")
        if not match:
            raise CheckFailed(f"could not parse desktop-ready marker {match_text!r}")
        actual = (int(match.group(1)), int(match.group(2)))
        if actual != gop:
            raise CheckFailed(f"desktop ready is {actual}, GOP is {gop}")
        return f"{actual[0]}x{actual[1]}"

    sc.check("boot_desktop_ready", wait_desktop)
    desktop = sc.shot(vm, "02-desktop.png", settle_s=0.12)
    sc.check("desktop_screenshot_png", lambda: verify_shot(desktop, expected=gop))
    sc.check("desktop_start_button_gradient", lambda: verify_start_button_gradient(desktop))
    sc.check(
        "desktop_initial_cursor_center",
        lambda: verify_cursor_mask(desktop, width // 2, height // 2),
    )
    sc.check(
        "splash_differs_from_desktop",
        lambda: require_diff(
            splash,
            desktop,
            width * height // 4,
            "splash vs desktop",
        ),
    )

    # Push relative PS/2 input far beyond the bottom-right corner.  The guest
    # clamps the hotspot to (width-1, height-1), clipping the arrow.
    center_x, center_y = width // 2, height // 2
    edge_x, edge_y = width - 1, height - 1
    move_started = time.monotonic()
    qmp.mouse_rel(edge_x - center_x + width + 320, edge_y - center_y + height + 240)
    sc.duration("mouse_to_bottom_right_s", move_started)
    time.sleep(0.35)
    edge_shot = sc.shot(vm, "03-cursor-bottom-right.png", settle_s=0.05)
    sc.check("edge_screenshot_png", lambda: verify_shot(edge_shot, expected=gop))
    def check_edge_clamp() -> str:
        detail = verify_cursor_mask(edge_shot, edge_x, edge_y, desktop)
        require(
            edge_shot.pixel(edge_x, edge_y) != desktop.pixel(edge_x, edge_y),
            "bottom-right pixel did not change to the cursor outline",
        )
        require(
            edge_shot.pixel(edge_x - 1, edge_y) == desktop.pixel(edge_x - 1, edge_y)
            and edge_shot.pixel(edge_x, edge_y - 1) == desktop.pixel(edge_x, edge_y - 1),
            "pixels adjacent to the clipped cursor were not preserved",
        )
        return detail + "; edge pixel changed to cursor outline, clipped neighbours preserved"

    sc.check("relative_mouse_clamped_bottom_right", check_edge_clamp)

    start_x, start_y = start_center(width, height)
    move_started = time.monotonic()
    qmp.mouse_rel(start_x - edge_x, start_y - edge_y)
    sc.duration("mouse_edge_to_start_s", move_started)
    time.sleep(0.35)
    hover_shot = sc.shot(vm, "04-cursor-start-hover.png", settle_s=0.05)
    sc.check("start_hover_screenshot_png", lambda: verify_shot(hover_shot, expected=gop))
    def check_return_to_start() -> str:
        detail = verify_cursor_mask(hover_shot, start_x, start_y)
        require(
            hover_shot.pixel(edge_x, edge_y) == desktop.pixel(edge_x, edge_y),
            f"old edge pixel #{hover_shot.pixel(edge_x, edge_y).hex()} != "
            f"clean desktop #{desktop.pixel(edge_x, edge_y).hex()}",
        )
        return detail + "; old bottom-right cursor pixel restored"

    sc.check("relative_mouse_returned_from_edge_to_start", check_return_to_start)
    def check_start_hover() -> str:
        sx, sy, sw, _ = start_rect(width, height)
        border_point = (sx + sw // 2, sy)
        before = edge_shot.pixel(*border_point)
        after = hover_shot.pixel(*border_point)
        if before == after or sum(after) <= sum(before) + 100:
            raise CheckFailed(
                f"Start hover highlight at {border_point} did not brighten: "
                f"#{before.hex()} -> #{after.hex()}"
            )
        diff = count_diff(edge_shot, hover_shot, region=start_rect(width, height), stop_at=200)
        if diff < 200:
            raise CheckFailed(
                f"Start hover changed only {diff} pixels inside the Start button"
            )
        return (
            f"Start border highlighted #{before.hex()} -> #{after.hex()}; "
            f"{diff} >= 200 pixels changed in Start rect including cursor"
        )

    sc.check("start_hover_repaint_visible", check_start_hover)

    menu_x, menu_y, menu_w, menu_h = menu_rect(width, height)
    menu_region = (menu_x, menu_y, menu_w, menu_h)
    search_x, search_y, search_w, search_h = menu_search_rect(width, height)
    search_region = (search_x, search_y, search_w, search_h)

    mark = serial.mark()
    qmp.mouse_click_left()
    serial.wait_for("[menu] open", event_timeout, start=mark)
    sc.milestone("start_menu_click_open", vm)
    time.sleep(0.22)
    menu_click_shot = sc.shot(vm, "05-start-menu.png", settle_s=0.05)
    sc.check("click_start_menu_screenshot_png", lambda: verify_shot(menu_click_shot, expected=gop))

    def check_menu_visible(shot: Shot) -> str:
        bg = shot.color_count(MENU_BG, menu_region)
        minimum = max(8000, menu_w * menu_h // 4)
        if bg < minimum:
            raise CheckFailed(
                f"{shot.name}: only {bg} menu-background pixels in {menu_w}x{menu_h} menu region"
            )
        return f"{bg} menu-background pixels inside {menu_w}x{menu_h} popup"

    sc.check("click_start_menu_repainted", lambda: check_menu_visible(menu_click_shot))
    sc.check(
        "start_menu_differs_from_hover_desktop",
        lambda: require_diff(
            hover_shot,
            menu_click_shot,
            10000,
            "Start menu popup vs desktop",
            region=menu_region,
        ),
    )

    # Close the click-opened menu, then prove F1 opens it from a clean desktop.
    mark = serial.mark()
    qmp.key_tap("esc", hold_ms=22, post_ms=35)
    serial.wait_for("[menu] closed", event_timeout, start=mark)
    sc.check("escape_closes_start_menu", lambda: "[menu] closed")
    mark = serial.mark()
    qmp.key_tap("f1", hold_ms=24, post_ms=40)
    serial.wait_for("[menu] open", event_timeout, start=mark)
    sc.milestone("f1_menu_open", vm)
    time.sleep(0.22)
    f1_shot = sc.shot(vm, "06-f1-menu.png", settle_s=0.05)
    sc.check("f1_menu_screenshot_png", lambda: verify_shot(f1_shot, expected=gop))
    sc.check("f1_opens_start_menu", lambda: check_menu_visible(f1_shot))

    # Keyboard search for Terminal inside the open Start menu.
    qmp.type_text("terminal")
    time.sleep(0.25)
    search_shot = sc.shot(vm, "07-search-terminal.png", settle_s=0.05)
    sc.check("terminal_search_screenshot_png", lambda: verify_shot(search_shot, expected=gop))
    sc.check(
        "keyboard_search_changes_menu",
        lambda: require_diff(
            f1_shot,
            search_shot,
            500,
            "typing 'terminal' in Start menu",
            region=menu_region,
        ),
    )
    sc.check(
        "keyboard_search_changes_search_field",
        lambda: require_diff(
            f1_shot,
            search_shot,
            100,
            "typing 'terminal' in search field",
            region=search_region,
        ),
    )

    mark = serial.mark()
    qmp.key_tap("ret", hold_ms=24, post_ms=40)
    serial.wait_for("[wm] open Terminal", event_timeout, start=mark)
    sc.milestone("terminal_open", vm)
    time.sleep(0.30)
    term_open_shot = sc.shot(vm, "08-terminal-open.png", settle_s=0.08)
    sc.check("terminal_open_screenshot_png", lambda: verify_shot(term_open_shot, expected=gop))
    term_client = terminal_client_rect(width, height)
    term_area = term_client[2] * term_client[3]

    def check_terminal_visible(shot: Shot) -> str:
        count = shot.color_count(TERM_BG, term_client)
        minimum = max(1000, term_area // 2)
        if count < minimum:
            raise CheckFailed(
                f"{shot.name}: only {count} terminal-background pixels in client "
                f"{term_client} (need {minimum})"
            )
        return f"{count}/{term_area} terminal-background pixels in client {term_client}"

    sc.check(
        "keyboard_terminal_search_opens_terminal",
        lambda: check_terminal_visible(term_open_shot),
    )

    mem_baseline_started = time.monotonic()
    mem_base_shot, base_sample = capture_mem_sample(
        vm, sc, "baseline", "09-mem-baseline.png"
    )
    sc.milestone("mem_baseline", vm)
    sc.duration("mem_baseline_s", mem_baseline_started)
    sc.check("mem_baseline_screenshot_png", lambda: verify_shot(mem_base_shot, expected=gop))
    sc.check(
        "mem_baseline_valid",
        lambda: (
            f"frames free={base_sample['frames']['free']} "
            f"allocated={base_sample['frames']['allocated']} "
            f"heap free={base_sample['heap']['free_kib']} KiB "
            f"used={base_sample['heap']['used_kib']} KiB"
        ),
    )

    run1_started = time.monotonic()
    run1_shot = run_demo_once(vm, sc, "run 1", "10-demo-run-1.png")
    sc.milestone("demo_run_1_done", vm)
    sc.duration("demo_run_1_s", run1_started)
    sc.check("demo_run_1_screenshot_png", lambda: verify_shot(run1_shot, expected=gop))
    sc.check("demo_run_1_fat32_success", lambda: check_terminal_visible(run1_shot))

    mem1_started = time.monotonic()
    mem1_shot, run1_sample = capture_mem_sample(
        vm, sc, "after_run_1", "11-mem-after-run1.png"
    )
    sc.milestone("mem_after_run_1", vm)
    sc.duration("mem_after_run_1_s", mem1_started)
    sc.check("mem_after_run1_screenshot_png", lambda: verify_shot(mem1_shot, expected=gop))
    sc.check(
        "mem_after_run1_changes_terminal",
        lambda: require_diff(
            mem_base_shot,
            mem1_shot,
            100,
            "mem after run 1 vs baseline",
            region=term_client,
        ),
    )

    run2_started = time.monotonic()
    run2_shot = run_demo_once(vm, sc, "run 2", "12-demo-run-2.png")
    sc.milestone("demo_run_2_done", vm)
    sc.duration("demo_run_2_s", run2_started)
    sc.check("demo_run_2_screenshot_png", lambda: verify_shot(run2_shot, expected=gop))
    sc.check("demo_run_2_fat32_success", lambda: check_terminal_visible(run2_shot))

    mem2_started = time.monotonic()
    mem2_shot, run2_sample = capture_mem_sample(
        vm, sc, "after_run_2", "13-mem-after-run2.png"
    )
    sc.milestone("mem_after_run_2", vm)
    sc.duration("mem_after_run_2_s", mem2_started)
    sc.check("mem_after_run2_screenshot_png", lambda: verify_shot(mem2_shot, expected=gop))
    sc.check(
        "mem_after_run2_changes_terminal",
        lambda: require_diff(
            mem1_shot,
            mem2_shot,
            100,
            "mem after run 2 vs after run 1",
            region=term_client,
        ),
    )
    sc.check(
        "mem_after_run2_changes_from_demo_run2",
        lambda: require_diff(
            run2_shot,
            mem2_shot,
            100,
            "mem after run 2 vs second launch screenshot",
            region=term_client,
        ),
    )

    def check_no_frame_leak() -> str:
        samples = [base_sample, run1_sample, run2_sample]
        frees = [sample["frames"]["free"] for sample in samples]
        allocated = [sample["frames"]["allocated"] for sample in samples]
        outstanding = [
            sample["frames"]["alloc_calls"] - sample["frames"]["free_calls"]
            for sample in samples
        ]
        if len(set(frees)) != 1 or len(set(allocated)) != 1 or len(set(outstanding)) != 1:
            raise CheckFailed(
                f"frame leak: free={frees}, allocated={allocated}, outstanding_calls={outstanding}"
            )
        for prev, cur in zip(samples, samples[1:]):
            da = cur["frames"]["alloc_calls"] - prev["frames"]["alloc_calls"]
            df = cur["frames"]["free_calls"] - prev["frames"]["free_calls"]
            if da != df:
                raise CheckFailed(
                    f"unbalanced frame calls across run: alloc_calls +{da}, free_calls +{df}"
                )
        return (
            f"free={frees[0]} allocated={allocated[0]} unchanged in all 3 samples; "
            f"outstanding frame-call delta={outstanding[0]} constant"
        )

    def check_no_heap_leak() -> str:
        samples = [base_sample, run1_sample, run2_sample]
        free_kib = [sample["heap"]["free_kib"] for sample in samples]
        used_kib = [sample["heap"]["used_kib"] for sample in samples]
        totals = [sample["heap"]["total_kib"] for sample in samples]
        outstanding = [
            sample["heap"]["allocs"] - sample["heap"]["frees"] for sample in samples
        ]
        if len(set(free_kib)) != 1 or len(set(used_kib)) != 1 or len(set(totals)) != 1:
            raise CheckFailed(
                f"heap leak: free_kib={free_kib}, used_kib={used_kib}, totals={totals}"
            )
        if len(set(outstanding)) != 1:
            raise CheckFailed(f"heap outstanding alloc/free delta changed: {outstanding}")
        for prev, cur in zip(samples, samples[1:]):
            da = cur["heap"]["allocs"] - prev["heap"]["allocs"]
            df = cur["heap"]["frees"] - prev["heap"]["frees"]
            if da != df:
                raise CheckFailed(
                    f"unbalanced heap calls across run: allocs +{da}, frees +{df}"
                )
        return (
            f"total={totals[0]} KiB free={free_kib[0]} KiB used={used_kib[0]} KiB "
            f"unchanged in all 3 samples; outstanding heap-call delta={outstanding[0]} constant"
        )

    sc.check("mem_no_frame_leak_across_two_runs", check_no_frame_leak)
    sc.check("mem_no_heap_leak_across_two_runs", check_no_heap_leak)

    def check_demo_counts() -> str:
        text = serial.text()
        fat32 = text.count("[pe] image source: FAT32")
        ok = text.count("PE-KERNEL: demo.exe exited with code 0")
        embedded = text.count("embedded fallback")
        failed = text.count("demo.exe failed")
        imbalance = text.count("frame imbalance")
        if fat32 != 2 or ok != 2 or embedded or failed or imbalance:
            raise CheckFailed(
                f"FAT32 runs={fat32}, exit0={ok}, embedded={embedded}, "
                f"failed={failed}, imbalance={imbalance}"
            )
        return f"FAT32 launches={fat32}, exit code 0={ok}, no embedded/failed/imbalance markers"

    sc.check("two_fat32_demo_launches_in_serial", check_demo_counts)

    # Ctrl+M minimizes the focused Terminal, and Tab restores it and focuses it.
    mark = serial.mark()
    qmp.send_key(["ctrl", "m"], hold_ms=30, post_ms=50)
    serial.wait_for("[wm] minimize Terminal", event_timeout, start=mark)
    sc.milestone("terminal_minimized", vm)
    time.sleep(0.25)
    minimized_shot = sc.shot(vm, "14-terminal-minimized.png", settle_s=0.08)
    sc.check("minimized_screenshot_png", lambda: verify_shot(minimized_shot, expected=gop))
    term_bg_before = mem2_shot.color_count(TERM_BG, term_client)
    term_bg_min = minimized_shot.color_count(TERM_BG, term_client)

    def check_minimized() -> str:
        if term_bg_min > 1000 or term_bg_min > term_bg_before // 50:
            raise CheckFailed(
                f"terminal still visible: background pixels {term_bg_min} "
                f"(was {term_bg_before})"
            )
        diff_count = count_diff(mem2_shot, minimized_shot, region=term_client, stop_at=5000)
        if diff_count < 5000:
            raise CheckFailed(f"minimized screenshot changed only {diff_count} client pixels")
        return (
            f"terminal background dropped {term_bg_before} -> {term_bg_min} pixels; "
            f">=5000 client pixels repainted"
        )

    sc.check("ctrl_m_minimizes_terminal", check_minimized)

    mark = serial.mark()
    qmp.key_tap("tab", hold_ms=24, post_ms=40)
    serial.wait_for("[wm] focus Terminal", event_timeout, start=mark)
    sc.milestone("terminal_restored_tab", vm)
    time.sleep(0.25)
    restored_shot = sc.shot(vm, "15-terminal-restored-tab.png", settle_s=0.08)
    sc.check("restored_screenshot_png", lambda: verify_shot(restored_shot, expected=gop))
    term_bg_restored = restored_shot.color_count(TERM_BG, term_client)

    def check_restored() -> str:
        if term_bg_restored < term_bg_before * 9 // 10:
            raise CheckFailed(
                f"terminal background not restored: {term_bg_restored} vs {term_bg_before}"
            )
        diff_count = count_diff(minimized_shot, restored_shot, region=term_client, stop_at=5000)
        if diff_count < 5000:
            raise CheckFailed(f"restored screenshot changed only {diff_count} client pixels")
        return (
            f"terminal background restored {term_bg_restored} pixels "
            f"(baseline {term_bg_before}); >={5000} client pixels repainted"
        )

    sc.check("tab_restores_minimized_terminal", check_restored)

    # Graceful Ctrl+Q must ACPI-poweroff the guest and let QEMU exit 0.
    mark = serial.mark()
    quit_started = time.monotonic()
    qmp.send_key(["ctrl", "q"], hold_ms=30, post_ms=50)
    sc.check(
        "ctrl_q_requests_exit",
        lambda: serial.wait_regex(
            r"\[gui\] (?:quit|exit) requested", event_timeout, start=mark
        ),
    )
    sc.milestone("quit_requested", vm)
    sc.check(
        "acpi_s5_shutdown_marker",
        lambda: serial.wait_for(
            "SHUTDOWN: ACPI S5 poweroff", event_timeout, start=mark
        ),
    )
    sc.milestone("guest_poweroff", vm)
    assert vm.proc is not None
    exit_code = vm.proc.wait(timeout=vm.args.exit_timeout)
    sc.milestone("qemu_exited", vm)
    sc.duration("exit_after_ctrl_q_s", quit_started)
    sc.check(
        "qemu_exits_zero_after_ctrl_q",
        lambda: (
            require(exit_code == 0, f"QEMU exited with {exit_code}")
            or f"QEMU exit code {exit_code}"
        ),
    )
    serial.pump()

    def check_serial_clean() -> str:
        text = serial.text()
        forbidden = [
            "RustOS KERNEL PANIC",
            "CPU EXCEPTION",
            "KERNEL SELFTEST FAILED",
            "demo.exe failed",
            "frame imbalance",
            "image source: embedded fallback",
        ]
        present = [needle for needle in forbidden if needle in text]
        if present:
            raise CheckFailed(f"forbidden serial markers: {present}")
        counts = {
            "[term] cmd=mem": text.count("[term] cmd=mem"),
            "[term] cmd=run demo.exe": text.count("[term] cmd=run demo.exe"),
            "[wm] minimize Terminal": text.count("[wm] minimize Terminal"),
            "[wm] focus Terminal": text.count("[wm] focus Terminal"),
        }
        if counts["[term] cmd=mem"] != 3:
            raise CheckFailed(f"expected 3 mem commands, got {counts}")
        if counts["[term] cmd=run demo.exe"] != 2:
            raise CheckFailed(f"expected 2 run demo.exe commands, got {counts}")
        if counts["[wm] minimize Terminal"] != 1 or counts["[wm] focus Terminal"] < 1:
            raise CheckFailed(f"minimize/restore markers wrong: {counts}")
        return f"clean serial markers: {counts}"

    sc.check("serial_has_no_panic_or_failure_markers", check_serial_clean)


def run_no_ps2_scenario(vm: QEMUSession, sc: ScenarioRun) -> None:
    assert vm.serial is not None and vm.qmp is not None
    serial = vm.serial
    spec = sc.spec
    boot_timeout = vm.args.boot_timeout
    event_timeout = vm.args.event_timeout
    sc.milestone("serial_connected", vm)
    sc.milestone("qmp_connected", vm)

    def check_gop() -> str:
        match_text = serial.wait_regex(
            r"\[gop\] (\d+)x(\d+) pitch=(\d+) layout=(\w+)", boot_timeout
        )
        sc.milestone("gop_selected", vm)
        match = GOP_RE.search(match_text)
        if match is None:
            raise CheckFailed(f"could not parse GOP line {match_text!r}")
        gop = (int(match.group(1)), int(match.group(2)))
        sc.gop = gop
        if spec.expected_gop is not None and gop != spec.expected_gop:
            raise CheckFailed(f"GOP {gop} != expected {spec.expected_gop}")
        return f"{gop[0]}x{gop[1]}"

    sc.check("gop_mode_from_emulated_video_device", check_gop)
    assert sc.gop is not None
    gop = sc.gop
    width, height = gop
    sc.check("boot_splash_marker", lambda: serial.wait_for("[gui] splash", boot_timeout))
    sc.check(
        "boot_desktop_ready",
        lambda: serial.wait_for(f"[gui] desktop ready: {width}x{height}", boot_timeout),
    )
    sc.milestone("desktop_ready", vm)

    def check_mouse_fallback() -> str:
        match_text = serial.wait_regex(
            r"\[ps2\] mouse init failed: [^\r\n]*keyboard only",
            event_timeout,
        )
        text = serial.text()
        if "[ps2] mouse ready" in text:
            raise CheckFailed("serial shows [ps2] mouse ready despite i8042=off")
        return match_text

    sc.check("no_ps2_mouse_init_failure_fallback", check_mouse_fallback)
    time.sleep(0.15)
    desktop = sc.shot(vm, "01-desktop-no-ps2.png", settle_s=0.05)
    sc.check("desktop_no_ps2_screenshot_png", lambda: verify_shot(desktop, expected=gop))
    sc.check("desktop_no_ps2_start_gradient", lambda: verify_start_button_gradient(desktop))

    # QEMU q35 only offers whole-i8042 removal (i8042=off), not PS/2 mouse
    # removal while keeping PS/2 keyboard.  Exercise the kernel's COM1 keyboard
    # fallback on this genuinely PS/2-less boot instead of pretending to test
    # a device QEMU cannot expose.
    mark = serial.mark()
    serial.send(b"mem\r")
    sc.check(
        "com1_keyboard_fallback_mem_command",
        lambda: serial.wait_for("[term] cmd=mem", event_timeout, start=mark),
    )
    sc.check(
        "com1_keyboard_fallback_mem_output",
        lambda: serial.wait_regex(
            r"MEM: heap total=\d+ KiB free=\d+ KiB used=\d+ KiB allocs=\d+ frees=\d+",
            event_timeout,
            start=mark,
        ),
    )
    def parse_com1_mem() -> dict[str, Any]:
        sample = parse_mem_segment(serial.text_since(mark))
        if sample["heap"]["total_kib"] != 256:
            raise CheckFailed(f"unexpected heap total on mem: {sample}")
        return sample

    mem_sample = sc.check("com1_keyboard_fallback_mem_parse", parse_com1_mem)
    time.sleep(0.15)
    mem_shot = sc.shot(vm, "02-mem-via-com1.png", settle_s=0.05)
    sc.check("mem_via_com1_screenshot_png", lambda: verify_shot(mem_shot, expected=gop))
    sc.extra["com1_mem_sample"] = mem_sample
    sc.memory_samples.append({**mem_sample, "label": "com1_mem"})

    mark = serial.mark()
    serial.send(b"shutdown\r")
    sc.check(
        "com1_shutdown_command",
        lambda: serial.wait_for("[term] cmd=shutdown", event_timeout, start=mark),
    )
    sc.check(
        "acpi_s5_shutdown_marker",
        lambda: serial.wait_for("SHUTDOWN: ACPI S5 poweroff", event_timeout, start=mark),
    )
    sc.milestone("guest_poweroff", vm)
    assert vm.proc is not None
    exit_code = vm.proc.wait(timeout=vm.args.exit_timeout)
    sc.milestone("qemu_exited", vm)
    sc.check(
        "qemu_exits_zero_after_shutdown",
        lambda: (
            require(exit_code == 0, f"QEMU exited with {exit_code}")
            or f"QEMU exit code {exit_code}"
        ),
    )
    serial.pump()

    def check_clean() -> str:
        text = serial.text()
        forbidden = ["RustOS KERNEL PANIC", "CPU EXCEPTION", "KERNEL SELFTEST FAILED"]
        found = [item for item in forbidden if item in text]
        if found:
            raise CheckFailed(f"forbidden serial markers: {found}")
        return "no panic/exception/selftest failure markers"

    sc.check("serial_has_no_panic_markers", check_clean)
    sc.extra["limitation"] = (
        "QEMU q35 has built-in ps2-kbd and ps2-mouse on a shared i8042 controller; "
        "the machine only exposes i8042=off, not mouse-only removal. This scenario "
        "therefore verifies a genuinely PS/2-less boot plus COM1 keyboard fallback, "
        "not GUI keyboard shortcuts without a PS/2 mouse."
    )


def run_one_scenario(
    args: argparse.Namespace,
    spec: ScenarioSpec,
    run_dir: Path,
    image_copy: Path,
    ovmf: Path,
    runtime_root: Path,
    qemu_version: str,
) -> dict[str, Any]:
    scenario_dir = run_dir / "scenarios" / spec.name
    scenario_dir.mkdir(parents=True, exist_ok=True)
    runtime_dir = runtime_root / spec.name
    sc = ScenarioRun(spec, scenario_dir)
    sc.start_mono = time.monotonic()
    vm = QEMUSession(
        args=args,
        spec=spec,
        image_copy=image_copy,
        ovmf=ovmf,
        scenario_dir=scenario_dir,
        runtime_dir=runtime_dir,
        qemu_version=qemu_version,
    )
    print(f"[scenario] {spec.name}: {spec.description}", flush=True)
    try:
        vm.start()
        if spec.kind == "core":
            run_core_scenario(vm, sc)
        elif spec.kind == "no_ps2":
            run_no_ps2_scenario(vm, sc)
        else:
            raise QAError(f"unknown scenario kind {spec.kind}")
        if not any(check["status"] == "fail" for check in sc.checks):
            sc.status = "passed"
    except Exception as exc:
        sc.status = "failed"
        if sc.error is None:
            sc.error = f"{type(exc).__name__}: {exc}"
        sc.error_traceback = traceback.format_exc()
        print(f"[scenario] {spec.name}: FAIL: {sc.error}", file=sys.stderr, flush=True)
        (scenario_dir / "error.txt").write_text(
            sc.error_traceback, encoding="utf-8"
        )
    finally:
        sc.cleanup_info = vm.cleanup()
        if sc.status == "passed" and (
            sc.cleanup_info.get("terminated_by_cleanup")
            or sc.cleanup_info.get("killed_by_cleanup")
        ):
            sc.status = "failed"
            sc.checks.append(
                {
                    "name": "qemu_cleanup_without_force",
                    "status": "fail",
                    "detail": "QEMU was still alive after the scenario and had to be terminated",
                    "elapsed_s": 0.0,
                }
            )
        sc.wall_end = time.time()
        sc.wall_utc_end = utc_now()
        sc.durations["scenario_wall_s"] = round(time.monotonic() - sc.start_mono, 3)
        metadata = {
            "name": spec.name,
            "description": spec.description,
            "kind": spec.kind,
            "status": sc.status,
            "ram_mb": spec.ram_mb,
            "machine": vm.machine,
            "video_device": (
                f"VGA,vgamem_mb={spec.vgamem_mb}" if spec.vgamem_mb is not None else "default"
            ),
            "expected_gop": list(spec.expected_gop) if spec.expected_gop else None,
            "observed_gop": list(sc.gop) if sc.gop else None,
            "qemu_version": qemu_version,
            "qemu_argv": vm.qemu_argv,
            "started_utc": sc.wall_utc_start,
            "finished_utc": sc.wall_utc_end,
            "timings_from_qemu_launch_s": sc.timings,
            "durations_s": sc.durations,
            "checks": sc.checks,
            "error": sc.error,
            "cleanup": sc.cleanup_info,
            "memory_samples": sc.memory_samples,
            "screenshots": sc.shots_meta,
            "extra": sc.extra,
            "artifacts": {
                "serial_log": "serial.log",
                "qemu_log": "qemu.log",
                "qmp_log": "qmp.log",
                "shots_dir": "shots",
            },
        }
        (scenario_dir / "metadata.json").write_text(
            json.dumps(metadata, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    passed = sum(1 for check in sc.checks if check["status"] == "pass")
    failed = sum(1 for check in sc.checks if check["status"] == "fail")
    print(
        f"[scenario] {spec.name}: {sc.status.upper()} "
        f"({passed} passed, {failed} failed, {sc.durations['scenario_wall_s']:.1f}s)",
        flush=True,
    )
    return metadata


def markdown_report(report: dict[str, Any]) -> str:
    lines: list[str] = []
    lines.append("# RustOS Desktop QA report")
    lines.append("")
    overall = "PASS" if report["all_passed"] else "FAIL"
    lines.append(f"**Overall: {overall}** — run `{report['run_id']}`")
    lines.append("")
    lines.append(f"- Started: `{report['started_utc']}`; finished: `{report['finished_utc']}`; wall: `{report['wall_s']} s`")
    lines.append(f"- Source image: `{report['image']['source_path']}`")
    lines.append(f"- Copied snapshot SHA-256: `{report['image']['copy_sha256']}` ({report['image']['size_bytes']} bytes)")
    lines.append(f"- QEMU: `{report['environment']['qemu_version']}`")
    lines.append(f"- OVMF: `{report['environment']['ovmf']}`")
    lines.append(f"- Python: `{report['environment']['python']}`")
    lines.append(f"- QEMU launches: `{report['environment']['qemu_launches']}` (sequential, max concurrent 1)")
    lines.append(f"- Snapshot copy unchanged after suite: `{report['image']['copy_sha_unchanged']}`")
    lines.append("")
    lines.append("## Scenarios")
    lines.append("")
    lines.append("| Scenario | Status | RAM | Emulated video parameter | Observed GOP | Boot→desktop | Wall |")
    lines.append("|---|---|---:|---|---|---:|---:|")
    for scenario in report["scenarios"]:
        gop = scenario.get("observed_gop")
        gop_text = f"{gop[0]}x{gop[1]}" if gop else "—"
        request_text = f"`-device {scenario.get('video_device', 'default')}`"
        timings = scenario.get("timings_from_qemu_launch_s", {})
        boot_s = timings.get("desktop_ready", "—")
        wall_s = scenario.get("durations_s", {}).get("scenario_wall_s", "—")
        lines.append(
            f"| `{scenario['name']}` | **{scenario['status'].upper()}** | "
            f"{scenario['ram_mb']} MiB | {request_text} | {gop_text} | {boot_s} s | {wall_s} s |"
        )
    lines.append("")
    for scenario in report["scenarios"]:
        lines.append(f"### `{scenario['name']}`")
        lines.append("")
        lines.append(scenario["description"])
        lines.append("")
        if scenario.get("error"):
            lines.append(f"**Error:** `{scenario['error']}`")
            lines.append("")
        lines.append("| Check | Result | Detail |")
        lines.append("|---|---|---|")
        for check in scenario["checks"]:
            detail = check["detail"].replace("|", "\\|").replace("\n", " ")
            lines.append(
                f"| `{check['name']}` | {check['status'].upper()} | {detail} |"
            )
        lines.append("")
        timings = scenario.get("timings_from_qemu_launch_s", {})
        if timings:
            lines.append(
                "Timings from QEMU launch (s): "
                + ", ".join(f"`{k}`={v}" for k, v in timings.items())
            )
            lines.append("")
        durations = scenario.get("durations_s", {})
        if durations:
            lines.append(
                "Action durations (s): "
                + ", ".join(f"`{k}`={v}" for k, v in durations.items())
            )
            lines.append("")
        samples = scenario.get("memory_samples", [])
        if samples:
            lines.append("| MEM sample | Frames free | Frames alloc | Frame calls (a/f) | Heap free KiB | Heap used KiB | Heap calls (a/f) |")
            lines.append("|---|---:|---:|---|---:|---:|---|")
            for sample in samples:
                fr = sample["frames"]
                hp = sample["heap"]
                lines.append(
                    f"| `{sample['label']}` | {fr['free']} | {fr['allocated']} | "
                    f"{fr['alloc_calls']}/{fr['free_calls']} | {hp['free_kib']} | "
                    f"{hp['used_kib']} | {hp['allocs']}/{hp['frees']} |"
                )
            lines.append("")
        if scenario.get("extra", {}).get("limitation"):
            lines.append(f"**QEMU limitation:** {scenario['extra']['limitation']}")
            lines.append("")
        lines.append(
            f"Artifacts: `scenarios/{scenario['name']}/serial.log`, `qemu.log`, "
            f"`qmp.log`, `shots/*.png`, `metadata.json`"
        )
        lines.append("")
        lines.append(
            f"Reproduce only this scenario: `python3 desktop-qa/run_desktop_qa.py --only {scenario['name']}`"
        )
        lines.append("")
    if report.get("findings"):
        lines.append("## Findings / limitations")
        lines.append("")
        for finding in report["findings"]:
            lines.append(f"- {finding}")
        lines.append("")
    return "\n".join(lines) + "\n"


class SuiteLock:
    def __init__(self, path: Path):
        self.path = path
        self.file = None

    def __enter__(self) -> "SuiteLock":
        self.file = self.path.open("a+", encoding="utf-8")
        try:
            fcntl.flock(self.file.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            self.file.seek(0)
            holder = self.file.read().strip()
            self.file.close()
            self.file = None
            raise QAError(
                f"another desktop-qa suite holds {self.path} (holder: {holder or 'unknown'})"
            ) from exc
        self.file.seek(0)
        self.file.truncate()
        self.file.write(f"pid={os.getpid()} started={utc_now()}\n")
        self.file.flush()
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        if self.file is not None:
            try:
                fcntl.flock(self.file.fileno(), fcntl.LOCK_UN)
            finally:
                self.file.close()
            self.file = None


def resolve_ovmf(cli_value: Optional[str]) -> Path:
    candidates = [cli_value] if cli_value else DEFAULT_OVMF_CANDIDATES
    for candidate in candidates:
        if candidate and Path(candidate).is_file():
            return Path(candidate).resolve()
    raise QAError(
        "OVMF firmware not found (pass --ovmf or set OVMF); tried: "
        + ", ".join(repr(c) for c in candidates if c)
    )


def snapshot_image(source: Path, destination: Path) -> dict[str, Any]:
    if not source.is_file():
        raise QAError(f"disk image not found: {source}")
    last_before = None
    for attempt in range(4):
        before = source.stat()
        shutil.copyfile(source, destination)
        after = source.stat()
        last_before = before
        if before.st_size == after.st_size and before.st_mtime_ns == after.st_mtime_ns:
            break
        time.sleep(0.4)
    else:
        raise QAError(
            f"source image kept changing while copying: {source} "
            f"(size={last_before.st_size if last_before else '?'})"
        )
    os.chmod(destination, 0o444)
    digest = sha256_file(destination)
    return {
        "source_path": str(source),
        "source_size_bytes": after.st_size,
        "source_mtime_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(after.st_mtime)),
        "copy_path_at_runtime": str(destination),
        "copy_sha256": digest,
        "size_bytes": destination.stat().st_size,
    }


def make_run_dir(base: Path, requested: Optional[str]) -> tuple[str, Path]:
    base.mkdir(parents=True, exist_ok=True)
    run_id = requested or (
        time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()) + f"-{os.getpid()}"
    )
    run_dir = base / run_id
    if run_dir.exists():
        raise QAError(f"artifact run directory already exists: {run_dir}")
    run_dir.mkdir(parents=True)
    return run_id, run_dir


def update_latest(base: Path, run_dir: Path) -> None:
    latest = base / "latest"
    temp = base / f".latest-{os.getpid()}"
    if temp.is_symlink() or temp.exists():
        temp.unlink()
    os.symlink(run_dir.name, temp)
    os.replace(temp, latest)


def parse_args(argv: Optional[list[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Headless QMP/COM1 QA for kernel-v3/build/kernel-v3-gui.img using a "
            "private snapshot copy, q35, OVMF and temporary unix sockets."
        )
    )
    parser.add_argument("--image", default=str(DEFAULT_IMAGE), help="ready GPT+FAT32 disk image")
    parser.add_argument("--artifacts", default=str(DEFAULT_ARTIFACTS), help="artifact root")
    parser.add_argument("--ovmf", default=None, help="OVMF .fd firmware path (default: OVMF env or /usr/share/ovmf/OVMF.fd)")
    parser.add_argument("--qemu", default=DEFAULT_QEMU, help="qemu-system-x86_64 binary")
    parser.add_argument("--run-id", default=None, help="optional unique artifact run id")
    parser.add_argument(
        "--only",
        action="append",
        default=[],
        help="run only named scenario(s); repeat or comma-separate; default runs all",
    )
    parser.add_argument("--list-scenarios", action="store_true", help="list scenarios and exit")
    parser.add_argument("--boot-timeout", type=float, default=120.0, help="boot marker timeout seconds")
    parser.add_argument("--event-timeout", type=float, default=20.0, help="interactive step timeout seconds")
    parser.add_argument("--exit-timeout", type=float, default=25.0, help="QEMU exit timeout seconds")
    parser.add_argument("--keep-temp", action="store_true", help="keep temporary copy/sockets dir for debugging")
    return parser.parse_args(argv)


def selected_scenarios(args: argparse.Namespace) -> list[ScenarioSpec]:
    if not args.only:
        return list(SCENARIOS)
    wanted: list[str] = []
    for item in args.only:
        wanted.extend(part.strip() for part in item.split(",") if part.strip())
    by_name = {spec.name: spec for spec in SCENARIOS}
    unknown = [name for name in wanted if name not in by_name]
    if unknown:
        raise QAError(
            f"unknown scenario(s): {', '.join(unknown)}; available: "
            + ", ".join(by_name)
        )
    return [by_name[name] for name in wanted]


def main(argv: Optional[list[str]] = None) -> int:
    args = parse_args(argv)
    if args.list_scenarios:
        for spec in SCENARIOS:
            print(f"{spec.name}: ram={spec.ram_mb}M kind={spec.kind} {spec.description}")
        return 0
    try:
        scenarios = selected_scenarios(args)
        image = Path(args.image).resolve()
        artifacts_base = Path(args.artifacts).resolve()
        ovmf = resolve_ovmf(args.ovmf)
        qemu_version_proc = subprocess.run(
            [args.qemu, "--version"],
            capture_output=True,
            text=True,
            timeout=8.0,
            check=False,
        )
        if qemu_version_proc.returncode != 0:
            raise QAError(
                f"cannot run {args.qemu} --version: rc={qemu_version_proc.returncode} "
                f"{qemu_version_proc.stderr.strip()}"
            )
        qemu_version = qemu_version_proc.stdout.splitlines()[0].strip()
    except QAError as exc:
        print(f"desktop-qa: error: {exc}", file=sys.stderr)
        return 2

    lock_path = HERE / ".qemu.lock"
    try:
        lock = SuiteLock(lock_path)
        lock.__enter__()
    except QAError as exc:
        print(f"desktop-qa: error: {exc}", file=sys.stderr)
        return 2

    run_id = ""
    run_dir: Optional[Path] = None
    runtime_root: Optional[Path] = None
    exit_code = 1
    started_utc = utc_now()
    suite_started = time.monotonic()
    report: dict[str, Any] = {}
    try:
        run_id, run_dir = make_run_dir(artifacts_base, args.run_id)
        runtime_root = Path(tempfile.mkdtemp(prefix=f"rqa-{os.getpid()}-", dir="/tmp"))
        image_copy = runtime_root / "image.img"
        image_info = snapshot_image(image, image_copy)
        print(
            f"[suite] run={run_id} image_sha256={image_info['copy_sha256']} "
            f"qemu={qemu_version} ovmf={ovmf}",
            flush=True,
        )

        scenario_reports: list[dict[str, Any]] = []
        for spec in scenarios:
            result = run_one_scenario(
                args=args,
                spec=spec,
                run_dir=run_dir,
                image_copy=image_copy,
                ovmf=ovmf,
                runtime_root=runtime_root,
                qemu_version=qemu_version,
            )
            scenario_reports.append(result)

        copy_sha_after = sha256_file(image_copy)
        image_info["copy_sha_unchanged"] = copy_sha_after == image_info["copy_sha256"]
        all_passed = all(item["status"] == "passed" for item in scenario_reports)
        if not image_info["copy_sha_unchanged"]:
            all_passed = False
        findings: list[str] = []
        for item in scenario_reports:
            limitation = item.get("extra", {}).get("limitation")
            if limitation:
                findings.append(f"{item['name']}: {limitation}")
        if not all_passed:
            findings.append(
                "One or more checks failed. Inspect the failed check table, scenario "
                "error.txt, serial.log, qemu.log, qmp.log and shots, then reproduce with "
                "--only <scenario>."
            )
        finished_utc = utc_now()
        report = {
            "run_id": run_id,
            "started_utc": started_utc,
            "finished_utc": finished_utc,
            "wall_s": round(time.monotonic() - suite_started, 3),
            "all_passed": all_passed,
            "environment": {
                "qemu_binary": args.qemu,
                "qemu_version": qemu_version,
                "ovmf": str(ovmf),
                "python": sys.version.split()[0],
                "image_size_bytes": image_info["size_bytes"],
                "qemu_launches": len(scenario_reports),
                "max_concurrent_qemu": 1,
                "timeouts_s": {
                    "boot": args.boot_timeout,
                    "event": args.event_timeout,
                    "exit": args.exit_timeout,
                },
                "keep_temp": bool(args.keep_temp),
                "runtime_root": str(runtime_root) if args.keep_temp else None,
            },
            "image": image_info,
            "scenarios": scenario_reports,
            "findings": findings,
            "artifacts": {
                "run_dir": str(run_dir),
                "report_md": str(run_dir / "report.md"),
                "report_json": str(run_dir / "report.json"),
                "scenario_metadata_pattern": "scenarios/<name>/metadata.json",
            },
            "reproduce_full": "python3 desktop-qa/run_desktop_qa.py",
        }
        (run_dir / "report.json").write_text(
            json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
        )
        (run_dir / "report.md").write_text(markdown_report(report), encoding="utf-8")
        update_latest(artifacts_base, run_dir)
        exit_code = 0 if all_passed else 1
        print(
            f"[suite] {report['run_id']}: "
            f"{'PASS' if all_passed else 'FAIL'} "
            f"({sum(1 for s in scenario_reports if s['status'] == 'passed')}/"
            f"{len(scenario_reports)} scenarios passed, {report['wall_s']}s)",
            flush=True,
        )
        print(f"[suite] report: {run_dir / 'report.md'}", flush=True)
    except Exception as exc:
        print(f"desktop-qa: fatal: {type(exc).__name__}: {exc}", file=sys.stderr)
        traceback.print_exc()
        exit_code = 2
    finally:
        if runtime_root is not None and runtime_root.exists() and not args.keep_temp:
            shutil.rmtree(runtime_root, ignore_errors=True)
        elif runtime_root is not None and args.keep_temp:
            print(f"[suite] kept temporary runtime dir: {runtime_root}", flush=True)
        lock.__exit__(None, None, None)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
