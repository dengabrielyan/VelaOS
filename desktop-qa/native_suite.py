#!/usr/bin/env python3
"""Independent GUI QEMU/QMP test for native.exe, demo.exe and error paths.

This suite is intentionally separate from run_desktop_qa.py.  It imports only
read-only helper primitives from that module (with bytecode writing disabled),
and writes exclusively into desktop-qa/native-artifacts/ plus its own unique
temporary directory under /tmp.

QEMU is always started with:
  * q35 + OVMF, -display none, -no-reboot;
  * a private, read-only snapshot copy of kernel-v3-gui.img, opened snapshot=on;
  * its own unique QMP and COM1 unix sockets;
  * -device virtio-tablet-pci as the pointer hardware;
  * QMP input-send-event abs/btn only (no relative mouse events).
"""

import sys

# Importing run_desktop_qa.py must not create or update files outside this
# task's allowed native-artifacts/ zone (in particular no __pycache__ writes).
sys.dont_write_bytecode = True

import argparse
import fcntl
import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
import time
import traceback
from pathlib import Path
from typing import Any, Callable, Optional


HERE = Path(__file__).resolve().parent
REPO = HERE.parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import run_desktop_qa as dq  # noqa: E402  (read-only helper import)


DEFAULT_IMAGE = REPO / "kernel-v3" / "build" / "kernel-v3-gui.img"
DEFAULT_ARTIFACTS = HERE / "native-artifacts"
DEFAULT_QEMU = os.environ.get("QEMU", "qemu-system-x86_64")
OVMF_CANDIDATES = [
    os.environ.get("OVMF", ""),
    "/usr/share/ovmf/OVMF.fd",
    "/usr/share/OVMF/OVMF.fd",
]

TERMINAL_SHORTCUT = (54, 41)
TERMINAL_SHORTCUT_CELL = (12, 12, 84, 80)
UNKNOWN_COMMAND = "run missing.exe"
UNKNOWN_ERROR = "run missing.exe: file not found"
UNSUPPORTED_COMMAND = "run EFI/RustOS/HELLO.TXT"
UNSUPPORTED_ERROR = (
    "PE-KERNEL: HELLO.TXT failed: PE error: input is too short for a DOS header"
)

NATIVE_EXIT_RE = re.compile(
    r"PE-KERNEL: native\.exe exited with code 42 \(CPL3\)"
)
DEMO_EXIT_RE = re.compile(
    r"PE-KERNEL: demo\.exe exited with code 0 \(CPL3\)"
)
PRIVATE_CR3_RE = re.compile(
    r"\[pe\] private CR3=(0x[0-9a-f]+) kernel=(0x[0-9a-f]+) guard=unmapped"
)
GOP_RE = re.compile(r"\[gop\] (\d+)x(\d+) pitch=(\d+) layout=(\w+)")
ABS_AXIS_MAX = 32767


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
                f"another native-suite QEMU run holds {self.path} "
                f"(holder: {holder or 'unknown'})"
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


def raw_axis_for_pixel(pixel: int, extent_pixels: int) -> int:
    """Smallest 0..32767 raw abs value that the guest maps back to pixel."""
    if extent_pixels <= 1:
        return 0
    if not 0 <= pixel < extent_pixels:
        raise dq.CheckFailed(
            f"pixel {pixel} outside axis extent 0..{extent_pixels - 1}"
        )
    span = extent_pixels - 1
    raw = (pixel * ABS_AXIS_MAX + span - 1) // span
    raw = max(0, min(ABS_AXIS_MAX, raw))
    while raw > 0 and ((raw - 1) * span) // ABS_AXIS_MAX >= pixel:
        raw -= 1
    while raw < ABS_AXIS_MAX and (raw * span) // ABS_AXIS_MAX < pixel:
        raw += 1
    decoded = (raw * span) // ABS_AXIS_MAX
    if decoded != pixel:
        raise dq.CheckFailed(
            f"cannot encode pixel {pixel}/{extent_pixels - 1}: raw {raw} -> {decoded}"
        )
    return raw


class NativeQMP(dq.QMPClient):
    """QMP client with hardware virtio-tablet absolute input helpers."""

    def tablet_move(
        self,
        pixel_x: int,
        pixel_y: int,
        width: int,
        height: int,
        settle_s: float = 0.22,
    ) -> tuple[int, int]:
        raw_x = raw_axis_for_pixel(pixel_x, width)
        raw_y = raw_axis_for_pixel(pixel_y, height)
        self.execute(
            "input-send-event",
            {
                "events": [
                    {"type": "abs", "data": {"axis": "x", "value": raw_x}},
                    {"type": "abs", "data": {"axis": "y", "value": raw_y}},
                ]
            },
        )
        time.sleep(settle_s)
        return raw_x, raw_y

    def tablet_click(
        self, pixel_x: int, pixel_y: int, width: int, height: int
    ) -> tuple[int, int]:
        raw = self.tablet_move(pixel_x, pixel_y, width, height, settle_s=0.22)
        self.execute(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"button": "left", "down": True}}]},
        )
        time.sleep(0.14)
        self.execute(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"button": "left", "down": False}}]},
        )
        time.sleep(0.18)
        return raw


class NativeVM:
    def __init__(
        self,
        args: argparse.Namespace,
        run_dir: Path,
        runtime_dir: Path,
        image_copy: Path,
        ovmf: Path,
        qemu_version: str,
    ):
        self.args = args
        self.run_dir = run_dir
        self.runtime_dir = runtime_dir
        self.image_copy = image_copy
        self.ovmf = ovmf
        self.qemu_version = qemu_version
        self.shots_dir = run_dir / "shots"
        self.shots_dir.mkdir(parents=True, exist_ok=True)
        self.runtime_dir.mkdir(parents=True, exist_ok=True)
        self.qmp_path = self.runtime_dir / "qmp.sock"
        self.serial_path = self.runtime_dir / "com1.sock"
        self.serial_log = run_dir / "serial.log"
        self.qmp_log = run_dir / "qmp.log"
        self.qemu_log = run_dir / "qemu.log"
        self.qemu_log_file = None
        self.qemu_argv: list[str] = []
        self.proc: Optional[subprocess.Popen[bytes]] = None
        self.serial: Optional[dq.SerialClient] = None
        self.qmp: Optional[NativeQMP] = None
        self.t0 = 0.0

    def build_argv(self) -> list[str]:
        return [
            self.args.qemu,
            "-machine",
            "q35",
            "-m",
            "512M",
            "-bios",
            str(self.ovmf),
            "-vga",
            "none",
            "-device",
            "VGA,vgamem_mb=4",
            "-device",
            "virtio-tablet-pci",
            "-drive",
            f"file={self.image_copy},format=raw,if=ide,index=0,snapshot=on",
            "-net",
            "none",
            "-display",
            "none",
            "-qmp",
            f"unix:{self.qmp_path},server=on,wait=off",
            "-serial",
            f"unix:{self.serial_path},server=on,wait=off",
            "-no-reboot",
        ]

    def start(self) -> None:
        self.qemu_argv = self.build_argv()
        self.qemu_log_file = self.qemu_log.open("wb")
        self.qemu_log_file.write(
            (
                f"qemu: {self.qemu_version}\n"
                f"argv: {' '.join(shlex.quote(a) for a in self.qemu_argv)}\n"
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
        self.serial = dq.SerialClient(
            self.serial_path,
            self.args.event_timeout,
            self.serial_log,
            self.proc,
        )
        self.qmp = NativeQMP(
            self.qmp_path, self.args.event_timeout, self.qmp_log
        )

    def elapsed(self) -> float:
        return round(time.monotonic() - self.t0, 3)

    def screenshot(self, name: str, settle_s: float = 0.15) -> dq.Shot:
        if self.qmp is None:
            raise dq.QAError("QMP is not connected")
        if settle_s > 0:
            time.sleep(settle_s)
        counter = len(list(self.shots_dir.glob("*.png"))) + 1
        ppm_path = self.runtime_dir / f"shot-{counter:02d}.ppm"
        self.qmp.execute(
            "screendump",
            {"filename": str(ppm_path)},
            timeout=self.args.event_timeout,
        )
        if not ppm_path.is_file():
            raise dq.QAError(f"QEMU did not write screendump {ppm_path}")
        width, height, pixels = dq.parse_ppm(ppm_path)
        png = dq.encode_png(width, height, pixels)
        png_path = self.shots_dir / name
        png_path.write_bytes(png)
        ppm_path.unlink(missing_ok=True)
        if dq.png_dimensions(png_path) != (width, height):
            raise dq.QAError(f"PNG header mismatch after encoding {name}")
        return dq.Shot(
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


class CheckLog:
    def __init__(self):
        self.checks: list[dict[str, Any]] = []

    def check(self, name: str, fn: Callable[[], Any]) -> Any:
        started = time.monotonic()
        try:
            result = fn()
            if result is False:
                raise dq.CheckFailed("check returned False")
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
            detail = str(exc) if isinstance(exc, dq.CheckFailed) else f"{type(exc).__name__}: {exc}"
            self.checks.append(
                {
                    "name": name,
                    "status": "fail",
                    "detail": detail,
                    "elapsed_s": round(time.monotonic() - started, 3),
                }
            )
            raise dq.CheckFailed(f"{name}: {detail}") from exc


class NativeSuiteRun:
    def __init__(
        self,
        vm: NativeVM,
        run_dir: Path,
        repeat_count: int,
        args: argparse.Namespace,
    ):
        self.vm = vm
        self.run_dir = run_dir
        self.repeat_count = repeat_count
        self.args = args
        self.checks = CheckLog()
        self.gop: Optional[tuple[int, int]] = None
        self.shots_meta: list[dict[str, Any]] = []
        self.shot_by_name: dict[str, dq.Shot] = {}
        self.timings: dict[str, float] = {}
        self.durations: dict[str, float] = {}
        self.initial_results: dict[str, Any] = {}
        self.repeats: list[dict[str, Any]] = []
        self.all_mem_samples: list[dict[str, Any]] = []
        self.tablet_target: dict[str, Any] = {
            "pixel": list(TERMINAL_SHORTCUT),
            "cell": list(TERMINAL_SHORTCUT_CELL),
        }
        self.error: Optional[str] = None
        self.error_traceback: Optional[str] = None
        self.status = "failed"
        self.cleanup_info: dict[str, Any] = {}
        self.wall_start = time.time()
        self.started_utc = dq.utc_now()
        self.start_mono = time.monotonic()

    def milestone(self, name: str) -> None:
        self.timings[name] = self.vm.elapsed()

    def term_client(self) -> tuple[int, int, int, int]:
        if self.gop is None:
            raise dq.CheckFailed("GOP dimensions are not known yet")
        return dq.terminal_client_rect(*self.gop)

    def take_shot(self, label: str, settle_s: float = 0.12) -> dq.Shot:
        name = f"{len(self.shots_meta) + 1:02d}-{label}.png"
        shot = self.vm.screenshot(name, settle_s=settle_s)
        self.shots_meta.append(shot.summary())
        self.shot_by_name[name] = shot
        return shot

    def checked_shot(
        self,
        check_name: str,
        label: str,
        settle_s: float = 0.12,
        extra: Optional[Callable[[dq.Shot], str]] = None,
    ) -> dq.Shot:
        box: dict[str, dq.Shot] = {}

        def impl() -> str:
            assert self.gop is not None
            shot = self.take_shot(label, settle_s=settle_s)
            detail = dq.verify_shot(shot, expected=self.gop)
            if extra is not None:
                detail += "; " + extra(shot)
            box["shot"] = shot
            return detail

        self.checks.check(check_name, impl)
        return box["shot"]

    def terminal_visible_detail(self, shot: dq.Shot) -> str:
        region = self.term_client()
        area = region[2] * region[3]
        count = shot.color_count(dq.TERM_BG, region)
        minimum = max(1000, area // 2)
        dq.require(
            count >= minimum,
            f"{shot.name}: only {count}/{area} terminal-background pixels in {region}",
        )
        return f"{count}/{area} terminal-background pixels in {region}"

    def issue_command(self, command: str) -> int:
        assert self.vm.serial is not None and self.vm.qmp is not None
        mark = self.vm.serial.mark()
        self.vm.qmp.type_text(command)
        self.vm.qmp.key_tap("ret", hold_ms=22, post_ms=35)
        self.vm.serial.wait_for(
            f"[term] cmd={command}", self.args.event_timeout, start=mark
        )
        return mark

    def private_cr3_line(self, segment: str, label: str) -> str:
        matches = PRIVATE_CR3_RE.findall(segment)
        dq.require(
            len(matches) == 1,
            f"{label}: expected one '[pe] private CR3=... kernel=... "
            f"guard=unmapped' line, got {len(matches)}; "
            f"segment tail={segment[-700:]!r}",
        )
        private_raw, kernel_raw = matches[0]
        private = int(private_raw, 16)
        kernel = int(kernel_raw, 16)
        dq.require(
            private % 4096 == 0 and kernel % 4096 == 0,
            f"{label}: CR3 values are not page aligned: "
            f"private={private_raw}, kernel={kernel_raw}",
        )
        dq.require(
            private != kernel,
            f"{label}: PE private CR3 equals kernel CR3: {private_raw}",
        )
        return (
            f"[pe] private CR3={private_raw} kernel={kernel_raw} guard=unmapped"
        )

    def validate_native_segment(self, segment: str, label: str) -> str:
        fat = segment.count("[pe] image source: FAT32")
        ok = segment.count("Win64 native OK")
        exits = NATIVE_EXIT_RE.findall(segment)
        private_line = self.private_cr3_line(segment, label)
        dq.require(
            fat == 1 and ok == 1 and len(exits) == 1,
            f"{label}: FAT32={fat}, Win64-native-OK={ok}, exit42={len(exits)}; "
            f"segment tail={segment[-700:]!r}",
        )
        exit_match = NATIVE_EXIT_RE.search(segment)
        assert exit_match is not None
        positions = [
            segment.find("[pe] image source: FAT32"),
            segment.find(private_line),
            segment.find("Win64 native OK"),
            exit_match.start(),
        ]
        dq.require(
            positions == sorted(positions) and len(set(positions)) == 4,
            f"{label}: unexpected native log order offsets {positions}",
        )
        forbidden = [
            "Hello from a real PE32+",
            "demo.exe exited",
            "PE-KERNEL: native.exe failed",
            "PE-KERNEL: native.exe stopped",
            "frame imbalance",
            "embedded fallback",
            "file not found",
            "PE error:",
        ]
        found = [needle for needle in forbidden if needle in segment]
        dq.require(not found, f"{label}: unexpected markers {found}")
        return (
            "FAT32=1, private CR3 guard=unmapped=1, 'Win64 native OK'=1, "
            "exact code 42 CPL3 exit line=1, ordered, no failure markers"
        )

    def validate_demo_segment(self, segment: str, label: str) -> str:
        fat = segment.count("[pe] image source: FAT32")
        hello = segment.count(
            "Hello from a real PE32+ .exe running on bare metal"
        )
        exits = DEMO_EXIT_RE.findall(segment)
        private_line = self.private_cr3_line(segment, label)
        dq.require(
            fat == 1 and hello == 1 and len(exits) == 1,
            f"{label}: FAT32={fat}, demo-output={hello}, exit0={len(exits)}; "
            f"segment tail={segment[-700:]!r}",
        )
        exit_match = DEMO_EXIT_RE.search(segment)
        assert exit_match is not None
        positions = [
            segment.find("[pe] image source: FAT32"),
            segment.find(private_line),
            segment.find("Hello from a real PE32+ .exe running on bare metal"),
            exit_match.start(),
        ]
        dq.require(
            positions == sorted(positions) and len(set(positions)) == 4,
            f"{label}: unexpected demo log order offsets {positions}",
        )
        forbidden = [
            "Win64 native OK",
            "native.exe exited",
            "PE-KERNEL: demo.exe failed",
            "PE-KERNEL: demo.exe stopped",
            "frame imbalance",
            "embedded fallback",
            "file not found",
            "PE error:",
        ]
        found = [needle for needle in forbidden if needle in segment]
        dq.require(not found, f"{label}: unexpected markers {found}")
        return (
            "FAT32=1, private CR3 guard=unmapped=1, demo output=1, "
            "exact code 0 CPL3 exit line=1, ordered, no failure markers"
        )

    def validate_unknown_segment(self, segment: str, label: str) -> str:
        errors = segment.count(UNKNOWN_ERROR)
        dq.require(errors == 1, f"{label}: expected one {UNKNOWN_ERROR!r}, got {errors}")
        forbidden = [
            "[pe] image source:",
            "[pe] private CR3=",
            "PE-KERNEL:",
            "Win64 native OK",
            "Hello from a real PE32+",
            "frame imbalance",
            "embedded fallback",
        ]
        found = [needle for needle in forbidden if needle in segment]
        dq.require(not found, f"{label}: unexpected markers {found}")
        return "'run missing.exe: file not found'=1, no PE/image-source markers"

    def validate_unsupported_segment(self, segment: str, label: str) -> str:
        fat = segment.count("[pe] image source: FAT32")
        failures = segment.count(UNSUPPORTED_ERROR)
        dq.require(
            fat == 1 and failures == 1,
            f"{label}: FAT32={fat}, expected PE parse failure={failures}; "
            f"segment tail={segment[-700:]!r}",
        )
        forbidden = [
            "[pe] private CR3=",
            "exited with code",
            "Win64 native OK",
            "Hello from a real PE32+",
            "frame imbalance",
            "embedded fallback",
        ]
        found = [needle for needle in forbidden if needle in segment]
        dq.require(not found, f"{label}: unexpected markers {found}")
        return (
            "FAT32=1, PE rejection='input is too short for a DOS header'=1, "
            "no private CR3 or exit code"
        )

    def execute_mem(
        self,
        check_name: str,
        label: str,
        previous_shot: Optional[dq.Shot],
    ) -> dict[str, Any]:
        assert self.vm.serial is not None
        box: dict[str, Any] = {}

        def impl() -> str:
            mark = self.issue_command("mem")
            self.vm.serial.wait_regex(
                dq.HEAP_RE.pattern, self.args.event_timeout, start=mark
            )
            segment = self.vm.serial.text_since(mark)
            sample = dq.parse_mem_segment(segment)
            self.all_mem_samples.append(
                {"label": label, "sample": sample}
            )
            time.sleep(0.12)
            shot = self.take_shot(label, settle_s=0.10)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + self.terminal_visible_detail(shot)
            if previous_shot is not None:
                diff = dq.count_diff(
                    previous_shot,
                    shot,
                    region=self.term_client(),
                    stop_at=100,
                )
                dq.require(
                    diff >= 100,
                    f"{label}: terminal changed only {diff} pixels from previous screenshot",
                )
                detail += f"; changed >={diff} terminal pixels"
            box.update(
                sample=sample,
                shot=shot,
                mark=mark,
                detail=detail,
            )
            return detail + (
                f"; frames free={sample['frames']['free']} "
                f"allocated={sample['frames']['allocated']}; "
                f"heap free={sample['heap']['free_kib']} KiB "
                f"used={sample['heap']['used_kib']} KiB"
            )

        self.checks.check(check_name, impl)
        return box

    def execute_program(
        self,
        check_name: str,
        label: str,
        command: str,
        kind: str,
        previous_shot: dq.Shot,
    ) -> dict[str, Any]:
        assert self.vm.serial is not None
        box: dict[str, Any] = {}

        def impl() -> str:
            mark = self.issue_command(command)
            serial = self.vm.serial
            assert serial is not None
            if kind == "native":
                serial.wait_for(
                    "[pe] image source: FAT32",
                    self.args.event_timeout,
                    start=mark,
                )
                serial.wait_for(
                    "Win64 native OK", self.args.event_timeout, start=mark
                )
                exit_line = serial.wait_regex(
                    NATIVE_EXIT_RE.pattern, self.args.event_timeout, start=mark
                )
            elif kind == "demo":
                serial.wait_for(
                    "[pe] image source: FAT32",
                    self.args.event_timeout,
                    start=mark,
                )
                serial.wait_for(
                    "Hello from a real PE32+ .exe running on bare metal",
                    self.args.event_timeout,
                    start=mark,
                )
                exit_line = serial.wait_regex(
                    DEMO_EXIT_RE.pattern, self.args.event_timeout, start=mark
                )
            else:
                raise dq.CheckFailed(f"unknown program kind {kind}")
            segment = serial.text_since(mark)
            if kind == "native":
                validation = self.validate_native_segment(segment, label)
                output_line = "Win64 native OK"
                exit_code = 42
            else:
                validation = self.validate_demo_segment(segment, label)
                output_line = (
                    "Hello from a real PE32+ .exe running on bare metal"
                )
                exit_code = 0
            private_line = self.private_cr3_line(segment, label)
            time.sleep(0.14)
            shot = self.take_shot(label, settle_s=0.10)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + self.terminal_visible_detail(shot)
            diff = dq.count_diff(
                previous_shot,
                shot,
                region=self.term_client(),
                stop_at=100,
            )
            dq.require(
                diff >= 100,
                f"{label}: terminal changed only {diff} pixels after program output",
            )
            detail += f"; changed >={diff} terminal pixels"
            box.update(
                shot=shot,
                segment=segment,
                exit_line=exit_line,
                output_line=output_line,
                exit_code=exit_code,
                private_cr3=private_line,
                validation=validation,
                mark=mark,
            )
            return f"{validation}; {exit_line}; {detail}"

        self.checks.check(check_name, impl)
        return box

    def compute_balance(
        self, kind: str, before: dict[str, Any], after: dict[str, Any]
    ) -> tuple[str, dict[str, Any]]:
        bf, af = before["frames"], after["frames"]
        bh, ah = before["heap"], after["heap"]
        frame_alloc_delta = af["alloc_calls"] - bf["alloc_calls"]
        frame_free_delta = af["free_calls"] - bf["free_calls"]
        heap_alloc_delta = ah["allocs"] - bh["allocs"]
        heap_free_delta = ah["frees"] - bh["frees"]

        dq.require(
            (bf["managed"], bf["free"], bf["allocated"])
            == (af["managed"], af["free"], af["allocated"]),
            f"{kind}: frame stats changed before/after: "
            f"{bf} -> {af}",
        )
        dq.require(
            bf["alloc_calls"] - bf["free_calls"]
            == af["alloc_calls"] - af["free_calls"],
            f"{kind}: outstanding frame calls changed: "
            f"{bf['alloc_calls'] - bf['free_calls']} -> "
            f"{af['alloc_calls'] - af['free_calls']}",
        )
        dq.require(
            frame_alloc_delta == frame_free_delta and frame_alloc_delta > 0,
            f"{kind}: unbalanced frame calls alloc+{frame_alloc_delta}/free+{frame_free_delta}",
        )
        dq.require(
            (bh["total_kib"], bh["free_kib"], bh["used_kib"])
            == (ah["total_kib"], ah["free_kib"], ah["used_kib"]),
            f"{kind}: heap stats changed before/after: {bh} -> {ah}",
        )
        dq.require(
            bh["allocs"] - bh["frees"] == ah["allocs"] - ah["frees"],
            f"{kind}: outstanding heap calls changed: "
            f"{bh['allocs'] - bh['frees']} -> {ah['allocs'] - ah['frees']}",
        )
        dq.require(
            heap_alloc_delta == heap_free_delta and heap_alloc_delta > 0,
            f"{kind}: unbalanced heap calls alloc+{heap_alloc_delta}/free+{heap_free_delta}",
        )
        detail = (
            f"frames free={bf['free']} allocated={bf['allocated']} unchanged; "
            f"frame calls +{frame_alloc_delta}/+{frame_free_delta} balanced; "
            f"heap free={bh['free_kib']} KiB used={bh['used_kib']} KiB unchanged; "
            f"heap calls +{heap_alloc_delta}/+{heap_free_delta} balanced"
        )
        record = {
            "frame_alloc_delta": frame_alloc_delta,
            "frame_free_delta": frame_free_delta,
            "heap_alloc_delta": heap_alloc_delta,
            "heap_free_delta": heap_free_delta,
        }
        return detail, record

    def run(self) -> None:
        assert self.vm.serial is not None and self.vm.qmp is not None
        serial = self.vm.serial
        qmp = self.vm.qmp
        self.milestone("serial_connected")
        self.milestone("qmp_connected")

        # ---- boot, GUI and hardware virtio tablet ------------------------
        def boot_gop() -> str:
            matched = serial.wait_regex(
                r"\[gop\] (\d+)x(\d+) pitch=(\d+) layout=(\w+)",
                self.args.boot_timeout,
            )
            m = GOP_RE.search(matched)
            assert m is not None
            gop = (int(m.group(1)), int(m.group(2)))
            dq.require(
                gop[0] >= 640 and gop[1] >= 480,
                f"unexpected GOP dimensions {gop}",
            )
            self.gop = gop
            self.milestone("gop_selected")
            return matched

        self.checks.check("boot_gop_mode", boot_gop)
        assert self.gop is not None
        width, height = self.gop

        self.checks.check(
            "boot_splash_marker",
            lambda: serial.wait_for("[gui] splash", self.args.boot_timeout),
        )
        splash = self.checked_shot(
            "splash_screenshot_png", "splash", settle_s=0.0
        )

        def boot_desktop() -> str:
            tablet_line = serial.wait_for(
                "[input] absolute tablet ready", self.args.boot_timeout
            )
            matched = serial.wait_regex(
                r"\[gui\] desktop ready: (\d+)x(\d+)",
                self.args.boot_timeout,
            )
            dims = re.search(r"(\d+)x(\d+)", matched)
            assert dims is not None
            actual = (int(dims.group(1)), int(dims.group(2)))
            dq.require(actual == self.gop, f"desktop {actual} != GOP {self.gop}")
            self.milestone("desktop_ready")
            return f"{tablet_line}; desktop ready {width}x{height}"

        self.checks.check("hardware_virtio_tablet_and_desktop_ready", boot_desktop)
        desktop = self.checked_shot(
            "desktop_screenshot_png",
            "desktop",
            settle_s=0.12,
            extra=lambda shot: dq.verify_cursor_mask(shot, width // 2, height // 2),
        )

        # ---- hardware tablet abs move/click on Terminal shortcut (54,41) -
        hover_box: dict[str, dq.Shot] = {}

        def hover_shortcut() -> str:
            dq.require(
                "[wm] open Terminal" not in serial.text(),
                "Terminal was already open before clicking the shortcut",
            )
            raw_x, raw_y = qmp.tablet_move(
                TERMINAL_SHORTCUT[0], TERMINAL_SHORTCUT[1], width, height
            )
            self.tablet_target.update(
                {"raw_abs": [raw_x, raw_y], "gop": [width, height]}
            )
            time.sleep(0.10)
            shot = self.take_shot("terminal-shortcut-hover", settle_s=0.05)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + dq.verify_cursor_mask(
                shot, TERMINAL_SHORTCUT[0], TERMINAL_SHORTCUT[1]
            )
            diff = dq.count_diff(
                desktop,
                shot,
                region=TERMINAL_SHORTCUT_CELL,
                stop_at=1000,
            )
            dq.require(
                diff >= 1000,
                f"shortcut hover only changed {diff} pixels in its cell",
            )
            detail += (
                f"; shortcut cell repaint >={diff} px after abs target "
                f"{TERMINAL_SHORTCUT} raw={raw_x},{raw_y}"
            )
            hover_box["shot"] = shot
            return detail

        self.checks.check("hardware_tablet_hover_terminal_shortcut", hover_shortcut)
        assert "shot" in hover_box

        open_box: dict[str, dq.Shot] = {}

        def click_shortcut() -> str:
            mark = serial.mark()
            raw_x, raw_y = qmp.tablet_click(
                TERMINAL_SHORTCUT[0], TERMINAL_SHORTCUT[1], width, height
            )
            serial.wait_for(
                "[wm] open Terminal", self.args.event_timeout, start=mark
            )
            self.milestone("terminal_opened")
            time.sleep(0.16)
            shot = self.take_shot("terminal-open", settle_s=0.10)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + self.terminal_visible_detail(shot)
            diff = dq.count_diff(
                desktop,
                shot,
                region=self.term_client(),
                stop_at=20000,
            )
            dq.require(
                diff >= 20000,
                f"Terminal did not repaint client after click (diff {diff})",
            )
            detail += f"; client repaint >={diff} px after btn click raw={raw_x},{raw_y}"
            detail += "; " + dq.verify_cursor_mask(
                shot, TERMINAL_SHORTCUT[0], TERMINAL_SHORTCUT[1]
            )
            open_box["shot"] = shot
            return detail

        self.checks.check("hardware_tablet_click_terminal_shortcut", click_shortcut)
        assert "shot" in open_box
        terminal_open = open_box["shot"]

        # ---- initial native.exe / unknown / unsupported / demo.exe -------
        native_box: dict[str, Any] = {}

        def initial_native() -> str:
            mark = self.issue_command("native.exe")
            serial.wait_for(
                "[pe] image source: FAT32", self.args.event_timeout, start=mark
            )
            serial.wait_for(
                "Win64 native OK", self.args.event_timeout, start=mark
            )
            exit_line = serial.wait_regex(
                NATIVE_EXIT_RE.pattern, self.args.event_timeout, start=mark
            )
            segment = serial.text_since(mark)
            validation = self.validate_native_segment(segment, "initial native")
            private_line = self.private_cr3_line(segment, "initial native")
            time.sleep(0.14)
            shot = self.take_shot("native-initial", settle_s=0.10)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + self.terminal_visible_detail(shot)
            diff = dq.count_diff(
                terminal_open,
                shot,
                region=self.term_client(),
                stop_at=200,
            )
            dq.require(
                diff >= 200,
                f"initial native run changed only {diff} terminal pixels",
            )
            detail += f"; terminal repaint >={diff} px"
            native_box.update(
                shot=shot,
                segment=segment,
                exit_line=exit_line,
                validation=validation,
                private_cr3=private_line,
            )
            self.initial_results["native"] = {
                "command": "native.exe",
                "output": "Win64 native OK",
                "exit_code": 42,
                "exit_line": exit_line,
                "private_cr3": private_line,
                "validation": validation,
                "screenshot": shot.name,
            }
            self.milestone("initial_native_done")
            return f"{validation}; {exit_line}; {detail}"

        self.checks.check("native_exe_initial_exit_42", initial_native)
        native_initial_shot = native_box["shot"]

        unknown_box: dict[str, Any] = {}

        def initial_unknown() -> str:
            mark = self.issue_command(UNKNOWN_COMMAND)
            error_line = serial.wait_for(
                UNKNOWN_ERROR, self.args.event_timeout, start=mark
            )
            segment = serial.text_since(mark)
            validation = self.validate_unknown_segment(segment, "unknown file")
            time.sleep(0.14)
            shot = self.take_shot("unknown-file", settle_s=0.10)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + self.terminal_visible_detail(shot)
            diff = dq.count_diff(
                native_initial_shot,
                shot,
                region=self.term_client(),
                stop_at=100,
            )
            dq.require(
                diff >= 100,
                f"unknown-file output changed only {diff} terminal pixels",
            )
            detail += f"; terminal repaint >={diff} px"
            unknown_box.update(shot=shot, segment=segment, error_line=error_line)
            self.initial_results["unknown_file"] = {
                "command": UNKNOWN_COMMAND,
                "error": error_line,
                "validation": validation,
                "screenshot": shot.name,
            }
            self.milestone("initial_unknown_done")
            return f"{validation}; {error_line}; {detail}"

        self.checks.check("unknown_file_reports_not_found", initial_unknown)
        unknown_shot = unknown_box["shot"]

        unsupported_box: dict[str, Any] = {}

        def initial_unsupported() -> str:
            mark = self.issue_command(UNSUPPORTED_COMMAND)
            serial.wait_for(
                "[pe] image source: FAT32", self.args.event_timeout, start=mark
            )
            failure_line = serial.wait_for(
                UNSUPPORTED_ERROR, self.args.event_timeout, start=mark
            )
            segment = serial.text_since(mark)
            validation = self.validate_unsupported_segment(
                segment, "unsupported PE"
            )
            time.sleep(0.14)
            shot = self.take_shot("unsupported-pe", settle_s=0.10)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + self.terminal_visible_detail(shot)
            diff = dq.count_diff(
                unknown_shot,
                shot,
                region=self.term_client(),
                stop_at=100,
            )
            dq.require(
                diff >= 100,
                f"unsupported-PE output changed only {diff} terminal pixels",
            )
            detail += f"; terminal repaint >={diff} px"
            unsupported_box.update(
                shot=shot,
                segment=segment,
                failure_line=failure_line,
            )
            self.initial_results["unsupported_pe"] = {
                "command": UNSUPPORTED_COMMAND,
                "failure": failure_line,
                "validation": validation,
                "screenshot": shot.name,
            }
            self.milestone("initial_unsupported_done")
            return f"{validation}; {failure_line}; {detail}"

        self.checks.check(
            "unsupported_pe_executable_rejected", initial_unsupported
        )
        unsupported_shot = unsupported_box["shot"]

        demo_box: dict[str, Any] = {}

        def initial_demo() -> str:
            mark = self.issue_command("run demo.exe")
            serial.wait_for(
                "[pe] image source: FAT32", self.args.event_timeout, start=mark
            )
            serial.wait_for(
                "Hello from a real PE32+ .exe running on bare metal",
                self.args.event_timeout,
                start=mark,
            )
            exit_line = serial.wait_regex(
                DEMO_EXIT_RE.pattern, self.args.event_timeout, start=mark
            )
            segment = serial.text_since(mark)
            validation = self.validate_demo_segment(segment, "initial demo")
            private_line = self.private_cr3_line(segment, "initial demo")
            time.sleep(0.14)
            shot = self.take_shot("demo-initial", settle_s=0.10)
            detail = dq.verify_shot(shot, expected=self.gop)
            detail += "; " + self.terminal_visible_detail(shot)
            diff = dq.count_diff(
                unsupported_shot,
                shot,
                region=self.term_client(),
                stop_at=100,
            )
            dq.require(
                diff >= 100,
                f"initial demo run changed only {diff} terminal pixels",
            )
            detail += f"; terminal repaint >={diff} px"
            demo_box.update(
                shot=shot,
                segment=segment,
                exit_line=exit_line,
                validation=validation,
                private_cr3=private_line,
            )
            self.initial_results["demo"] = {
                "command": "run demo.exe",
                "output": (
                    "Hello from a real PE32+ .exe running on bare metal"
                ),
                "exit_code": 0,
                "exit_line": exit_line,
                "private_cr3": private_line,
                "validation": validation,
                "screenshot": shot.name,
            }
            self.milestone("initial_demo_done")
            return f"{validation}; {exit_line}; {detail}"

        self.checks.check("demo_exe_initial_exit_0", initial_demo)
        previous_shot = demo_box["shot"]

        # ---- 10 alternating repeats, mem immediately before and after ----
        loop_started = time.monotonic()
        for iteration in range(1, self.repeat_count + 1):
            kind = "native" if iteration % 2 == 1 else "demo"
            command = "native.exe" if kind == "native" else "run demo.exe"
            before_label = f"repeat-{iteration:02d}-before-mem"
            run_label = f"repeat-{iteration:02d}-{kind}-run"
            after_label = f"repeat-{iteration:02d}-after-mem"
            iter_started = time.monotonic()

            before = self.execute_mem(
                f"repeat_{iteration:02d}_mem_before",
                before_label,
                previous_shot,
            )
            previous_shot = before["shot"]
            run_result = self.execute_program(
                f"repeat_{iteration:02d}_{kind}_launch",
                run_label,
                command,
                kind,
                previous_shot,
            )
            previous_shot = run_result["shot"]
            after = self.execute_mem(
                f"repeat_{iteration:02d}_mem_after",
                after_label,
                previous_shot,
            )
            previous_shot = after["shot"]
            balance_box: dict[str, Any] = {}

            def balance_check(
                kind=kind,
                before=before["sample"],
                after=after["sample"],
                balance_box=balance_box,
            ) -> str:
                detail, record = self.compute_balance(kind, before, after)
                balance_box.update(record)
                return detail

            self.checks.check(
                f"repeat_{iteration:02d}_mem_balanced", balance_check
            )
            record = {
                "iteration": iteration,
                "kind": kind,
                "command": command,
                "output": run_result["output_line"],
                "exit_code": run_result["exit_code"],
                "exit_line": run_result["exit_line"],
                "private_cr3": run_result["private_cr3"],
                "validation": run_result["validation"],
                "mem_before": before["sample"],
                "mem_after": after["sample"],
                "screenshots": [
                    before["shot"].name,
                    run_result["shot"].name,
                    after["shot"].name,
                ],
                "duration_s": round(time.monotonic() - iter_started, 3),
                **balance_box,
            }
            self.repeats.append(record)
            print(
                f"[native] repeat {iteration:02d}/{self.repeat_count} "
                f"{kind}: exit={record['exit_code']} "
                f"frames={record['mem_after']['frames']['free']}/"
                f"{record['mem_after']['frames']['allocated']} "
                f"heap={record['mem_after']['heap']['free_kib']}/"
                f"{record['mem_after']['heap']['used_kib']} KiB "
                f"({record['duration_s']:.2f}s)",
                flush=True,
            )
        self.durations["ten_repeats_s"] = round(time.monotonic() - loop_started, 3)

        # ---- sequence and global counter-drift checks -------------------
        def check_sequence() -> str:
            kinds = [record["kind"] for record in self.repeats]
            expected = [
                "native" if i % 2 == 1 else "demo"
                for i in range(1, self.repeat_count + 1)
            ]
            dq.require(
                len(self.repeats) == self.repeat_count,
                f"expected {self.repeat_count} repeats, got {len(self.repeats)}",
            )
            dq.require(
                kinds == expected,
                f"alternation mismatch: {kinds} != {expected}",
            )
            native_count = kinds.count("native")
            demo_count = kinds.count("demo")
            dq.require(
                native_count + demo_count == self.repeat_count,
                "kind count mismatch",
            )
            return (
                f"{len(kinds)} launches alternating {kinds}; "
                f"native.exe={native_count}, run demo.exe={demo_count}"
            )

        self.checks.check("ten_repeats_alternate_native_demo", check_sequence)

        def check_global_mem_drift() -> str:
            samples = [entry["sample"] for entry in self.all_mem_samples]
            dq.require(
                len(samples) == 2 * self.repeat_count,
                f"expected {2 * self.repeat_count} mem samples, got {len(samples)}",
            )
            base = samples[0]
            base_frames = (
                base["frames"]["managed"],
                base["frames"]["free"],
                base["frames"]["allocated"],
                base["frames"]["alloc_calls"] - base["frames"]["free_calls"],
            )
            base_heap = (
                base["heap"]["total_kib"],
                base["heap"]["free_kib"],
                base["heap"]["used_kib"],
                base["heap"]["allocs"] - base["heap"]["frees"],
            )
            for index, sample in enumerate(samples):
                fr, hp = sample["frames"], sample["heap"]
                current_frames = (
                    fr["managed"],
                    fr["free"],
                    fr["allocated"],
                    fr["alloc_calls"] - fr["free_calls"],
                )
                current_heap = (
                    hp["total_kib"],
                    hp["free_kib"],
                    hp["used_kib"],
                    hp["allocs"] - hp["frees"],
                )
                dq.require(
                    current_frames == base_frames,
                    f"frame drift at mem sample {index}: "
                    f"{current_frames} != {base_frames}",
                )
                dq.require(
                    current_heap == base_heap,
                    f"heap drift at mem sample {index}: "
                    f"{current_heap} != {base_heap}",
                )
            final = samples[-1]
            total_frame_alloc = (
                final["frames"]["alloc_calls"] - base["frames"]["alloc_calls"]
            )
            total_frame_free = (
                final["frames"]["free_calls"] - base["frames"]["free_calls"]
            )
            total_heap_alloc = (
                final["heap"]["allocs"] - base["heap"]["allocs"]
            )
            total_heap_free = (
                final["heap"]["frees"] - base["heap"]["frees"]
            )
            dq.require(
                total_frame_alloc == total_frame_free > 0,
                f"frame call totals not balanced: +{total_frame_alloc}/+{total_frame_free}",
            )
            dq.require(
                total_heap_alloc == total_heap_free > 0,
                f"heap call totals not balanced: +{total_heap_alloc}/+{total_heap_free}",
            )
            return (
                f"all {len(samples)} mem samples keep frames "
                f"managed={base['frames']['managed']} "
                f"free={base['frames']['free']} "
                f"allocated={base['frames']['allocated']} and heap "
                f"total={base['heap']['total_kib']} "
                f"free={base['heap']['free_kib']} "
                f"used={base['heap']['used_kib']} KiB constant; "
                f"total calls frames +{total_frame_alloc}/+{total_frame_free}, "
                f"heap +{total_heap_alloc}/+{total_heap_free}"
            )

        self.checks.check(
            "mem_counters_no_drift_across_ten_repeats", check_global_mem_drift
        )

        # ---- graceful GUI shutdown --------------------------------------
        quit_started = time.monotonic()
        mark = serial.mark()
        qmp.send_key(["ctrl", "q"], hold_ms=30, post_ms=50)
        self.checks.check(
            "ctrl_q_requests_exit",
            lambda: serial.wait_regex(
                r"\[gui\] (?:quit|exit) requested",
                self.args.event_timeout,
                start=mark,
            ),
        )
        self.milestone("quit_requested")
        self.checks.check(
            "acpi_s5_shutdown_marker",
            lambda: serial.wait_for(
                "SHUTDOWN: ACPI S5 poweroff",
                self.args.event_timeout,
                start=mark,
            ),
        )
        self.milestone("guest_poweroff")
        assert self.vm.proc is not None
        exit_code = self.vm.proc.wait(timeout=self.args.exit_timeout)
        self.milestone("qemu_exited")
        self.durations["exit_after_ctrl_q_s"] = round(
            time.monotonic() - quit_started, 3
        )
        self.checks.check(
            "qemu_exits_zero_after_ctrl_q",
            lambda: (
                dq.require(exit_code == 0, f"QEMU exit code {exit_code}")
                or f"QEMU exit code {exit_code}"
            ),
        )
        serial.pump()

        # ---- final serial and QMP evidence -----------------------------
        def check_serial_counts() -> str:
            text = serial.text()
            native_total = 1 + (self.repeat_count + 1) // 2
            demo_total = 1 + self.repeat_count // 2
            expected = {
                "[input] absolute tablet ready": 1,
                "[wm] open Terminal": 1,
                "Win64 native OK": native_total,
                "PE-KERNEL: native.exe exited with code 42 (CPL3)": native_total,
                "Hello from a real PE32+ .exe running on bare metal": demo_total,
                "PE-KERNEL: demo.exe exited with code 0 (CPL3)": demo_total,
                "[pe] image source: FAT32": 3 + self.repeat_count,
                "[pe] private CR3=": 2 + self.repeat_count,
                "[term] cmd=native.exe": native_total,
                "[term] cmd=run demo.exe": demo_total,
                "[term] cmd=mem": 2 * self.repeat_count,
                "[term] cmd=run missing.exe": 1,
                "[term] cmd=run EFI/RustOS/HELLO.TXT": 1,
                UNKNOWN_ERROR: 1,
                UNSUPPORTED_ERROR: 1,
                "PE-KERNEL:": 3 + self.repeat_count,
            }
            counts = {needle: text.count(needle) for needle in expected}
            bad = {
                needle: (counts[needle], want)
                for needle, want in expected.items()
                if counts[needle] != want
            }
            dq.require(not bad, f"serial count mismatch: {bad}")
            return "; ".join(f"{k!r}={v}" for k, v in counts.items())

        self.checks.check("serial_counts_exact", check_serial_counts)

        def check_serial_clean() -> str:
            text = serial.text()
            forbidden = [
                "RustOS KERNEL PANIC",
                "CPU EXCEPTION",
                "KERNEL SELFTEST FAILED",
                "frame imbalance",
                "image source: embedded fallback",
                "[input] tablet stopped",
                "PE-KERNEL: native.exe failed",
                "PE-KERNEL: native.exe stopped",
                "PE-KERNEL: demo.exe failed",
                "PE-KERNEL: demo.exe stopped",
                "PE-KERNEL: HELLO.TXT exited",
                "PE-KERNEL: missing.exe",
            ]
            found = [needle for needle in forbidden if needle in text]
            dq.require(not found, f"forbidden serial markers: {found}")
            return f"no panic/exception/frame-imbalance/tablet-stop/unexpected failure markers"

        self.checks.check("serial_has_no_unexpected_failures", check_serial_clean)

        def check_qmp_tablet() -> str:
            qmp_text = self.vm.qmp_log.read_text(encoding="utf-8", errors="replace")
            abs_count = qmp_text.count('"type":"abs"')
            btn_count = qmp_text.count('"button":"left"')
            rel_count = qmp_text.count('"type":"rel"')
            dq.require(abs_count >= 4, f"QMP log has only {abs_count} abs events")
            dq.require(btn_count >= 2, f"QMP log has only {btn_count} left-button events")
            dq.require(rel_count == 0, f"relative mouse events found in QMP log: {rel_count}")
            dq.require(
                '"execute":"screendump"' in qmp_text,
                "QMP log contains no screendump commands",
            )
            return (
                f"QMP abs events={abs_count}, left-button events={btn_count}, "
                "relative events=0, screendump commands present"
            )

        self.checks.check("qmp_uses_tablet_abs_events_only", check_qmp_tablet)
        self.status = "passed"

    def finish_metadata(self, cleanup: dict[str, Any]) -> None:
        self.cleanup_info = cleanup
        if self.status == "passed" and (
            cleanup.get("terminated_by_cleanup")
            or cleanup.get("killed_by_cleanup")
        ):
            self.status = "failed"
            self.checks.checks.append(
                {
                    "name": "qemu_cleanup_without_force",
                    "status": "fail",
                    "detail": "QEMU was still alive after the scenario and had to be terminated",
                    "elapsed_s": 0.0,
                }
            )


def build_report_md(report: dict[str, Any]) -> str:
    lines: list[str] = []
    lines.append("# RustOS native.exe independent GUI QA")
    lines.append("")
    lines.append(
        f"**Итог: {'PASS' if report['status'] == 'passed' else 'FAIL'}** — "
        f"run `{report['run_id']}`"
    )
    lines.append("")
    env = report["environment"]
    img = report["image"]
    lines.append(f"- Время: `{report['started_utc']}` → `{report['finished_utc']}`, wall `{report['wall_s']} s`")
    lines.append(f"- Образ (только чтение): `{img['source_path']}`")
    lines.append(f"- SHA-256 снимка копии: `{img['copy_sha256']}` ({img['size_bytes']} bytes), копия не изменена: `{img['copy_sha_unchanged']}`")
    lines.append(f"- QEMU: `{env['qemu_version']}`; OVMF: `{env['ovmf']}`; Python: `{env['python']}`")
    gop = report.get("gop")
    gop_text = f"{gop[0]}x{gop[1]}" if gop else "не определён"
    lines.append(f"- GOP: `{gop_text}`; аппаратная мышь: `-device virtio-tablet-pci`; QMP abs target: `{report['tablet_target']}`")
    lines.append(f"- Таймауты: boot `{env['timeouts_s']['boot']} s`, event `{env['timeouts_s']['event']} s`, exit `{env['timeouts_s']['exit']} s`")
    lines.append(f"- Повторов: `{report['repeat_count']}` (чередование `native.exe` / `run demo.exe`, `mem` до и после каждого)")
    lines.append(f"- Cleanup: `{report['cleanup']}`")
    lines.append("")
    lines.append("## QEMU invocation")
    lines.append("")
    lines.append("```sh")
    lines.append(" ".join(shlex.quote(arg) for arg in env["qemu_argv"]))
    lines.append("```")
    lines.append("")
    lines.append("## Начальные проверки")
    lines.append("")
    lines.append("| Проверка | Команда/условие | Результат | Скриншот |")
    lines.append("|---|---|---|---|")
    initial = report["initial_results"]
    rows = [
        ("native.exe", "native.exe", "Win64 native OK; exit code 42 (CPL3); [pe] private CR3 ... guard=unmapped", initial.get("native", {}).get("screenshot", "—")),
        ("unknown file", UNKNOWN_COMMAND, UNKNOWN_ERROR, initial.get("unknown_file", {}).get("screenshot", "—")),
        ("unsupported PE", UNSUPPORTED_COMMAND, UNSUPPORTED_ERROR, initial.get("unsupported_pe", {}).get("screenshot", "—")),
        ("demo.exe", "run demo.exe", "Hello from a real PE32+ .exe...; exit code 0 (CPL3); [pe] private CR3 ... guard=unmapped", initial.get("demo", {}).get("screenshot", "—")),
    ]
    for name, cmd, result, shot in rows:
        lines.append(f"| `{name}` | `{cmd}` | {result} | `shots/{shot}` |")
    lines.append("")
    lines.append("## 10 чередующихся повторов и mem до/после")
    lines.append("")
    lines.append(
        "| # | Команда | Выход | Код | Кадры free/alloc до → после | "
        "Frame calls Δ | Heap free/used до → после | Heap calls Δ | Время, s |"
    )
    lines.append("|---:|---|---|---:|---|---|---|---|---:|")
    for rec in report["repeats"]:
        bf, af = rec["mem_before"]["frames"], rec["mem_after"]["frames"]
        bh, ah = rec["mem_before"]["heap"], rec["mem_after"]["heap"]
        lines.append(
            f"| {rec['iteration']} | `{rec['command']}` | `{rec['output']}` | "
            f"{rec['exit_code']} | {bf['free']}/{bf['allocated']} → "
            f"{af['free']}/{af['allocated']} | "
            f"+{rec['frame_alloc_delta']}/+{rec['frame_free_delta']} | "
            f"{bh['free_kib']}/{bh['used_kib']} → "
            f"{ah['free_kib']}/{ah['used_kib']} KiB | "
            f"+{rec['heap_alloc_delta']}/+{rec['heap_free_delta']} | "
            f"{rec['duration_s']} |"
        )
    lines.append("")
    lines.append("## Все проверки")
    lines.append("")
    lines.append("| Проверка | Статус | Детали |")
    lines.append("|---|---|---|")
    for check in report["checks"]:
        detail = check["detail"].replace("|", "\\|").replace("\n", " ")
        lines.append(
            f"| `{check['name']}` | **{check['status'].upper()}** | {detail} |"
        )
    lines.append("")
    lines.append("## Timings")
    lines.append("")
    lines.append(
        "От запуска QEMU, s: "
        + ", ".join(f"`{k}`={v}" for k, v in report["timings"].items())
    )
    lines.append("")
    lines.append(
        "Длительности, s: "
        + ", ".join(f"`{k}`={v}" for k, v in report["durations"].items())
    )
    lines.append("")
    lines.append("## Артефакты")
    lines.append("")
    lines.append(
        f"- `shots/` — {len(report['screenshots'])} PNG (desktop, hover, Terminal, "
        "initial native/unknown/unsupported/demo, для каждого из 10 повторов "
        "before-mem / run / after-mem)"
    )
    lines.append("- `serial.log` — COM1-журнал OVMF/ядра/PE/GUI")
    lines.append("- `qmp.log` — все QMP-запросы, включая `input-send-event` `abs`/`btn` и `screendump`")
    lines.append("- `qemu.log` — версия и argv QEMU, stdout/stderr QEMU")
    lines.append("- `report.json`, `metadata.json` — структурированные результаты и проверки")
    if report.get("error"):
        lines.append("")
        lines.append(f"**Ошибка:** `{report['error']}`")
    lines.append("")
    return "\n".join(lines)


def parse_args(argv: Optional[list[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Independent QEMU GUI test for native.exe/demo.exe/error paths with "
            "virtio-tablet-pci absolute QMP input and mem before/after every launch."
        )
    )
    parser.add_argument("--image", default=str(DEFAULT_IMAGE), help="ready kernel-v3-gui.img")
    parser.add_argument("--artifacts", default=str(DEFAULT_ARTIFACTS), help="native-artifacts root")
    parser.add_argument("--ovmf", default=None, help="OVMF firmware .fd")
    parser.add_argument("--qemu", default=DEFAULT_QEMU, help="qemu-system-x86_64 binary")
    parser.add_argument("--run-id", default=None, help="unique artifact run id")
    parser.add_argument("--repeat-count", type=int, default=10, help="alternating launches (default 10)")
    parser.add_argument("--boot-timeout", type=float, default=120.0)
    parser.add_argument("--event-timeout", type=float, default=20.0)
    parser.add_argument("--exit-timeout", type=float, default=25.0)
    parser.add_argument("--keep-temp", action="store_true")
    return parser.parse_args(argv)


def resolve_ovmf(cli_value: Optional[str]) -> Path:
    candidates = [cli_value] if cli_value else OVMF_CANDIDATES
    for candidate in candidates:
        if candidate and Path(candidate).is_file():
            return Path(candidate).resolve()
    raise dq.QAError(
        "OVMF firmware not found (pass --ovmf or set OVMF); tried: "
        + ", ".join(repr(c) for c in candidates if c)
    )


def update_latest(artifacts_base: Path, run_dir: Path) -> None:
    latest = artifacts_base / "latest"
    temp = artifacts_base / f".latest-{os.getpid()}"
    if temp.is_symlink() or temp.exists():
        temp.unlink()
    os.symlink(run_dir.name, temp)
    os.replace(temp, latest)


def write_reports(
    run_dir: Path,
    artifacts_base: Path,
    run_id: str,
    started_utc: str,
    suite_started: float,
    args: argparse.Namespace,
    qemu_version: str,
    ovmf: Path,
    image_info: dict[str, Any],
    image_copy: Path,
    run: Optional[NativeSuiteRun],
    vm: Optional[NativeVM],
    cleanup: dict[str, Any],
    fatal_error: Optional[str],
    fatal_traceback: Optional[str],
) -> dict[str, Any]:
    finished_utc = dq.utc_now()
    if run is not None and run.error is None and run.status != "passed":
        run.error = fatal_error
        run.error_traceback = fatal_traceback
    status = "passed" if (run is not None and run.status == "passed" and not fatal_error) else "failed"
    checks = run.checks.checks if run is not None else []
    if not image_info.get("copy_sha_unchanged", False):
        status = "failed"
        checks.append(
            {
                "name": "snapshot_copy_unchanged",
                "status": "fail",
                "detail": "snapshot copy SHA-256 changed during the run",
                "elapsed_s": 0.0,
            }
        )
    else:
        checks.append(
            {
                "name": "snapshot_copy_unchanged",
                "status": "pass",
                "detail": f"copy SHA-256 stayed {image_info['copy_sha256']}",
                "elapsed_s": 0.0,
            }
        )
    report: dict[str, Any] = {
        "run_id": run_id,
        "status": status,
        "started_utc": started_utc,
        "finished_utc": finished_utc,
        "wall_s": round(time.monotonic() - suite_started, 3),
        "environment": {
            "qemu_binary": args.qemu,
            "qemu_version": qemu_version,
            "ovmf": str(ovmf),
            "python": sys.version.split()[0],
            "qemu_argv": vm.qemu_argv if vm is not None else [],
            "tablet_device": "virtio-tablet-pci",
            "timeouts_s": {
                "boot": args.boot_timeout,
                "event": args.event_timeout,
                "exit": args.exit_timeout,
            },
            "keep_temp": bool(args.keep_temp),
        },
        "image": image_info,
        "gop": list(run.gop) if run is not None and run.gop else None,
        "tablet_target": run.tablet_target if run is not None else None,
        "repeat_count": args.repeat_count,
        "initial_results": dict(run.initial_results) if run is not None else {},
        "repeats": list(run.repeats) if run is not None else [],
        "memory_samples": list(run.all_mem_samples) if run is not None else [],
        "checks": checks,
        "timings": dict(run.timings) if run is not None else {},
        "durations": dict(run.durations) if run is not None else {},
        "screenshots": list(run.shots_meta) if run is not None else [],
        "cleanup": cleanup,
        "error": (run.error if run is not None and run.error else fatal_error),
        "error_traceback": (
            run.error_traceback
            if run is not None and run.error_traceback
            else fatal_traceback
        ),
        "artifacts": {
            "run_dir": str(run_dir),
            "report_md": str(run_dir / "report.md"),
            "report_json": str(run_dir / "report.json"),
        },
    }
    if status == "passed":
        report["findings"] = []
    else:
        failed = [c["name"] for c in checks if c["status"] == "fail"]
        report["findings"] = [
            "Провалены проверки: "
            + (", ".join(failed) if failed else "см. error")
        ]
    (run_dir / "report.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    (run_dir / "metadata.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    (run_dir / "report.md").write_text(build_report_md(report), encoding="utf-8")
    if report.get("error_traceback"):
        (run_dir / "error.txt").write_text(
            report["error_traceback"], encoding="utf-8"
        )
    update_latest(artifacts_base, run_dir)
    return report


def main(argv: Optional[list[str]] = None) -> int:
    args = parse_args(argv)
    if args.repeat_count != 10:
        print(
            "desktop-qa/native_suite: note: --repeat-count overridden to "
            f"{args.repeat_count}; contract default is 10",
            file=sys.stderr,
        )
    qemu_version = "unknown"
    ovmf = Path("missing")
    try:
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
            raise dq.QAError(
                f"cannot run {args.qemu} --version (rc={qproc.returncode}): "
                f"{qproc.stderr.strip()}"
            )
        qemu_version = qproc.stdout.splitlines()[0].strip()
    except Exception as exc:
        print(f"native-suite: error: {exc}", file=sys.stderr)
        return 2

    suite_started = time.monotonic()
    started_utc = dq.utc_now()
    run_id = args.run_id or (
        time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()) + f"-{os.getpid()}"
    )
    run_dir = artifacts_base / run_id
    run_dir_created = False
    runtime_root: Optional[Path] = None
    vm: Optional[NativeVM] = None
    run: Optional[NativeSuiteRun] = None
    cleanup: dict[str, Any] = {}
    fatal_error: Optional[str] = None
    fatal_traceback: Optional[str] = None
    image_info: dict[str, Any] = {}
    exit_code = 1
    lock = SuiteLock(artifacts_base / ".qemu.lock")
    try:
        lock.__enter__()
        if run_dir.exists():
            raise dq.QAError(f"artifact run dir already exists: {run_dir}")
        run_dir.mkdir(parents=True)
        run_dir_created = True
        runtime_root = Path(
            tempfile.mkdtemp(prefix=f"rnqa-{os.getpid()}-", dir="/tmp")
        )
        image_copy = runtime_root / "image.img"
        image_info = dq.snapshot_image(image_source.resolve(), image_copy)
        print(
            f"[native] run={run_id} image_sha256={image_info['copy_sha256']} "
            f"qemu={qemu_version} ovmf={ovmf}",
            flush=True,
        )
        vm = NativeVM(
            args=args,
            run_dir=run_dir,
            runtime_dir=runtime_root / "vm",
            image_copy=image_copy,
            ovmf=ovmf,
            qemu_version=qemu_version,
        )
        run = NativeSuiteRun(vm, run_dir, args.repeat_count, args)
        try:
            vm.start()
            run.run()
        except Exception as exc:
            run.status = "failed"
            run.error = f"{type(exc).__name__}: {exc}"
            run.error_traceback = traceback.format_exc()
            fatal_error = run.error
            fatal_traceback = run.error_traceback
            print(f"[native] FAIL: {run.error}", file=sys.stderr, flush=True)
        finally:
            cleanup = vm.cleanup()
            run.finish_metadata(cleanup)
            run.durations["run_wall_s"] = round(
                time.monotonic() - run.start_mono, 3
            )
        image_info["copy_sha_unchanged"] = (
            dq.sha256_file(image_copy) == image_info["copy_sha256"]
            if image_copy.exists()
            else False
        )
        report = write_reports(
            run_dir=run_dir,
            artifacts_base=artifacts_base,
            run_id=run_id,
            started_utc=started_utc,
            suite_started=suite_started,
            args=args,
            qemu_version=qemu_version,
            ovmf=ovmf,
            image_info=image_info,
            image_copy=image_copy,
            run=run,
            vm=vm,
            cleanup=cleanup,
            fatal_error=fatal_error,
            fatal_traceback=fatal_traceback,
        )
        passed = report["status"] == "passed"
        exit_code = 0 if passed else 1
        passed_checks = sum(1 for c in report["checks"] if c["status"] == "pass")
        failed_checks = sum(1 for c in report["checks"] if c["status"] == "fail")
        print(
            f"[native] {run_id}: {'PASS' if passed else 'FAIL'} "
            f"({passed_checks} passed, {failed_checks} failed, "
            f"{report['wall_s']}s, {len(report['screenshots'])} PNG)",
            flush=True,
        )
        print(f"[native] report: {run_dir / 'report.md'}", flush=True)
    except Exception as exc:
        fatal_error = f"{type(exc).__name__}: {exc}"
        fatal_traceback = traceback.format_exc()
        print(f"native-suite: fatal: {fatal_error}", file=sys.stderr, flush=True)
        traceback.print_exc()
        exit_code = 2
        try:
            if run_dir_created and not (run_dir / "report.md").exists():
                write_reports(
                    run_dir=run_dir,
                    artifacts_base=artifacts_base,
                    run_id=run_id,
                    started_utc=started_utc,
                    suite_started=suite_started,
                    args=args,
                    qemu_version=qemu_version,
                    ovmf=ovmf,
                    image_info=image_info,
                    image_copy=Path("/nonexistent"),
                    run=run,
                    vm=vm,
                    cleanup=cleanup,
                    fatal_error=fatal_error,
                    fatal_traceback=fatal_traceback,
                )
        except Exception:
            pass
    finally:
        if runtime_root is not None and runtime_root.exists() and not args.keep_temp:
            shutil.rmtree(runtime_root, ignore_errors=True)
        elif runtime_root is not None and args.keep_temp:
            print(f"[native] kept temp dir: {runtime_root}", flush=True)
        lock.__exit__(None, None, None)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
