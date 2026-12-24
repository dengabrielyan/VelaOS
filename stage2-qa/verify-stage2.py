#!/usr/bin/env python3
"""verify-stage2.py -- boot the Stage-2 image in QEMU+OVMF, drive the GUI with
the QEMU monitor, capture screendumps and assert the Stage-2 acceptance
markers.

Without --install nothing outside this directory is touched.  QEMU runs
exactly:

    qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \\
      -drive file=dist/rustos-stage2.img,format=raw,if=ide,index=0,\\
             snapshot=on,cache=none \\
      -net none -display none -no-reboot \\
      -serial unix:artifacts/serial.sock,server=on,wait=off \\
      -monitor unix:artifacts/monitor.sock,server=on,wait=off

Mouse and keyboard are driven through the QEMU monitor (`mouse_move`,
`mouse_button`, `sendkey`), never through guest-side hooks:

  * Start menu: move the mouse to the Start button and click it;
  * window focus + move: click the Files title bar and drag it;
  * terminal: click the Terminal menu item, type `dir` <Enter> and
    `run demo.exe` <Enter>.

Screendumps (PPM) are captured at the splash, desktop, open menu, dragged
window and terminal-output stages and checked to be valid P6 images of an
accepted GOP resolution (1920x1080, 1280x800, 1024x768 or 800x600), non-blank, with
multiple colours, and consecutive stages must differ by a meaningful pixel
count.

Serial markers (see --help / the README) prove the boot manager, kernel
banner, GUI desktop (or framebuffer console), terminal/shell command echo and
the ring-3 PE demo line with exit code 0.

The kernel profile is detected from the running image:

  gui          the GUI desktop came up (Start menu, windows, terminal)
  console      a text framebuffer console + shell (Stage-1 style kernel)
  placeholder  neither: the run is labelled and the GUI acceptance is NOT
               PROVEN

`--mode gui` is the acceptance mode: it fails unless the GUI markers are
present.  `--mode auto` (default) reports what was proven and prints the
summary with an explicit GUI-acceptance verdict.

With --install (never run on a non-GUI kernel) the ESP is written to
/dev/sda1, read back, and the REAL /dev/sda is booted the same way with the
same assertions; /dev/sda2's identity (PARTUUID, UUID, type, size) and the
GPT are compared before and after.  `--install --dry-run` performs the whole
preflight and stops before the write.
"""

import argparse
import hashlib
import os
import re
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SCRIPT = Path(__file__).resolve()
QA_DIR = SCRIPT.parent
DEFAULT_IMAGE = QA_DIR / "dist/rustos-stage2.img"
DEFAULT_ESP = QA_DIR / "dist/rustos-stage2-esp.img"
DEFAULT_SUMS = QA_DIR / "dist/SHA256SUMS"
DEFAULT_MANIFEST = QA_DIR / "dist/manifest.env"
DEFAULT_ARTIFACTS = QA_DIR / "artifacts"
DEFAULT_OVMF = Path("/usr/share/ovmf/OVMF.fd")

ESP_TYPE_GUID = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
MIN_ESP_BYTES = 128 * 1024 * 1024

ALLOWED_RESOLUTIONS = {(1920, 1080), (1280, 800), (1024, 768), (800, 600)}

GUI_SPLASH_RE = r"\[gui\] splash|GUI splash"
GUI_DESKTOP_RE = r"\[gui\] desktop ready|GUI desktop ready|desktop ready"
GUI_READY_RE = r"\[gui\] ready - poke|ready for input|desktop interactive"
CONSOLE_READY_RE = r"rustos> |shell ready|CONSOLE: framebuffer"


def die(msg):
    print("verify-stage2: error: " + msg, file=sys.stderr)
    raise SystemExit(2)


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_manifest(path):
    values = {}
    p = Path(path)
    if not p.is_file():
        return values
    for line in p.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        values[key] = value
    return values


# --------------------------------------------------------------------------
# PPM reading / analysis
# --------------------------------------------------------------------------


def read_ppm(path):
    data = Path(path).read_bytes()
    tokens = []
    i = 0
    while len(tokens) < 4:
        while i < len(data) and data[i : i + 1].isspace():
            i += 1
        if data[i : i + 1] == b"#":
            while i < len(data) and data[i : i + 1] != b"\n":
                i += 1
            continue
        start = i
        while i < len(data) and not data[i : i + 1].isspace():
            i += 1
        tokens.append(data[start:i])
    i += 1  # exactly one whitespace byte after maxval
    if tokens[0] != b"P6":
        raise ValueError("%s is not a P6 PPM (magic %r)" % (path, tokens[0]))
    width, height, maxval = int(tokens[1]), int(tokens[2]), int(tokens[3])
    if maxval != 255:
        raise ValueError("%s has unsupported maxval %d" % (path, maxval))
    pixels = data[i : i + width * height * 3]
    if len(pixels) != width * height * 3:
        raise ValueError(
            "%s is truncated: %d pixel bytes, expected %d"
            % (path, len(pixels), width * height * 3)
        )
    return width, height, pixels


def analyze_ppm(name, path):
    width, height, pixels = read_ppm(path)
    colors = set()
    non_blank = 0
    for off in range(0, len(pixels), 3):
        px = pixels[off : off + 3]
        colors.add(px)
        if px != b"\x00\x00\x00":
            non_blank += 1
    return {
        "name": name,
        "path": str(path),
        "width": width,
        "height": height,
        "unique_colors": len(colors),
        "non_blank": non_blank,
        "total": width * height,
        "pixels": pixels,
    }


def diff_pixels(a, b):
    pa, pb = a["pixels"], b["pixels"]
    if len(pa) != len(pb):
        return max(len(pa), len(pb)) // 3
    return sum(1 for off in range(0, len(pa), 3) if pa[off : off + 3] != pb[off : off + 3])


def pixel(shot, x, y):
    off = (y * shot["width"] + x) * 3
    return tuple(shot["pixels"][off : off + 3])


def count_color(shot, color):
    target = bytes(color)
    px = shot["pixels"]
    return sum(1 for off in range(0, len(px), 3) if px[off : off + 3] == target)


# --------------------------------------------------------------------------
# serial + monitor sockets
# --------------------------------------------------------------------------


class Serial:
    """Continuously drains the serial socket and keeps the whole log."""

    def __init__(self, sock, log_path):
        self.sock = sock
        self.data = bytearray()
        self.log_path = Path(log_path)
        self.log_path.parent.mkdir(parents=True, exist_ok=True)
        self.file = open(self.log_path, "wb")

    def pump(self):
        while True:
            ready, _, _ = select.select([self.sock], [], [], 0)
            if not ready:
                return
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                return
            if not chunk:
                return
            self.data += chunk
            self.file.write(chunk)
            self.file.flush()

    def mark(self):
        self.pump()
        return len(self.data)

    def _search(self, pattern, start):
        rx = re.compile(pattern.encode() if isinstance(pattern, str) else pattern,
                        re.MULTILINE)
        return rx.search(bytes(self.data[start:]))

    def wait_for(self, pattern, timeout, start=0, what=None):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump()
            if self._search(pattern, start):
                return True
            time.sleep(0.02)
        return False

    def wait_for_any(self, patterns, timeout, start=0):
        """patterns: [(name, regex)].  Returns the first matching name or None."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump()
            for name, pattern in patterns:
                if self._search(pattern, start):
                    return name
            time.sleep(0.02)
        return None

    def text(self):
        self.pump()
        return bytes(self.data).decode("utf-8", "replace")

    def close(self):
        self.pump()
        self.file.close()


class Monitor:
    def __init__(self, sock):
        self.sock = sock
        self.pending = bytearray()
        self.drain()

    def drain(self):
        while True:
            ready, _, _ = select.select([self.sock], [], [], 0)
            if not ready:
                return
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                return
            if not chunk:
                return
            self.pending += chunk

    def command(self, command, settle=0.12):
        self.drain()
        self.sock.sendall((command + "\n").encode())
        time.sleep(settle)
        self.drain()


def connect_unix(path, timeout=15.0, proc=None):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc is not None and proc.poll() is not None:
            raise RuntimeError(
                "QEMU exited (status %s) before creating %s"
                % (proc.returncode, path))
        sock = None
        try:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.connect(str(path))
            sock.setblocking(False)
            return sock
        except OSError:
            if sock is not None:
                sock.close()
            time.sleep(0.05)
    raise RuntimeError("could not connect to %s" % path)


# --------------------------------------------------------------------------
# key names for monitor sendkey
# --------------------------------------------------------------------------

KEY_NAMES = {
    " ": "spc",
    ".": "dot",
    ",": "comma",
    "/": "slash",
    "\\": "backslash",
    "-": "minus",
    "=": "equal",
    ";": "semicolon",
    "'": "apostrophe",
    "[": "bracket_left",
    "]": "bracket_right",
    "\n": "ret",
    "\t": "tab",
}
SHIFT_NAMES = {
    "_": "minus",
    ":": "semicolon",
    "!": "1",
    "@": "2",
    "#": "3",
    "$": "4",
    "%": "5",
    "^": "6",
    "&": "7",
    "*": "8",
    "(": "9",
    ")": "0",
    "+": "equal",
    '"': "apostrophe",
    "{": "bracket_left",
    "}": "bracket_right",
    "<": "comma",
    ">": "dot",
    "?": "slash",
    "|": "backslash",
    "~": "grave_accent",
}


def key_for_char(ch):
    if ch in KEY_NAMES:
        return KEY_NAMES[ch]
    if ch in SHIFT_NAMES:
        return "shift-" + SHIFT_NAMES[ch]
    if ch.isalpha():
        return ch.lower() if ch.islower() else "shift-" + ch.lower()
    if ch.isdigit():
        return ch
    raise ValueError("no QEMU key name for %r" % ch)


# --------------------------------------------------------------------------
# QEMU session
# --------------------------------------------------------------------------


class QemuSession:
    def __init__(self, args, drive_arg, artifacts, prefix):
        self.args = args
        self.artifacts = Path(artifacts)
        self.artifacts.mkdir(parents=True, exist_ok=True)
        self.prefix = prefix
        # AF_UNIX paths are limited to 108 bytes; the workspace path is long,
        # so the sockets live in a short-lived /tmp directory.
        self.socket_dir = Path(tempfile.mkdtemp(prefix="rustos-s2-"))
        self.serial_path = self.socket_dir / "serial.sock"
        self.monitor_path = self.socket_dir / "monitor.sock"
        self.log_path = self.artifacts / ("%s.log" % prefix.rstrip("-"))
        self.qemu_err_path = self.artifacts / ("%sqemu.err" % prefix)
        for p in (self.serial_path, self.monitor_path):
            try:
                os.unlink(p)
            except FileNotFoundError:
                pass
        self.argv = [
            args.qemu,
            "-machine", "q35",
            "-m", args.memory,
            "-bios", str(args.ovmf),
            "-drive", drive_arg,
            "-net", "none",
            "-display", "none",
            "-no-reboot",
            "-serial", "unix:%s,server=on,wait=off" % self.serial_path,
            "-monitor", "unix:%s,server=on,wait=off" % self.monitor_path,
        ]
        self.proc = None
        self.serial = None
        self.monitor = None
        self.cursor = None
        self.shots = {}

    # -- lifecycle --------------------------------------------------------
    def start(self):
        print("$ " + " ".join(self.argv), flush=True)
        self.err_file = open(self.qemu_err_path, "wb")
        self.proc = subprocess.Popen(self.argv, stdout=self.err_file,
                                    stderr=subprocess.STDOUT)
        self.serial = Serial(connect_unix(self.serial_path, proc=self.proc),
                             self.log_path)
        self.monitor = Monitor(connect_unix(self.monitor_path, proc=self.proc))

    def close(self):
        if self.serial is not None:
            self.serial.close()
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        if getattr(self, "err_file", None) is not None:
            self.err_file.close()
        shutil.rmtree(self.socket_dir, ignore_errors=True)

    def wait_exit(self, timeout):
        try:
            return self.proc.wait(timeout=timeout), False
        except subprocess.TimeoutExpired:
            return None, True

    # -- monitor ----------------------------------------------------------
    def cmd(self, command, settle=0.12):
        try:
            self.monitor.command(command, settle=settle)
        except BrokenPipeError:
            print("  note: QEMU already exited; monitor command %r skipped"
                  % command.split()[0], flush=True)

    def screendump(self, stage):
        if self.proc.poll() is not None:
            print("  note: QEMU already exited; no %s screenshot" % stage,
                  flush=True)
            return None
        path = self.artifacts / ("%s%s.ppm" % (self.prefix, stage))
        self.cmd("screendump %s" % path, settle=self.args.screendump_settle)
        if not path.is_file():
            die("QEMU screendump did not produce %s" % path)
        self.shots[stage] = path
        print("  screendump %-12s -> %s" % (stage, path), flush=True)
        return path

    # -- mouse ------------------------------------------------------------
    def cursor_limits(self):
        w, h = self.gop
        return w - 1, h - 1

    def clamp_cursor(self, x, y):
        mx, my = self.cursor_limits()
        return max(0, min(mx, x)), max(0, min(my, y))

    def move_mouse_delta(self, dx, dy):
        while dx or dy:
            sx = max(-100, min(100, dx))
            sy = max(-100, min(100, dy))
            self.cmd("mouse_move %d %d" % (sx, sy), settle=0.03)
            self.cursor = self.clamp_cursor(self.cursor[0] + sx,
                                           self.cursor[1] + sy)
            dx -= sx
            dy -= sy

    def move_mouse_to(self, x, y, settle=0.15):
        target = self.clamp_cursor(x, y)
        self.move_mouse_delta(target[0] - self.cursor[0],
                              target[1] - self.cursor[1])
        time.sleep(settle)

    def click(self, button=1):
        self.cmd("mouse_button %d" % button, settle=0.08)
        self.cmd("mouse_button 0", settle=0.12)

    # -- keyboard ---------------------------------------------------------
    def send_key(self, key, settle=0.06):
        self.cmd("sendkey %s" % key, settle=settle)

    def send_text(self, text, settle=0.05):
        for ch in text:
            self.send_key(key_for_char(ch), settle=settle)


# --------------------------------------------------------------------------
# markers
# --------------------------------------------------------------------------


def marker_specs(mode, placeholder):
    """Return [(id, regex, required, what)] for the profile."""
    specs = [
        ("boot-manager", r"RustOS Boot Manager", True,
         "boot-next started from the ESP"),
        ("kernel-banner", r"RustOS kernel(?:-v\d+)? v\d+\.\d+\.\d+",
         not placeholder,
         "the kernel EFI was loaded and started"),
    ]
    if mode == "gui":
        specs += [
            ("gui-splash", GUI_SPLASH_RE, False,
             "the GUI boot splash was painted"),
            ("gui-desktop", GUI_DESKTOP_RE, True,
             "the GUI desktop came up"),
            ("gui-ready", GUI_READY_RE, False,
             "the desktop is interactive"),
            ("start-menu", r"\[menu\] open|Start menu (open|opened)|menu opened",
             True, "the Start menu opened from a mouse click"),
            ("window-drag", r"\[wm\] drag end|window moved|drag end",
             True, "a window was focused and moved with the mouse"),
            ("terminal-echo", r"\[term\] cmd=|terminal command|"
                             r"rustos> (dir|run )",
             True, "terminal commands were echoed"),
            ("pe-demo", r"Hello from a real PE32\+ \.exe|hello from demo\.exe|"
                        r"demo\.exe.*(ExitProcess|exit)",
             not placeholder,
             "the PE demo produced its output line"),
            ("pe-exit", r"ExitProcess\(0\)|exited with code 0|exit code 0",
             not placeholder, "the PE demo exited with code 0"),
            ("shutdown", r"\[gui\] exit requested|SHUTDOWN: ACPI S5|ACPI S5",
             False, "the guest powered off"),
        ]
    elif mode == "console":
        specs += [
            # kernel-v3's COM1 mirror occasionally loses a line, so either
            # console init line counts; the console PPM proves the drawing.
            ("console", r"(?i)CONSOLE: (framebuffer|PS/2 keyboard)|"
                        r"framebuffer console|console ready",
             True, "the framebuffer console came up"),
            ("shell", r"rustos> ", True, "the shell prompt is reachable"),
            ("dir-output", r"Volume is|Directory of ", True,
             "the dir command listed the FAT32 volume"),
            ("pe-demo", r"Hello from a real PE32\+ \.exe|hello from demo\.exe|"
                        r"demo\.exe.*(ExitProcess|exit)",
             True, "the PE demo produced its output line"),
            ("pe-exit", r"ExitProcess\(0\)|exited with code 0|exit code 0",
             True, "the PE demo exited with code 0"),
            ("shutdown", r"SHUTDOWN: ACPI S5|ACPI S5", False,
             "the guest powered off"),
        ]
    else:  # placeholder
        specs += [
            ("console", r"(?i)CONSOLE: framebuffer|framebuffer console|"
                        r"console ready|\[gui\] desktop ready",
             False, "a console or desktop appeared"),
        ]
    return specs


def check_markers(text, specs, strict, extra_required):
    rows = []
    ok = True
    for marker_id, pattern, required, what in specs:
        required = required or marker_id in extra_required or (
            strict and marker_id not in ("shutdown", "gui-splash", "gui-ready")
        )
        matched = re.search(pattern, text, re.MULTILINE) is not None
        if required and not matched:
            ok = False
        rows.append((marker_id, pattern, matched, required, what))
    return ok, rows


def report_markers(title, rows):
    print("== %s ==" % title)
    for marker_id, pattern, matched, required, what in rows:
        state = "OK     " if matched else ("MISSING" if required else "absent ")
        req = "required" if required else "optional"
        print("  %s %-13s %-6s /%s/  (%s)"
              % (state, marker_id, "", pattern, req))
        if not matched and not required:
            print("              note: optional marker for %r not found" % what)
        elif not matched:
            print("              expected: %s" % what)


# --------------------------------------------------------------------------
# geometry (mirrors rustos-gui/src/layout.rs for the standalone GUI)
# --------------------------------------------------------------------------


def gui_geometry(width, height, menu_items):
    # Mirrors rustos-gui/src/layout.rs + theme.rs (Tide metrics).
    panel_h = 48
    work_w, work_h = width, height - panel_h
    start_w, start_h = 36, 34
    search_w, search_gap = 170, 6
    cluster = start_w + search_gap + search_w
    start_x = (work_w - cluster) // 2
    start_y = work_h + 7
    start = (start_x + start_w // 2, start_y + start_h // 2)
    menu_w, menu_h = min(400, work_w), min(340, work_h)
    menu_x = (work_w - menu_w) // 2
    menu_y = max(0, work_h - menu_h - 10)

    def menu_item(index):
        pad, gap, tile_h, tiles_y = 20, 8, 58, 86
        tile_w = (menu_w - 2 * pad - gap * (menu_items - 1)) // menu_items
        return (menu_x + pad + index * (tile_w + gap) + tile_w // 2,
                menu_y + tiles_y + tile_h // 2)

    def clamp(v, lo, hi):
        return hi if hi < lo else max(lo, min(hi, v))

    def place(x, y, w, h):
        w = min(w, work_w)
        h = min(h, work_h)
        x = max(0, min(x, work_w - w))
        y = max(0, min(y, work_h - h))
        return (x, y, w, h)

    fw = clamp(work_w * 45 // 100, 420, 900)
    fh = clamp(work_h * 36 // 100, 240, 520)
    files = place(112 if work_w >= 1500 else 36, 56, fw, fh)
    files_title = (files[0] + files[2] // 2, files[1] + 1 + 10)
    tw = clamp(work_w * 45 // 100, 420, 900)
    th = clamp(work_h * 37 // 100, 250, 520)
    terminal = place(work_w - tw - 36, 56, tw, th)
    terminal_title = (terminal[0] + terminal[2] // 2, terminal[1] + 1 + 10)
    return {
        "start": start,
        "menu_item": menu_item(0),
        "menu_item_fn": menu_item,
        "menu_rect": (menu_x, menu_y, menu_w, menu_h),
        "files": files,
        "files_title": files_title,
        "terminal": terminal,
        "terminal_title": terminal_title,
        "work": (0, 0, width, work_h),
    }


def parse_xy(text, what):
    try:
        x, y = text.split(",")
        return int(x), int(y)
    except (ValueError, AttributeError):
        die("%s must be X,Y (got %r)" % (what, text))


# --------------------------------------------------------------------------
# scenario
# --------------------------------------------------------------------------


class ScenarioResult:
    def __init__(self):
        self.mode = None
        self.rows = []
        self.markers_ok = False
        self.shots = {}
        self.exit_code = None
        self.terminated = None
        self.resolution = None
        self.notes = []


def run_scenario(args, drive_arg, artifacts, prefix, requested_mode,
                 menu_choice=None):
    """Boot one image/disk, drive it, capture screenshots and markers."""
    result = ScenarioResult()
    sess = QemuSession(args, drive_arg, artifacts, prefix)
    sess.start()
    try:
        serial = sess.serial
        # ---- boot + resolution ------------------------------------------
        if not serial.wait_for(r"RustOS Boot Manager|BdsDxe: starting",
                               args.boot_timeout):
            die("no boot manager line within %ss; serial tail:\n%s"
                % (args.boot_timeout, serial.text()[-1500:]))
        if menu_choice:
            # boot-next waits 5 s for a menu key; send it immediately.
            time.sleep(0.3)
            sess.send_key(menu_choice, settle=0.2)
            print("  boot menu choice: [%s]" % menu_choice, flush=True)
        res = None
        deadline = time.time() + 30
        while (time.time() < deadline and res is None
               and sess.proc.poll() is None):
            serial.pump()
            m = re.search(r"(?i)(?:\[gop\]|CONSOLE: framebuffer)\s*(\d+)x(\d+)",
                          serial.text())
            if m:
                res = (int(m.group(1)), int(m.group(2)))
            time.sleep(0.05)
        if res is None:
            res = (args.fallback_width, args.fallback_height)
            result.notes.append(
                "no GOP line on serial; assumed %dx%d for the cursor model"
                % res)
        sess.gop = res
        sess.cursor = (res[0] // 2, res[1] // 2)
        result.resolution = res
        print("  GOP resolution: %dx%d" % res, flush=True)
        time.sleep(0.3)
        sess.screendump("01-boot")

        # ---- classify ----------------------------------------------------
        mode = requested_mode
        if mode == "auto":
            mode = serial.wait_for_any(
                [("gui", GUI_DESKTOP_RE), ("console", CONSOLE_READY_RE)],
                args.mode_timeout, start=0) or "placeholder"
        result.mode = mode
        print("  profile         : %s" % mode.upper(), flush=True)
        if mode == "placeholder" and requested_mode == "auto":
            result.notes.append(
                "no GUI desktop and no console prompt appeared; "
                "placeholder run only")

        # ---- drive -------------------------------------------------------
        if mode == "gui":
            drive_gui(sess, args, result)
        elif mode == "console":
            drive_console(sess, args, result)
        else:
            time.sleep(1.0)
            sess.screendump("02-placeholder")

        # ---- exit --------------------------------------------------------
        exit_code, timed_out, how = finish_guest(sess, args, mode)
        result.exit_code = exit_code
        result.terminated = how
        if timed_out:
            result.notes.append(
                "QEMU did not exit within %ss and was terminated" % args.exit_timeout)
    finally:
        sess.close()
        result.shots = dict(sess.shots)
    return result


def drive_gui(sess, args, result):
    serial = sess.serial
    w, h = sess.gop
    geom = gui_geometry(w, h, args.menu_items)
    if args.start_click:
        geom["start"] = parse_xy(args.start_click, "--start-click")
    if args.menu_item_xy:
        geom["menu_item"] = parse_xy(args.menu_item_xy, "--menu-item-xy")
    if args.files_title_xy:
        geom["files_title"] = parse_xy(args.files_title_xy, "--files-title-xy")

    def open_menu():
        last = None
        for _ in range(3):
            sess.move_mouse_to(*geom["start"])
            sess.click(1)
            if serial.wait_for(
                    r"\[menu\] open|Start menu (open|opened)|menu opened", 5):
                time.sleep(0.25)
                return True
            last = _retry_hint(sess, geom)
        result.notes.append("Start menu did not open (click at %s%s)"
                            % (geom["start"], last or ""))
        return False

    def click_menu_item(index, kind):
        x, y = geom["menu_item_fn"](index)
        for _ in range(3):
            sess.move_mouse_to(x, y)
            sess.click(1)
            if serial.wait_for(r"\[wm\] (open|focus) %s" % kind, 6):
                return True
            open_menu()
        result.notes.append("menu item %d (%s) did not focus" % (index, kind))
        return False

    # splash
    if serial.wait_for(GUI_SPLASH_RE, 10):
        time.sleep(0.15)
        sess.screendump("02-splash")
    # desktop
    if not serial.wait_for(GUI_DESKTOP_RE, args.stage_timeout):
        die("GUI desktop marker did not appear; serial tail:\n%s"
            % serial.text()[-1500:])
    serial.wait_for(GUI_READY_RE, 10)
    time.sleep(0.3)
    sess.screendump("03-desktop")

    # ---- Start menu ------------------------------------------------------
    open_menu()
    sess.screendump("04-menu-open")

    # ---- open the File Manager, then drag its window (focus + move) ----
    click_menu_item(args.files_menu_index, "Files")
    time.sleep(0.3)
    sess.move_mouse_to(*geom["files_title"])
    sess.cmd("mouse_button 1", settle=0.1)   # press on the title bar
    time.sleep(0.15)
    dx, dy = parse_xy(args.drag_delta, "--drag-delta")
    sess.move_mouse_delta(dx, dy)
    sess.cmd("mouse_button 0", settle=0.15)  # release
    serial.wait_for(r"\[wm\] drag end|window moved|drag end",
                    args.stage_timeout)
    time.sleep(0.25)
    sess.screendump("05-window-dragged")

    # ---- Terminal: dir + run demo.exe -----------------------------------
    open_menu()
    click_menu_item(args.terminal_menu_index, "Terminal")
    time.sleep(0.3)
    mark = serial.mark()
    sess.send_text(args.dir_cmd)
    sess.send_key("ret")
    if not serial.wait_for(args.dir_marker, args.stage_timeout, start=mark):
        result.notes.append("dir marker %r not observed" % args.dir_marker)
    mark = serial.mark()
    sess.send_text(args.run_cmd)
    sess.send_key("ret")
    if not serial.wait_for(args.run_marker, args.stage_timeout, start=mark):
        result.notes.append("run marker %r not observed" % args.run_marker)
    time.sleep(0.4)
    sess.screendump("06-terminal")


def _retry_hint(sess, geom):
    return " at %s, cursor %s" % (geom["start"], sess.cursor)


def drive_console(sess, args, result):
    serial = sess.serial
    if not serial.wait_for(r"rustos> ", args.stage_timeout):
        die("shell prompt did not appear; serial tail:\n%s"
            % serial.text()[-1500:])
    time.sleep(0.2)
    sess.screendump("02-console")

    mark = serial.mark()
    sess.send_text(args.dir_cmd)
    sess.send_key("ret")
    if not serial.wait_for(args.dir_marker, args.stage_timeout, start=mark):
        result.notes.append("dir marker %r not observed" % args.dir_marker)
    time.sleep(0.3)
    sess.screendump("03-dir")

    mark = serial.mark()
    sess.send_text(args.run_cmd)
    sess.send_key("ret")
    if not serial.wait_for(args.run_marker, args.stage_timeout, start=mark):
        result.notes.append("run marker %r not observed" % args.run_marker)
    time.sleep(0.4)
    sess.screendump("04-demo")


def finish_guest(sess, args, mode):
    """Ask the guest to exit; fall back to monitor powerdown/quit."""
    serial = sess.serial
    if mode == "gui":
        sess.send_key("ctrl-q", settle=0.1)
    elif mode == "console":
        sess.send_text("shutdown")
        sess.send_key("ret")
    rc, timed_out = sess.wait_exit(args.exit_timeout)
    if rc is not None:
        return rc, False, "guest exit (ACPI poweroff)"
    sess.cmd("system_powerdown", settle=0.3)
    rc, timed_out = sess.wait_exit(10)
    if rc is not None:
        return rc, False, "host ACPI powerdown via monitor"
    sess.cmd("quit", settle=0.3)
    rc, timed_out = sess.wait_exit(5)
    if rc is not None:
        return rc, False, "monitor quit after final screenshot"
    return None, True, "killed"


def run_fallback(args, drive_arg, artifacts):
    """Boot menu entry [2] (M0 PE demo) and assert it; no GUI driving."""
    sess = QemuSession(args, drive_arg, artifacts, "fallback-")
    sess.gop = (args.fallback_width, args.fallback_height)
    sess.cursor = (sess.gop[0] // 2, sess.gop[1] // 2)
    exit_code = None
    terminated = "not started"
    sess.start()
    try:
        serial = sess.serial
        if not serial.wait_for(r"RustOS Boot Manager", args.boot_timeout):
            die("no boot manager line; serial tail:\n%s"
                % serial.text()[-1500:])
        time.sleep(0.3)
        sess.send_key("2", settle=0.2)
        print("  boot menu choice: [2]", flush=True)
        serial.wait_for(r"Hello from a real PE32\+ \.exe",
                        args.stage_timeout * 2)
        if sess.proc.poll() is None:
            # best effort: the M0 demo can power off immediately
            sess.screendump("01-m0-demo")
        exit_code, timed_out = sess.wait_exit(args.exit_timeout)
        if exit_code is not None:
            terminated = "guest exit"
        else:
            sess.cmd("system_powerdown", settle=0.3)
            exit_code, timed_out = sess.wait_exit(10)
            terminated = ("host ACPI powerdown via monitor"
                          if exit_code is not None else "killed")
    finally:
        sess.close()
    return exit_code, terminated


# --------------------------------------------------------------------------
# screenshot assertions
# --------------------------------------------------------------------------


def check_screenshots(args, result):
    ok = True
    shots = {}
    for stage, path in result.shots.items():
        try:
            shot = analyze_ppm(stage, path)
        except ValueError as exc:
            print("  FAIL %s: %s" % (stage, exc))
            ok = False
            continue
        shots[stage] = shot
        w, h = shot["width"], shot["height"]
        problems = []
        # 01-boot is the firmware/boot-manager text screen (mostly black)
        # even on a GUI image and can even be a black frame between menu
        # redraws: it is kept as evidence, only the image format is checked.
        boot_stage = stage == "01-boot"
        if (w, h) not in ALLOWED_RESOLUTIONS:
            problems.append("resolution %dx%d not in %s"
                            % (w, h, sorted(ALLOWED_RESOLUTIONS)))
        if result.resolution and (w, h) != tuple(result.resolution):
            problems.append("resolution differs from the GOP %dx%d"
                            % tuple(result.resolution))
        if boot_stage:
            pass
        elif result.mode == "gui":
            if shot["non_blank"] < shot["total"] // 2:
                problems.append("mostly blank (%d/%d)"
                                % (shot["non_blank"], shot["total"]))
            if shot["unique_colors"] < 20:
                problems.append("only %d unique colours" % shot["unique_colors"])
        else:
            if shot["non_blank"] < args.min_nonblank:
                problems.append("only %d non-black pixels (need %d)"
                                % (shot["non_blank"], args.min_nonblank))
            if shot["unique_colors"] < 4:
                problems.append("only %d unique colours" % shot["unique_colors"])
        if problems:
            ok = False
            print("  FAIL %-18s %dx%d: %s"
                  % (stage, w, h, "; ".join(problems)))
        else:
            print("  OK   %-18s %dx%d, %d colours, %d non-black"
                  % (stage, w, h, shot["unique_colors"], shot["non_blank"]))

    # consecutive stages must differ meaningfully
    order = list(result.shots.keys())
    scale = 1.0
    if result.resolution:
        scale = (result.resolution[0] * result.resolution[1]) / float(1280 * 800)
    base = {
        ("01-boot", "02-splash"): 5_000,
        ("02-splash", "03-desktop"): 50_000,
        ("03-desktop", "04-menu-open"): 5_000,
        ("04-menu-open", "05-window-dragged"): 10_000,
        ("05-window-dragged", "06-terminal"): 5_000,
        ("01-boot", "02-console"): 10_000,
        ("02-console", "03-dir"): 2_000,
        ("03-dir", "04-demo"): 1_000,
    }
    # The boot shot is captured as soon as the boot manager line appears; a
    # GUI may already have painted its splash by then, so that pair is
    # evidence, not an acceptance criterion.
    for a, b in zip(order, order[1:]):
        if a not in shots or b not in shots:
            continue
        count = diff_pixels(shots[a], shots[b])
        minimum = max(500, int(base.get((a, b), 2_000) * scale))
        advisory = (a, b) == ("01-boot", "02-splash")
        if advisory:
            print("  INFO diff %-18s -> %-18s %8d pixels (advisory)"
                  % (a, b, count))
            continue
        state = "OK  " if count >= minimum else "FAIL"
        if count < minimum:
            ok = False
        print("  %s diff %-18s -> %-18s %8d pixels (need %d)"
              % (state, a, b, count, minimum))

    # targeted pixel checks for the rustos-gui theme (advisory unless
    # --strict-pixels): these prove the right widgets are on screen.
    if args.pixel_checks and shots:
        checks_ok = gui_pixel_checks(args, shots, result)
        if args.strict_pixels:
            ok &= checks_ok
    return ok


# colours from outputs/rustos/gui/src/theme.rs (Tide)
START_TOP = (0x16, 0xB3, 0xAC)
START_BOTTOM = (0x07, 0x6F, 0x79)
TERM_BG = (0x0B, 0x1C, 0x2B)
TERM_FG = (0xD4, 0xDC, 0xEC)
WINDOW_CLIENT = (0xF6, 0xF9, 0xFC)
FM_SELECTED = (0xD9, 0xF2, 0xF0)


def gui_pixel_checks(args, shots, result):
    ok = True
    advisory = not args.strict_pixels
    label = "WARN" if advisory else "FAIL"
    w, h = result.resolution

    def check(cond, msg):
        nonlocal ok
        if cond:
            print("  OK   pixel: " + msg)
        else:
            print("  %s pixel: %s" % (label, msg))
            if not advisory:
                ok = False

    desktop = shots.get("03-desktop")
    dragged = shots.get("05-window-dragged")
    menu = shots.get("04-menu-open")
    term = shots.get("06-terminal")
    geom = gui_geometry(w, h, args.menu_items)
    if desktop:
        sx, sy = geom["start"]
        # start button gradient pixel 4 px in from the left edge at mid-height
        start_left = sx - 36 // 2
        start_top = sy - 34 // 2
        t = (17 * 255) // 33
        expected = tuple(
            (a * (255 - t) + b * t) // 255
            for a, b in zip(START_TOP, START_BOTTOM)
        )
        check(pixel(desktop, start_left + 4, start_top + 17) == expected,
              "Start button gradient at (%d,%d)" % (start_left + 4, start_top + 17))
    if dragged:
        check(count_color(dragged, FM_SELECTED) > 300,
              "File Manager selection visible after the drag")
        check(count_color(dragged, WINDOW_CLIENT) > 1000,
              "File Manager light client visible after the drag")
    if menu:
        mx, my, _, _ = geom["menu_rect"]
        check(pixel(menu, mx + 200, my + 22) == (0xFF, 0xFF, 0xFF),
              "Start menu search pill at (%d,%d)" % (mx + 200, my + 22))
    if term:
        check(count_color(term, TERM_BG) > 10_000,
              "terminal background visible")
        check(count_color(term, TERM_FG) > 40,
              "terminal text visible")
    return ok


# --------------------------------------------------------------------------
# install helpers
# --------------------------------------------------------------------------


def part_paths(disk):
    if re.search(r"\d$", disk):
        return disk + "p1", disk + "p2"
    return disk + "1", disk + "2"


def block_bytes(dev):
    name = Path(dev).name
    size = Path("/sys/class/block/%s/size" % name)
    if not size.is_file():
        die("cannot read the size of %s" % dev)
    return int(size.read_text()) * 512


def blkid(dev, tag):
    r = subprocess.run(
        ["blkid", "-s", tag, "-o", "value", dev],
        capture_output=True, text=True,
    )
    return r.stdout.strip()


def gpt_type(dev):
    r = subprocess.run(
        ["lsblk", "-dno", "PARTTYPE", dev], capture_output=True, text=True
    )
    return r.stdout.strip().lower()


def is_mounted(dev):
    r = subprocess.run(["findmnt", "-rn", "-S", dev], capture_output=True, text=True)
    return r.returncode == 0 and bool(r.stdout.strip())


def disk_identity(dev):
    return {
        "PARTUUID": blkid(dev, "PARTUUID"),
        "UUID": blkid(dev, "UUID"),
        "TYPE": blkid(dev, "TYPE"),
        "bytes": block_bytes(dev),
    }


def verify_checksums(sums_path, base_dir):
    sums_path = Path(sums_path)
    if not sums_path.is_file():
        die("checksum file not found: %s (run make-stage2-esp.py first)"
            % sums_path)
    bad = []
    for line in sums_path.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        digest, name = line.split(None, 1)
        name = name.lstrip("*")
        path = base_dir / name
        if not path.is_file():
            bad.append("%s: missing" % name)
        elif sha256_file(path) != digest:
            bad.append("%s: sha256 mismatch" % name)
    if bad:
        die("checksum verification failed: " + "; ".join(bad))


def _hash_device(dev, size, direct):
    count = (size + (4 << 20) - 1) // (4 << 20)
    cmd = ["dd", "if=%s" % dev, "bs=4M", "count=%d" % count, "status=none"]
    if direct:
        cmd.insert(2, "iflag=direct")
    proc = subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    h = hashlib.sha256()
    got = 0
    while got < size:
        chunk = proc.stdout.read(min(1 << 20, size - got))
        if not chunk:
            break
        h.update(chunk)
        got += len(chunk)
    proc.stdout.close()
    proc.wait()
    return h.hexdigest(), got


def read_back_sha256(dev, size):
    digest, got = _hash_device(dev, size, direct=True)
    if got == size:
        return digest, got, "O_DIRECT"
    digest, got = _hash_device(dev, size, direct=False)
    return digest, got, "buffered"


def install_preflight(args, manifest):
    disk = args.disk
    p1, p2 = part_paths(disk)
    image = Path(args.esp)
    print("== install preflight: %s -> %s%s =="
          % (image, p1, " (dry run: no write)" if args.dry_run else ""))
    if not Path(disk).exists():
        die("%s does not exist" % disk)
    if not Path(p1).exists() or not Path(p2).exists():
        die("%s / %s do not exist - is %s the right disk?" % (p1, p2, disk))
    image_size = image.stat().st_size
    p1_size = block_bytes(p1)
    if p1_size < MIN_ESP_BYTES:
        die("%s is %d MiB, smaller than the required 128 MiB"
            % (p1, p1_size // (1 << 20)))
    if image_size > p1_size:
        die("ESP image (%d bytes) does not fit in %s (%d bytes)"
            % (image_size, p1, p1_size))
    ptype = gpt_type(p1)
    if ptype != ESP_TYPE_GUID:
        die("%s is not an EFI System Partition (GPT type %r, want %s)"
            % (p1, ptype or "none", ESP_TYPE_GUID))
    if is_mounted(p1):
        die("%s is mounted - unmount it first" % p1)
    if not os.access(p1, os.R_OK):
        die("no read permission on %s" % p1)
    verify_checksums(args.sums, image.parent)
    gpt = subprocess.run(["sgdisk", "-v", disk], capture_output=True, text=True)
    if gpt.returncode != 0 or "problem:" in (gpt.stdout + gpt.stderr).lower():
        die("sgdisk -v reports a problem on %s: %s"
            % (disk, gpt.stdout + gpt.stderr))

    before2 = disk_identity(p2)
    before1_partuuid = blkid(p1, "PARTUUID")
    before_gpt = subprocess.run(
        ["sgdisk", "-p", disk], capture_output=True, text=True
    ).stdout
    print("  %s identity before: %s" % (p2, before2))
    print("  %s PARTUUID before: %s" % (p1, before1_partuuid))
    print("  %s: %d MiB, ESP, image %d bytes - fits"
          % (p1, p1_size // (1 << 20), image_size))
    if not args.dry_run and not os.access(p1, os.W_OK):
        die("no write permission on %s" % p1)
    return {
        "p1": p1,
        "p2": p2,
        "image": image,
        "image_size": image_size,
        "before2": before2,
        "before1_partuuid": before1_partuuid,
        "before_gpt": before_gpt,
    }


def install_write(args, ctx):
    p1, p2 = ctx["p1"], ctx["p2"]
    image = ctx["image"]
    print("$ dd if=%s of=%s bs=4M conv=fsync status=progress" % (image, p1))
    rc = subprocess.run(
        ["dd", "if=%s" % image, "of=%s" % p1, "bs=4M", "conv=fsync",
         "status=progress"],
        stderr=subprocess.STDOUT, stdout=subprocess.PIPE, text=True,
    )
    if rc.stdout.strip():
        print("  dd: " + rc.stdout.strip().splitlines()[-1])
    if rc.returncode != 0:
        die("dd failed with status %d" % rc.returncode)
    subprocess.run(["sync"], check=True)
    want = sha256_file(image)
    got, got_bytes, how = read_back_sha256(p1, ctx["image_size"])
    print("  read-back (%s) %d bytes from %s: sha256 %s"
          % (how, got_bytes, p1, got))
    if got_bytes != ctx["image_size"] or got != want:
        die("READ-BACK MISMATCH on %s: %s (%d bytes), expected %s (%d bytes)"
            % (p1, got, got_bytes, want, ctx["image_size"]))
    fsck = subprocess.run(["fsck.vfat", "-n", p1], capture_output=True, text=True)
    print("  fsck.vfat -n %s: %s"
          % (p1, (fsck.stdout + fsck.stderr).strip().replace("\n", " ")))
    if fsck.returncode != 0:
        die("fsck.vfat -n reports errors on %s after install" % p1)
    install_postcheck(ctx)


def install_postcheck(ctx):
    p1, p2 = ctx["p1"], ctx["p2"]
    after2 = disk_identity(p2)
    after1_partuuid = blkid(p1, "PARTUUID")
    after_gpt = subprocess.run(
        ["sgdisk", "-p", ctx.get("disk", "/dev/sda")],
        capture_output=True, text=True,
    ).stdout
    print("  %s identity after : %s" % (p2, after2))
    if after2 != ctx["before2"]:
        die("PARTITION 2 CHANGED! before=%s after=%s"
            % (ctx["before2"], after2))
    if after1_partuuid != ctx["before1_partuuid"]:
        die("%s PARTUUID changed! %s -> %s"
            % (p1, ctx["before1_partuuid"], after1_partuuid))
    if after_gpt != ctx["before_gpt"]:
        die("the GPT of %s changed!" % ctx.get("disk", "/dev/sda"))
    print("  OK: %s untouched (PARTUUID %s, UUID %s, %s, %d bytes); GPT unchanged"
          % (p2, after2["PARTUUID"], after2["UUID"], after2["TYPE"],
             after2["bytes"]))


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def main(argv=None):
    ap = argparse.ArgumentParser(
        description="Boot, drive and assert the RustOS Stage-2 GUI image"
                    " (+ optional install).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--image", default=str(DEFAULT_IMAGE),
                    help="GPT disk image to boot (default: dist/rustos-stage2.img)")
    ap.add_argument("--esp", default=str(DEFAULT_ESP),
                    help="bare ESP image for --install (default: dist/rustos-stage2-esp.img)")
    ap.add_argument("--sums", default=str(DEFAULT_SUMS),
                    help="SHA256SUMS used by --install")
    ap.add_argument("--manifest", default=str(DEFAULT_MANIFEST),
                    help="manifest.env written by make-stage2-esp.py")
    ap.add_argument("--artifacts", default=str(DEFAULT_ARTIFACTS),
                    help="log/screenshot directory (default: ./artifacts)")
    ap.add_argument("--mode", choices=["auto", "gui", "console", "placeholder"],
                    default="auto",
                    help="kernel profile to drive (default: auto-detect)")
    ap.add_argument("--placeholder", action="store_true",
                    help="label this run as a stand-in GUI/kernel: the kernel "
                         "banner is not required and the GUI acceptance stays "
                         "NOT PROVEN unless --mode gui proves it")
    ap.add_argument("--install", action="store_true",
                    help="write the ESP to /dev/sda1 and boot the real /dev/sda")
    ap.add_argument("--dry-run", action="store_true",
                    help="with --install: run the preflight only, do not write")
    ap.add_argument("--disk", default="/dev/sda",
                    help="whole disk for --install (default /dev/sda)")
    ap.add_argument("--fallback", action="store_true",
                    help="also boot menu entry [2] (M0 PE demo) and assert it")
    ap.add_argument("--strict", action="store_true",
                    help="require every profile marker except the optional "
                         "shutdown/splash/ready ones")
    ap.add_argument("--require", action="append", default=[], metavar="ID",
                    help="make one marker required; repeatable")
    ap.add_argument("--dir-cmd", default="dir",
                    help="terminal/shell command typed first (default: dir)")
    ap.add_argument("--run-cmd", default="run demo.exe",
                    help="terminal/shell PE command (default: 'run demo.exe')")
    ap.add_argument("--dir-marker",
                    default=r"Volume is|Directory of ",
                    help="serial regex expected after --dir-cmd")
    ap.add_argument("--run-marker",
                    default=r"ExitProcess\(0\)|exited with code 0|"
                            r"PE-KERNEL: demo\.exe exited",
                    help="serial regex expected after --run-cmd")
    ap.add_argument("--menu-items", type=int, default=4,
                    help="Start menu item count for the geometry (default 4)")
    ap.add_argument("--terminal-menu-index", type=int, default=0,
                    help="Start menu index of Terminal (default 0)")
    ap.add_argument("--files-menu-index", type=int, default=1,
                    help="Start menu index of File Manager (default 1)")
    ap.add_argument("--start-click", metavar="X,Y",
                    help="override the Start button click point")
    ap.add_argument("--menu-item-xy", metavar="X,Y",
                    help="override the Terminal menu item click point")
    ap.add_argument("--files-title-xy", metavar="X,Y",
                    help="override the Files title-bar click point")
    ap.add_argument("--drag-delta", default="-180,-40", metavar="DX,DY",
                    help="window drag delta (default -180,-40)")
    ap.add_argument("--pixel-checks", action="store_true", default=True,
                    help="check rustos-gui theme pixels (default on)")
    ap.add_argument("--no-pixel-checks", dest="pixel_checks",
                    action="store_false")
    ap.add_argument("--strict-pixels", action="store_true",
                    help="make the GUI theme pixel checks fatal "
                         "(default: advisory)")
    ap.add_argument("--screendump-settle", type=float, default=0.4,
                    help="seconds to wait after each screendump (default 0.4)")
    ap.add_argument("--boot-timeout", type=float, default=120.0)
    ap.add_argument("--mode-timeout", type=float, default=45.0)
    ap.add_argument("--stage-timeout", type=float, default=30.0)
    ap.add_argument("--exit-timeout", type=float, default=40.0)
    ap.add_argument("--timeout", type=int, default=600,
                    help="overall QEMU timeout in seconds (default 600)")
    ap.add_argument("--memory", default="512M", help="guest RAM (default 512M)")
    ap.add_argument("--qemu", default="qemu-system-x86_64")
    ap.add_argument("--ovmf", default=str(DEFAULT_OVMF))
    ap.add_argument("--min-nonblank", type=int, default=500,
                    help="minimum non-black pixels for console screenshots")
    ap.add_argument("--fallback-width", type=int, default=1280)
    ap.add_argument("--fallback-height", type=int, default=800)
    args = ap.parse_args(argv)

    for path in (args.image,):
        if not Path(path).is_file():
            die("%s not found (run make-stage2-esp.py first)" % path)
    if not Path(args.ovmf).is_file():
        die("OVMF firmware not found: %s" % args.ovmf)
    artifacts = Path(args.artifacts)
    artifacts.mkdir(parents=True, exist_ok=True)
    manifest = read_manifest(args.manifest)
    kernel_kind = manifest.get("KERNEL_KIND", "unknown")
    gui_ready = manifest.get("KERNEL_GUI_READY") == "1"
    print("== RustOS Stage-2 QA ==")
    print("  image          : %s" % args.image)
    print("  kernel kind    : %s%s"
          % (kernel_kind, "" if gui_ready else "  (GUI NOT READY)"))
    if args.placeholder:
        print("  run label      : PLACEHOLDER (stand-in GUI/kernel)")
    if args.install and not args.dry_run and (not gui_ready or args.placeholder):
        die(
            "refusing to install: the kernel is %r%s, not the GUI-ready\n"
            "  Stage-2 kernel. /dev/sda1 would be overwritten with a non-GUI\n"
            "  or stand-in payload. Use --dry-run to test the preflight."
            % (kernel_kind, " (placeholder run)" if args.placeholder else ""))

    # ---- 1. boot the built image ----------------------------------------
    drive = ("file=%s,format=raw,if=ide,index=0,snapshot=on,cache=none"
             % args.image)
    result = run_scenario(args, drive, artifacts, "image-", args.mode)
    text = (artifacts / "image.log").read_text(encoding="utf-8", errors="replace")
    specs = marker_specs(result.mode, args.placeholder)
    known = {s[0] for s in specs}
    unknown = sorted(set(args.require) - known)
    if unknown:
        die("unknown --require marker(s): %s (known: %s)"
            % (", ".join(unknown), ", ".join(sorted(known))))
    markers_ok, rows = check_markers(text, specs, args.strict, set(args.require))
    result.rows = rows
    result.markers_ok = markers_ok
    report_markers("stage2 image boot (%s)" % Path(args.image).name, rows)
    exit_ok = result.exit_code == 0
    print("  %-8s qemu exit status %s (%s)"
          % ("OK" if exit_ok else "FAILED", result.exit_code, result.terminated))
    shots_ok = check_screenshots(args, result)
    for note in result.notes:
        print("  note: %s" % note)

    # ---- 2. optional M0 fallback boot ------------------------------------
    fallback_ok = True
    if args.fallback:
        fb_exit, fb_term = run_fallback(args, drive, artifacts)
        fb_text = (artifacts / "fallback.log").read_text(
            encoding="utf-8", errors="replace")
        fb_specs = [
            ("boot-manager", r"RustOS Boot Manager", True,
             "boot-next started from the ESP"),
            ("m0-demo", r"Hello from a real PE32\+ \.exe", True,
             "the M0 PE demo ran"),
            ("m0-exit", r"\[rustos-boot\] ExitProcess\(0\)", True,
             "the PE demo exited cleanly"),
        ]
        fallback_ok, fb_rows = check_markers(fb_text, fb_specs, False, [])
        report_markers("M0 fallback (menu [2])", fb_rows)
        fb_exit_ok = fb_exit == 0
        print("  %-8s qemu exit status %s (%s)"
              % ("OK" if fb_exit_ok else "FAILED", fb_exit, fb_term))
        fallback_ok &= fb_exit_ok

    # ---- 3. install (+ boot the real disk) -------------------------------
    install_ok = True
    wrote_sda1 = False
    if args.install:
        ctx = install_preflight(args, manifest)
        ctx["disk"] = args.disk
        if args.dry_run:
            print("  OK: preflight passed; --dry-run, nothing written")
        else:
            install_write(args, ctx)
            wrote_sda1 = True
            real_drive = ("file=%s,format=raw,if=ide,index=0,"
                          "snapshot=on,cache=none" % args.disk)
            real = run_scenario(args, real_drive, artifacts, "sda-", args.mode)
            real_text = (artifacts / "sda.log").read_text(
                encoding="utf-8", errors="replace")
            real_specs = marker_specs(real.mode, args.placeholder)
            real_ok, real_rows = check_markers(
                real_text, real_specs, args.strict, set(args.require))
            report_markers("real disk boot (%s)" % args.disk, real_rows)
            print("  %-8s qemu exit status %s (%s)"
                  % ("OK" if real.exit_code == 0 else "FAILED",
                     real.exit_code, real.terminated))
            install_ok = real_ok and real.exit_code == 0
            install_postcheck(ctx)
    else:
        print("== install skipped: no --install, %s was not touched =="
              % args.disk)

    # ---- summary ---------------------------------------------------------
    print()
    print("== summary ==")
    print("  profile            : %s" % result.mode.upper())
    print("  markers            : %s" % ("PASS" if markers_ok else "FAIL"))
    print("  screenshots        : %s (%d PPM)"
          % ("PASS" if shots_ok else "FAIL", len(result.shots)))
    print("  qemu exit          : %s (status %s, %s)"
          % ("PASS" if exit_ok else "FAIL", result.exit_code, result.terminated))
    if args.fallback:
        print("  M0 fallback        : %s" % ("PASS" if fallback_ok else "FAIL"))
    if args.install:
        print("  install            : %s%s"
              % ("PASS" if install_ok else "FAIL",
                 "" if wrote_sda1 else " (dry run, /dev/sda1 not written)"))
    gui_proven = result.mode == "gui" and markers_ok and shots_ok and exit_ok
    if gui_proven and args.placeholder:
        print("  PLACEHOLDER GUI INTERACTION: PASS (stand-in GUI, not the"
              " Stage-2 kernel)")
        print("  STAGE2 GUI ACCEPTANCE: NOT PROVEN - placeholder payload")
    elif gui_proven:
        print("  STAGE2 GUI ACCEPTANCE: PASS")
    else:
        reason = ("GUI desktop markers not present (kernel profile %s)"
                  % result.mode if result.mode != "gui" else "GUI checks failed")
        print("  STAGE2 GUI ACCEPTANCE: NOT PROVEN - %s" % reason)
    ok = markers_ok and shots_ok and exit_ok and fallback_ok and install_ok
    print("verify-stage2: %s" % ("PASS" if ok else "FAIL"))
    if not ok and not markers_ok:
        missing = [r[0] for r in rows if r[2] is False and r[3]]
        print("  missing marker(s): %s" % ", ".join(missing))
        lines = text.splitlines()[-20:]
        print("  serial tail (%d lines):" % len(text.splitlines()))
        for line in lines:
            print("    | " + line)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
