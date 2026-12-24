#!/usr/bin/env python3
"""Real SDL/Wayland GUI acceptance for RustOS (R00a).

This helper is launched by ``run_mvp_qa.py --profile start-menu-sdl-wayland``
inside a private ``dbus-run-session``.  It creates its own isolated
``kwin_wayland --virtual`` compositor and an isolated ``XDG_RUNTIME_DIR``,
starts QEMU with the production ``sdl,gl=off,show-cursor=off,full-screen=on``
display and strict ``SDL_VIDEODRIVER=wayland`` (no X11 ``DISPLAY``), then
injects real host pointer/keyboard events through KWin's RemoteDesktop EIS
socket (libei sender API via ctypes).  No host desktop, input device, X11
display, network or existing Wayland socket is touched.

The helper needs the system interpreter because PyGObject is installed only
for /usr/bin/python3 on the build host:  gi (Gio/GLib) + libei.so.1 +
kwin_wayland + dbus-run-session.  Missing prerequisites produce an explicit
BLOCKED result, never PASS.
"""

from __future__ import annotations

import sys

sys.dont_write_bytecode = True

import argparse
import ctypes
import json
import os
import re
import select
import shutil
import signal
import subprocess
import time
import traceback
from pathlib import Path
from typing import Any, Optional

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
DESKTOP_QA = REPO / "desktop-qa"
for _path in (str(HERE), str(DESKTOP_QA)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import run_desktop_qa as dq  # noqa: E402
import run_mvp_qa as mq  # noqa: E402

try:
    import gi  # type: ignore

    gi.require_version("Gio", "2.0")
    from gi.repository import Gio, GLib  # type: ignore

    GI_IMPORT_ERROR: Optional[str] = None
except Exception as _exc:  # pragma: no cover - host dependency reporting
    Gio = None  # type: ignore
    GLib = None  # type: ignore
    GI_IMPORT_ERROR = f"PyGObject Gio/GLib unavailable: {type(_exc).__name__}: {_exc}"


# Linux evdev key codes sent through libei (no XKB +8 translation).
KEY_ESC = 1
KEY_Q = 16
KEY_E = 18
KEY_ENTER = 28
KEY_LEFTCTRL = 29
KEY_M = 50
BTN_LEFT = 0x110

# libei capability bitmask values (verified against installed libei 1.5.0).
CAP_BITS = (1, 2, 4, 8, 16, 32, 64, 128, 256)
CAP_POINTER_ABSOLUTE = 2
CAP_BUTTON = 32
CAP_KEYBOARD = 4


def write_result(path: Path, result: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, path)


def preflight() -> Optional[str]:
    if not os.environ.get("DBUS_SESSION_BUS_ADDRESS"):
        return "private DBUS_SESSION_BUS_ADDRESS missing; launch through dbus-run-session (run_mvp_qa.py does this)"
    if not shutil.which("kwin_wayland"):
        return "kwin_wayland is not installed; isolated Wayland compositor unavailable"
    if GI_IMPORT_ERROR:
        return f"{GI_IMPORT_ERROR} (run helper with /usr/bin/python3)"
    try:
        ctypes.CDLL("libei.so.1")
    except OSError as exc:
        return f"libei.so.1 unavailable: {exc}"
    return None


class EiHost:
    """Minimal libei sender for KWin's /org/kde/KWin/EIS/RemoteDesktop."""

    def __init__(self) -> None:
        assert Gio is not None and GLib is not None
        self.Gio = Gio
        self.GLib = GLib
        self.L = ctypes.CDLL("libei.so.1")
        self._setup_api(self.L)
        self.ev_names: dict[int, str] = {}
        for index in range(0, 200):
            raw = self.L.ei_event_type_to_string(index)
            if raw:
                self.ev_names[index] = raw.decode("ascii", "replace")
        self.bus = None
        self._fdl = None
        self.fd = -1
        self.cookie = -1
        self.ei: Optional[int] = None
        self.efd = -1
        self.pointer_dev: Optional[int] = None
        self.keyboard_dev: Optional[int] = None
        self.pointer_caps: list[int] = []
        self.keyboard_caps: list[int] = []
        self.pointer_region: Optional[tuple[int, int, int, int]] = None
        self.pointer_resumed = False
        self.keyboard_resumed = False
        self.disconnected = False
        self.disconnect_detail = ""
        self.next_seq = 0
        self.events_seen: list[str] = []

    @staticmethod
    def _setup_api(L: ctypes.CDLL) -> None:
        c = ctypes
        vp, i32, u32, u64, dbl, cstr = c.c_void_p, c.c_int, c.c_uint32, c.c_uint64, c.c_double, c.c_char_p
        L.ei_new_sender.argtypes = [vp]
        L.ei_new_sender.restype = vp
        L.ei_configure_name.argtypes = [vp, cstr]
        L.ei_setup_backend_fd.argtypes = [vp, i32]
        L.ei_setup_backend_fd.restype = i32
        L.ei_get_fd.argtypes = [vp]
        L.ei_get_fd.restype = i32
        L.ei_dispatch.argtypes = [vp]
        L.ei_get_event.argtypes = [vp]
        L.ei_get_event.restype = vp
        L.ei_event_get_type.argtypes = [vp]
        L.ei_event_get_type.restype = i32
        L.ei_event_type_to_string.argtypes = [i32]
        L.ei_event_type_to_string.restype = cstr
        L.ei_event_get_seat.argtypes = [vp]
        L.ei_event_get_seat.restype = vp
        L.ei_event_get_device.argtypes = [vp]
        L.ei_event_get_device.restype = vp
        L.ei_event_unref.argtypes = [vp]
        L.ei_seat_has_capability.argtypes = [vp, i32]
        L.ei_seat_has_capability.restype = i32
        L.ei_device_has_capability.argtypes = [vp, i32]
        L.ei_device_has_capability.restype = i32
        L.ei_device_start_emulating.argtypes = [vp, u32]
        L.ei_device_pointer_motion_absolute.argtypes = [vp, dbl, dbl]
        L.ei_device_button_button.argtypes = [vp, u32, i32]
        L.ei_device_keyboard_key.argtypes = [vp, u32, i32]
        L.ei_device_frame.argtypes = [vp, u64]
        L.ei_now.argtypes = [vp]
        L.ei_now.restype = u64
        L.ei_device_get_region.argtypes = [vp, c.c_size_t]
        L.ei_device_get_region.restype = vp
        for name in ("ei_region_get_x", "ei_region_get_y", "ei_region_get_width", "ei_region_get_height"):
            getattr(L, name).argtypes = [vp]
            getattr(L, name).restype = u32
        L.ei_disconnect.argtypes = [vp]
        L.ei_unref.argtypes = [vp]
        L.ei_unref.restype = vp
        # variadic: ei_seat_bind_capabilities(seat, cap, ..., NULL)

    def _event_name(self, event_type: int) -> str:
        return self.ev_names.get(event_type, f"event_{event_type}")

    def _caps(self, dev: int) -> list[int]:
        return [cap for cap in CAP_BITS if self.L.ei_device_has_capability(ctypes.c_void_p(dev), cap)]

    def _seat_caps(self, seat: int) -> list[int]:
        return [cap for cap in CAP_BITS if self.L.ei_seat_has_capability(ctypes.c_void_p(seat), cap)]

    def connect(self) -> None:
        bus = self.Gio.bus_get_sync(self.Gio.BusType.SESSION, None)
        params = self.GLib.Variant("(i)", (3,))
        ret, fdl = bus.call_with_unix_fd_list_sync(
            "org.kde.KWin",
            "/org/kde/KWin/EIS/RemoteDesktop",
            "org.kde.KWin.EIS.RemoteDesktop",
            "connectToEIS",
            params,
            self.GLib.VariantType("(hi)"),
            self.Gio.DBusCallFlags.NONE,
            5000,
            None,
            None,
        )
        index, cookie = ret.unpack()
        if index < 0:
            raise dq.CheckFailed(f"KWin connectToEIS returned invalid fd index {index}")
        self.bus = bus
        self._fdl = fdl
        self.fd = fdl.get(index)
        self.cookie = int(cookie)
        ei = self.L.ei_new_sender(None)
        if not ei:
            raise dq.CheckFailed("ei_new_sender returned NULL")
        self.L.ei_configure_name(ctypes.c_void_p(ei), b"rustos-qa-sdl")
        rc = self.L.ei_setup_backend_fd(ctypes.c_void_p(ei), int(self.fd))
        if rc < 0:
            raise dq.CheckFailed(f"ei_setup_backend_fd failed rc={rc}")
        self.ei = ei
        self.efd = int(self.L.ei_get_fd(ctypes.c_void_p(ei)))

    def _handle(self, event_type: int, name: str, event: int) -> None:
        L = self.L
        self.events_seen.append(name)
        if name == "EI_EVENT_SEAT_ADDED" or event_type == 3:
            seat = int(L.ei_event_get_seat(ctypes.c_void_p(event)))
            caps = self._seat_caps(seat)
            # Bind absolute pointer, button and keyboard only; NULL terminates.
            L.ei_seat_bind_capabilities(
                ctypes.c_void_p(seat),
                ctypes.c_int(CAP_POINTER_ABSOLUTE),
                ctypes.c_int(CAP_BUTTON),
                ctypes.c_int(CAP_KEYBOARD),
                ctypes.c_int(0),
            )
            self.seat_caps = caps
        elif name == "EI_EVENT_DEVICE_ADDED" or event_type == 5:
            dev = int(L.ei_event_get_device(ctypes.c_void_p(event)))
            caps = self._caps(dev)
            if CAP_POINTER_ABSOLUTE in caps or 1 in caps:
                self.pointer_dev = dev
                self.pointer_caps = caps
                reg = int(L.ei_device_get_region(ctypes.c_void_p(dev), 0) or 0)
                if reg:
                    self.pointer_region = (
                        int(L.ei_region_get_x(ctypes.c_void_p(reg))),
                        int(L.ei_region_get_y(ctypes.c_void_p(reg))),
                        int(L.ei_region_get_width(ctypes.c_void_p(reg))),
                        int(L.ei_region_get_height(ctypes.c_void_p(reg))),
                    )
            if CAP_KEYBOARD in caps:
                self.keyboard_dev = dev
                self.keyboard_caps = caps
        elif name == "EI_EVENT_DEVICE_RESUMED" or event_type == 8:
            dev = int(L.ei_event_get_device(ctypes.c_void_p(event)))
            caps = self._caps(dev)
            self.next_seq += 1
            L.ei_device_start_emulating(ctypes.c_void_p(dev), self.next_seq)
            if CAP_POINTER_ABSOLUTE in caps or 1 in caps:
                self.pointer_resumed = True
                self.pointer_dev = dev
                self.pointer_caps = caps
            if CAP_KEYBOARD in caps:
                self.keyboard_resumed = True
                self.keyboard_dev = dev
                self.keyboard_caps = caps
        elif name == "EI_EVENT_DEVICE_PAUSED" or event_type == 7:
            dev = int(L.ei_event_get_device(ctypes.c_void_p(event)))
            if dev == self.pointer_dev:
                self.pointer_resumed = False
            if dev == self.keyboard_dev:
                self.keyboard_resumed = False
        elif name == "EI_EVENT_DEVICE_REMOVED" or event_type == 6:
            dev = int(L.ei_event_get_device(ctypes.c_void_p(event)))
            if dev == self.pointer_dev:
                self.pointer_resumed = False
            if dev == self.keyboard_dev:
                self.keyboard_resumed = False
        elif name == "EI_EVENT_DISCONNECT" or event_type == 2:
            self.disconnected = True
            self.disconnect_detail = f"KWin EIS disconnected ({', '.join(self.events_seen[-6:])})"

    def _drain(self) -> int:
        assert self.ei is not None
        got = 0
        L = self.L
        while True:
            ev = L.ei_get_event(ctypes.c_void_p(self.ei))
            if not ev:
                break
            got += 1
            try:
                et = int(L.ei_event_get_type(ctypes.c_void_p(ev)))
                self._handle(et, self._event_name(et), int(ev))
            finally:
                L.ei_event_unref(ctypes.c_void_p(ev))
        return got

    def pump_once(self, timeout_s: float) -> int:
        assert self.ei is not None
        got = 0
        try:
            readable, _, _ = select.select([self.efd], [], [], max(0.0, timeout_s))
        except (OSError, ValueError):
            readable = []
        if readable:
            self.L.ei_dispatch(ctypes.c_void_p(self.ei))
        got += self._drain()
        return got

    def wait_ready(self, timeout_s: float) -> None:
        deadline = time.monotonic() + timeout_s
        while time.monotonic() < deadline:
            if self.disconnected:
                raise dq.CheckFailed(self.disconnect_detail or "KWin EIS disconnected before devices became ready")
            if self.pointer_resumed and self.keyboard_resumed:
                return
            self.pump_once(0.1)
        raise dq.CheckFailed(
            "KWin EIS devices not resumed: "
            f"pointer={self.pointer_resumed} caps={self.pointer_caps}, "
            f"keyboard={self.keyboard_resumed} caps={self.keyboard_caps}, events={self.events_seen[-12:]}"
        )

    def _frame(self, dev: int) -> None:
        assert self.ei is not None
        self.L.ei_device_frame(ctypes.c_void_p(dev), int(self.L.ei_now(ctypes.c_void_p(self.ei))))

    def move_abs(self, x: int, y: int) -> None:
        if self.pointer_dev is None or not self.pointer_resumed:
            raise dq.CheckFailed("EIS absolute pointer is not resumed")
        self.L.ei_device_pointer_motion_absolute(
            ctypes.c_void_p(self.pointer_dev), ctypes.c_double(float(x)), ctypes.c_double(float(y))
        )
        self._frame(self.pointer_dev)

    def button(self, pressed: bool) -> None:
        if self.pointer_dev is None or not self.pointer_resumed:
            raise dq.CheckFailed("EIS pointer is not resumed for button event")
        self.L.ei_device_button_button(
            ctypes.c_void_p(self.pointer_dev), ctypes.c_uint32(BTN_LEFT), ctypes.c_int(1 if pressed else 0)
        )
        self._frame(self.pointer_dev)

    def click(self, hold_s: float = 0.08) -> None:
        self.button(True)
        time.sleep(hold_s)
        self.button(False)

    def key(self, code: int, pressed: bool) -> None:
        if self.keyboard_dev is None or not self.keyboard_resumed:
            raise dq.CheckFailed("EIS keyboard is not resumed")
        self.L.ei_device_keyboard_key(
            ctypes.c_void_p(self.keyboard_dev), ctypes.c_uint32(code), ctypes.c_int(1 if pressed else 0)
        )
        self._frame(self.keyboard_dev)

    def tap_key(self, code: int, gap_s: float = 0.055) -> None:
        self.key(code, True)
        time.sleep(gap_s)
        self.key(code, False)
        time.sleep(0.035)

    def close(self) -> None:
        if self.ei is not None:
            try:
                self.L.ei_disconnect(ctypes.c_void_p(self.ei))
            except Exception:
                pass
            try:
                self.L.ei_unref(ctypes.c_void_p(self.ei))
            except Exception:
                pass
            self.ei = None
        if self.bus is not None and self.cookie >= 0 and self.Gio is not None and self.GLib is not None:
            try:
                self.bus.call_sync(
                    "org.kde.KWin",
                    "/org/kde/KWin/EIS/RemoteDesktop",
                    "org.kde.KWin.EIS.RemoteDesktop",
                    "disconnect",
                    self.GLib.Variant("(i)", (self.cookie,)),
                    None,
                    self.Gio.DBusCallFlags.NONE,
                    1000,
                    None,
                )
            except Exception:
                pass
            self.cookie = -1


def cursor_near(
    shot: dq.Shot,
    target_x: int,
    target_y: int,
    width: int,
    height: int,
    bottom_background: Optional[dq.Shot] = None,
) -> tuple[int, int, str]:
    """Verify the guest cursor mask at target or one pixel around it.

    SDL/QEMU translates host logical pointer coordinates into virtio-tablet
    coordinates; depending on rounding the decoded guest pixel can be one
    pixel off.  We report the exact decoded pixel and require it inside the
    target control; the mask itself is verified antialias pixel-exact.
    """
    offsets = [
        (0, 0),
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, 1),
        (-1, 1),
        (1, -1),
    ]
    failures: list[str] = []
    for dx, dy in offsets:
        cx, cy = target_x + dx, target_y + dy
        if not (0 <= cx < width and 0 <= cy < height):
            continue
        background = bottom_background if cy >= height - 3 else None
        try:
            mask = dq.verify_cursor_mask(shot, cx, cy, background=background)
        except dq.CheckFailed as exc:
            failures.append(f"{cx},{cy}: {exc}")
            continue
        return cx, cy, f"guest cursor decoded at ({cx},{cy}) for requested ({target_x},{target_y}), offset=({dx},{dy}); {mask}"
    raise dq.CheckFailed(
        f"{shot.name}: cursor mask not found within +/-1 px of ({target_x},{target_y}); first failure={failures[0] if failures else 'none'}"
    )


def kwin_window_items(
    bus: Any, out_dir: Path, klog_path: Path, tag: str
) -> list[str]:
    """Run a tiny KWin scripting query and return QA_SDL_WIN_ITEM records."""
    script_path = out_dir / f"kwin-windows-{tag}.js"
    script_path.write_text(
        'console.log("QA_SDL_WINDOWS_BEGIN");\n'
        "for (var i in workspace.stackingOrder) {\n"
        "  var w = workspace.stackingOrder[i];\n"
        '  console.log("QA_SDL_WIN_ITEM " + w.caption + "|" + w.resourceClass + "|" + w.frameGeometry.x + "," + w.frameGeometry.y + "," + w.frameGeometry.width + "x" + w.frameGeometry.height + "|" + (w.active ? "active" : "inactive"));\n'
        "}\n"
        'console.log("QA_SDL_WINDOWS_END");\n',
        encoding="utf-8",
    )
    try:
        bus.call_sync(
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting",
            "loadScript",
            GLib.Variant("(s)", (str(script_path),)),
            GLib.VariantType("(i)"),
            Gio.DBusCallFlags.NONE,
            4000,
            None,
        )
        bus.call_sync(
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting",
            "start",
            None,
            None,
            Gio.DBusCallFlags.NONE,
            4000,
            None,
        )
    except Exception as exc:
        raise dq.CheckFailed(f"KWin scripting load/start failed: {type(exc).__name__}: {exc}") from exc
    for _ in range(14):
        time.sleep(0.12)
        try:
            lines = klog_path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        starts = [i for i, line in enumerate(lines) if "QA_SDL_WINDOWS_BEGIN" in line]
        if not starts:
            continue
        block = lines[starts[-1]:]
        items: list[str] = []
        ended = False
        for line in block[1:]:
            if "QA_SDL_WINDOWS_END" in line:
                ended = True
                break
            if "QA_SDL_WIN_ITEM" in line:
                items.append(line.split("QA_SDL_WIN_ITEM", 1)[1].strip())
        if ended:
            return items
    raise dq.CheckFailed(f"KWin script did not log a window block for tag {tag}; log tail={klog_path.read_text(errors='replace')[-700:] if klog_path.exists() else ''}")


def find_qemu_window(items: list[str]) -> Optional[dict[str, Any]]:
    for item in items:
        parts = item.split("|")
        if len(parts) >= 4 and "RustOS VM" in parts[0] and "qemu" in parts[1].lower():
            return {
                "caption": parts[0],
                "resource": parts[1],
                "geometry": parts[2],
                "active": parts[3] == "active",
                "raw": item,
            }
    return None


def parse_args(argv: Optional[list[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Isolated real SDL/Wayland RustOS GUI acceptance helper")
    parser.add_argument("--image-copy", required=True)
    parser.add_argument("--runtime", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--result", required=True)
    parser.add_argument("--ovmf", required=True)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--socket-name", required=True)
    parser.add_argument("--width", type=int, default=1280)
    parser.add_argument("--height", type=int, default=800)
    parser.add_argument("--boot-timeout", type=float, default=120.0)
    parser.add_argument("--event-timeout", type=float, default=20.0)
    parser.add_argument("--exit-timeout", type=float, default=25.0)
    return parser.parse_args(argv)


def main(argv: Optional[list[str]] = None) -> int:
    args = parse_args(argv)
    out = Path(args.out).resolve()
    runtime = Path(args.runtime).resolve()
    result_path = Path(args.result).resolve()
    out.mkdir(parents=True, exist_ok=True)
    runtime.mkdir(parents=True, exist_ok=True)
    result: dict[str, Any] = {
        "status": "failed",
        "error": None,
        "checks": [],
        "boot": None,
        "environment": {
            "helper": str(Path(__file__).resolve()),
            "python": sys.executable,
            "kwin_wayland": shutil.which("kwin_wayland"),
            "libei": "libei.so.1",
            "sdl_video_driver": "wayland",
            "socket_name": args.socket_name,
            "width": args.width,
            "height": args.height,
        },
    }
    blocker = preflight()
    if blocker:
        result["status"] = "blocked"
        result["error"] = blocker
        write_result(result_path, result)
        print(f"[sdl] BLOCKED: {blocker}", flush=True)
        return 3

    work = runtime / "wayland-session"
    run_dir = runtime / "run"
    for sub in (run_dir, work / "cfg", work / "data", work / "cache"):
        sub.mkdir(parents=True, exist_ok=True)
    os.chmod(run_dir, 0o700)
    # Isolate every environment variable that SDL/KWin/GLib may consult.  The
    # private DBUS_SESSION_BUS_ADDRESS supplied by dbus-run-session stays.
    os.environ.update(
        {
            "XDG_RUNTIME_DIR": str(run_dir),
            "XDG_CONFIG_HOME": str(work / "cfg"),
            "XDG_DATA_HOME": str(work / "data"),
            "XDG_CACHE_HOME": str(work / "cache"),
            "HOME": str(work),
            "XDG_CURRENT_DESKTOP": "KDE",
            "XDG_SESSION_TYPE": "wayland",
            "WAYLAND_DISPLAY": args.socket_name,
            "SDL_VIDEODRIVER": "wayland",
            "SDL_MOUSE_RELATIVE_MODE_WARP": "0",
        }
    )
    os.environ.pop("DISPLAY", None)
    os.environ.pop("WAYLAND_SOCKET", None)

    log = mq.CheckLog()
    klog_path = out / "kwin.log"
    klog_file = None
    kwin: Optional[subprocess.Popen[bytes]] = None
    boot: Optional[mq.MVPBoot] = None
    ei: Optional[EiHost] = None
    error: Optional[str] = None
    boot_meta: Optional[dict[str, Any]] = None
    try:
        klog_file = klog_path.open("wb")
        kwin = subprocess.Popen(
            [
                "kwin_wayland",
                "--virtual",
                "--socket",
                args.socket_name,
                "--no-lockscreen",
                "--width",
                str(args.width),
                "--height",
                str(args.height),
                "--no-global-shortcuts",
            ],
            env=os.environ.copy(),
            stdin=subprocess.DEVNULL,
            stdout=klog_file,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        sock = run_dir / args.socket_name
        deadline = time.monotonic() + 12.0
        while not sock.exists() and time.monotonic() < deadline:
            if kwin.poll() is not None:
                raise dq.CheckFailed(
                    f"kwin_wayland exited rc={kwin.returncode} before Wayland socket; log={klog_path.read_text(errors='replace')[-1000:]}"
                )
            time.sleep(0.1)
        if not sock.exists():
            raise dq.CheckFailed(f"kwin_wayland did not create {sock} within 12s")
        print(f"[sdl] private KWin Wayland socket ready: {sock}", flush=True)

        qargs = argparse.Namespace(
            qemu=args.qemu,
            event_timeout=args.event_timeout,
            exit_timeout=args.exit_timeout,
            boot_timeout=args.boot_timeout,
            keep_temp=False,
        )
        cfg = mq.BootConfig(
            machine="q35",
            ram_mb=512,
            vgamem_mb=4,
            tablet=True,
            extra_args=["-name", "RustOS VM"],
            display="sdl,gl=off,show-cursor=off,full-screen=on",
            env={
                "SDL_VIDEODRIVER": "wayland",
                "SDL_MOUSE_RELATIVE_MODE_WARP": "0",
                "WAYLAND_DISPLAY": args.socket_name,
            },
        )
        boot = mq.MVPBoot(
            args=qargs,
            image_copy=Path(args.image_copy).resolve(),
            ovmf=Path(args.ovmf).resolve(),
            qemu_version="host-qemu",
            profile="start-menu-sdl-wayland",
            label="sdl-wayland",
            boot_dir=out / "qemu-boot",
            runtime_dir=runtime / "qemu-runtime",
            config=cfg,
        )
        boot.start()
        print(f"[sdl] QEMU SDL/Wayland started pid={boot.proc.pid}", flush=True)
        time.sleep(0.35)
        if boot.proc.poll() is not None:
            raise dq.CheckFailed(
                f"QEMU exited early rc={boot.proc.returncode}; log={boot.qemu_log.read_text(errors='replace')[-1200:]}"
            )
        log.check(
            "sdl_wayland_qemu_process_alive",
            lambda: f"QEMU pid {boot.proc.pid} alive after SDL/Wayland startup",
        )
        gop, desktop = mq.wait_desktop(
            log, boot, expect_tablet=True, home_persistent=False, home_items=0
        )
        width, height = gop
        mq.require((width, height) == (args.width, args.height), f"GOP {gop} != configured {args.width}x{args.height}")

        def backend_loaded() -> str:
            assert boot is not None and boot.proc is not None
            pid = boot.proc.pid
            maps = Path(f"/proc/{pid}/maps").read_text(encoding="utf-8", errors="replace")
            mq.require("libSDL2" in maps, f"QEMU pid {pid} has no libSDL2 mapping: SDL display not loaded")
            mq.require("libwayland-client" in maps, f"QEMU pid {pid} has no libwayland-client mapping: SDL did not use Wayland")
            raw_env = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
            env_map: dict[str, str] = {}
            for item in raw_env:
                if b"=" in item:
                    key, value = item.split(b"=", 1)
                    env_map[key.decode("utf-8", "replace")] = value.decode("utf-8", "replace")
            mq.require(env_map.get("SDL_VIDEODRIVER") == "wayland", f"QEMU SDL_VIDEODRIVER={env_map.get('SDL_VIDEODRIVER')!r}, expected strict wayland")
            mq.require(env_map.get("WAYLAND_DISPLAY") == args.socket_name, f"QEMU WAYLAND_DISPLAY={env_map.get('WAYLAND_DISPLAY')!r}, expected private {args.socket_name!r}")
            mq.require("DISPLAY" not in env_map, "DISPLAY leaked into isolated QEMU environment; X11 fallback would be possible")
            sdl_lines = [line for line in maps.splitlines() if "libSDL2" in line or "libwayland-client" in line]
            libs = sorted({line.split()[-1].split("/")[-1] for line in sdl_lines})
            return (
                f"QEMU pid {pid}: loaded {libs}; SDL_VIDEODRIVER=wayland; "
                f"WAYLAND_DISPLAY={args.socket_name}; DISPLAY absent"
            )

        log.check("sdl_wayland_backend_loaded_in_real_qemu", backend_loaded)
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        window_box: dict[str, Any] = {}

        def real_window() -> str:
            items = kwin_window_items(bus, out, klog_path, "initial")
            win = find_qemu_window(items)
            mq.require(win is not None, f"KWin does not list the QEMU RustOS window; stackingOrder items={items}")
            expected_geometry = f"0,0,{width}x{height}"
            mq.require(
                win["geometry"] == expected_geometry,
                f"real SDL window geometry {win['geometry']!r} != full-screen {expected_geometry!r}",
            )
            window_box["initial"] = win
            return (
                f"KWin window caption={win['caption']!r}, class={win['resource']!r}, "
                f"geometry={win['geometry']}, active={win['active']}"
            )

        log.check("kwin_lists_real_qemu_sdl_wayland_window", real_window)

        def eis_ready() -> str:
            nonlocal ei
            ei = EiHost()
            ei.connect()
            ei.wait_ready(min(10.0, max(3.0, args.event_timeout)))
            mq.require(ei.pointer_resumed, "KWin EIS absolute pointer did not resume")
            mq.require(ei.keyboard_resumed, "KWin EIS keyboard did not resume")
            mq.require(
                ei.pointer_region == (0, 0, width, height),
                f"KWin EIS pointer region {ei.pointer_region} != (0,0,{width},{height})",
            )
            return (
                f"KWin RemoteDesktop EIS: pointer caps={ei.pointer_caps} resumes={ei.pointer_resumed} region={ei.pointer_region}; "
                f"keyboard caps={ei.keyboard_caps} resumes={ei.keyboard_resumed}; started emulating seq={ei.next_seq}"
            )

        log.check("kwin_eis_host_pointer_keyboard_ready", eis_ready)
        assert ei is not None
        sx, sy, sw, sh = mq.start_visual_rect(width, height)
        hx, hy, hw, hh = mq.start_hit_rect(width, height)
        visual = (sx, sy, sw, sh)
        bottom_edge = (sx + sw // 2, height - 1)
        mx, my, mw, mh = mq.menu_rect_for(width, height)
        footer = mq.menu_footer_rect(width, height)
        footer_c = mq.rect_center(footer)
        old_cursor = mq.cursor_clip_box(width // 2, height // 2, width, height)
        clock = mq.clock_box(width, height)
        hint_allow = (max(0, sx - 80), max(0, sy - 36), sw + 160, 28)
        cursor_boxes: dict[str, tuple[int, int, int]] = {}
        opened_box: dict[str, dq.Shot] = {}
        opened_mark_box: dict[str, int] = {}

        def host_focus_and_start_hover() -> str:
            # A real host click at the centre activates the SDL window on KWin.
            ei.move_abs(width // 2, height // 2)
            time.sleep(0.18)
            ei.click(hold_s=0.08)
            time.sleep(0.20)
            items = kwin_window_items(bus, out, klog_path, "after-focus")
            win = find_qemu_window(items)
            mq.require(win is not None, f"QEMU window vanished from KWin after EIS click: {items}")
            mq.require(win["active"], f"QEMU SDL window is not active after real host EIS click: {win}")
            # Move the real host pointer to the bottom row of Start.
            ei.move_abs(*bottom_edge)
            time.sleep(0.28)
            shot = boot.screenshot("sdl-host-pointer-start-bottom-hover", settle_s=0.05)
            detail = dq.verify_shot(shot, expected=gop)
            ax, ay, cdetail = cursor_near(shot, bottom_edge[0], bottom_edge[1], width, height, desktop)
            mq.require(hx <= ax < hx + hw and hy <= ay < hy + hh, f"guest cursor decoded at {(ax,ay)} outside Start hit rect {(hx,hy,hw,hh)}")
            new_cursor = mq.cursor_clip_box(ax, ay, width, height)
            old_changed = dq.count_diff(desktop, shot, region=old_cursor, stop_at=1)
            mq.require(old_changed >= 1, "real SDL Wayland pointer: old centre cursor was not erased")
            face = mq.count_diff_excluding(desktop, shot, visual, [new_cursor], stop_at=200)
            mq.require(face >= 200, f"real SDL Wayland pointer: Start face changed only {face} px")
            unexpected, sample = mq.diff_outside(desktop, shot, [old_cursor, new_cursor, visual, hint_allow, clock])
            mq.require(unexpected == 0, f"real SDL Wayland pointer changed {unexpected} stray px; first={sample}")
            cursor_boxes["bottom_edge"] = (ax, ay, mq.cursor_clip_box(ax, ay, width, height))
            return (
                f"{detail}; {cdetail}; QEMU window active={win['active']} geometry={win['geometry']}; "
                f"Start face hover {face} px, old centre cursor erased, 0 stray px"
            )

        log.check("sdl_host_pointer_bottom_edge_hovers_start", host_focus_and_start_hover)

        def open_menu_from_bottom_edge() -> str:
            mark = boot.serial.mark()
            ei.button(True)
            time.sleep(0.10)
            ei.button(False)
            boot.serial.wait_for("[menu] open", args.event_timeout, start=mark)
            time.sleep(0.16)
            seg = boot.serial.text_since(mark)
            mq.require(seg.count("[menu] open") == 1, f"host click opened menu {seg.count('[menu] open')} times")
            opened = boot.screenshot("sdl-host-pointer-start-menu-open", settle_s=0.05)
            detail = dq.verify_shot(opened, expected=gop)
            ax, ay, cdetail = cursor_near(opened, bottom_edge[0], bottom_edge[1], width, height, desktop)
            mq.require(hx <= ax < hx + hw and hy <= ay < hy + hh, f"menu-open cursor {(ax,ay)} outside Start hit rect")
            # Compare against the clean desktop; cursor differs only in the
            # bottom row, covered by allowing both cursor footprints.
            old_box = cursor_boxes.get("bottom_edge", (ax, ay, mq.cursor_clip_box(ax, ay, width, height)))[2]
            # Desktop reference includes the centre cursor, which overlaps the
            # top of the menu rectangle; exclude its footprint.
            diff = mq.count_diff_excluding(desktop, opened, (mx, my, mw, mh), [old_cursor], stop_at=mw * mh)
            mq.require(diff >= (mw * mh * 9) // 10, f"real SDL menu painted only {diff}/{mw * mh} px")
            opened_box["shot"] = opened
            opened_mark_box["mark"] = mark
            cursor_boxes["bottom_edge_menu_open"] = (ax, ay, mq.cursor_clip_box(ax, ay, width, height))
            return detail + f"; {cdetail}; real host click at {bottom_edge} produced exactly one [menu] open, menu {diff}/{mw * mh} px"

        log.check("sdl_host_click_bottom_edge_start_opens_menu", open_menu_from_bottom_edge)
        opened = opened_box["shot"]
        menu_mark = opened_mark_box["mark"]

        closed_box: dict[str, dq.Shot] = {}

        def lowest_row_and_back() -> str:
            # Move host pointer from Start bottom edge to Task Manager footer
            # (lowest interactive row), then to the top search pill, back to
            # the footer, and finally back to Start bottom edge.
            seg_before = boot.serial.text_since(menu_mark)
            ei.move_abs(*footer_c)
            time.sleep(0.30)
            footer_shot = boot.screenshot("sdl-host-pointer-footer-hover", settle_s=0.05)
            dq.verify_shot(footer_shot, expected=gop)
            ax, ay, cdetail = cursor_near(footer_shot, footer_c[0], footer_c[1], width, height)
            fx, fy, fw, fh = footer
            mq.require(fx <= ax < fx + fw and fy <= ay < fy + fh, f"host pointer decoded at {(ax,ay)} outside lowest menu row {footer}")
            new_cursor = mq.cursor_clip_box(ax, ay, width, height)
            changed_footer = mq.count_diff_excluding(opened, footer_shot, footer, [new_cursor])
            area = fw * fh
            mq.require(changed_footer >= int(area * 0.60), f"real SDL footer hover changed {changed_footer}/{area} px")
            mq.require("[menu] closed" not in boot.serial.text_since(menu_mark), "menu closed while moving to lowest row")
            # Top of the menu: the search pill must show hover feedback.
            search_rect = mq.menu_search_rect(width, height)
            search_c = mq.rect_center(search_rect)
            ei.move_abs(*search_c)
            time.sleep(0.30)
            top_shot = boot.screenshot("sdl-host-pointer-search-pill-hover", settle_s=0.05)
            dq.verify_shot(top_shot, expected=gop)
            sx2, sy2, cdetail_top = cursor_near(top_shot, search_c[0], search_c[1], width, height)
            new_cursor_top = mq.cursor_clip_box(sx2, sy2, width, height)
            changed_top = mq.count_diff_excluding(opened, top_shot, search_rect, [new_cursor_top])
            top_area = search_rect[2] * search_rect[3]
            mq.require(changed_top >= int(top_area * 0.50), f"real SDL search pill hover changed {changed_top}/{top_area} px")
            mq.require("[menu] closed" not in boot.serial.text_since(menu_mark), "menu closed while hovering search pill")
            # Back to the lowest row: hover feedback must return.
            ei.move_abs(*footer_c)
            time.sleep(0.30)
            back_footer = boot.screenshot("sdl-host-pointer-footer-return", settle_s=0.05)
            dq.verify_shot(back_footer, expected=gop)
            ax2, ay2, cdetail_back = cursor_near(back_footer, footer_c[0], footer_c[1], width, height)
            new_cursor_back = mq.cursor_clip_box(ax2, ay2, width, height)
            changed_back = mq.count_diff_excluding(opened, back_footer, footer, [new_cursor_back])
            mq.require(changed_back >= int(area * 0.60), f"real SDL footer hover after return changed {changed_back}/{area} px")
            mq.require("[menu] closed" not in boot.serial.text_since(menu_mark), "menu closed while returning to lowest row")
            # Back to Start bottom edge with menu still open.
            ei.move_abs(*bottom_edge)
            time.sleep(0.30)
            at_start = boot.screenshot("sdl-host-pointer-menu-open-start-return", settle_s=0.05)
            dq.verify_shot(at_start, expected=gop)
            ax3, ay3, cdetail_start = cursor_near(at_start, bottom_edge[0], bottom_edge[1], width, height, desktop)
            mq.require("[menu] closed" not in boot.serial.text_since(menu_mark), "menu closed while returning to Start")
            # Screen with open menu + hovered Start must match the opening shot;
            # allow ±1 decoded cursor boxes, hint box and clock.
            open_cursor = opened_mark_box.get("guest_cursor", cursor_boxes["bottom_edge_menu_open"][2])
            start_cursor = mq.cursor_clip_box(ax3, ay3, width, height)
            unexpected, sample = mq.diff_outside(opened, at_start, [open_cursor, start_cursor, hint_allow, clock])
            mq.require(unexpected == 0, f"real SDL return to Start differs from opening screen in {unexpected} px; first={sample}")
            # Second real host click on bottom-edge Start closes the menu.
            mark = boot.serial.mark()
            ei.button(True)
            time.sleep(0.10)
            ei.button(False)
            boot.serial.wait_for("[menu] closed", args.event_timeout, start=mark)
            time.sleep(0.15)
            seg = boot.serial.text_since(mark)
            mq.require(seg.count("[menu] closed") == 1, f"second host click closed menu {seg.count('[menu] closed')} times")
            closed = boot.screenshot("sdl-host-pointer-menu-closed", settle_s=0.05)
            dq.verify_shot(closed, expected=gop)
            ax4, ay4, cdetail_closed = cursor_near(closed, bottom_edge[0], bottom_edge[1], width, height, desktop)
            restored = mq.count_diff_excluding(desktop, closed, (mx, my, mw, mh), [old_cursor], stop_at=1)
            mq.require(restored == 0, f"real SDL menu rectangle not restored after close: {restored} px")
            closed_box["shot"] = closed
            closed_box["mark"] = mark
            return (
                f"{cdetail}; footer hover {changed_footer}/{area} px; {cdetail_top}; search hover {changed_top}/{top_area} px; "
                f"{cdetail_back}; footer restored {changed_back}/{area} px; {cdetail_start}; opening screen restored; "
                f"{cdetail_closed}; second click closed menu once and menu rect restored exactly"
            )

        log.check("sdl_host_pointer_lowest_menu_row_top_and_back", lowest_row_and_back)

        def keyboard_and_terminal_mem() -> str:
            closed_shot = closed_box["shot"]
            mark = boot.serial.mark()
            # Real host keyboard Ctrl+Esc toggles Start menu.
            ei.key(KEY_LEFTCTRL, True)
            ei.key(KEY_ESC, True)
            time.sleep(0.07)
            ei.key(KEY_ESC, False)
            ei.key(KEY_LEFTCTRL, False)
            boot.serial.wait_for("[menu] open", args.event_timeout, start=mark)
            time.sleep(0.18)
            menu_kbd = boot.screenshot("sdl-host-keyboard-ctrl-esc-menu-open", settle_s=0.05)
            dq.verify_shot(menu_kbd, expected=gop)
            inner = (mx + mq.MENU_PAD_X, my + mq.MENU_PAD_X, mw - 2 * mq.MENU_PAD_X, mh - 80)
            inner_area = inner[2] * inner[3]
            changed = dq.count_diff(closed_shot, menu_kbd, region=inner, stop_at=inner_area)
            mq.require(changed >= (inner_area * 9) // 10, f"real host Ctrl+Esc menu changed only {changed}/{inner_area} opaque px")
            # Move the real host pointer to Terminal tile and click it.
            tile0 = mq.menu_tile_rect(width, height, 0)
            tile_c = mq.rect_center(tile0)
            ei.move_abs(*tile_c)
            time.sleep(0.30)
            tile_shot = boot.screenshot("sdl-host-pointer-tile0-hover", settle_s=0.05)
            dq.verify_shot(tile_shot, expected=gop)
            tx, ty, cdetail_tile = cursor_near(tile_shot, tile_c[0], tile_c[1], width, height)
            mq.require(tile0[0] <= tx < tile0[0] + tile0[2] and tile0[1] <= ty < tile0[1] + tile0[3], f"host pointer decoded at {(tx,ty)} outside Terminal tile {tile0}")
            tile_new_cursor = mq.cursor_clip_box(tx, ty, width, height)
            changed_tile = mq.count_diff_excluding(opened, tile_shot, tile0, [tile_new_cursor])
            tile_area = tile0[2] * tile0[3]
            mq.require(changed_tile >= int(tile_area * 0.50), f"real SDL tile0 hover changed {changed_tile}/{tile_area} px")
            mark2 = boot.serial.mark()
            ei.button(True)
            time.sleep(0.09)
            ei.button(False)
            boot.serial.wait_for("[wm] open Terminal", args.event_timeout, start=mark2)
            time.sleep(0.20)
            terminal = boot.screenshot("sdl-host-pointer-terminal-opened", settle_s=0.05)
            dq.verify_shot(terminal, expected=gop)
            mq.terminal_visible(terminal)
            # Tile activation closes the menu inside Ui::activate_result
            # without emitting Effect::MenuClosed; verify pixels instead.
            still_menu = mq.count_diff_excluding(desktop, terminal, (mx + 2, my + 2, 18, mh - 4), [old_cursor], stop_at=1)
            mq.require(still_menu == 0, f"real host tile click left Start menu strip painted: {still_menu} px differ from desktop")
            # Type "mem" + Enter through the real host keyboard (evdev codes).
            mark3 = boot.serial.mark()
            for code in (KEY_M, KEY_E, KEY_M):
                ei.tap_key(code)
                time.sleep(0.03)
            ei.tap_key(KEY_ENTER)
            boot.serial.wait_for("[term] cmd=mem", args.event_timeout, start=mark3)
            boot.serial.wait_regex(dq.FRAME_RE.pattern, args.event_timeout, start=mark3)
            boot.serial.wait_regex(dq.HEAP_RE.pattern, args.event_timeout, start=mark3)
            sample = dq.parse_mem_segment(boot.serial.text_since(mark3))
            mem_shot = boot.screenshot("sdl-terminal-mem-result", settle_s=0.05)
            dq.verify_shot(mem_shot, expected=gop)
            return (
                f"real host EIS keyboard Ctrl+Esc -> [menu] open ({changed}/{inner_area} opaque menu px); "
                f"{cdetail_tile}; tile hover {changed_tile}/{tile_area} px; real host click opened Terminal; "
                f"real host keyboard typed 'mem'+Enter -> frames free={sample['frames']['free']}, heap={sample['heap']['total_kib']} KiB"
            )

        log.check("sdl_host_keyboard_terminal_and_mem", keyboard_and_terminal_mem)

        def ctrl_q_clean_shutdown() -> str:
            assert boot is not None and boot.proc is not None
            mark = boot.serial.mark()
            ei.key(KEY_LEFTCTRL, True)
            ei.key(KEY_Q, True)
            time.sleep(0.08)
            try:
                ei.key(KEY_Q, False)
                ei.key(KEY_LEFTCTRL, False)
            except Exception:
                pass
            boot.serial.wait_regex(r"\[gui\] (?:quit|exit) requested", args.event_timeout, start=mark)
            boot.serial.wait_for("SHUTDOWN: ACPI S5 poweroff", args.event_timeout, start=mark)
            rc = boot.proc.wait(timeout=args.exit_timeout)
            boot.milestone("qemu_exited")
            mq.require(rc == 0, f"real SDL/Wayland QEMU exit code {rc}")
            return f"real host EIS keyboard Ctrl+Q -> [gui] quit requested -> ACPI S5 poweroff -> QEMU exit {rc}"

        log.check("sdl_host_keyboard_ctrl_q_clean_shutdown", ctrl_q_clean_shutdown)
    except mq.ProfileFailed as exc:
        error = str(exc)
    except mq.BlockedRun as exc:
        error = str(exc)
    except Exception as exc:
        error = f"{type(exc).__name__}: {exc}"
        traceback.print_exc()
    finally:
        if ei is not None:
            ei.close()
        if boot is not None:
            cleanup_started = time.monotonic()
            info = boot.cleanup()
            cleanup_elapsed = round(time.monotonic() - cleanup_started, 3)
            clean = (
                info.get("returncode") == 0
                and not info.get("terminated_by_cleanup")
                and not info.get("killed_by_cleanup")
            )
            if clean:
                log.checks.append(
                    {
                        "name": "qemu_cleanup_without_force",
                        "status": "PASS",
                        "detail": f"no forced cleanup, returncode=0, cleanup={cleanup_elapsed}s",
                        "elapsed_s": cleanup_elapsed,
                    }
                )
            else:
                detail = f"cleanup had to terminate QEMU: {info}"
                log.checks.append(
                    {
                        "name": "qemu_cleanup_without_force",
                        "status": "FAIL",
                        "detail": detail,
                        "elapsed_s": cleanup_elapsed,
                    }
                )
                if error is None:
                    error = detail
            boot_meta = boot.meta()
        if kwin is not None and kwin.poll() is None:
            try:
                os.killpg(kwin.pid, signal.SIGTERM)
                kwin.wait(timeout=1.5)
            except Exception:
                try:
                    os.killpg(kwin.pid, signal.SIGKILL)
                except Exception:
                    pass
        if klog_file is not None:
            try:
                klog_file.flush()
                klog_file.close()
            except OSError:
                pass
    result["checks"] = log.checks
    result["error"] = error
    result["boot"] = boot_meta
    statuses = [c["status"] for c in log.checks]
    passed = error is None and bool(statuses) and all(s == "PASS" for s in statuses)
    result["status"] = "passed" if passed else "failed"
    if not passed and error is None:
        failed = [c for c in log.checks if c["status"] == "FAIL"]
        result["error"] = failed[-1]["detail"] if failed else "no checks executed"
    write_result(result_path, result)
    print(
        f"[sdl] {result['status'].upper()}: {sum(s == 'PASS' for s in statuses)} PASS, "
        f"{sum(s == 'FAIL' for s in statuses)} FAIL, {len(statuses)} checks; error={result['error']!r}",
        flush=True,
    )
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
