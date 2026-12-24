#!/usr/bin/env python3
"""Boot the RustOS Desktop GUI kernel headless and verify it end to end.

QEMU runs with `-display none`, the serial port and the monitor on unix
sockets. The driver waits for guest markers, drives the PS/2 mouse and
keyboard through the QEMU monitor (`mouse_move`, `mouse_button`, `sendkey`),
captures the screen with `screendump` at every stage and checks:

* the serial transcript contains the expected boot, shell and PE markers;
* every PPM has the GOP resolution, many colours and is not blank;
* consecutive stages differ in enough pixels;
* targeted pixels prove the panel, start menu, terminal and About window are
  where the layout code says they are;
* the guest powers off through ACPI (QEMU exits with status 0).

Only the Python standard library is used.
"""

import os
import re
import select
import shutil
import socket
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
ARTIFACTS = os.path.join(ROOT, "artifacts")
DISK = os.path.join(ROOT, "build", "kernel-v3-gui.img")
OVMF = os.environ.get("OVMF", "/usr/share/ovmf/OVMF.fd")

SERIAL_SOCK = "/tmp/rustos-kernel-v3-gui-serial.sock"
MONITOR_SOCK = "/tmp/rustos-kernel-v3-gui-monitor.sock"
SERIAL_LOG = os.path.join(ARTIFACTS, "gui-serial.log")

SHOTS = {
    "hover": os.path.join(ARTIFACTS, "gui-hover.ppm"),
    "pressed": os.path.join(ARTIFACTS, "gui-pressed.ppm"),
    "viewer_find": os.path.join(ARTIFACTS, "gui-viewer-find.ppm"),
    "native": os.path.join(ARTIFACTS, "gui-native.ppm"),
    "splash": os.path.join(ARTIFACTS, "gui-splash.ppm"),
    "desktop": os.path.join(ARTIFACTS, "gui-desktop.ppm"),
    "menu": os.path.join(ARTIFACTS, "gui-menu.ppm"),
    "terminal_dir": os.path.join(ARTIFACTS, "gui-terminal-dir.ppm"),
    "terminal_demo": os.path.join(ARTIFACTS, "gui-terminal-demo.ppm"),
    "minimized": os.path.join(ARTIFACTS, "gui-minimized.ppm"),
    "filter": os.path.join(ARTIFACTS, "gui-filter.ppm"),
    "files": os.path.join(ARTIFACTS, "gui-files.ppm"),
    "files_open": os.path.join(ARTIFACTS, "gui-files-open.ppm"),
    "about": os.path.join(ARTIFACTS, "gui-about.ppm"),
    "cleanup": os.path.join(ARTIFACTS, "gui-cleanup.ppm"),
    "maximized": os.path.join(ARTIFACTS, "gui-maximized.ppm"),
    "restored": os.path.join(ARTIFACTS, "gui-restored.ppm"),
    "resized": os.path.join(ARTIFACTS, "gui-resized.ppm"),
    "focus_about": os.path.join(ARTIFACTS, "gui-focus-about.ppm"),
}

BOOT_TIMEOUT = 120.0
EVENT_TIMEOUT = 25.0
EXIT_TIMEOUT = 30.0

# rustos-gui Tide theme metrics (src/theme.rs + src/layout.rs).
PANEL_H = 48
START_W = 36
START_H = 34
SEARCH_W = 170
SEARCH_H = 32
SEARCH_GAP = 6
MENU_W = 400
MENU_H = 340
MENU_PAD_X = 20
MENU_TILES_Y = 86
MENU_TILE_H = 58
MENU_TILE_GAP = 8
CURSOR_W = 12
CURSOR_H = 19
FM_HEADER_H = 60
FM_TOOLBAR_H = 36
FM_SIDEBAR_W = 132
ROW_H = 27
BORDER_W = 1
TITLE_H = 34
CLOSE_W = 28
CLOSE_H = 22
SHADOW_EXTENT = 16

# rustos-gui Tide colours (screendump writes RGB).
START_TOP = (0x16, 0xB3, 0xAC)
START_BOTTOM = (0x07, 0x6F, 0x79)
TERM_BG = (0x0B, 0x1C, 0x2B)
TERM_FG = (0xD4, 0xDC, 0xEC)
TERM_PROMPT = (0x6B, 0xDC, 0xD8)
FM_SELECTED = (0xD9, 0xF2, 0xF0)
WINDOW_CLIENT = (0xF6, 0xF9, 0xFC)


def log(message):
    print(message, flush=True)


def fail(message):
    print("FAIL: " + message, file=sys.stderr, flush=True)
    raise SystemExit(1)


def prepare():
    if not os.path.isfile(DISK):
        fail("disk image not built: %s (run ./run-gui.sh --no-build? build first)" % DISK)
    if not os.path.isfile(OVMF):
        fail("OVMF firmware not found at %s" % OVMF)
    os.makedirs(ARTIFACTS, exist_ok=True)
    for path in [SERIAL_SOCK, MONITOR_SOCK, SERIAL_LOG, *SHOTS.values()]:
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass


def connect(path, timeout=10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        sock = None
        try:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.connect(path)
            sock.setblocking(False)
            return sock
        except OSError:
            if sock is not None:
                sock.close()
            time.sleep(0.05)
    raise RuntimeError("could not connect to %s" % path)


class Serial:
    """Drains the serial socket continuously and keeps the whole log."""

    def __init__(self, sock):
        self.sock = sock
        self.data = bytearray()
        self.file = open(SERIAL_LOG, "wb")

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

    def wait_for(self, needle, timeout, start=0):
        if isinstance(needle, str):
            needle = needle.encode()
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump()
            if needle in self.data[start:]:
                return
            time.sleep(0.02)
        tail = bytes(self.data[-1500:]).decode("utf-8", "replace")
        fail("timed out waiting for %r on serial; tail:\n%s" % (needle, tail))

    def text(self):
        self.pump()
        return bytes(self.data).decode("utf-8", "replace")

    def close(self):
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

    def command(self, command, settle=0.15):
        self.drain()
        self.sock.sendall((command + "\n").encode())
        time.sleep(settle)
        self.drain()


def read_ppm(path):
    with open(path, "rb") as f:
        data = f.read()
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
        fail("%s is not a P6 PPM (magic %r)" % (path, tokens[0]))
    width, height, maxval = int(tokens[1]), int(tokens[2]), int(tokens[3])
    if maxval != 255:
        fail("%s has unsupported maxval %d" % (path, maxval))
    pixels = data[i : i + width * height * 3]
    if len(pixels) != width * height * 3:
        fail(
            "%s is truncated: %d pixel bytes, expected %d"
            % (path, len(pixels), width * height * 3)
        )
    return width, height, pixels


def analyze(name, path):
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
        "path": path,
        "width": width,
        "height": height,
        "unique_colors": len(colors),
        "non_blank": non_blank,
        "total": width * height,
        "pixels": pixels,
    }


def pixel(shot, x, y):
    off = (y * shot["width"] + x) * 3
    return tuple(shot["pixels"][off : off + 3])


def count_color(shot, color):
    target = bytes(color)
    px = shot["pixels"]
    return sum(1 for off in range(0, len(px), 3) if px[off : off + 3] == target)


def diff(a, b):
    pa, pb = a["pixels"], b["pixels"]
    return sum(1 for off in range(0, len(pa), 3) if pa[off : off + 3] != pb[off : off + 3])


def work_area(width, height):
    return width, height - PANEL_H


def start_rect(width, height):
    work_h = height - PANEL_H
    cluster = START_W + SEARCH_GAP + SEARCH_W
    return ((width - cluster) // 2, work_h + 7, START_W, START_H)


def start_center(width, height):
    x, y, w, h = start_rect(width, height)
    return (x + w // 2, y + h // 2)


def menu_rect(width, height, items=4):
    work_w, work_h = work_area(width, height)
    w = min(MENU_W, work_w)
    h = min(MENU_H, work_h)
    x = (work_w - w) // 2
    y = max(0, work_h - h - 10)
    return (x, y, w, h)


def menu_item_center(width, height, index, items=4):
    mx, my, mw, _ = menu_rect(width, height, items)
    inner = mw - 2 * MENU_PAD_X
    tile_w = (inner - MENU_TILE_GAP * (items - 1)) // items
    x = mx + MENU_PAD_X + index * (tile_w + MENU_TILE_GAP) + tile_w // 2
    y = my + MENU_TILES_Y + MENU_TILE_H // 2
    return (x, y)


def clamp(v, lo, hi):
    return hi if hi < lo else max(lo, min(hi, v))


def _place(rect, width, height):
    work_w, work_h = work_area(width, height)
    x, y, w, h = rect
    w = min(w, work_w)
    h = min(h, work_h)
    x = max(0, min(x, work_w - w))
    y = max(0, min(y, work_h - h))
    return (x, y, w, h)


def about_rect(width, height):
    work_w, work_h = work_area(width, height)
    w = clamp(work_w * 35 // 100, 340, 520)
    h = 230
    x = work_w // 2 - w // 2
    y = work_h * 52 // 100
    return _place((x, y, w, h), width, height)


def terminal_rect(width, height):
    work_w, work_h = work_area(width, height)
    w = clamp(work_w * 45 // 100, 420, 900)
    h = clamp(work_h * 37 // 100, 250, 520)
    x = max(0, work_w - w - 36)
    y = 56
    return _place((x, y, w, h), width, height)


def files_rect(width, height):
    work_w, work_h = work_area(width, height)
    w = clamp(work_w * 45 // 100, 420, 900)
    h = clamp(work_h * 36 // 100, 240, 520)
    x = 112 if work_w >= 1500 else 36
    y = 56
    return _place((x, y, w, h), width, height)


def files_client_rect(width, height):
    x, y, w, h = files_rect(width, height)
    # 1 px border and the 34 px Tide title bar.
    return (x + BORDER_W, y + BORDER_W + TITLE_H, w - BORDER_W * 2, h - BORDER_W * 2 - TITLE_H)


def files_row_center(width, height, row):
    cx, cy, cw, _ = files_client_rect(width, height)
    return (
        cx + FM_SIDEBAR_W + 80,
        cy + FM_HEADER_H + row * ROW_H + ROW_H // 2,
    )


def maximize_center(rect):
    x, y, w, _ = rect
    close_x = x + w - BORDER_W - 8 - CLOSE_W
    return (
        close_x - 2 - CLOSE_W + CLOSE_W // 2,
        y + BORDER_W + (TITLE_H - CLOSE_H) // 2 + CLOSE_H // 2,
    )


def task_button_center(width, height, index, count):
    work_h = height - PANEL_H
    sx, _, sw, _ = start_rect(width, height)
    x0 = sx + sw + SEARCH_GAP + SEARCH_W + 10
    return (x0 + index * (36 + 4) + 18, work_h + 7 + 34 // 2)


def close_center(rect):
    x, y, w, _ = rect
    return (
        x + w - BORDER_W - 8 - CLOSE_W + CLOSE_W // 2,
        y + BORDER_W + (TITLE_H - CLOSE_H) // 2 + CLOSE_H // 2,
    )


def title_grab(rect):
    x, y, w, _ = rect
    return (x + w // 2, y + BORDER_W + 10)


def rect_contains(rect, x, y):
    return rect[0] <= x < rect[0] + rect[2] and rect[1] <= y < rect[1] + rect[3]


class Driver:
    def __init__(self, serial, monitor):
        self.serial = serial
        self.monitor = monitor
        self.cursor = None
        self.gop = None

    def note_gop(self):
        match = re.search(r"\[gop\] (\d+)x(\d+) pitch=", self.serial.text())
        if not match:
            fail("serial log has no [gop] WxH pitch line")
        self.gop = (int(match.group(1)), int(match.group(2)))
        # rustos-gui starts the cursor at the screen centre.
        self.cursor = (self.gop[0] // 2, self.gop[1] // 2)
        log("GOP: %dx%d, cursor starts at %s" % (*self.gop, self.cursor))

    def clamp(self, point):
        return (
            max(0, min(point[0], self.gop[0] - 1)),
            max(0, min(point[1], self.gop[1] - 1)),
        )

    def move_to(self, target):
        target = self.clamp(target)
        dx = target[0] - self.cursor[0]
        dy = target[1] - self.cursor[1]
        if dx == 0 and dy == 0:
            return
        while dx or dy:
            step_x = max(-100, min(100, dx))
            step_y = max(-100, min(100, dy))
            self.monitor.command("mouse_move %d %d" % (step_x, step_y), settle=0.05)
            dx -= step_x
            dy -= step_y
        # The guest no longer prints a serial line per mouse packet (that
        # synchronous COM1 write was a major source of GUI lag). Monitor
        # input reaches the PS/2 controller in order, so the following click
        # is processed after these moves; a short settle lets the dirty-rect
        # repaint finish before a screenshot.
        time.sleep(0.1)
        self.cursor = target

    def click(self):
        self.monitor.command("mouse_button 1", settle=0.08)
        self.monitor.command("mouse_button 0", settle=0.08)

    def type_text(self, text):
        names = {
            " ": "spc",
            ".": "dot",
            "/": "slash",
            "\\": "backslash",
            "-": "minus",
            "_": "shift-minus",
        }
        for char in text:
            if char.isupper():
                name = "shift-" + char.lower()
            else:
                name = names.get(char, char)
            self.monitor.command("sendkey %s" % name, settle=0.06)

    def drag(self, start, end, marker=None):
        self.move_to(start)
        self.monitor.command("mouse_button 1", settle=0.08)
        mark = self.serial.mark()
        self.move_to(end)
        self.monitor.command("mouse_button 0", settle=0.08)
        if marker is not None:
            self.serial.wait_for(marker, EVENT_TIMEOUT, start=mark)

    def screenshot(self, key, settle=0.35):
        # Give the guest time to finish the repaint the serial marker may
        # have announced just before the dirty rects were presented.
        time.sleep(settle)
        self.monitor.command("screendump %s" % SHOTS[key], settle=0.35)
        if not os.path.isfile(SHOTS[key]):
            fail("QEMU did not write %s" % SHOTS[key])


def main():
    prepare()
    qemu_cmd = [
        os.environ.get("QEMU", "qemu-system-x86_64"),
        "-machine",
        "q35",
        "-m",
        "512M",
        "-bios",
        OVMF,
        "-drive",
        "file=%s,format=raw,if=ide,index=0,snapshot=on" % DISK,
        "-net",
        "none",
        "-display",
        "none",
        "-serial",
        "unix:%s,server=on,wait=off" % SERIAL_SOCK,
        "-monitor",
        "unix:%s,server=on,wait=off" % MONITOR_SOCK,
        "-no-reboot",
    ]
    log("$ " + " ".join(qemu_cmd))
    proc = subprocess.Popen(qemu_cmd)
    serial = None
    exit_code = None
    try:
        serial = Serial(connect(SERIAL_SOCK))
        monitor = Monitor(connect(MONITOR_SOCK))
        driver = Driver(serial, monitor)

        # --- splash ------------------------------------------------------
        serial.wait_for("[gui] splash", BOOT_TIMEOUT)
        driver.note_gop()
        driver.screenshot("splash")
        log("stage: splash captured")

        # --- desktop -----------------------------------------------------
        serial.wait_for("[gui] desktop ready", BOOT_TIMEOUT)
        driver.screenshot("desktop")
        log("stage: desktop captured")

        # Clamp far beyond the bottom-right corner, then reverse direction.
        # Clicking Start next also checks that no residual delta accumulated.
        driver.move_to((driver.gop[0] - 1, driver.gop[1] - 1))
        for _ in range(8):
            monitor.command("mouse_move 95 73", settle=0.01)
        # --- start menu --------------------------------------------------
        driver.move_to(start_center(*driver.gop))
        driver.screenshot("hover")
        monitor.command("mouse_button 1", settle=0.12)
        driver.screenshot("pressed")
        if "[menu] open" in serial.text():
            fail("Start activated before release")
        monitor.command("mouse_button 0", settle=0.12)
        serial.wait_for("[menu] open", EVENT_TIMEOUT)
        driver.screenshot("menu")
        log("stage: start menu open")

        # --- terminal: dir ----------------------------------------------
        # Clicking outside Start must dismiss it and reach the shortcut.
        driver.move_to((54, 41))
        driver.click()
        serial.wait_for("[menu] closed", EVENT_TIMEOUT)
        serial.wait_for("[wm] open Terminal", EVENT_TIMEOUT)
        term = terminal_rect(*driver.gop)
        driver.drag(close_center(term), title_grab(term))
        if "[wm] close Terminal" in serial.text():
            fail("Releasing outside Close must leave Terminal open")
        mark = serial.mark()
        driver.type_text("dr")
        # Two welcome lines precede the live prompt. Infer the glyph
        # geometry from the native 13px mono font (8px advance, 19px row).
        driver.move_to((term[0] + 15 + 9 * 8, term[1] + 44 + 2 * 19 + 7))
        driver.click()
        driver.type_text("i")
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("[term] cmd=dir", EVENT_TIMEOUT, start=mark)
        serial.wait_for("Directory of /", EVENT_TIMEOUT, start=mark)
        driver.screenshot("terminal_dir", settle=0.9)
        log("stage: terminal 'dir' captured")

        # --- terminal: cd + type over the FAT32 VFS ----------------------
        mark = serial.mark()
        driver.type_text("cd EFI/RustOS")
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("[term] cmd=cd EFI/RustOS", EVENT_TIMEOUT, start=mark)
        serial.wait_for("cwd is now /EFI/RustOS", EVENT_TIMEOUT, start=mark)
        mark = serial.mark()
        driver.type_text("type HELLO.TXT")
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("[term] cmd=type HELLO.TXT", EVENT_TIMEOUT, start=mark)
        serial.wait_for(
            "hello from the kernel-v3 FAT32 volume", EVENT_TIMEOUT, start=mark
        )
        mark = serial.mark()
        driver.type_text("cd /")
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("cwd is now /", EVENT_TIMEOUT, start=mark)
        log("stage: terminal 'cd' + 'type' over the FAT32 VFS")

        # --- terminal: run demo.exe -------------------------------------
        mark = serial.mark()
        driver.type_text("run demo.exe")
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("[term] cmd=run demo.exe", EVENT_TIMEOUT, start=mark)
        serial.wait_for(
            "PE-KERNEL: demo.exe exited with code 0", EVENT_TIMEOUT, start=mark
        )
        serial.wait_for(
            "Hello from a real PE32+ .exe running on bare metal",
            EVENT_TIMEOUT,
            start=mark,
        )
        driver.screenshot("terminal_demo", settle=0.9)
        log("stage: terminal 'run demo.exe' captured")
        mark = serial.mark()
        driver.type_text("native.exe")
        monitor.command("sendkey ret", settle=0.12)
        serial.wait_for("Win64 native OK", EVENT_TIMEOUT, start=mark)
        serial.wait_for("native.exe exited with code 42", EVENT_TIMEOUT, start=mark)
        driver.screenshot("native")

        mark = serial.mark()
        monitor.command("sendkey ctrl-m", settle=0.2)
        serial.wait_for("[wm] minimize Terminal", EVENT_TIMEOUT, start=mark)
        driver.screenshot("minimized")
        driver.move_to(task_button_center(*driver.gop, 0, 1))
        driver.click()
        serial.wait_for("[wm] focus Terminal", EVENT_TIMEOUT, start=mark)
        log("stage: minimized Terminal and restored it from its task button")

        # --- file manager ------------------------------------------------
        driver.move_to(start_center(*driver.gop))
        driver.click()
        serial.wait_for("[menu] open", EVENT_TIMEOUT)
        driver.move_to(menu_item_center(*driver.gop, 1))
        driver.click()
        serial.wait_for("[wm] open Files", EVENT_TIMEOUT)
        driver.screenshot("files")
        log("stage: file manager captured")

        # --- file manager: double-click a text file ----------------------
        row1 = files_row_center(*driver.gop, 1)
        driver.move_to(row1)
        driver.click()
        driver.click()
        serial.wait_for("[fm] open LongFileNameForLfnTest.txt", EVENT_TIMEOUT)
        serial.wait_for("[viewer] Text 21 bytes", EVENT_TIMEOUT)
        driver.screenshot("files_open", settle=0.7)
        ww, wh = work_area(*driver.gop)
        vw = clamp(ww * 54 // 100, 420, 760)
        vh = clamp(wh * 56 // 100, 260, 580)
        driver.move_to(((ww + vw) // 2 - 72, (wh - vh) // 2 + 52))
        driver.click()
        driver.type_text("entry")
        driver.screenshot("viewer_find")
        monitor.command("sendkey ctrl-w", settle=0.2)
        serial.wait_for("[wm] close Viewer", EVENT_TIMEOUT)
        log("stage: opened text preview, clicked Find and searched")

        # --- file manager: double-click EFI directory, then '..' back -----
        time.sleep(0.7)  # keep the next click out of the double-click window
        row0 = files_row_center(*driver.gop, 0)
        mark = serial.mark()
        driver.move_to(row0)
        driver.click()
        driver.click()
        serial.wait_for("[fm] open EFI", EVENT_TIMEOUT, start=mark)
        serial.wait_for("cwd is now /EFI", EVENT_TIMEOUT, start=mark)
        time.sleep(0.7)
        mark = serial.mark()
        driver.move_to(row0)  # row 0 is now ".."
        driver.click()
        driver.click()
        serial.wait_for("[fm] open ..", EVENT_TIMEOUT, start=mark)
        serial.wait_for("cwd is now /", EVENT_TIMEOUT, start=mark)
        log("stage: file manager double-click navigated EFI and back to /")

        # Search the actual FAT32 listing and activate a file via Enter.
        mark = serial.mark()
        monitor.command("sendkey ctrl-f", settle=0.18)
        driver.type_text("long")
        monitor.command("sendkey ret", settle=0.12)
        serial.wait_for("[viewer] Text 21 bytes", EVENT_TIMEOUT, start=mark)
        monitor.command("sendkey ctrl-w", settle=0.2)
        serial.wait_for("[wm] close Viewer", EVENT_TIMEOUT, start=mark)

        # Keyboard-only launcher, a directory result, and the Home button.
        mark = serial.mark()
        monitor.command("sendkey f1", settle=0.2)
        serial.wait_for("[menu] open", EVENT_TIMEOUT, start=mark)
        driver.type_text("efi")
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("cwd is now /EFI", EVENT_TIMEOUT, start=mark)
        cx, cy, _, _ = files_client_rect(*driver.gop)
        driver.move_to((cx + 22, cy + 18))
        mark = serial.mark()
        driver.click()
        serial.wait_for("cwd is now /", EVENT_TIMEOUT, start=mark)
        log("stage: Files filter, keyboard launcher, folder search and Home")

        # The RustOS shortcut resolves to the real folder. Run its FAT32
        # executable a second time through Files after the shell run.
        mark = serial.mark()
        driver.move_to((cx + 62, cy + FM_TOOLBAR_H + 36 + 2 * 32 + 15))
        driver.click()
        serial.wait_for("cwd is now /EFI/RustOS", EVENT_TIMEOUT, start=mark)
        driver.type_text("demo")
        driver.screenshot("filter")
        monitor.command("sendkey ret", settle=0.2)
        serial.wait_for("image source: FAT32", EVENT_TIMEOUT, start=mark)
        serial.wait_for("PE-KERNEL: demo.exe exited with code 0", EVENT_TIMEOUT, start=mark)
        mark = serial.mark()
        driver.move_to((cx + 22, cy + 18))
        driver.click()
        serial.wait_for("cwd is now /", EVENT_TIMEOUT, start=mark)
        log("stage: second ring-3 launch from Files on FAT32")

        # --- about -------------------------------------------------------
        driver.move_to(start_center(*driver.gop))
        driver.click()
        serial.wait_for("[menu] open", EVENT_TIMEOUT)
        driver.move_to(menu_item_center(*driver.gop, 2))
        driver.click()
        serial.wait_for("[wm] open About", EVENT_TIMEOUT)
        driver.screenshot("about")
        log("stage: about window captured")

        # --- close Terminal, drag About and Files, open/close the menu ---
        # Regression for the drop-shadow damage bug: repainting only the
        # window rectangle left the 4 px shadow strips on the desktop after
        # every drag/close/menu action. The cleanup screenshot must match the
        # initial clean desktop outside the final windows and cursor.
        term = terminal_rect(*driver.gop)
        mark = serial.mark()
        driver.move_to(close_center(term))
        driver.click()
        serial.wait_for("[wm] close Terminal", EVENT_TIMEOUT, start=mark)

        about = about_rect(*driver.gop)
        about_start = title_grab(about)
        about_end = (40 + about[2] // 2, 430 + BORDER_W + 10)
        driver.drag(about_start, about_end, "[wm] drag end About")

        files = files_rect(*driver.gop)
        files_start = title_grab(files)
        files_end = (520 + files[2] // 2, 130 + BORDER_W + 10)
        driver.drag(files_start, files_end, "[wm] drag end Files")

        driver.move_to(start_center(*driver.gop))
        driver.click()
        serial.wait_for("[menu] open", EVENT_TIMEOUT)
        driver.move_to((900, 680))
        driver.click()
        serial.wait_for("[menu] closed", EVENT_TIMEOUT)
        driver.screenshot("cleanup", settle=0.6)
        log("stage: drag/close/menu cleanup screenshot captured")

        # --- maximize / restore and taskbar focus ------------------------
        files = files_rect(*driver.gop)
        files_final_rect = (520, 130, files[2], files[3])
        maximize = maximize_center(files_final_rect)
        mark = serial.mark()
        driver.move_to(maximize)
        driver.click()
        serial.wait_for("[wm] focus Files", EVENT_TIMEOUT, start=mark)
        driver.screenshot("maximized", settle=0.6)
        log("stage: Files maximized screenshot captured")

        maximize = maximize_center((0, 0, *driver.gop))
        mark = serial.mark()
        driver.move_to(maximize)
        driver.click()
        serial.wait_for("[wm] focus Files", EVENT_TIMEOUT, start=mark)
        driver.screenshot("restored", settle=0.6)
        log("stage: Files restored screenshot captured")

        # Resize Files by dragging its bottom-right grip up-left. Width clamps
        # to the 420 px minimum (dx=-70 from 460), height becomes 230.
        grip_start = (files_final_rect[0] + files_final_rect[2] - 10,
                      files_final_rect[1] + files_final_rect[3] - 10)
        driver.drag(grip_start, (900, 350), "drag end Files rect Some(420x230+520,130)")
        driver.screenshot("resized", settle=0.6)
        log("stage: Files resized screenshot captured")

        # Taskbar button 1 of 2 (About opened after Files, independent of z-order).
        mark = serial.mark()
        driver.move_to(task_button_center(*driver.gop, 1, 2))
        driver.click()
        serial.wait_for("[wm] focus About", EVENT_TIMEOUT, start=mark)
        driver.screenshot("focus_about", settle=0.6)
        log("stage: taskbar focus moved to About")

        # --- quit --------------------------------------------------------
        monitor.command("sendkey ctrl-q", settle=0.1)
        serial.wait_for("[gui] exit requested", EVENT_TIMEOUT)
        exit_code = proc.wait(timeout=EXIT_TIMEOUT)
    finally:
        if serial is not None:
            serial.close()
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()

    if exit_code != 0:
        fail("QEMU did not exit cleanly (status %r); ACPI shutdown failed?" % (exit_code,))

    text = open(SERIAL_LOG, "rb").read().decode("utf-8", "replace")
    if "PANIC" in text or "CPU EXCEPTION" in text:
        fail("guest reported a panic/exception; see %s" % SERIAL_LOG)
    required = [
        r"\[gop\] \d+x\d+ pitch=\d+ layout=\w+",
        r"\[gui\] splash",
        r"\[ps2\] mouse ready, packets: (3-byte|4-byte \(wheel\)).*IRQ12 enabled",
        r"\[gui\] desktop ready: \d+x\d+",
        r"\[menu\] open",
        r"\[wm\] open Terminal",
        r"\[term\] cmd=dir",
        r"Volume is RUSTOS",
        r"Directory of /",
        r"\[term\] cmd=cd EFI/RustOS",
        r"cwd is now /EFI/RustOS",
        r"\[term\] cmd=type HELLO\.TXT",
        r"hello from the kernel-v3 FAT32 volume",
        r"\[term\] cmd=run demo\.exe",
        r"Hello from a real PE32\+ \.exe running on bare metal",
        r"PE-KERNEL: demo\.exe exited with code 0",
        r"\[wm\] open Files",
        r"\[fm\] open LongFileNameForLfnTest\.txt",
        r"\[viewer\] Text 21 bytes",
        r"\[fm\] open EFI",
        r"cwd is now /EFI",
        r"\[fm\] open \.\.",
        r"cwd is now /",
        r"\[wm\] open About",
        r"\[wm\] close Terminal",
        r"\[wm\] drag end About rect Some\(\d+x\d+\+\d+,\d+\)",
        r"\[wm\] drag end Files rect Some\(\d+x\d+\+\d+,\d+\)",
        r"\[menu\] closed",
        r"\[wm\] focus About",
        r"\[gui\] exit requested",
    ]
    for pattern in required:
        if not re.search(pattern, text):
            fail("serial log is missing %r" % pattern)
    if text.count("image source: FAT32") != 3 or text.count("PE-KERNEL: demo.exe exited with code 0") != 2:
        fail("expected three successful runs from the boot disk")
    for forbidden in ["KERNEL SELFTEST FAILED", "PE-KERNEL: demo.exe failed", "frame imbalance", "embedded fallback"]:
        if forbidden in text:
            fail("serial log contains %r" % forbidden)

    match = re.search(r"\[gop\] (\d+)x(\d+) pitch=", text)
    gop_width, gop_height = int(match.group(1)), int(match.group(2))
    shots = {name: analyze(name, path) for name, path in SHOTS.items()}
    for shot in shots.values():
        if (shot["width"], shot["height"]) != (gop_width, gop_height):
            fail(
                "%s is %dx%d but GOP reported %dx%d"
                % (shot["path"], shot["width"], shot["height"], gop_width, gop_height)
            )
        if shot["non_blank"] < shot["total"] // 2:
            fail("%s is mostly blank (%d/%d)" % (shot["path"], shot["non_blank"], shot["total"]))
        if shot["unique_colors"] < 20:
            fail("%s has only %d unique colours" % (shot["path"], shot["unique_colors"]))

    pairs = [
        ("splash", "desktop", 50_000),
        ("desktop", "menu", 3_000),
        ("menu", "terminal_dir", 3_000),
        ("terminal_dir", "terminal_demo", 300),
        ("terminal_demo", "files", 30_000),
        ("files", "files_open", 1_000),
        ("files", "about", 1_000),
    ]
    diffs = {}
    for a, b, minimum in pairs:
        count = diff(shots[a], shots[b])
        diffs[(a, b)] = count
        if count < minimum:
            fail("%s and %s differ in only %d pixels (need %d)" % (a, b, count, minimum))

    sx, sy, sw, sh = start_rect(gop_width, gop_height)
    if count_color(shots["viewer_find"], (255, 209, 102)) < 20:
        fail("viewer search did not highlight the actual word")
    def changed(a, b):
        return sum(pixel(shots[a], x, y) != pixel(shots[b], x, y)
                   for x in range(sx, sx + sw) for y in range(sy, sy + sh))
    if changed("desktop", "hover") < 100 or changed("hover", "pressed") < 100:
        fail("Start needs distinct visible hover and pressed states")
    t = ((17 * 255) // (sh - 1)) if sh > 1 else 0
    expected_start = tuple(
        (a * (255 - t) + b * t) // 255
        for a, b in zip(START_TOP, START_BOTTOM)
    )
    if pixel(shots["desktop"], sx + 4, sy + 17) != expected_start:
        fail(
            "desktop: start button gradient missing at %d,%d: %r != %r"
            % (sx + 4, sy + 17, pixel(shots["desktop"], sx + 4, sy + 17), expected_start)
        )
    menu_x, menu_y, menu_w, menu_h = menu_rect(gop_width, gop_height)
    if diff(shots["desktop"], shots["menu"]) < 5_000:
        fail("menu: Start menu did not cover the desktop")
    if count_color(shots["terminal_dir"], TERM_BG) < 5_000:
        fail("terminal_dir: terminal background not visible")
    if count_color(shots["terminal_dir"], TERM_PROMPT) < 10:
        fail("terminal_dir: no prompt pixels")
    if count_color(shots["terminal_dir"], TERM_FG) < 40:
        fail("terminal_dir: no terminal text pixels")
    if count_color(shots["terminal_demo"], TERM_FG) < 40:
        fail("terminal_demo: no terminal text pixels")
    if count_color(shots["minimized"], TERM_BG) >= 5000:
        fail("minimized terminal is still visible")
    if count_color(shots["filter"], FM_SELECTED) < 500:
        fail("file search did not highlight the executable")
    if count_color(shots["files"], FM_SELECTED) < 500:
        fail("files: selected row/sidebar highlight not visible")
    ax, ay, aw, ah = about_rect(gop_width, gop_height)
    if pixel(shots["about"], ax + aw - 20, ay + ah - 15) != WINDOW_CLIENT:
        fail(
            "about: About window client missing at %d,%d: %r"
            % (ax + aw - 20, ay + ah - 15, pixel(shots["about"], ax + aw - 20, ay + ah - 15))
        )

    # The final desktop outside the two moved windows (and their soft-shadow
    # margins) and both cursors must equal the initial clean desktop
    # pixel-for-pixel. Any stale shadow/ghost from drag/close/menu fails here.
    cleanup = shots["cleanup"]
    base = shots["desktop"]
    fw, fh = files_rect(gop_width, gop_height)[2:]
    se = SHADOW_EXTENT
    about_final = (40 - se, 430 - se, aw + 2 * se, ah + 2 * se)
    files_final = (520 - se, 130 - se, fw + 2 * se, fh + 2 * se)
    cursor0 = (gop_width // 2 - 4, gop_height // 2 - 4, CURSOR_W + 8, CURSOR_H + 8)
    cursor1 = (900 - 4, 680 - 4, CURSOR_W + 8, CURSOR_H + 8)
    excluded = [about_final, files_final, cursor0, cursor1]
    stale = []
    for y in range(gop_height - PANEL_H):
        for x in range(gop_width):
            if any(rect_contains(r, x, y) for r in excluded):
                continue
            a = pixel(base, x, y)
            b = pixel(cleanup, x, y)
            if a != b:
                stale.append((x, y, a, b))
                if len(stale) >= 8:
                    break
        if len(stale) >= 8:
            break
    if stale:
        fail("cleanup: stale pixels outside the final windows/cursor: %r" % (stale,))

    # Maximize fills the work area with the File Manager client; restore
    # returns to the moved window and resize shrinks it to the 420 px minimum.
    mx = shots["maximized"]
    if pixel(mx, 500, 700) != WINDOW_CLIENT:
        fail("maximized: Files client missing at 500,700: %r" % (pixel(mx, 500, 700),))
    restored = shots["restored"]
    if pixel(restored, 900, 300) != WINDOW_CLIENT:
        fail("restored: Files client missing at 900,300: %r" % (pixel(restored, 900, 300),))
    resized = shots["resized"]
    if pixel(resized, 800, 350) != WINDOW_CLIENT:
        fail("resized: Files new client missing at 800,350: %r" % (pixel(resized, 800, 350),))
    if pixel(resized, 950, 300) == WINDOW_CLIENT:
        fail("resized: old Files client still visible at 950,300")
    focus_about = shots["focus_about"]
    if pixel(focus_about, 40 + aw - 20, 430 + ah - 15) != WINDOW_CLIENT:
        fail(
            "focus_about: About window missing at %d,%d: %r"
            % (40 + aw - 20, 430 + ah - 15, pixel(focus_about, 40 + aw - 20, 430 + ah - 15))
        )

    log("")
    log("=== serial (tail) ===")
    lines = [line for line in text.replace("\r", "").splitlines() if line.strip()]
    for line in lines[-30:]:
        log(line)
    log("")
    log("=== screenshot verification ===")
    for shot in shots.values():
        log(
            "%s: %dx%d, %d unique colours, %d non-black pixels"
            % (
                os.path.basename(shot["path"]),
                shot["width"],
                shot["height"],
                shot["unique_colors"],
                shot["non_blank"],
            )
        )
    for (a, b), count in diffs.items():
        log("%s vs %s: %d pixels differ" % (a, b, count))
    log("")
    log(
        "PASS: splash, desktop, start menu, terminal (dir + run demo.exe), "
        "file manager, About and the drag/close/menu cleanup verified by screendump; PS/2 mouse + keyboard "
        "driven through the QEMU monitor; ACPI poweroff (QEMU exit 0)"
    )
    log("artifacts: %s" % ARTIFACTS)


if __name__ == "__main__":
    main()
