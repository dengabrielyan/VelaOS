#!/usr/bin/env python3
"""Independent acceptance runner for the RustOS wave-MVP image.

Only this directory (mvp-qa/) and a unique temporary directory under /tmp are
written.  A ready image is copied (read-only snapshot for every boot); QEMU is
launched with q35 + OVMF, -display none, unique QMP/COM1 sockets and at most
one live QEMU process.  Checks have explicit PASS / FAIL / BLOCKED statuses.
"""

from __future__ import annotations

import sys

# Importing desktop-qa helpers must not touch __pycache__ or other files.
sys.dont_write_bytecode = True

import argparse
import dataclasses
import fcntl
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import struct
import subprocess
import tempfile
import time
import traceback
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Callable, Optional


HERE = Path(__file__).resolve().parent
REPO = HERE.parent
DESKTOP_QA = REPO / "desktop-qa"
if str(DESKTOP_QA) not in sys.path:
    sys.path.insert(0, str(DESKTOP_QA))

import run_desktop_qa as dq  # noqa: E402
import native_suite as ns  # noqa: E402


DEFAULT_IMAGE = REPO / "kernel-v3" / "build" / "kernel-v3-gui.img"
DEFAULT_ARTIFACTS = HERE / "artifacts"
DEFAULT_QEMU = os.environ.get("QEMU", "qemu-system-x86_64")
OVMF_CANDIDATES = [
    os.environ.get("OVMF", ""),
    "/usr/share/ovmf/OVMF.fd",
    "/usr/share/OVMF/OVMF.fd",
]
GOP_RE = re.compile(r"\[gop\] (\d+)x(\d+) pitch=(\d+) layout=(\w+)")


class BlockedRun(Exception):
    pass


class ProfileFailed(Exception):
    pass


class CheckLog:
    def __init__(self):
        self.checks: list[dict[str, Any]] = []

    def check(self, name: str, fn: Callable[[], Any]) -> Any:
        started = time.monotonic()
        cause: Optional[BaseException] = None
        try:
            result = fn()
            if result is False:
                raise dq.CheckFailed("check returned False")
            detail = "ok" if result is None else str(result)
            self.checks.append(
                {
                    "name": name,
                    "status": "PASS",
                    "detail": detail,
                    "elapsed_s": round(time.monotonic() - started, 3),
                }
            )
            return result
        except dq.CheckFailed as exc:
            detail = str(exc)
            cause = exc
        except Exception as exc:
            detail = f"{type(exc).__name__}: {exc}"
            cause = exc
        self.checks.append(
            {
                "name": name,
                "status": "FAIL",
                "detail": detail,
                "elapsed_s": round(time.monotonic() - started, 3),
            }
        )
        raise ProfileFailed(f"{name}: {detail}") from cause

    def blocked(self, name: str, detail: str) -> None:
        self.checks.append(
            {
                "name": name,
                "status": "BLOCKED",
                "detail": detail,
                "elapsed_s": 0.0,
            }
        )
        raise BlockedRun(f"{name}: {detail}")


@dataclasses.dataclass
class BootConfig:
    machine: str = "q35"
    ram_mb: int = 512
    vgamem_mb: Optional[int] = 4
    tablet: bool = True
    extra_args: list[str] = dataclasses.field(default_factory=list)
    # Display backend passed to QEMU.  The default keeps every existing
    # headless profile byte-for-byte identical; only the explicit SDL/Wayland
    # profile opts into a real graphics window in an isolated session.
    display: str = "none"
    # Extra environment variables for the QEMU process only (never the host
    # desktop session).  Values are paths inside our private runtime dir.
    env: dict[str, str] = dataclasses.field(default_factory=dict)


class MVPQMP(ns.NativeQMP):
    def type_text(self, text: str) -> None:
        """US-layout text including URL punctuation not covered by QMPClient."""
        special = {
            ":": ["shift", "semicolon"],
            "?": ["shift", "slash"],
            "=": ["equal"],
            "&": ["shift", "7"],
            "%": ["shift", "5"],
            "+": ["shift", "equal"],
            "#": ["shift", "3"],
            "!": ["shift", "1"],
            "(": ["shift", "9"],
            ")": ["shift", "0"],
            "[": ["bracket_left"],
            "]": ["bracket_right"],
            ";": ["semicolon"],
            "'": ["apostrophe"],
            ",": ["comma"],
            "_": ["shift", "minus"],
        }
        for char in text:
            if char in special:
                self.send_key(special[char], hold_ms=16, post_ms=26)
            else:
                super().type_text(char)

    def tablet_right_click(
        self, pixel_x: int, pixel_y: int, width: int, height: int
    ) -> tuple[int, int]:
        raw = self.tablet_move(pixel_x, pixel_y, width, height, settle_s=0.20)
        self.execute(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"button": "right", "down": True}}]},
        )
        time.sleep(0.13)
        self.execute(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"button": "right", "down": False}}]},
        )
        time.sleep(0.18)
        return raw


class MVPBoot:
    def __init__(
        self,
        *,
        args: argparse.Namespace,
        image_copy: Path,
        ovmf: Path,
        qemu_version: str,
        profile: str,
        label: str,
        boot_dir: Path,
        runtime_dir: Path,
        config: BootConfig,
    ):
        self.args = args
        self.image_copy = image_copy
        self.ovmf = ovmf
        self.qemu_version = qemu_version
        self.profile = profile
        self.label = label
        self.boot_dir = boot_dir
        self.runtime_dir = runtime_dir
        self.config = config
        self.shots_dir = boot_dir / "shots"
        self.boot_dir.mkdir(parents=True, exist_ok=True)
        self.shots_dir.mkdir(parents=True, exist_ok=True)
        self.runtime_dir.mkdir(parents=True, exist_ok=True)
        self.qmp_path = runtime_dir / "qmp.sock"
        self.serial_path = runtime_dir / "com1.sock"
        self.qemu_log = boot_dir / "qemu.log"
        self.serial_log = boot_dir / "serial.log"
        self.qmp_log = boot_dir / "qmp.log"
        self.qemu_log_file = None
        self.proc: Optional[subprocess.Popen[bytes]] = None
        self.serial: Optional[dq.SerialClient] = None
        self.qmp: Optional[MVPQMP] = None
        self.argv: list[str] = []
        self.t0 = 0.0
        self.gop: Optional[tuple[int, int]] = None
        self.shots_meta: list[dict[str, Any]] = []
        self.cleanup_info: dict[str, Any] = {}
        self.milestones: dict[str, float] = {}
        self.qmp_abs_events = 0

    def build_argv(self) -> list[str]:
        cfg = self.config
        argv = [
            self.args.qemu,
            "-machine",
            cfg.machine,
            "-m",
            f"{cfg.ram_mb}M",
            "-bios",
            str(self.ovmf),
        ]
        if cfg.vgamem_mb is not None:
            argv += ["-vga", "none", "-device", f"VGA,vgamem_mb={cfg.vgamem_mb}"]
        if cfg.tablet:
            argv += ["-device", "virtio-tablet-pci"]
        argv += list(cfg.extra_args)
        argv += [
            "-drive",
            f"file={self.image_copy},format=raw,if=ide,index=0,snapshot=on",
            "-net",
            "none",
            "-display",
            cfg.display,
            "-qmp",
            f"unix:{self.qmp_path},server=on,wait=off",
            "-serial",
            f"unix:{self.serial_path},server=on,wait=off",
            "-no-reboot",
        ]
        return argv

    def start(self) -> None:
        self.argv = self.build_argv()
        self.qemu_log_file = self.qemu_log.open("wb")
        self.qemu_log_file.write(
            (
                f"qemu: {self.qemu_version}\n"
                f"argv: {' '.join(shlex.quote(a) for a in self.argv)}\n"
            ).encode()
        )
        self.qemu_log_file.flush()
        self.t0 = time.monotonic()
        env = os.environ.copy()
        if self.config.env:
            env.update(self.config.env)
        self.proc = subprocess.Popen(
            self.argv,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=self.qemu_log_file,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        self.serial = dq.SerialClient(
            self.serial_path, self.args.event_timeout, self.serial_log, self.proc
        )
        self.qmp = MVPQMP(self.qmp_path, self.args.event_timeout, self.qmp_log)

    def __enter__(self) -> "MVPBoot":
        try:
            self.start()
        except Exception:
            self.cleanup()
            raise
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.cleanup()

    def elapsed(self) -> float:
        return round(time.monotonic() - self.t0, 3)

    def milestone(self, name: str) -> None:
        self.milestones[name] = self.elapsed()

    def screenshot(self, name: str, settle_s: float = 0.15) -> dq.Shot:
        if self.qmp is None:
            raise dq.QAError("QMP is not connected")
        if settle_s > 0:
            time.sleep(settle_s)
        ppm = self.runtime_dir / f"shot-{len(self.shots_meta) + 1:02d}.ppm"
        self.qmp.execute(
            "screendump",
            {"filename": str(ppm)},
            timeout=self.args.event_timeout,
        )
        if not ppm.is_file():
            raise dq.QAError(f"QEMU did not write {ppm}")
        width, height, pixels = dq.parse_ppm(ppm)
        png = dq.encode_png(width, height, pixels)
        path = self.shots_dir / f"{name}.png"
        path.write_bytes(png)
        ppm.unlink(missing_ok=True)
        if dq.png_dimensions(path) != (width, height):
            raise dq.QAError(f"encoded PNG dimensions mismatch {name}")
        shot = dq.Shot(
            name=path.name,
            path=path,
            width=width,
            height=height,
            pixels=pixels,
            png_bytes=len(png),
            sha256=hashlib.sha256(png).hexdigest(),
        )
        self.shots_meta.append(shot.summary())
        return shot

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
        self.cleanup_info = info
        return info

    def meta(self) -> dict[str, Any]:
        return {
            "label": self.label,
            "config": dataclasses.asdict(self.config),
            "argv": self.argv,
            "gop": list(self.gop) if self.gop else None,
            "started_from_qemu_s": self.milestones,
            "shots": self.shots_meta,
            "cleanup": self.cleanup_info,
            "artifacts": {
                "dir": str(self.boot_dir),
                "serial": str(self.serial_log),
                "qemu": str(self.qemu_log),
                "qmp": str(self.qmp_log),
                "shots": str(self.shots_dir),
            },
        }


class ProfileContext:
    def __init__(
        self,
        *,
        args: argparse.Namespace,
        profile: str,
        profile_dir: Path,
        runtime_root: Path,
        image_copy: Path,
        ovmf: Path,
        qemu_version: str,
    ):
        self.args = args
        self.profile = profile
        self.profile_dir = profile_dir
        self.runtime_root = runtime_root
        self.image_copy = image_copy
        self.ovmf = ovmf
        self.qemu_version = qemu_version
        self.boots: list[MVPBoot] = []
        # Boots executed by an out-of-process helper (isolated SDL/Wayland
        # session) publish their metadata here so the report keeps argv,
        # timings, screenshots and cleanup for every real QEMU launch.
        self.external_metas: list[dict[str, Any]] = []

    def boot(self, label: str, config: BootConfig) -> MVPBoot:
        number = len(self.boots) + 1
        boot = MVPBoot(
            args=self.args,
            image_copy=self.image_copy,
            ovmf=self.ovmf,
            qemu_version=self.qemu_version,
            profile=self.profile,
            label=label,
            boot_dir=self.profile_dir / f"boot-{number:02d}-{label}",
            runtime_dir=self.runtime_root / f"b{number:02d}-{self.profile}",
            config=config,
        )
        self.boots.append(boot)
        return boot

    def boot_metas(self) -> list[dict[str, Any]]:
        return [boot.meta() for boot in self.boots] + list(self.external_metas)


def require(condition: bool, message: str) -> None:
    if not condition:
        raise dq.CheckFailed(message)


def diff_outside(
    first: dq.Shot,
    second: dq.Shot,
    allowed: list[tuple[int, int, int, int]],
) -> tuple[int, Optional[tuple[int, int]]]:
    """Count differing pixels outside allowed rectangles (exact, bounded)."""
    if (first.width, first.height) != (second.width, second.height):
        raise dq.CheckFailed("screenshots have different dimensions")
    width, height = first.width, first.height
    a, b = first.pixels, second.pixels
    row_bytes = width * 3
    unexpected = 0
    sample: Optional[tuple[int, int]] = None
    for y in range(height):
        start = y * row_bytes
        end = start + row_bytes
        if a[start:end] == b[start:end]:
            continue
        for x in range(width):
            off = start + x * 3
            if a[off:off + 3] == b[off:off + 3]:
                continue
            if any(
                rx <= x < rx + rw and ry <= y < ry + rh
                for rx, ry, rw, rh in allowed
            ):
                continue
            unexpected += 1
            if sample is None:
                sample = (x, y)
    return unexpected, sample


def capture(
    log: CheckLog,
    boot: MVPBoot,
    check_name: str,
    filename: str,
    settle_s: float = 0.12,
    extra: Optional[Callable[[dq.Shot], str]] = None,
) -> dq.Shot:
    box: dict[str, dq.Shot] = {}

    def impl() -> str:
        shot = boot.screenshot(filename, settle_s=settle_s)
        detail = dq.verify_shot(shot, expected=boot.gop)
        if extra is not None:
            detail += "; " + extra(shot)
        box["shot"] = shot
        return detail

    log.check(check_name, impl)
    return box["shot"]


def terminal_visible(shot: dq.Shot) -> str:
    assert shot.width and shot.height
    region = dq.terminal_client_rect(shot.width, shot.height)
    area = region[2] * region[3]
    count = shot.color_count(dq.TERM_BG, region)
    require(count >= max(1000, area // 2), f"{shot.name}: only {count}/{area} terminal-background pixels")
    return f"{count}/{area} terminal-background pixels in {region}"


def wait_desktop(
    log: CheckLog,
    boot: MVPBoot,
    *,
    expect_tablet: bool = True,
    home_persistent: Optional[bool] = None,
    home_items: Optional[int] = None,
    restored_generation: Optional[int] = None,
    verify_center_cursor: bool = True,
) -> tuple[tuple[int, int], dq.Shot]:
    assert boot.serial is not None
    serial = boot.serial
    args = boot.args

    def gop_fn() -> str:
        text = serial.wait_regex(
            r"\[gop\] (\d+)x(\d+) pitch=(\d+) layout=(\w+)", args.boot_timeout
        )
        match = GOP_RE.search(text)
        assert match is not None
        boot.gop = (int(match.group(1)), int(match.group(2)))
        boot.milestone("gop_selected")
        return text

    log.check("boot_gop_mode", gop_fn)
    assert boot.gop is not None
    width, height = boot.gop
    log.check(
        "boot_splash_marker",
        lambda: serial.wait_for("[gui] splash", args.boot_timeout),
    )
    capture(log, boot, "splash_screenshot_png", "splash", settle_s=0.0)

    def desktop_fn() -> str:
        if restored_generation is not None:
            serial.wait_for(
                f"[home] restored generation {restored_generation}",
                args.event_timeout,
            )
        if expect_tablet:
            serial.wait_for("[input] absolute tablet ready", args.boot_timeout)
        if home_persistent is not None:
            serial.wait_for(
                f"[home] persistent={'true' if home_persistent else 'false'}",
                args.boot_timeout,
            )
        if home_items is not None:
            serial.wait_for(
                f"[home] persistent={'true' if home_persistent else 'false'} items={home_items}",
                args.boot_timeout,
            )
        text = serial.wait_regex(
            r"\[gui\] desktop ready: (\d+)x(\d+)", args.boot_timeout
        )
        dims = re.search(r"(\d+)x(\d+)", text)
        assert dims is not None
        require(
            (int(dims.group(1)), int(dims.group(2))) == boot.gop,
            f"desktop ready {text!r} does not match GOP {boot.gop}",
        )
        boot.milestone("desktop_ready")
        if not expect_tablet:
            require(
                "[input] absolute tablet ready" not in serial.text(),
                "tablet ready logged despite tablet disabled",
            )
        return f"desktop {width}x{height}" + (
            ", absolute tablet ready" if expect_tablet else ", no tablet"
        )

    log.check("boot_desktop_ready", desktop_fn)
    extras = None
    if verify_center_cursor:
        def extras(shot: dq.Shot) -> str:
            return dq.verify_cursor_mask(shot, width // 2, height // 2)
    desktop = capture(
        log,
        boot,
        "desktop_screenshot_png",
        "desktop",
        settle_s=0.12,
        extra=extras,
    )
    return boot.gop, desktop


def graceful_quit(boot: MVPBoot) -> str:
    assert boot.serial is not None and boot.qmp is not None and boot.proc is not None
    args = boot.args
    mark = boot.serial.mark()
    boot.qmp.send_key(["ctrl", "q"], hold_ms=30, post_ms=50)
    boot.serial.wait_regex(
        r"\[gui\] (?:quit|exit) requested", args.event_timeout, start=mark
    )
    boot.serial.wait_for(
        "SHUTDOWN: ACPI S5 poweroff", args.event_timeout, start=mark
    )
    rc = boot.proc.wait(timeout=args.exit_timeout)
    boot.milestone("qemu_exited")
    require(rc == 0, f"QEMU exit code {rc}")
    return f"Ctrl+Q -> ACPI S5 -> QEMU exit {rc}"


def check_clean_cleanup(log: CheckLog, boot: MVPBoot, name: str) -> None:
    def impl() -> str:
        info = boot.cleanup_info
        require(
            not info.get("terminated_by_cleanup") and not info.get("killed_by_cleanup"),
            f"cleanup had to terminate QEMU: {info}",
        )
        require(info.get("returncode") == 0, f"cleanup return code: {info}")
        return f"no forced cleanup, returncode=0"

    log.check(name, impl)


# ---------------------------------------------------------------------------
# Layout geometry mirrored read-only from gui/src/theme.rs + layout.rs.
# QA never links guest code: these formulas are the contract the pixels and
# serial markers are checked against (unit tests in gui cover the same
# rectangles at 800x600, 1280x800 and 1920x1080).
# ---------------------------------------------------------------------------

PANEL_H = 48
START_W = 36
START_H = 34
SEARCH_W = 170
SEARCH_H = 32
SEARCH_GAP = 6
MENU_W = 400
MENU_H = 340
MENU_PAD_X = 20
MENU_SEARCH_Y = 18
MENU_SEARCH_H = 34
MENU_TILES_Y = 86
MENU_TILE_H = 58
MENU_REC_Y = 176
MENU_REC_ROW_H = 31
MENU_FOOTER_Y = 282
MENU_FOOTER_H = 38
MENU_QUICK_Y = 55
MENU_QUICK_SIZE = 24
MENU_QUICK_GAP = 4
QUICK_APPS = 5


def start_visual_rect(width: int, height: int) -> tuple[int, int, int, int]:
    work_h = max(0, height - PANEL_H)
    cluster = START_W + SEARCH_GAP + SEARCH_W
    return ((width - cluster) // 2, work_h + 7, START_W, START_H)


def start_hit_rect(width: int, height: int) -> tuple[int, int, int, int]:
    x, y, w, h = start_visual_rect(width, height)
    return (x, y, w, max(h, height - y))


def launcher_rect(width: int, height: int) -> tuple[int, int, int, int]:
    x, y, w, _h = start_visual_rect(width, height)
    return (x + w + SEARCH_GAP, y + 1, SEARCH_W, SEARCH_H)


def menu_rect_for(width: int, height: int) -> tuple[int, int, int, int]:
    work_w, work_h = width, max(0, height - PANEL_H)
    w = min(MENU_W, work_w)
    h = min(MENU_H, work_h)
    x = (work_w - w) // 2
    y = max(0, work_h - h - 10)
    return (x, y, w, h)


def menu_search_rect(width: int, height: int) -> tuple[int, int, int, int]:
    mx, my, mw, _mh = menu_rect_for(width, height)
    return (mx + MENU_PAD_X, my + MENU_SEARCH_Y, mw - 2 * MENU_PAD_X, MENU_SEARCH_H)


def menu_tile_rect(width: int, height: int, index: int) -> tuple[int, int, int, int]:
    mx, my, mw, _mh = menu_rect_for(width, height)
    count = 4
    inner_w = mw - 2 * MENU_PAD_X
    gap = 8
    tile_w = (inner_w - gap * (count - 1)) // count
    return (mx + MENU_PAD_X + index * (tile_w + gap), my + MENU_TILES_Y, tile_w, MENU_TILE_H)


def menu_rec_rect(width: int, height: int, row: int) -> tuple[int, int, int, int]:
    mx, my, mw, _mh = menu_rect_for(width, height)
    return (mx + MENU_PAD_X, my + MENU_REC_Y + row * MENU_REC_ROW_H, mw - 2 * MENU_PAD_X, MENU_REC_ROW_H)


def menu_footer_rect(width: int, height: int) -> tuple[int, int, int, int]:
    mx, my, mw, _mh = menu_rect_for(width, height)
    return (mx + MENU_PAD_X, my + MENU_FOOTER_Y, mw - 2 * MENU_PAD_X, MENU_FOOTER_H)


def quick_app_rect(width: int, height: int, index: int) -> tuple[int, int, int, int]:
    mx, my, mw, _mh = menu_rect_for(width, height)
    total = QUICK_APPS * MENU_QUICK_SIZE + (QUICK_APPS - 1) * MENU_QUICK_GAP
    start = max(mx + mw - (MENU_PAD_X + total), mx + MENU_PAD_X + 96)
    return (start + index * (MENU_QUICK_SIZE + MENU_QUICK_GAP), my + MENU_QUICK_Y, MENU_QUICK_SIZE, MENU_QUICK_SIZE)


def clock_box(width: int, height: int) -> tuple[int, int, int, int]:
    # Generous rectangle covering the live clock digits (they repaint at 10 Hz).
    work_h = max(0, height - PANEL_H)
    return (max(0, width - 100), work_h, min(width, 100), PANEL_H)


def cursor_clip_box(x: int, y: int, width: int, height: int) -> tuple[int, int, int, int]:
    x = max(0, min(width - 1, x))
    y = max(0, min(height - 1, y))
    return (x, y, min(dq.CURSOR_W, width - x), min(dq.CURSOR_H, height - y))


def rect_center(rect: tuple[int, int, int, int]) -> tuple[int, int]:
    x, y, w, h = rect
    return (x + w // 2, y + h // 2)


def count_diff_excluding(
    first: dq.Shot,
    second: dq.Shot,
    region: tuple[int, int, int, int],
    excluded: list[tuple[int, int, int, int]],
    stop_at: Optional[int] = None,
) -> int:
    """Count differing pixels in ``region`` ignoring the cursor footprints."""
    if (first.width, first.height) != (second.width, second.height):
        raise dq.CheckFailed("cannot diff screenshots of different dimensions")
    rx, ry, rw, rh = region
    x0 = max(0, rx)
    y0 = max(0, ry)
    x1 = min(first.width, rx + rw)
    y1 = min(first.height, ry + rh)
    if x1 <= x0 or y1 <= y0:
        return 0
    diff = 0
    row_bytes = first.width * 3
    a, b = first.pixels, second.pixels
    for y in range(y0, y1):
        row_start = y * first.width
        for x in range(x0, x1):
            if any(ex <= x < ex + ew and ey <= y < ey + eh for ex, ey, ew, eh in excluded):
                continue
            off = (row_start + x) * 3
            if a[off:off + 3] != b[off:off + 3]:
                diff += 1
                if stop_at is not None and diff >= stop_at:
                    return diff
    return diff


def run_start_menu_checks(
    log: CheckLog, boot: MVPBoot, gop: tuple[int, int], desktop: dq.Shot
) -> None:
    """R00a: Start hover/click from the panel's bottom edge, menu path,
    cancellation and absence of click-through; uses the hardware tablet."""
    assert boot.qmp is not None and boot.serial is not None
    qmp, serial = boot.qmp, boot.serial
    width, height = gop
    sx, sy, sw, sh = start_visual_rect(width, height)
    hx, hy, hw, hh = start_hit_rect(width, height)
    px, py, pw, ph = launcher_rect(width, height)
    mx, my, mw, mh = menu_rect_for(width, height)
    visual = (sx, sy, sw, sh)
    old_cursor = cursor_clip_box(width // 2, height // 2, width, height)
    clock = clock_box(width, height)
    event_timeout = boot.args.event_timeout

    def hover_shot(name: str, x: int, y: int, settle_s: float = 0.14) -> dq.Shot:
        qmp.tablet_move(x, y, width, height, settle_s=settle_s)
        return boot.screenshot(name, settle_s=0.035)

    def check_start_hover(name: str, start_xy: tuple[int, int], target_xy: tuple[int, int], tag: str) -> dq.Shot:
        qmp.tablet_move(*start_xy, width, height, settle_s=0.12)
        tx, ty = target_xy
        shot = hover_shot(f"start-hover-{tag}", tx, ty)
        detail = dq.verify_shot(shot, expected=gop)
        # At y=height-1 the cursor is clipped to a single blended row; for all
        # other points the fully covered mask is independent of the backdrop.
        if ty == height - 1:
            detail += "; " + dq.verify_cursor_mask(shot, tx, ty, background=desktop)
        else:
            detail += "; " + dq.verify_cursor_mask(shot, tx, ty)
        new_cursor = cursor_clip_box(tx, ty, width, height)
        old_changed = dq.count_diff(desktop, shot, region=old_cursor, stop_at=1)
        require(old_changed >= 1, f"{tag}: old centre cursor was not erased")
        face = count_diff_excluding(desktop, shot, visual, [new_cursor], stop_at=200)
        require(face >= 200, f"{tag}: Start face changed only {face} px excluding cursor (need >=200)")
        # A tooltip "Start" legitimately appears above the button after an idle
        # dwell; it is inside this generous hint box and is not a stray pixel.
        hint_allow = (max(0, sx - 80), max(0, sy - 36), sw + 160, 28)
        unexpected, sample = diff_outside(desktop, shot, [old_cursor, new_cursor, visual, hint_allow, clock])
        require(unexpected == 0, f"{tag}: {unexpected} unexpected pixels outside Start face/cursors/hint; first={sample}")
        # Below the painted button the panel strip must stay untouched (apart
        # from the clipped pointer itself).
        strip = (0, sy + sh, width, max(0, height - (sy + sh)))
        stray = count_diff_excluding(desktop, shot, strip, [new_cursor], stop_at=1)
        require(stray == 0, f"{tag}: {stray} pixels changed in the panel strip below the painted Start face")
        return shot

    def geometry() -> str:
        require(hx == sx and hw == sw and hy == sy, "Start hit rect no longer shares the painted x/y/width")
        require(hy + hh == height, f"Start hit rect bottom {hy + hh} != screen bottom {height}")
        require(sh > 0 and sy + sh <= height, "painted Start button falls outside the screen")
        require((mx, my, mw, mh) == menu_rect_for(width, height), "menu geometry inconsistent")
        return (
            f"{width}x{height}: painted Start={visual}, clickable/hoverable hit rect={(hx, hy, hw, hh)} "
            f"reaches y={height - 1}; menu={(mx, my, mw, mh)}"
        )

    log.check("start_hit_rect_reaches_panel_bottom", geometry)

    # Move onto the bottom row of the panel from above, from both horizontal
    # directions and with an exaggerated bottom slam, then check every corner
    # and edge point of the painted face plus the bottom-edge row.
    bottom_edge = (sx + sw // 2, height - 1)
    bottom_hover_ref: dict[str, dq.Shot] = {}

    def approach_from_above() -> str:
        shot = check_start_hover("start_hover_bottom_edge_from_above", (sx + sw // 2, sy - 40), bottom_edge, "bottom-edge-from-above")
        bottom_hover_ref["shot"] = shot
        return f"target={bottom_edge}, hover from y={sy - 40}, cursor blended row matched, face diff>=200"

    log.check("start_hover_bottom_edge_from_above", approach_from_above)
    log.check(
        "start_hover_bottom_edge_from_left",
        lambda: (
            check_start_hover(
                "start_hover_bottom_edge_from_left",
                (max(0, sx - 140), height - 1),
                bottom_edge,
                "bottom-edge-from-left",
            )
            and f"target={bottom_edge}, approach along bottom row from left x={max(0, sx - 140)}"
        ),
    )
    log.check(
        "start_hover_bottom_edge_from_right",
        lambda: (
            check_start_hover(
                "start_hover_bottom_edge_from_right",
                (min(width - 1, sx + sw + 140), height - 1),
                bottom_edge,
                "bottom-edge-from-right",
            )
            and f"target={bottom_edge}, approach along bottom row from right x={min(width - 1, sx + sw + 140)}"
        ),
    )

    hover_points = [
        ("top_left", (sx, sy)),
        ("top_center", (sx + sw // 2, sy)),
        ("top_right", (sx + sw - 1, sy)),
        ("left_center", (sx, sy + sh // 2)),
        ("right_center", (sx + sw - 1, sy + sh // 2)),
        ("bottom_left_face", (sx, sy + sh - 1)),
        ("bottom_center_face", (sx + sw // 2, sy + sh - 1)),
        ("bottom_right_face", (sx + sw - 1, sy + sh - 1)),
        ("bottom_edge_left", (sx, height - 1)),
        ("bottom_edge_center", (sx + sw // 2, height - 1)),
        ("bottom_edge_right", (sx + sw - 1, height - 1)),
    ]
    for tag, point in hover_points:
        log.check(
            f"start_hover_{tag}",
            lambda tag=tag, point=point: (
                check_start_hover(
                    f"start_hover_{tag}",
                    (sx + sw // 2, sy - 60),
                    point,
                    tag.replace("_", "-"),
                )
                and f"point={point}, exact cursor mask, Start face highlight>=200 px, no stray panel pixels"
            ),
        )

    # Painted/hit boundaries: one pixel outside Start at the bottom edge and
    # at mid height must not highlight Start.  Cursors overlapping the edge
    # are excluded from the face comparison but verified pixel-exactly.
    def outside_boundary(tag: str, point: tuple[int, int]) -> str:
        qmp.tablet_move(sx + sw // 2, sy - 60, width, height, settle_s=0.12)
        tx, ty = point
        shot = hover_shot(f"start-outside-{tag}", tx, ty)
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, tx, ty, background=desktop)
        new_cursor = cursor_clip_box(tx, ty, width, height)
        face = count_diff_excluding(desktop, shot, visual, [new_cursor], stop_at=1)
        require(face == 0, f"{tag}: outside point {point} highlighted {face} Start-face pixels")
        unexpected, sample = diff_outside(desktop, shot, [old_cursor, new_cursor, clock])
        require(unexpected == 0, f"{tag}: outside hover changed {unexpected} unrelated pixels; first={sample}")
        return f"point={point} outside hit rect: 0 Start hover pixels, cursor matched, no stray pixels"

    for tag, point in [
        ("left_bottom_edge", (sx - 1, height - 1)),
        ("right_bottom_edge", (sx + sw, height - 1)),
        ("left_mid", (sx - 1, sy + sh // 2)),
        ("right_mid", (sx + sw, sy + sh // 2)),
    ]:
        log.check(f"start_outside_{tag}", lambda tag=tag, point=point: outside_boundary(tag, point))

    def pill_hover() -> str:
        qmp.tablet_move(sx + sw // 2, sy - 60, width, height, settle_s=0.12)
        px_c, py_c = px + pw // 2, py + ph // 2
        shot = hover_shot("start-pill-hover", px_c, py_c)
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, px_c, py_c)
        new_cursor = cursor_clip_box(px_c, py_c, width, height)
        pill_rect = (px, py, pw, ph)
        changed = count_diff_excluding(desktop, shot, pill_rect, [new_cursor], stop_at=1000)
        require(changed >= 1000, f"launcher pill hover changed only {changed} px")
        unexpected, sample = diff_outside(desktop, shot, [old_cursor, new_cursor, pill_rect, clock])
        require(unexpected == 0, f"launcher pill hover changed {unexpected} unrelated pixels; first={sample}")
        return f"pill={pill_rect} hover face changed {changed} px, cursor matched, no stray pixels"

    log.check("launcher_pill_hover", pill_hover)

    # Single press/release on the bottom edge opens the menu exactly once.
    opened_box: dict[str, dq.Shot] = {}
    opened_mark_box: dict[str, int] = {}

    def open_from_bottom_edge() -> str:
        qmp.tablet_move(sx + sw // 2, sy - 40, width, height, settle_s=0.12)
        qmp.tablet_move(*bottom_edge, width, height, settle_s=0.14)
        mark = serial.mark()
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": True}}]})
        time.sleep(0.10)
        pressed = boot.screenshot("start-bottom-edge-pressed", settle_s=0.03)
        dq.verify_shot(pressed, expected=gop)
        new_cursor = cursor_clip_box(*bottom_edge, width, height)
        pressed_diff = count_diff_excluding(desktop, pressed, visual, [new_cursor], stop_at=200)
        require(pressed_diff >= 200, f"pressed Start face changed only {pressed_diff} px")
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": False}}]})
        serial.wait_for("[menu] open", event_timeout, start=mark)
        time.sleep(0.16)
        segment = serial.text_since(mark)
        require(segment.count("[menu] open") == 1, f"expected exactly one [menu] open, got {segment.count('[menu] open')}")
        opened = boot.screenshot("start-menu-opened-from-bottom-edge", settle_s=0.05)
        detail = dq.verify_shot(opened, expected=gop)
        detail += "; " + dq.verify_cursor_mask(opened, *bottom_edge, background=desktop)
        # The desktop reference still contains the cursor at the screen centre,
        # which overlaps the top of the menu rectangle; ignore that footprint.
        menu_changed = count_diff_excluding(desktop, opened, (mx, my, mw, mh), [old_cursor], stop_at=mw * mh)
        require(menu_changed >= (mw * mh * 9) // 10, f"menu painted only {menu_changed}/{mw * mh} pixels")
        opened_box["shot"] = opened
        opened_mark_box["mark"] = mark
        return f"press+release at {bottom_edge}: pressed face diff {pressed_diff} px, [menu] open once, menu pixels {menu_changed}/{mw * mh}"

    log.check("start_click_bottom_edge_opens_menu", open_from_bottom_edge)
    opened = opened_box["shot"]
    menu_open_mark = opened_mark_box["mark"]

    def menu_hover_target(
        name: str, prev: tuple[int, int], target: tuple[int, int], region: tuple[int, int, int, int], min_fraction: float, tag: str
    ) -> str:
        qmp.tablet_move(*prev, width, height, settle_s=0.12)
        qmp.tablet_move(*target, width, height, settle_s=0.14)
        shot = boot.screenshot(f"menu-path-{tag}", settle_s=0.035)
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, *target)
        segment = serial.text_since(menu_open_mark)
        require("[menu] closed" not in segment, f"{tag}: menu closed during hover path")
        require(segment.count("[menu] open") == 1, f"{tag}: unexpected extra [menu] open on hover")
        new_cursor = cursor_clip_box(*target, width, height)
        rx, ry, rw, rh = region
        changed = count_diff_excluding(opened, shot, region, [new_cursor])
        area = rw * rh
        require(
            changed >= int(area * min_fraction),
            f"{tag}: hover changed {changed}/{area} px in {region} (need >= {int(area * min_fraction)})",
        )
        return f"target={target}, cursor matched, {changed}/{area} px hover feedback, menu still open"

    footer = menu_footer_rect(width, height)
    footer_c = rect_center(footer)
    row_targets = [(r, (mx + mw // 2, my + MENU_REC_Y + r * MENU_REC_ROW_H + 15), menu_rec_rect(width, height, r)) for r in (2, 1, 0)]
    tile_targets = [(i, rect_center(menu_tile_rect(width, height, i)), menu_tile_rect(width, height, i)) for i in (3, 2, 1, 0)]
    quick_targets = [(i, rect_center(quick_app_rect(width, height, i)), quick_app_rect(width, height, i)) for i in range(QUICK_APPS - 1, -1, -1)]
    search_rect = menu_search_rect(width, height)
    search_c = rect_center(search_rect)

    path: list[tuple[str, tuple[int, int], tuple[int, int, int, int], float]] = []
    path.append(("footer_task_manager", footer_c, footer, 0.60))
    for r, point, rect in row_targets:
        path.append((f"recommended_row_{r}", point, rect, 0.50))
    for i, point, rect in tile_targets:
        path.append((f"pinned_tile_{i}", point, rect, 0.50))
    for i, point, rect in quick_targets:
        path.append((f"quick_app_{i}", point, rect, 0.15))
    path.append(("search_pill", search_c, search_rect, 0.50))
    top_point = (mx + mw // 2, my + 8)

    prev = bottom_edge
    for name, point, region, fraction in path:
        log.check(
            f"menu_hover_{name}",
            lambda name=name, point=point, region=region, fraction=fraction, prev=prev: (
                menu_hover_target(name, prev, point, region, fraction, name)
            ),
        )
        prev = point

    def menu_top_and_return() -> str:
        nonlocal prev
        qmp.tablet_move(*prev, width, height, settle_s=0.12)
        qmp.tablet_move(*top_point, width, height, settle_s=0.14)
        top = boot.screenshot("menu-path-top-padding", settle_s=0.035)
        dq.verify_shot(top, expected=gop)
        detail = dq.verify_cursor_mask(top, *top_point)
        require("[menu] closed" not in serial.text_since(menu_open_mark), "menu closed at top padding")
        # Return to the lowest row (Task Manager) and verify its hover and the
        # open menu are restored exactly as before.
        qmp.tablet_move(*top_point, width, height, settle_s=0.12)
        qmp.tablet_move(*footer_c, width, height, settle_s=0.14)
        back = boot.screenshot("menu-path-back-to-footer", settle_s=0.035)
        dq.verify_shot(back, expected=gop)
        detail += "; " + dq.verify_cursor_mask(back, *footer_c)
        new_cursor = cursor_clip_box(*footer_c, width, height)
        changed = count_diff_excluding(opened, back, footer, [new_cursor])
        require(changed >= int(footer[2] * footer[3] * 0.60), f"footer hover after return changed only {changed} px")
        # Move back to Start at the bottom edge: Start hover and cursor mask
        # must both be restored with the menu still open.
        qmp.tablet_move(*footer_c, width, height, settle_s=0.12)
        qmp.tablet_move(*bottom_edge, width, height, settle_s=0.14)
        at_start = boot.screenshot("menu-open-hover-start-bottom-edge", settle_s=0.035)
        dq.verify_shot(at_start, expected=gop)
        detail += "; " + dq.verify_cursor_mask(at_start, *bottom_edge, background=desktop)
        require("[menu] closed" not in serial.text_since(menu_open_mark), "menu closed while returning to Start")
        # Start is hovered again below the open menu; its painted face differs
        # from the idle face and the whole screen (open menu + hovered Start +
        # clipped pointer) is identical to the reference opening screenshot.
        new_cursor = cursor_clip_box(*bottom_edge, width, height)
        hint_allow = (max(0, sx - 80), max(0, sy - 36), sw + 160, 28)
        unexpected, sample = diff_outside(opened, at_start, [new_cursor, hint_allow, clock])
        require(unexpected == 0, f"open menu + hovered Start differs from reference opening screen in {unexpected} px; first={sample}")
        face = count_diff_excluding(desktop, at_start, visual, [new_cursor], stop_at=200)
        require(face >= 200, f"Start face highlight while menu open changed only {face} px")
        prev = bottom_edge
        return detail + "; returned footer->Start: footer hover restored, screen with open menu and hovered bottom-edge Start matches reference opening screen"

    log.check("menu_hover_top_and_return_to_lowest_row_and_start", menu_top_and_return)

    closed_box: dict[str, dq.Shot] = {}

    def close_from_bottom_edge() -> str:
        mark = serial.mark()
        qmp.tablet_click(*bottom_edge, width, height)
        serial.wait_for("[menu] closed", event_timeout, start=mark)
        time.sleep(0.14)
        segment = serial.text_since(mark)
        require(segment.count("[menu] closed") == 1, f"expected one [menu] closed, got {segment.count('[menu] closed')}")
        closed = boot.screenshot("start-menu-closed-from-bottom-edge", settle_s=0.05)
        detail = dq.verify_shot(closed, expected=gop)
        detail += "; " + dq.verify_cursor_mask(closed, *bottom_edge, background=desktop)
        restored = count_diff_excluding(desktop, closed, (mx, my, mw, mh), [old_cursor], stop_at=1)
        require(restored == 0, f"menu rectangle did not restore after second bottom-edge click: {restored} px differ")
        closed_box["shot"] = closed
        return detail + f"; second single click at {bottom_edge} closed menu exactly once, menu rect restored exactly"

    log.check("start_second_click_bottom_edge_closes_menu", close_from_bottom_edge)

    def outside_click_closes() -> str:
        mark = serial.mark()
        qmp.tablet_click(*bottom_edge, width, height)
        serial.wait_for("[menu] open", event_timeout, start=mark)
        out_x = min(width - 80, mx + mw + 160)
        out_y = max(140, my + 80)
        mark2 = serial.mark()
        qmp.tablet_click(out_x, out_y, width, height)
        serial.wait_for("[menu] closed", event_timeout, start=mark2)
        time.sleep(0.14)
        shot = boot.screenshot("start-menu-closed-by-outside-click", settle_s=0.04)
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, out_x, out_y)
        restored = count_diff_excluding(desktop, shot, (mx, my, mw, mh), [old_cursor], stop_at=1)
        require(restored == 0, f"outside click did not restore menu rectangle: {restored} px differ")
        require("[wm] open" not in serial.text_since(mark2), "outside click opened a window through the menu")
        return detail + f"; click outside at {(out_x, out_y)} closed menu, no widget activated, menu rect restored"

    log.check("start_menu_closes_on_outside_click", outside_click_closes)

    def press_escape_cancels_click() -> str:
        mark = serial.mark()
        qmp.tablet_move(sx + sw // 2, sy - 40, width, height, settle_s=0.12)
        qmp.tablet_move(*bottom_edge, width, height, settle_s=0.14)
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": True}}]})
        time.sleep(0.09)
        qmp.send_key(["esc"], hold_ms=26, post_ms=45)
        time.sleep(0.05)
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": False}}]})
        time.sleep(0.16)
        seg = serial.text_since(mark)
        require("[menu] open" not in seg, "Escape did not cancel a held Start press: menu opened on release")
        shot = boot.screenshot("start-press-escape-release-cancelled", settle_s=0.04)
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, *bottom_edge, background=desktop)
        restored = count_diff_excluding(desktop, shot, (mx, my, mw, mh), [old_cursor], stop_at=1)
        require(restored == 0, f"menu rectangle changed after cancelled Start press: {restored} px")
        ref = bottom_hover_ref.get("shot")
        if ref is not None:
            hint_allow = (max(0, sx - 80), max(0, sy - 36), sw + 160, 28)
            unexpected, sample = diff_outside(ref, shot, [hint_allow, clock])
            require(unexpected == 0, f"cancelled Start press screen differs from clean bottom-edge hover in {unexpected} px; first={sample}")
        return detail + "; press Start bottom edge, Escape while held, release: no [menu] open, no menu pixels, screen matches clean hover (no stuck pressed state)"

    log.check("start_press_escape_release_cancels_click", press_escape_cancels_click)

    def drag_cancel_then_tile_activation() -> str:
        mark = serial.mark()
        qmp.tablet_click(*bottom_edge, width, height)
        serial.wait_for("[menu] open", event_timeout, start=mark)
        tile0 = rect_center(menu_tile_rect(width, height, 0))
        out = (max(120, mx - 140), max(140, my + 30))
        qmp.tablet_move(*tile0, width, height, settle_s=0.14)
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": True}}]})
        time.sleep(0.08)
        qmp.tablet_move(*out, width, height, settle_s=0.14)
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": False}}]})
        time.sleep(0.16)
        cancelled = boot.screenshot("start-menu-tile-drag-cancelled", settle_s=0.04)
        detail = dq.verify_shot(cancelled, expected=gop)
        detail += "; " + dq.verify_cursor_mask(cancelled, *out)
        seg = serial.text_since(mark)
        require("[menu] closed" not in seg, "dragging off a menu tile closed the menu")
        require("[wm] open" not in seg, "cancelled tile drag opened a window")
        restored = dq.count_diff(opened, cancelled, region=(mx, my, mw, mh), stop_at=1)
        require(restored == 0, f"menu changed after cancelled tile drag: {restored} px")
        # A proper click on Terminal's pinned tile still works afterwards.
        mark2 = serial.mark()
        qmp.tablet_click(*tile0, width, height)
        serial.wait_for("[wm] open Terminal", event_timeout, start=mark2)
        time.sleep(0.18)
        terminal = boot.screenshot("terminal-opened-from-pinned-tile", settle_s=0.05)
        detail += "; " + terminal_visible(terminal)
        seg2 = serial.text_since(mark2)
        require(seg2.count("[wm] open Terminal") == 1, f"Terminal opened {seg2.count('[wm] open Terminal')} times")
        clear_strip = (mx + 2, my + 2, 18, mh - 4)
        still_menu = count_diff_excluding(desktop, terminal, clear_strip, [old_cursor], stop_at=1)
        require(still_menu == 0, f"menu left strip still painted after Terminal tile click: {still_menu} px differ from desktop")
        return detail + f"; drag from tile0 {tile0} to {out} cancelled with menu intact and no window; clean tile click opened Terminal once and removed the menu (left strip cleared)"

    log.check("start_menu_drag_cancel_then_tile_click", drag_cancel_then_tile_activation)

    def keyboard_toggle() -> str:
        before = boot.screenshot("terminal-before-keyboard-menu", settle_s=0.04)
        mark = serial.mark()
        qmp.send_key(["ctrl", "esc"], hold_ms=30, post_ms=50)
        serial.wait_for("[menu] open", event_timeout, start=mark)
        time.sleep(0.16)
        shot = boot.screenshot("start-menu-keyboard-ctrl-esc", settle_s=0.04)
        detail = dq.verify_shot(shot, expected=gop)
        inner = (mx + MENU_PAD_X, my + MENU_PAD_X, mw - 2 * MENU_PAD_X, mh - 80)
        inner_area = inner[2] * inner[3]
        menu_changed = dq.count_diff(before, shot, region=inner, stop_at=inner_area)
        require(menu_changed >= (inner_area * 9) // 10, f"Ctrl+Esc menu changed only {menu_changed}/{inner_area} opaque menu pixels")
        mark2 = serial.mark()
        qmp.send_key(["esc"], hold_ms=30, post_ms=50)
        serial.wait_for("[menu] closed", event_timeout, start=mark2)
        time.sleep(0.14)
        after = boot.screenshot("terminal-after-keyboard-menu-closed", settle_s=0.04)
        dq.verify_shot(after, expected=gop)
        unexpected, sample = diff_outside(before, after, [clock])
        require(unexpected == 0, f"closing Ctrl+Esc menu left {unexpected} pixels changed; first={sample}")
        return detail + f"; Ctrl+Esc opened menu ({menu_changed}/{inner_area} opaque pixels changed) and Esc closed it restoring the terminal screen"

    log.check("keyboard_ctrl_esc_opens_and_esc_closes_menu", keyboard_toggle)


def run_ps2_start_checks(
    log: CheckLog, boot: MVPBoot, gop: tuple[int, int], desktop: dq.Shot
) -> None:
    """R00a with the real PS/2 mouse path (no virtio tablet): relative deltas
    hit the bottom-right/left screen edges, return exactly to Start's bottom
    edge, toggle the menu, walk to its lowest row and back without drift."""
    assert boot.qmp is not None and boot.serial is not None
    qmp, serial = boot.qmp, boot.serial
    width, height = gop
    sx, sy, sw, sh = start_visual_rect(width, height)
    visual = (sx, sy, sw, sh)
    mx, my, mw, mh = menu_rect_for(width, height)
    footer = menu_footer_rect(width, height)
    footer_c = rect_center(footer)
    bottom_edge = (sx + sw // 2, height - 1)
    old_cursor = cursor_clip_box(width // 2, height // 2, width, height)
    clock = clock_box(width, height)
    hint_allow = (max(0, sx - 80), max(0, sy - 36), sw + 160, 28)
    event_timeout = boot.args.event_timeout

    def rel(dx: int, dy: int) -> None:
        qmp.mouse_rel(dx, dy, chunk=32, pause_s=0.012)
        time.sleep(0.24)

    def ps2_shot(name: str, settle_s: float = 0.04) -> dq.Shot:
        return boot.screenshot(name, settle_s=settle_s)

    def ready() -> str:
        line = serial.wait_regex(
            r"\[ps2\] mouse ready, packets: [^\r\n]*IRQ12 enabled", event_timeout
        )
        require(
            "[input] absolute tablet ready" not in serial.text(),
            "tablet became ready in PS/2-only configuration",
        )
        return line + "; no virtio tablet claimed"

    log.check("ps2_mouse_ready_without_tablet", ready)

    edge_box: dict[str, dq.Shot] = {}

    def edge_clamp() -> str:
        # Initial pointer is at the screen centre; overshoot far beyond the
        # bottom-right corner so the guest clamps to (width-1, height-1).
        rel((width - 1 - width // 2) + width + 320, (height - 1 - height // 2) + height + 240)
        shot = ps2_shot("ps2-cursor-bottom-right-clamped")
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, width - 1, height - 1, background=desktop)
        old_changed = dq.count_diff(desktop, shot, region=old_cursor, stop_at=1)
        require(old_changed >= 1, "PS/2: old centre cursor was not erased")
        new_cursor = cursor_clip_box(width - 1, height - 1, width, height)
        unexpected, sample = diff_outside(desktop, shot, [old_cursor, new_cursor, clock])
        require(unexpected == 0, f"PS/2 bottom-right clamp changed {unexpected} stray px; first={sample}")
        edge_box["bottom_right"] = shot
        return detail + f"; relative overshoot clamped exactly to ({width - 1},{height - 1}), old centre erased, no stray px"

    log.check("ps2_relative_overshoot_clamps_bottom_right", edge_clamp)

    hover_after_edge: dict[str, dq.Shot] = {}

    def return_to_start_hover() -> str:
        # From the exact clamped corner a plain relative delta equal to the
        # pixel distance must land on the bottom edge row of Start.
        rel(bottom_edge[0] - (width - 1), bottom_edge[1] - (height - 1))
        shot = ps2_shot("ps2-start-hover-bottom-edge-from-corner")
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, *bottom_edge, background=desktop)
        new_cursor = cursor_clip_box(*bottom_edge, width, height)
        face = count_diff_excluding(desktop, shot, visual, [new_cursor], stop_at=200)
        require(face >= 200, f"PS/2 bottom-edge Start hover changed only {face} px")
        old_edge_pixel = (width - 1, height - 1)
        require(
            shot.pixel(*old_edge_pixel) == desktop.pixel(*old_edge_pixel),
            "PS/2: bottom-right cursor pixel was not restored after returning to Start",
        )
        unexpected, sample = diff_outside(desktop, shot, [old_cursor, new_cursor, visual, hint_allow, clock])
        require(unexpected == 0, f"PS/2 return to Start left {unexpected} stray px; first={sample}")
        hover_after_edge["shot"] = shot
        return detail + f"; exact relative return from bottom-right to {bottom_edge} highlighted Start face ({face} px), edge cursor erased"

    log.check("ps2_relative_return_from_bottom_right_hovers_start_bottom_edge", return_to_start_hover)

    opened_box: dict[str, dq.Shot] = {}

    def click_open() -> str:
        mark = serial.mark()
        qmp.mouse_click_left()
        serial.wait_for("[menu] open", event_timeout, start=mark)
        time.sleep(0.16)
        segment = serial.text_since(mark)
        require(segment.count("[menu] open") == 1, f"PS/2 click produced {segment.count('[menu] open')} menu opens")
        shot = ps2_shot("ps2-menu-opened-bottom-edge")
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, *bottom_edge, background=desktop)
        changed = count_diff_excluding(desktop, shot, (mx, my, mw, mh), [old_cursor], stop_at=mw * mh)
        require(changed >= (mw * mh * 9) // 10, f"PS/2 menu painted {changed}/{mw * mh} px")
        opened_box["shot"] = shot
        return detail + f"; single PS/2 click at {bottom_edge} opened menu once ({changed}/{mw * mh} px)"

    log.check("ps2_click_bottom_edge_opens_menu", click_open)
    opened = opened_box["shot"]

    footer_hover: dict[str, dq.Shot] = {}

    def move_footer() -> str:
        mark = serial.mark()
        rel(footer_c[0] - bottom_edge[0], footer_c[1] - bottom_edge[1])
        shot = ps2_shot("ps2-menu-footer-hover")
        dq.verify_shot(shot, expected=gop)
        detail = dq.verify_cursor_mask(shot, *footer_c)
        new_cursor = cursor_clip_box(*footer_c, width, height)
        changed = count_diff_excluding(opened, shot, footer, [new_cursor])
        area = footer[2] * footer[3]
        require(changed >= int(area * 0.60), f"PS/2 footer hover changed {changed}/{area} px")
        require("[menu] closed" not in serial.text_since(mark), "menu closed during PS/2 footer hover")
        footer_hover["shot"] = shot
        return detail + f"; relative move to lowest menu row {footer_c}: {changed}/{area} px hover feedback, menu open"

    log.check("ps2_relative_move_to_lowest_menu_row", move_footer)

    def tile_and_back() -> str:
        tile0 = menu_tile_rect(width, height, 0)
        tile_c = rect_center(tile0)
        mark = serial.mark()
        rel(tile_c[0] - footer_c[0], tile_c[1] - footer_c[1])
        shot = ps2_shot("ps2-menu-tile0-hover")
        dq.verify_shot(shot, expected=gop)
        detail = dq.verify_cursor_mask(shot, *tile_c)
        new_cursor = cursor_clip_box(*tile_c, width, height)
        changed = count_diff_excluding(opened, shot, tile0, [new_cursor])
        area = tile0[2] * tile0[3]
        require(changed >= int(area * 0.50), f"PS/2 tile0 hover changed {changed}/{area} px")
        require("[menu] closed" not in serial.text_since(mark), "menu closed while hovering tile0")
        # Go down again to the lowest row; the footer feedback must come back.
        rel(footer_c[0] - tile_c[0], footer_c[1] - tile_c[1])
        back = ps2_shot("ps2-menu-footer-hover-return")
        dq.verify_shot(back, expected=gop)
        detail += "; " + dq.verify_cursor_mask(back, *footer_c)
        new_cursor = cursor_clip_box(*footer_c, width, height)
        changed_back = count_diff_excluding(opened, back, footer, [new_cursor])
        require(changed_back >= int(footer[2] * footer[3] * 0.60), f"PS/2 footer hover after return changed {changed_back} px")
        require("[menu] closed" not in serial.text_since(mark), "menu closed while moving back to footer")
        footer_hover["return"] = back
        return detail + f"; tile0 hover {changed}/{area} px, returned to lowest row: footer hover restored ({changed_back} px)"

    log.check("ps2_relative_tile_hover_and_return_to_lowest_row", tile_and_back)

    def return_start_and_close() -> str:
        rel(bottom_edge[0] - footer_c[0], bottom_edge[1] - footer_c[1])
        at_start = ps2_shot("ps2-menu-open-start-bottom-edge-return")
        dq.verify_shot(at_start, expected=gop)
        detail = dq.verify_cursor_mask(at_start, *bottom_edge, background=desktop)
        new_cursor = cursor_clip_box(*bottom_edge, width, height)
        unexpected, sample = diff_outside(opened, at_start, [new_cursor, hint_allow, clock])
        require(unexpected == 0, f"PS/2 return to Start with menu open differs in {unexpected} px; first={sample}")
        mark = serial.mark()
        qmp.mouse_click_left()
        serial.wait_for("[menu] closed", event_timeout, start=mark)
        time.sleep(0.14)
        segment = serial.text_since(mark)
        require(segment.count("[menu] closed") == 1, f"PS/2 second click produced {segment.count('[menu] closed')} closes")
        closed = ps2_shot("ps2-menu-closed-bottom-edge")
        dq.verify_shot(closed, expected=gop)
        detail += "; " + dq.verify_cursor_mask(closed, *bottom_edge, background=desktop)
        restored = count_diff_excluding(desktop, closed, (mx, my, mw, mh), [old_cursor], stop_at=1)
        require(restored == 0, f"PS/2 menu rectangle not restored: {restored} px")
        return detail + "; relative return to bottom-edge Start matched opening screen, second click closed menu and restored rectangle"

    log.check("ps2_relative_return_to_start_and_close_menu", return_start_and_close)

    bottom_left: dict[str, dq.Shot] = {}

    def left_edge_and_return() -> str:
        rel(-(sx + sw // 2) - width - 160, height + 160)
        shot = ps2_shot("ps2-cursor-bottom-left-clamped")
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, 0, height - 1, background=desktop)
        new_cursor = cursor_clip_box(0, height - 1, width, height)
        unexpected, sample = diff_outside(desktop, shot, [old_cursor, new_cursor, clock])
        require(unexpected == 0, f"PS/2 bottom-left clamp left {unexpected} stray px; first={sample}")
        bottom_left["shot"] = shot
        # Return from the exact clamped bottom-left corner to Start's bottom edge.
        rel(bottom_edge[0] - 0, bottom_edge[1] - (height - 1))
        back = ps2_shot("ps2-start-hover-bottom-edge-from-left-corner")
        dq.verify_shot(back, expected=gop)
        detail += "; " + dq.verify_cursor_mask(back, *bottom_edge, background=desktop)
        new_cursor = cursor_clip_box(*bottom_edge, width, height)
        face = count_diff_excluding(desktop, back, visual, [new_cursor], stop_at=200)
        require(face >= 200, f"PS/2 Start hover after bottom-left return changed only {face} px")
        unexpected, sample = diff_outside(desktop, back, [old_cursor, new_cursor, visual, hint_allow, clock])
        require(unexpected == 0, f"PS/2 bottom-left return left {unexpected} stray px; first={sample}")
        require(back.pixel(0, height - 1) == desktop.pixel(0, height - 1), "PS/2 bottom-left cursor pixel was not erased")
        return detail + f"; bottom-left clamp and exact relative return to {bottom_edge} ({face} px Start hover), no drift or ghost cursor"

    log.check("ps2_bottom_left_clamp_and_exact_return_to_start", left_edge_and_return)

    def drag_cancel() -> str:
        # Pointer is hovered at Start bottom edge; press, drag left off the
        # control and release. Capture must cancel the click and no menu opens.
        mark = serial.mark()
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": True}}]})
        time.sleep(0.08)
        rel(-(sw // 2 + 60), 0)
        qmp.execute("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": False}}]})
        time.sleep(0.16)
        out_x = sx + sw // 2 - (sw // 2 + 60)
        shot = ps2_shot("ps2-start-press-drag-cancel")
        dq.verify_shot(shot, expected=gop)
        detail = dq.verify_cursor_mask(shot, out_x, height - 1, background=desktop)
        require("[menu] open" not in serial.text_since(mark), "PS/2 press-drag-release opened menu despite leaving Start")
        new_cursor = cursor_clip_box(out_x, height - 1, width, height)
        face = count_diff_excluding(desktop, shot, visual, [new_cursor], stop_at=1)
        require(face == 0, f"PS/2 cancelled press left {face} hover pixels in Start face")
        unexpected, sample = diff_outside(desktop, shot, [old_cursor, new_cursor, clock])
        require(unexpected == 0, f"PS/2 cancelled press left {unexpected} stray px; first={sample}")
        # Move back to the bottom edge for the next activation.
        rel(bottom_edge[0] - out_x, 0)
        return detail + f"; press at Start bottom edge, drag to {out_x}, release: menu stayed closed, hover cleared, cursor at target"

    log.check("ps2_press_drag_off_start_cancels_click", drag_cancel)

    def tile_click_terminal_mem() -> str:
        mark = serial.mark()
        qmp.mouse_click_left()
        serial.wait_for("[menu] open", event_timeout, start=mark)
        tile0_c = rect_center(menu_tile_rect(width, height, 0))
        rel(tile0_c[0] - bottom_edge[0], tile0_c[1] - bottom_edge[1])
        mark2 = serial.mark()
        qmp.mouse_click_left()
        serial.wait_for("[wm] open Terminal", event_timeout, start=mark2)
        time.sleep(0.18)
        shot = ps2_shot("ps2-terminal-opened")
        detail = dq.verify_shot(shot, expected=gop)
        detail += "; " + dq.verify_cursor_mask(shot, *tile0_c)
        detail += "; " + terminal_visible(shot)
        mx, my, mw, mh = menu_rect_for(width, height)
        still_menu = count_diff_excluding(desktop, shot, (mx + 2, my + 2, 18, mh - 4), [old_cursor], stop_at=1)
        require(still_menu == 0, f"PS/2 tile click left Start menu strip visible: {still_menu} px differ from desktop")
        # The keyboard is PS/2 as well: type the real shell command and verify
        # the guest's frame/heap report appears in this exact serial segment.
        mark3 = serial.mark()
        qmp.type_text("mem")
        qmp.key_tap("ret", hold_ms=24, post_ms=40)
        serial.wait_for("[term] cmd=mem", event_timeout, start=mark3)
        serial.wait_regex(dq.FRAME_RE.pattern, event_timeout, start=mark3)
        serial.wait_regex(dq.HEAP_RE.pattern, event_timeout, start=mark3)
        sample = dq.parse_mem_segment(serial.text_since(mark3))
        return detail + f"; clicked Terminal tile via PS/2, keyboard 'mem' -> frames free={sample['frames']['free']}, heap={sample['heap']['total_kib']} KiB"

    log.check("ps2_click_tile_and_keyboard_mem_in_terminal", tile_click_terminal_mem)


def profile_baseline_pointer(ram_mb: int, vgamem_mb: int, expected_gop: tuple[int, int]):
    def run(log: CheckLog, ctx: ProfileContext, profile_dir: Path) -> None:
        cfg = BootConfig(machine="q35", ram_mb=ram_mb, vgamem_mb=vgamem_mb, tablet=True)
        with ctx.boot("main", cfg) as boot:
            gop, desktop = wait_desktop(
                log,
                boot,
                expect_tablet=True,
                home_persistent=False,
                home_items=0,
            )
            require(
                gop == expected_gop,
                f"GOP {gop[0]}x{gop[1]} != expected {expected_gop[0]}x{expected_gop[1]}",
            )
            width, height = gop
            assert boot.qmp is not None and boot.serial is not None
            points = [
                ("top_left", (0, 0)),
                ("top_right", (width - 1, 0)),
                ("bottom_right", (width - 1, height - 1)),
                ("bottom_left", (0, height - 1)),
                ("top_edge", (width // 2, 0)),
                ("right_edge", (width - 1, height // 2)),
                ("bottom_edge", (width // 2, height - 1)),
                ("left_edge", (0, height // 2)),
            ]
            center_x, center_y = width // 2, height // 2
            old_cursor_box = (center_x, center_y, dq.CURSOR_W, dq.CURSOR_H)
            clock_box = (max(0, width - 100), max(0, height - 48), 100, 48)

            for tag, (x, y) in points:
                def cursor_fn(x=x, y=y, tag=tag) -> str:
                    raw = boot.qmp.tablet_move(x, y, width, height, settle_s=0.20)
                    time.sleep(0.08)
                    shot = boot.screenshot(f"cursor-{tag}", settle_s=0.05)
                    detail = dq.verify_shot(shot, expected=gop)
                    new_cursor_box = (
                        x,
                        y,
                        min(dq.CURSOR_W, width - x),
                        min(dq.CURSOR_H, height - y),
                    )
                    old_changed = dq.count_diff(
                        desktop, shot, region=old_cursor_box, stop_at=1
                    )
                    new_changed = dq.count_diff(
                        desktop, shot, region=new_cursor_box, stop_at=1
                    )
                    require(old_changed >= 1, "old cursor at screen centre was not erased")
                    require(new_changed >= 1, "cursor did not reach target hotspot")
                    unexpected, sample = diff_outside(
                        desktop, shot, [old_cursor_box, new_cursor_box, clock_box]
                    )
                    require(
                        unexpected == 0,
                        f"cursor changed {unexpected} pixels outside exact clipped "
                        f"footprint {new_cursor_box}; first={sample}",
                    )
                    detail += (
                        f"; exact clipped footprint {new_cursor_box} changed, "
                        f"centre erased, 0 pixels outside; raw_abs={raw}"
                    )
                    return detail

                log.check(f"tablet_abs_cursor_{tag}", cursor_fn)

            hover_box: dict[str, dq.Shot] = {}

            def hover_fn() -> str:
                require(
                    "[wm] open Terminal" not in boot.serial.text(),
                    "Terminal unexpectedly open before shortcut click",
                )
                raw = boot.qmp.tablet_move(54, 41, width, height, settle_s=0.22)
                time.sleep(0.08)
                shot = boot.screenshot("terminal-shortcut-hover", settle_s=0.05)
                detail = dq.verify_shot(shot, expected=gop)
                detail += "; " + dq.verify_cursor_mask(shot, 54, 41)
                diff = dq.count_diff(
                    desktop, shot, region=(12, 12, 84, 80), stop_at=800
                )
                require(diff >= 800, f"shortcut hover changed only {diff} pixels")
                detail += f"; shortcut hover diff>={diff}, raw_abs={raw}"
                hover_box["shot"] = shot
                return detail

            log.check("tablet_abs_hover_terminal_shortcut", hover_fn)

            terminal_box: dict[str, dq.Shot] = {}

            def click_terminal() -> str:
                mark = boot.serial.mark()
                raw = boot.qmp.tablet_click(54, 41, width, height)
                boot.serial.wait_for(
                    "[wm] open Terminal", boot.args.event_timeout, start=mark
                )
                boot.milestone("terminal_opened")
                time.sleep(0.16)
                shot = boot.screenshot("terminal-open", settle_s=0.10)
                detail = dq.verify_shot(shot, expected=gop)
                detail += "; " + terminal_visible(shot)
                region = dq.terminal_client_rect(width, height)
                diff = dq.count_diff(desktop, shot, region=region, stop_at=20000)
                require(diff >= 20000, f"Terminal client changed only {diff} pixels")
                detail += f"; client diff>={diff}, raw_abs={raw}"
                terminal_box["shot"] = shot
                return detail

            log.check("tablet_abs_click_terminal_shortcut", click_terminal)
            terminal_shot = terminal_box["shot"]

            def context_menu() -> str:
                raw = boot.qmp.tablet_right_click(290, 310, width, height)
                time.sleep(0.10)
                shot = boot.screenshot("context-menu", settle_s=0.06)
                detail = dq.verify_shot(shot, expected=gop)
                diff = dq.count_diff(
                    terminal_shot, shot, region=(282, 302, 252, 290), stop_at=2000
                )
                require(diff >= 2000, f"right-click menu changed only {diff} pixels")
                detail += f"; right-click context diff>={diff}, raw_abs={raw}"
                boot.qmp.key_tap("esc", hold_ms=22, post_ms=35)
                time.sleep(0.14)
                closed = boot.screenshot("context-menu-closed", settle_s=0.05)
                closed_detail = dq.verify_shot(closed, expected=gop)
                back = dq.count_diff(
                    shot, closed, region=(282, 302, 252, 290), stop_at=2000
                )
                require(back >= 2000, f"Escape did not repaint popup ({back} px)")
                return detail + f"; Escape closed popup diff>={back}"

            log.check("tablet_abs_right_click_context_menu", context_menu)
            log.check(
                "ctrl_q_clean_shutdown",
                lambda: graceful_quit(boot),
            )
        check_clean_cleanup(log, boot, "qemu_cleanup_without_force")

    return run


def profile_home_reboot(
    log: CheckLog, ctx: ProfileContext, profile_dir: Path
) -> None:
    home = ctx.runtime_root / "home.img"
    with home.open("wb") as stream:
        stream.write(b"RUSTHOME")
        stream.truncate(8 * 1024 * 1024)
    os.chmod(home, 0o600)
    extra = [
        "-drive",
        f"file={home},format=raw,if=none,id=rusthome",
        "-device",
        "virtio-blk-pci,drive=rusthome,disable-legacy=on",
    ]
    cfg = BootConfig(machine="q35", ram_mb=512, vgamem_mb=4, tablet=True, extra_args=extra)

    with ctx.boot("first-boot", cfg) as boot:
        gop, desktop = wait_desktop(
            log, boot, expect_tablet=True, home_persistent=True, home_items=0
        )
        width, height = gop
        assert boot.qmp is not None and boot.serial is not None

        def open_context() -> str:
            raw = boot.qmp.tablet_right_click(290, 310, width, height)
            time.sleep(0.10)
            shot = boot.screenshot("context-menu", settle_s=0.06)
            detail = dq.verify_shot(shot, expected=gop)
            diff = dq.count_diff(desktop, shot, region=(282, 302, 252, 290), stop_at=2500)
            require(diff >= 2500, f"context menu diff only {diff}px")
            return detail + f"; context diff>={diff}, raw_abs={raw}"

        log.check("right_click_desktop_context", open_context)

        def create_folder() -> str:
            mark = boot.serial.mark()
            raw = boot.qmp.tablet_click(336, 331, width, height)
            time.sleep(0.12)
            boot.qmp.type_text("mvp-persist")
            boot.qmp.key_tap("ret", hold_ms=22, post_ms=35)
            boot.serial.wait_for(
                "[home] saved=true items=1", boot.args.event_timeout, start=mark
            )
            time.sleep(0.16)
            shot = boot.screenshot("folder-created", settle_s=0.08)
            detail = dq.verify_shot(shot, expected=gop)
            return detail + f"; New folder via abs {raw}, saved=true items=1"

        log.check("create_folder_on_home_disk", create_folder)
        log.check("ctrl_q_clean_shutdown_first_boot", lambda: graceful_quit(boot))
    check_clean_cleanup(log, boot, "first_boot_cleanup_without_force")

    def home_contains_name() -> str:
        data = home.read_bytes()
        require(len(data) == 8 * 1024 * 1024, f"home size {len(data)} != 8MiB")
        require(data[:8] == b"RUSTHOME", "home signature changed")
        require(b"mvp-persist" in data, "created folder name is not in home image")
        return "8 MiB RUSTHOME image contains 'mvp-persist'"

    log.check("home_image_contains_created_folder", home_contains_name)
    saved_hash = hashlib.sha256(home.read_bytes()).hexdigest()

    with ctx.boot("second-boot", cfg) as boot2:
        gop2, _ = wait_desktop(
            log,
            boot2,
            expect_tablet=True,
            home_persistent=True,
            home_items=1,
            restored_generation=1,
        )
        require(gop2 == gop, "GOP changed across reboot")
        capture(
            log,
            boot2,
            "restored_desktop_screenshot_png",
            "desktop-restored",
            settle_s=0.10,
        )
        log.check("ctrl_q_clean_shutdown_second_boot", lambda: graceful_quit(boot2))
    check_clean_cleanup(log, boot2, "second_boot_cleanup_without_force")

    def home_survives_second_boot() -> str:
        after = hashlib.sha256(home.read_bytes()).hexdigest()
        require(after == saved_hash, "read-only reboot changed home image hash")
        require(b"mvp-persist" in home.read_bytes(), "folder disappeared after reboot")
        return f"restored generation 1, items=1; home SHA-256 {after[:16]}... unchanged"

    log.check("home_file_survives_reboot", home_survives_second_boot)


def profile_no_inputs(
    log: CheckLog, ctx: ProfileContext, profile_dir: Path
) -> None:
    cfg = BootConfig(machine="q35,i8042=off", ram_mb=512, vgamem_mb=4, tablet=False)
    with ctx.boot("main", cfg) as boot:
        gop, desktop = wait_desktop(
            log,
            boot,
            expect_tablet=False,
            home_persistent=False,
            home_items=0,
            verify_center_cursor=False,
        )
        assert boot.serial is not None

        def fallback_markers() -> str:
            match = boot.serial.wait_regex(
                r"\[ps2\] mouse init failed: [^\r\n]*keyboard only",
                boot.args.event_timeout,
            )
            require(
                "[ps2] mouse ready" not in boot.serial.text(),
                "PS/2 mouse ready unexpectedly printed",
            )
            return match

        log.check("no_ps2_or_tablet_falls_back_to_keyboard", fallback_markers)

        def com1_mem() -> str:
            mark = boot.serial.mark()
            boot.serial.send(b"mem\r")
            boot.serial.wait_for(
                "[term] cmd=mem", boot.args.event_timeout, start=mark
            )
            boot.serial.wait_regex(
                dq.HEAP_RE.pattern, boot.args.event_timeout, start=mark
            )
            sample = dq.parse_mem_segment(boot.serial.text_since(mark))
            require(
                sample["heap"]["total_kib"] == 256,
                f"unexpected heap total {sample}",
            )
            return (
                f"COM1 keyboard fallback mem: frames free={sample['frames']['free']}, "
                f"heap={sample['heap']['total_kib']} KiB"
            )

        log.check("com1_keyboard_fallback_mem", com1_mem)

        def shutdown() -> str:
            mark = boot.serial.mark()
            boot.serial.send(b"shutdown\r")
            boot.serial.wait_for(
                "[term] cmd=shutdown", boot.args.event_timeout, start=mark
            )
            boot.serial.wait_for(
                "SHUTDOWN: ACPI S5 poweroff", boot.args.event_timeout, start=mark
            )
            assert boot.proc is not None
            rc = boot.proc.wait(timeout=boot.args.exit_timeout)
            require(rc == 0, f"QEMU exit code {rc}")
            return "COM1 shutdown -> ACPI S5 -> QEMU exit 0"

        log.check("com1_shutdown_clean_exit", shutdown)
    check_clean_cleanup(log, boot, "qemu_cleanup_without_force")


def profile_network_device(present: bool):
    def run(log: CheckLog, ctx: ProfileContext, profile_dir: Path) -> None:
        extra = (
            ["-netdev", "user,id=net0", "-device", "e1000,netdev=net0"]
            if present
            else []
        )
        cfg = BootConfig(
            machine="q35",
            ram_mb=512,
            vgamem_mb=4,
            tablet=True,
            extra_args=extra,
        )
        with ctx.boot("main", cfg) as boot:
            wait_desktop(
                log,
                boot,
                expect_tablet=True,
                home_persistent=False,
                home_items=0,
            )
            assert boot.serial is not None

            def nic_marker() -> str:
                if present:
                    text = boot.serial.wait_regex(
                        r"\[net\] READY driver=e1000 mac=[0-9a-f]{2}(?::[0-9a-f]{2}){5} "
                        r"link=up max_frame=1518",
                        boot.args.event_timeout,
                    )
                    require(
                        "[net] NIC none" not in boot.serial.text()
                        and "[net] NIC probe failed" not in boot.serial.text(),
                        "e1000 READY accompanied by NIC none/failure",
                    )
                    return text
                line = boot.serial.wait_for(
                    "[net] NIC none (supported e1000 not present)",
                    boot.args.event_timeout,
                )
                require(
                    "[net] READY" not in boot.serial.text(),
                    "NIC READY printed without a NIC",
                )
                return line

            log.check("qemu_nic_probe_and_link", nic_marker)
            log.check("ctrl_q_clean_shutdown", lambda: graceful_quit(boot))
        check_clean_cleanup(log, boot, "qemu_cleanup_without_force")

    return run


def parse_wav(path: Path) -> dict[str, Any]:
    data = path.read_bytes()
    require(len(data) >= 44 and data[:4] == b"RIFF" and data[8:12] == b"WAVE",
            f"{path.name}: not a RIFF/WAVE file")
    offset = 12
    fmt = None
    pcm = None
    chunks = []
    while offset + 8 <= len(data):
        kind = data[offset:offset + 4]
        size = struct.unpack("<I", data[offset + 4:offset + 8])[0]
        payload = data[offset + 8:offset + 8 + size]
        if len(payload) != size:
            raise dq.CheckFailed(f"{path.name}: truncated WAV chunk {kind!r}")
        chunks.append((kind.decode("ascii", "replace"), size))
        if kind == b"fmt ":
            require(size >= 16, f"{path.name}: short fmt chunk")
            tag, channels, rate, _byte_rate, _align, bits = struct.unpack(
                "<HHIIHH", payload[:16]
            )
            fmt = {"tag": tag, "channels": channels, "rate": rate, "bits": bits}
        elif kind == b"data":
            pcm = payload
        offset += 8 + size + (size & 1)
    require(fmt is not None and pcm is not None,
            f"{path.name}: missing fmt/data chunks {chunks}")
    if fmt["tag"] == 3 and fmt["bits"] == 32:
        values = [v[0] for v in struct.iter_unpack("<f", pcm[:len(pcm) // 4 * 4])]
        peak = max((abs(v) for v in values), default=0.0)
        nonzero = sum(1 for v in values if abs(v) > 1e-7)
        scale = 1.0
    elif fmt["tag"] == 1 and fmt["bits"] == 16:
        values = [v[0] for v in struct.iter_unpack("<h", pcm[:len(pcm) // 2 * 2])]
        peak = max((abs(v) for v in values), default=0)
        nonzero = sum(1 for v in values if v != 0)
        scale = 32768.0
    elif fmt["tag"] == 1 and fmt["bits"] == 8:
        values = [b - 128 for b in pcm]
        peak = max((abs(v) for v in values), default=0)
        nonzero = sum(1 for v in values if v != 0)
        scale = 128.0
    elif fmt["tag"] == 1 and fmt["bits"] == 24:
        values = []
        for i in range(0, len(pcm) - 2, 3):
            v = int.from_bytes(pcm[i:i + 3], "little", signed=True)
            values.append(v)
        peak = max((abs(v) for v in values), default=0)
        nonzero = sum(1 for v in values if v != 0)
        scale = float(1 << 23)
    elif fmt["tag"] == 1 and fmt["bits"] == 32:
        values = [v[0] for v in struct.iter_unpack("<i", pcm[:len(pcm) // 4 * 4])]
        peak = max((abs(v) for v in values), default=0)
        nonzero = sum(1 for v in values if v != 0)
        scale = float(1 << 31)
    else:
        raise dq.CheckFailed(f"{path.name}: unsupported WAV fmt {fmt}")
    frames = len(values) // max(1, fmt["channels"])
    duration = frames / float(fmt["rate"]) if fmt["rate"] else 0.0
    return {
        "chunks": chunks,
        "format": fmt,
        "pcm_bytes": len(pcm),
        "samples": len(values),
        "nonzero_samples": nonzero,
        "nonzero_fraction": round(nonzero / max(1, len(values)), 6),
        "peak": round(peak / scale, 6),
        "duration_s": round(duration, 6),
    }


def profile_audio(hda_present: bool):
    def run(log: CheckLog, ctx: ProfileContext, profile_dir: Path) -> None:
        wav = ctx.runtime_root / ("audio-hda.wav" if hda_present else "audio-absent.wav")
        extra: list[str] = []
        if hda_present:
            extra = [
                "-audiodev",
                f"wav,id=rustos_wav,path={wav}",
                "-device",
                "ich9-intel-hda",
                "-device",
                "hda-output,audiodev=rustos_wav",
            ]
        cfg = BootConfig(
            machine="q35",
            ram_mb=512,
            vgamem_mb=4,
            tablet=True,
            extra_args=extra,
        )
        with ctx.boot("main", cfg) as boot:
            wait_desktop(
                log,
                boot,
                expect_tablet=True,
                home_persistent=False,
                home_items=0,
            )
            assert boot.serial is not None

            if hda_present:
                def hda_ready() -> str:
                    serial = boot.serial
                    assert serial is not None
                    probe = serial.wait_for(
                        "[audio] probing Intel HDA (output-only; capture never armed)",
                        boot.args.event_timeout,
                    )
                    ready = serial.wait_regex(
                        r"\[audio\] READY: Intel HDA codec=\d+ vendor=0x[0-9a-f]+ "
                        r"nodes=\d+ streams in/out=\d+/\d+ GCAP=0x[0-9a-f]+",
                        boot.args.event_timeout,
                    )
                    safety = serial.wait_regex(
                        r"\[audio\] volume=\d+% muted=(?:true|false) startup_notice=true "
                        r"capture=disabled \(\d+ read-only ADC attachment\(s\)\)",
                        boot.args.event_timeout,
                    )
                    no_input = serial.wait_for(
                        "[audio] capture: no input stream armed, no input pin enabled",
                        boot.args.event_timeout,
                    )
                    require(
                        "[audio] NO-CARD" not in serial.text(),
                        "HDA present but NO-CARD logged",
                    )
                    return f"{probe}; {ready}; {safety}; {no_input}"

                log.check("hda_codec_ready_and_capture_disabled", hda_ready)

                def play_notice() -> str:
                    serial = boot.serial
                    assert serial is not None
                    start = serial.wait_regex(
                        r"\[audio\] notification start: \d+ stereo samples "
                        r"\(48 kHz S16, inline notification chime\)",
                        boot.args.event_timeout,
                    )
                    done = serial.wait_for(
                        "[audio] playback complete", boot.args.event_timeout
                    )
                    return f"{start}; {done}"

                log.check("startup_notification_playback_complete", play_notice)
            else:
                def no_hda_honest() -> str:
                    serial = boot.serial
                    assert serial is not None
                    none = serial.wait_for(
                        "[audio] NO-CARD: no Intel HDA controller (class 04:03); audio unavailable",
                        boot.args.event_timeout,
                    )
                    time.sleep(0.12)
                    text = serial.text()
                    require("[audio] READY" not in text, "audio READY without HDA")
                    require(
                        "[audio] notification start" not in text,
                        "notification started without HDA",
                    )
                    require(
                        "[audio] playback complete" not in text,
                        "playback completed without HDA",
                    )
                    return f"{none}; no READY/start/complete"

                log.check("no_hda_is_honest_and_nonfatal", no_hda_honest)

            log.check("ctrl_q_clean_shutdown", lambda: graceful_quit(boot))
            if hda_present:
                def wav_check() -> str:
                    require(wav.is_file(), f"QEMU wav backend did not create {wav}")
                    stats = parse_wav(wav)
                    require(
                        stats["pcm_bytes"] > 0 and stats["nonzero_samples"] > 0,
                        f"WAV is empty/silent: {stats}",
                    )
                    require(
                        stats["nonzero_fraction"] > 0.01 and stats["peak"] > 0.001,
                        f"WAV has no meaningful signal: {stats}",
                    )
                    require(
                        stats["duration_s"] >= 0.03,
                        f"WAV too short: {stats}",
                    )
                    return (
                        f"{stats['format']}, pcm={stats['pcm_bytes']} B, "
                        f"duration={stats['duration_s']} s, "
                        f"nonzero={stats['nonzero_fraction']}, peak={stats['peak']}"
                    )

                log.check("wav_output_contains_nonzero_pcm", wav_check)
            else:
                log.check(
                    "no_hda_creates_no_wav",
                    lambda: (
                        "no WAV output configured or created"
                        if not wav.exists()
                        else (_ for _ in ()).throw(
                            dq.CheckFailed(f"unexpected WAV file {wav}")
                        )
                    ),
                )
        check_clean_cleanup(log, boot, "qemu_cleanup_without_force")

    return run


def profile_start_menu_pointer(ram_mb: int, vgamem_mb: int, expected_gop: tuple[int, int]):
    def run(log: CheckLog, ctx: ProfileContext, profile_dir: Path) -> None:
        cfg = BootConfig(machine="q35", ram_mb=ram_mb, vgamem_mb=vgamem_mb, tablet=True)
        with ctx.boot("main", cfg) as boot:
            gop, desktop = wait_desktop(
                log,
                boot,
                expect_tablet=True,
                home_persistent=False,
                home_items=0,
            )
            require(
                gop == expected_gop,
                f"GOP {gop[0]}x{gop[1]} != expected {expected_gop[0]}x{expected_gop[1]}",
            )
            run_start_menu_checks(log, boot, gop, desktop)
            log.check("ctrl_q_clean_shutdown", lambda: graceful_quit(boot))
        check_clean_cleanup(log, boot, "qemu_cleanup_without_force")

    return run


def profile_start_menu_ps2():
    def run(log: CheckLog, ctx: ProfileContext, profile_dir: Path) -> None:
        # q35 with i8042 enabled and no virtio-tablet-pci: guest uses the real
        # PS/2 mouse and PS/2 keyboard path only.
        cfg = BootConfig(machine="q35", ram_mb=512, vgamem_mb=4, tablet=False)
        with ctx.boot("ps2-relative", cfg) as boot:
            gop, desktop = wait_desktop(
                log,
                boot,
                expect_tablet=False,
                home_persistent=False,
                home_items=0,
            )
            require(gop == (1280, 800), f"GOP {gop} != (1280, 800) in PS/2 profile")
            run_ps2_start_checks(log, boot, gop, desktop)
            log.check("ctrl_q_clean_shutdown", lambda: graceful_quit(boot))
        check_clean_cleanup(log, boot, "qemu_cleanup_without_force")

    return run


def _sdl_wayland_socket_name(runtime_root: Path) -> str:
    safe = re.sub(r"[^A-Za-z0-9-]", "-", runtime_root.name)[-36:]
    return "rq-" + safe


def _kill_own_wayland_leftovers(runtime: Path, socket_name: str) -> list[int]:
    """Safety net for a timed-out helper: terminate only processes whose
    command line names our unique runtime directory or private socket."""
    marker = str(runtime)
    socket_marker = f"--socket {socket_name}"
    victims: list[int] = []
    me = os.getpid()
    parent = os.getppid()
    try:
        entries = list(Path("/proc").iterdir())
    except OSError:
        return victims
    for entry in entries:
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        if pid in (me, parent):
            continue
        try:
            raw = (entry / "cmdline").read_bytes()
        except OSError:
            continue
        cmdline = raw.replace(b"\0", b" ").decode("utf-8", "replace")
        if marker in cmdline or socket_marker in cmdline:
            try:
                os.kill(pid, signal.SIGTERM)
                victims.append(pid)
            except OSError:
                pass
    if victims:
        time.sleep(0.35)
        for pid in victims:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
    return victims


def profile_sdl_wayland():
    def run(log: CheckLog, ctx: ProfileContext, profile_dir: Path) -> None:
        helper = HERE / "sdl_wayland.py"
        system_python = Path("/usr/bin/python3")
        dbus_session = shutil.which("dbus-run-session")
        if not helper.is_file():
            log.blocked("sdl_wayland_host_prereq", f"helper missing: {helper}")
        if not system_python.is_file():
            log.blocked("sdl_wayland_host_prereq", f"system python missing: {system_python}")
        if not dbus_session:
            log.blocked("sdl_wayland_host_prereq", "dbus-run-session is not installed")
        runtime = ctx.runtime_root / "b01-sdl-wayland"
        out = profile_dir / "boot-01-sdl-wayland"
        runtime.mkdir(parents=True, exist_ok=True)
        out.mkdir(parents=True, exist_ok=True)
        socket_name = _sdl_wayland_socket_name(ctx.runtime_root)
        result_path = out / "result.json"
        cmd = [
            dbus_session,
            "--",
            str(system_python),
            "-B",
            str(helper),
            "--image-copy",
            str(ctx.image_copy),
            "--runtime",
            str(runtime),
            "--out",
            str(out),
            "--result",
            str(result_path),
            "--ovmf",
            str(ctx.ovmf),
            "--qemu",
            str(ctx.args.qemu),
            "--socket-name",
            socket_name,
            "--boot-timeout",
            str(ctx.args.boot_timeout),
            "--event-timeout",
            str(ctx.args.event_timeout),
            "--exit-timeout",
            str(ctx.args.exit_timeout),
        ]
        (out / "helper.argv.txt").write_text(
            " ".join(shlex.quote(a) for a in cmd) + "\n", encoding="utf-8"
        )
        timeout_s = max(90.0, float(ctx.args.boot_timeout) + 3.0 * float(ctx.args.event_timeout) + 30.0)
        started = time.monotonic()
        rc: Optional[int] = None
        timed_out = False
        with (out / "harness.stdout.log").open("wb") as so, (out / "harness.stderr.log").open("wb") as se:
            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.DEVNULL,
                stdout=so,
                stderr=se,
                start_new_session=True,
            )
            try:
                rc = proc.wait(timeout=timeout_s)
            except subprocess.TimeoutExpired:
                timed_out = True
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                except OSError:
                    pass
                try:
                    proc.wait(timeout=1.0)
                except subprocess.TimeoutExpired:
                    try:
                        os.killpg(proc.pid, signal.SIGKILL)
                    except OSError:
                        pass
                    try:
                        proc.wait(timeout=2.0)
                    except subprocess.TimeoutExpired:
                        pass
        # Portal/desktop helper processes activated on the private bus may
        # outlive the session leader briefly; remove only our own group.
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(proc.pid, sig)
            except OSError:
                pass
            time.sleep(0.05)
        leftovers = _kill_own_wayland_leftovers(runtime, socket_name)
        wall = round(time.monotonic() - started, 3)
        if timed_out or not result_path.is_file():
            stderr_tail = ""
            try:
                stderr_tail = (out / "harness.stderr.log").read_text(encoding="utf-8", errors="replace")[-1200:]
            except OSError:
                pass
            reason = (
                f"SDL/Wayland helper timed out after {timeout_s:.0f}s"
                if timed_out
                else f"SDL/Wayland helper exited rc={rc} without result.json"
            )
            raise ProfileFailed(
                f"sdl_wayland_helper: {reason}; wall={wall}s; leftover_pids={leftovers}; stderr tail={stderr_tail!r}"
            )
        try:
            result = json.loads(result_path.read_text(encoding="utf-8"))
        except Exception as exc:
            raise ProfileFailed(f"sdl_wayland_helper: unreadable result.json: {exc}") from exc
        for check in result.get("checks") or []:
            status = str(check.get("status", "FAIL"))
            if status not in ("PASS", "FAIL", "BLOCKED"):
                status = "FAIL"
            log.checks.append(
                {
                    "name": str(check.get("name", "unnamed_sdl_check")),
                    "status": status,
                    "detail": str(check.get("detail", "")),
                    "elapsed_s": float(check.get("elapsed_s", 0.0)),
                }
            )
        if isinstance(result.get("boot"), dict):
            boot_meta = dict(result["boot"])
            # Normalize the artifact directory references in one place.
            ctx.external_metas.append(boot_meta)
        helper_status = result.get("status")
        if helper_status == "blocked":
            log.blocked(
                "sdl_wayland_host_prereq",
                str(result.get("error") or "isolated SDL/Wayland host prerequisites unavailable"),
            )
        if helper_status != "passed" or rc != 0:
            failed = [c for c in log.checks if c["status"] == "FAIL"]
            detail = result.get("error") or (failed[-1]["detail"] if failed else f"helper rc={rc}")
            raise ProfileFailed(f"sdl_wayland_helper: {detail}")
        require(
            bool(log.checks) and all(c["status"] == "PASS" for c in log.checks),
            "SDL/Wayland helper returned passed without all checks PASS",
        )

    return run


def stub_profile(reason: str):
    def run(log: CheckLog, ctx: ProfileContext, profile_dir: Path) -> None:
        log.blocked("integration_dependency", reason)

    return run


@dataclasses.dataclass(frozen=True)
class Profile:
    name: str
    description: str
    fn: Callable[[CheckLog, ProfileContext, Path], None]


PROFILES: list[Profile] = [
    Profile(
        "baseline-pointer-512m-1280x800",
        "Tide desktop, hardware virtio tablet abs at all corners/edges, shortcut (54,41), right-click; 512M 1280x800",
        profile_baseline_pointer(512, 4, (1280, 800)),
    ),
    Profile(
        "baseline-pointer-256m-800x600",
        "Hardware tablet physical coordinates and GUI actions at a second GOP/RAM configuration",
        profile_baseline_pointer(256, 2, (800, 600)),
    ),
    Profile(
        "home-reboot",
        "Temporary RUSTHOME disk: create folder by abs mouse, clean shutdown, reboot/restore item and unchanged home image",
        profile_home_reboot,
    ),
    Profile(
        "no-inputs-graceful",
        "q35 i8042=off without tablet: honest no-input boot, COM1 fallback mem/shutdown, exit 0",
        profile_no_inputs,
    ),
    Profile(
        "network-device-e1000",
        "QEMU user-net + e1000: kernel e1000 probe reaches READY link=up with MAC and frame limit",
        profile_network_device(True),
    ),
    Profile(
        "network-device-absent",
        "No NIC configured: e1000 probe reports NIC none and GUI still boots/shuts down cleanly",
        profile_network_device(False),
    ),
    Profile(
        "audio-hda-wav",
        "Intel HDA + QEMU wav backend: READY, startup chime completes, WAV contains nonzero PCM, capture disabled",
        profile_audio(True),
    ),
    Profile(
        "audio-no-hda",
        "No HDA device: honest NO-CARD/unavailable, notification skipped, no READY/WAV, clean boot",
        profile_audio(False),
    ),
    Profile(
        "network-dns",
        "Real e1000 user-net: DHCP, DNS, TCP/HTTP through the wave NIC/net-stack (pending integration)",
        stub_profile("network stack/NIC diagnostics are not integrated in this image yet"),
    ),
    Profile(
        "network-offline",
        "NIC absent or link-down: honest network error, no hang/panic (pending integration)",
        stub_profile("network error/absence markers are not integrated in this image yet"),
    ),
    Profile(
        "browser-download-reboot",
        "Browser fetches a page/download over real stack, saves file, survives reboot (pending integration)",
        stub_profile("browser/web-client/exchange integration is not present yet"),
    ),
    Profile(
        "exchange-import-reboot",
        "Import host TXT and safe known PE via exchange share, verify bytes/open, survive reboot (pending integration)",
        stub_profile("exchange share/import integration is not present yet"),
    ),
    Profile(
        "settings-audio",
        "Device/system settings and HDA/WAV sound playback, persistence/absence profiles (pending integration)",
        stub_profile("shell-ui settings and audio integration are not present yet"),
    ),
    Profile(
        "start-menu-pointer-512m-1280x800",
        "R00a: virtio-tablet abs hover/click on Start from above/left/right at panel bottom edge, all corners/edges, full Start-menu path to lowest row and back, drag cancel, outside click, no click-through; 512M 1280x800",
        profile_start_menu_pointer(512, 4, (1280, 800)),
    ),
    Profile(
        "start-menu-pointer-256m-800x600",
        "R00a at second GOP/RAM: bottom-edge Start hover/click, menu lowest row path, drag cancel and outside click with hardware tablet",
        profile_start_menu_pointer(256, 2, (800, 600)),
    ),
    Profile(
        "start-menu-ps2-relative",
        "R00a PS/2-only input (no virtio tablet): relative overshoot clamps to screen corners, exact return to Start bottom edge, menu walk to lowest row and back, click cancel, Terminal tile + ps2 keyboard mem",
        profile_start_menu_ps2(),
    ),
    Profile(
        "start-menu-sdl-wayland",
        "R00a real GUI: QEMU SDL/Wayland window in isolated KWin virtual session, libei/EIS host pointer+keyboard, bottom-edge Start hover/click, menu lowest row and back, Terminal + mem, Ctrl+Q",
        profile_sdl_wayland(),
    ),
]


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
            raise dq.QAError(
                f"another mvp-qa run holds {self.path} ({holder or 'unknown holder'})"
            ) from exc
        self.file.seek(0)
        self.file.truncate()
        self.file.write(f"pid={os.getpid()} started={dq.utc_now()}\n")
        self.file.flush()
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        if self.file is not None:
            try:
                fcntl.flock(self.file.fileno(), fcntl.LOCK_UN)
            finally:
                self.file.close()
            self.file = None


def resolve_ovmf(cli: Optional[str]) -> Path:
    for candidate in ([cli] if cli else OVMF_CANDIDATES):
        if candidate and Path(candidate).is_file():
            return Path(candidate).resolve()
    raise dq.QAError("OVMF firmware not found; pass --ovmf or set OVMF")


def selected_profiles(args: argparse.Namespace) -> list[Profile]:
    by_name = {profile.name: profile for profile in PROFILES}
    if not args.profile:
        return list(PROFILES)
    names: list[str] = []
    for value in args.profile:
        names.extend(part.strip() for part in value.split(",") if part.strip())
    if "all" in names:
        return list(PROFILES)
    unknown = [name for name in names if name not in by_name]
    if unknown:
        raise dq.QAError(
            "unknown profile(s): "
            + ", ".join(unknown)
            + "; available: "
            + ", ".join(by_name)
        )
    return [by_name[name] for name in names]


def execute_profile(
    profile: Profile,
    *,
    run_dir: Path,
    runtime_root: Path,
    image_copy: Path,
    ovmf: Path,
    qemu_version: str,
    args: argparse.Namespace,
) -> dict[str, Any]:
    profile_dir = run_dir / "profiles" / profile.name
    profile_dir.mkdir(parents=True, exist_ok=True)
    log = CheckLog()
    ctx = ProfileContext(
        args=args,
        profile=profile.name,
        profile_dir=profile_dir,
        runtime_root=runtime_root,
        image_copy=image_copy,
        ovmf=ovmf,
        qemu_version=qemu_version,
    )
    status = "failed"
    error: Optional[str] = None
    error_tb: Optional[str] = None
    wall_started = time.monotonic()
    started_utc = dq.utc_now()
    print(f"[mvp] profile {profile.name}: {profile.description}", flush=True)
    try:
        profile.fn(log, ctx, profile_dir)
        statuses = [check["status"] for check in log.checks]
        if "FAIL" in statuses:
            status = "failed"
        elif "BLOCKED" in statuses:
            status = "blocked"
        else:
            status = "passed"
    except BlockedRun as exc:
        status = "blocked"
        error = str(exc)
        print(f"[mvp] {profile.name}: BLOCKED: {error}", flush=True)
    except ProfileFailed as exc:
        status = "failed"
        error = str(exc)
        error_tb = traceback.format_exc()
        print(f"[mvp] {profile.name}: FAIL: {error}", file=sys.stderr, flush=True)
    except Exception as exc:
        status = "failed"
        error = f"{type(exc).__name__}: {exc}"
        error_tb = traceback.format_exc()
        print(f"[mvp] {profile.name}: FAIL: {error}", file=sys.stderr, flush=True)
    finally:
        # Context-managed boots are cleaned in their __exit__; this is a
        # safety net for an unexpected exception before/inside a custom boot.
        for boot in ctx.boots:
            if boot.proc is not None and boot.proc.poll() is None:
                boot.cleanup()
        wall = round(time.monotonic() - wall_started, 3)
        result = {
            "name": profile.name,
            "description": profile.description,
            "status": status,
            "started_utc": started_utc,
            "finished_utc": dq.utc_now(),
            "wall_s": wall,
            "checks": log.checks,
            "boots": ctx.boot_metas(),
            "error": error,
        }
        if error_tb:
            (profile_dir / "error.txt").write_text(error_tb, encoding="utf-8")
        (profile_dir / "profile.json").write_text(
            json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    passed = sum(1 for c in log.checks if c["status"] == "PASS")
    failed = sum(1 for c in log.checks if c["status"] == "FAIL")
    blocked = sum(1 for c in log.checks if c["status"] == "BLOCKED")
    print(
        f"[mvp] {profile.name}: {status.upper()} "
        f"({passed} PASS, {failed} FAIL, {blocked} BLOCKED, {wall:.2f}s)",
        flush=True,
    )
    return result


def report_markdown(report: dict[str, Any]) -> str:
    lines: list[str] = []
    lines.append("# RustOS wave-MVP independent acceptance")
    lines.append("")
    lines.append(f"**Итог: {report['status'].upper()}** — run `{report['run_id']}`")
    lines.append("")
    img = report["image"]
    lines.append(
        f"- Время: `{report['started_utc']}` → `{report['finished_utc']}`, wall `{report['wall_s']} s`"
    )
    lines.append(
        f"- Образ (read-only источник): `{img['source_path']}`; SHA-256 копии `{img['copy_sha256']}`"
    )
    lines.append(
        f"- QEMU: `{report['environment']['qemu_version']}`; OVMF: `{report['environment']['ovmf']}`; Python: `{report['environment']['python']}`"
    )
    lines.append(
        f"- Cleanup: временный каталог удаляется; probe `-display none`, уникальные QMP/COM1 сокеты, snapshot=on для загрузочного образа"
    )
    lines.append("")
    lines.append("## Profiles")
    lines.append("")
    lines.append("| Profile | Status | PASS | FAIL | BLOCKED | Wall, s |")
    lines.append("|---|---|---:|---:|---:|---:|")
    for prof in report["profiles"]:
        counts = {s: 0 for s in ("PASS", "FAIL", "BLOCKED")}
        for check in prof["checks"]:
            counts[check["status"]] = counts.get(check["status"], 0) + 1
        lines.append(
            f"| `{prof['name']}` | **{prof['status'].upper()}** | "
            f"{counts['PASS']} | {counts['FAIL']} | {counts['BLOCKED']} | {prof['wall_s']} |"
        )
    lines.append("")
    for prof in report["profiles"]:
        lines.append(f"### `{prof['name']}`")
        lines.append("")
        lines.append(prof["description"])
        lines.append("")
        if prof.get("error"):
            lines.append(f"**Error/Blocker:** `{prof['error']}`")
            lines.append("")
        lines.append("| Check | Status | Detail |")
        lines.append("|---|---|---|")
        for check in prof["checks"]:
            detail = check["detail"].replace("|", "\\|").replace("\n", " ")
            lines.append(
                f"| `{check['name']}` | **{check['status']}** | {detail} |"
            )
        lines.append("")
        for boot in prof["boots"]:
            lines.append(
                f"- Boot `{boot['label']}`: GOP `{boot['gop']}`, timings `{boot['started_from_qemu_s']}`, cleanup `{boot['cleanup']}`, artifacts `{boot['artifacts']['dir']}`"
            )
        lines.append("")
    if report.get("defects"):
        lines.append("## Defects / blockers")
        lines.append("")
        for defect in report["defects"]:
            lines.append(f"- {defect}")
        lines.append("")
    return "\n".join(lines) + "\n"


def parse_args(argv: Optional[list[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="RustOS wave-MVP independent QEMU/OVMF acceptance harness"
    )
    parser.add_argument("--image", default=str(DEFAULT_IMAGE))
    parser.add_argument("--artifacts", default=str(DEFAULT_ARTIFACTS))
    parser.add_argument("--ovmf", default=None)
    parser.add_argument("--qemu", default=DEFAULT_QEMU)
    parser.add_argument("--run-id", default=None)
    parser.add_argument(
        "--profile",
        action="append",
        default=[],
        help="profile name(s), repeatable or comma-separated; default: all",
    )
    parser.add_argument("--list-profiles", action="store_true")
    parser.add_argument("--boot-timeout", type=float, default=120.0)
    parser.add_argument("--event-timeout", type=float, default=20.0)
    parser.add_argument("--exit-timeout", type=float, default=25.0)
    parser.add_argument("--keep-temp", action="store_true")
    return parser.parse_args(argv)


def main(argv: Optional[list[str]] = None) -> int:
    args = parse_args(argv)
    if args.list_profiles:
        for profile in PROFILES:
            print(f"{profile.name}: {profile.description}")
        return 0
    try:
        profiles = selected_profiles(args)
        image_source = Path(args.image).resolve()
        artifacts_base = Path(args.artifacts).resolve()
        artifacts_base.mkdir(parents=True, exist_ok=True)
        ovmf = resolve_ovmf(args.ovmf)
        if not image_source.is_file():
            raise dq.QAError(f"image not found: {image_source}")
        qproc = subprocess.run(
            [args.qemu, "--version"],
            capture_output=True,
            text=True,
            timeout=8.0,
            check=False,
        )
        if qproc.returncode != 0:
            raise dq.QAError(f"QEMU --version failed rc={qproc.returncode}")
        qemu_version = qproc.stdout.splitlines()[0].strip()
    except Exception as exc:
        print(f"mvp-qa: error: {exc}", file=sys.stderr)
        return 2

    lock = SuiteLock(artifacts_base / ".qemu.lock")
    try:
        lock.__enter__()
    except Exception as exc:
        print(f"mvp-qa: error: {exc}", file=sys.stderr)
        return 2

    suite_started = time.monotonic()
    started_utc = dq.utc_now()
    run_id = args.run_id or (
        time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()) + f"-{os.getpid()}"
    )
    run_dir = artifacts_base / run_id
    runtime_root: Optional[Path] = None
    report: dict[str, Any] = {}
    exit_code = 1
    try:
        if run_dir.exists():
            raise dq.QAError(f"artifact run dir already exists: {run_dir}")
        run_dir.mkdir(parents=True)
        runtime_root = Path(
            tempfile.mkdtemp(prefix=f"mvpqa-{os.getpid()}-", dir="/tmp")
        )
        image_copy = runtime_root / "boot.img"
        image_info = dq.snapshot_image(image_source, image_copy)
        print(
            f"[mvp] run={run_id} image_sha256={image_info['copy_sha256']} "
            f"qemu={qemu_version} ovmf={ovmf}",
            flush=True,
        )
        results: list[dict[str, Any]] = []
        for profile in profiles:
            results.append(
                execute_profile(
                    profile,
                    run_dir=run_dir,
                    runtime_root=runtime_root,
                    image_copy=image_copy,
                    ovmf=ovmf,
                    qemu_version=qemu_version,
                    args=args,
                )
            )
        image_info["copy_sha_unchanged"] = (
            dq.sha256_file(image_copy) == image_info["copy_sha256"]
        )
        statuses = [r["status"] for r in results]
        if "failed" in statuses or not image_info["copy_sha_unchanged"]:
            overall = "failed"
        elif "blocked" in statuses:
            overall = "blocked"
        else:
            overall = "passed"
        defects: list[str] = []
        for result in results:
            if result["status"] == "failed":
                defects.append(
                    f"{result['name']}: {result.get('error') or 'failed checks'}"
                )
            elif result["status"] == "blocked":
                defects.append(
                    f"{result['name']}: BLOCKED — {result.get('error') or 'prerequisite unavailable'}"
                )
        report = {
            "run_id": run_id,
            "status": overall,
            "started_utc": started_utc,
            "finished_utc": dq.utc_now(),
            "wall_s": round(time.monotonic() - suite_started, 3),
            "image": image_info,
            "environment": {
                "qemu_binary": args.qemu,
                "qemu_version": qemu_version,
                "ovmf": str(ovmf),
                "python": sys.version.split()[0],
                "profiles": [p.name for p in profiles],
                "timeouts_s": {
                    "boot": args.boot_timeout,
                    "event": args.event_timeout,
                    "exit": args.exit_timeout,
                },
            },
            "profiles": results,
            "defects": defects,
            "artifacts": {
                "run_dir": str(run_dir),
                "report_md": str(run_dir / "report.md"),
                "report_json": str(run_dir / "report.json"),
            },
            "reproduce": f"python3 mvp-qa/run_mvp_qa.py --image {image_source} --profile ...",
        }
        (run_dir / "report.json").write_text(
            json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
        )
        (run_dir / "report.md").write_text(report_markdown(report), encoding="utf-8")
        latest = artifacts_base / "latest"
        temp = artifacts_base / f".latest-{os.getpid()}"
        if temp.is_symlink() or temp.exists():
            temp.unlink()
        os.symlink(run_dir.name, temp)
        os.replace(temp, latest)
        exit_code = 0 if overall == "passed" else 1
        print(
            f"[mvp] {run_id}: {overall.upper()} "
            f"({sum(r['status'] == 'passed' for r in results)}/{len(results)} profiles passed, "
            f"{report['wall_s']}s)",
            flush=True,
        )
        print(f"[mvp] report: {run_dir / 'report.md'}", flush=True)
    except Exception as exc:
        print(f"mvp-qa: fatal: {type(exc).__name__}: {exc}", file=sys.stderr)
        traceback.print_exc()
        exit_code = 2
        try:
            if run_dir.exists() and not (run_dir / "report.md").exists():
                report = {
                    "run_id": run_id,
                    "status": "failed",
                    "started_utc": started_utc,
                    "finished_utc": dq.utc_now(),
                    "wall_s": round(time.monotonic() - suite_started, 3),
                    "image": {},
                    "environment": {"qemu_version": "unknown", "ovmf": str(ovmf), "python": sys.version.split()[0]},
                    "profiles": [],
                    "defects": [f"fatal: {type(exc).__name__}: {exc}"],
                }
                (run_dir / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
                (run_dir / "report.json").write_text(
                    json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
                )
                (run_dir / "report.md").write_text(
                    report_markdown(
                        {
                            **report,
                            "image": {"source_path": str(args.image), "copy_sha256": "n/a"},
                            "profiles": [],
                        }
                    ),
                    encoding="utf-8",
                )
        except Exception:
            pass
    finally:
        if runtime_root is not None and runtime_root.exists() and not args.keep_temp:
            shutil.rmtree(runtime_root, ignore_errors=True)
        elif runtime_root is not None and args.keep_temp:
            print(f"[mvp] kept temp dir: {runtime_root}", flush=True)
        lock.__exit__(None, None, None)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
