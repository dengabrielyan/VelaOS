#!/usr/bin/env python3
"""Boot the GUI selftest in headless QEMU and verify it end to end.

QEMU runs with `-display none`, the serial port and the monitor on unix
sockets.  The driver waits for guest markers, injects input with the monitor
(`mouse_move`, `mouse_button`, `sendkey`), captures the screen at every stage
with `screendump` and finally checks that:

* the serial log contains the expected stage markers;
* every PPM has the GOP resolution, many colours and is not blank;
* consecutive stages differ in enough pixels;
* targeted pixels prove the desktop, dragged window, menu and terminal are
  where they are expected to be;
* the guest powers off through ACPI (QEMU exits with status 0).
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
ESP = os.path.join(HERE, "esp")
EFI = os.path.join(
    HERE, "target", "x86_64-unknown-uefi", "release", "rustos-gui-selftest.efi"
)
OVMF = "/usr/share/ovmf/OVMF.fd"

SERIAL_SOCK = "/tmp/rustos-gui-serial.sock"
MONITOR_SOCK = "/tmp/rustos-gui-monitor.sock"
SERIAL_LOG = os.path.join(ARTIFACTS, "serial.log")

SHOTS = {
    "splash": os.path.join(ARTIFACTS, "splash.ppm"),
    "desktop": os.path.join(ARTIFACTS, "desktop.ppm"),
    "dragged": os.path.join(ARTIFACTS, "window-dragged.ppm"),
    "menu": os.path.join(ARTIFACTS, "menu-open.ppm"),
    "terminal": os.path.join(ARTIFACTS, "terminal.ppm"),
}

BOOT_TIMEOUT = 120.0
EVENT_TIMEOUT = 20.0
EXIT_TIMEOUT = 30.0

# Colours from rustos-gui/src/theme.rs (Tide, screendump writes RGB).
START_TOP = (0x16, 0xB3, 0xAC)
START_BOTTOM = (0x07, 0x6F, 0x79)
TERM_BG = (0x0B, 0x1C, 0x2B)
TERM_FG = (0xD4, 0xDC, 0xEC)
WINDOW_CLIENT = (0xF6, 0xF9, 0xFC)


def log(message):
    print(message, flush=True)


def fail(message):
    print("FAIL: " + message, file=sys.stderr, flush=True)
    raise SystemExit(1)


def prepare():
    if not os.path.isfile(EFI):
        fail("selftest EFI not built: %s (run cargo build --release in selftest/)" % EFI)
    if not os.path.isfile(OVMF):
        fail("OVMF firmware not found at %s" % OVMF)
    if os.path.isdir(ARTIFACTS):
        shutil.rmtree(ARTIFACTS)
    os.makedirs(ARTIFACTS)
    boot_dir = os.path.join(ESP, "EFI", "BOOT")
    if os.path.isdir(ESP):
        shutil.rmtree(ESP)
    os.makedirs(boot_dir)
    shutil.copyfile(EFI, os.path.join(boot_dir, "BOOTX64.EFI"))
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
    """Continuously drains the serial socket and keeps the whole log."""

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
        tail = bytes(self.data[-1200:]).decode("utf-8", "replace")
        fail("timed out waiting for %r on serial; tail:\n%s" % (needle, tail))

    def text(self):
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


def move_mouse(monitor, serial, dx, dy, expect=None):
    """Send a relative move in <=100 px chunks (8-bit PS/2 deltas)."""
    mark = serial.mark()
    while dx or dy:
        sx = max(-100, min(100, dx))
        sy = max(-100, min(100, dy))
        monitor.command("mouse_move %d %d" % (sx, sy), settle=0.06)
        dx -= sx
        dy -= sy
    if expect is not None:
        serial.wait_for(
            "[mouse] cursor %d,%d" % expect, EVENT_TIMEOUT, start=mark
        )


def main():
    prepare()
    qemu_cmd = [
        "qemu-system-x86_64",
        "-machine",
        "q35",
        "-m",
        "512M",
        "-bios",
        OVMF,
        "-drive",
        "format=raw,file=fat:rw:%s,if=ide,index=0" % ESP,
        "-net",
        "none",
        "-display",
        "none",
        "-serial",
        "unix:%s,server,nowait" % SERIAL_SOCK,
        "-monitor",
        "unix:%s,server,nowait" % MONITOR_SOCK,
        "-no-reboot",
    ]
    log("$ " + " ".join(qemu_cmd))
    proc = subprocess.Popen(qemu_cmd)
    serial = None
    exit_code = None
    try:
        serial = Serial(connect(SERIAL_SOCK))
        monitor = Monitor(connect(MONITOR_SOCK))

        # --- splash ------------------------------------------------------
        serial.wait_for("[gui] splash", BOOT_TIMEOUT)
        monitor.command("screendump %s" % SHOTS["splash"], settle=0.25)
        log("stage: splash captured")

        # --- desktop -----------------------------------------------------
        serial.wait_for("[gui] ready - poke", BOOT_TIMEOUT)
        time.sleep(0.3)
        monitor.command("screendump %s" % SHOTS["desktop"], settle=0.4)
        log("stage: desktop captured")

        # --- drag the Files window over the Terminal ----------------------
        # The cursor starts at the screen centre (640,400). At 1280x800 the
        # Tide Files window is at (36,56,576,270); its title-bar centre is
        # (324,67). Pressing it raises Files above Terminal and dragging to
        # (800,90) places Files at (512,79), overlapping Terminal.
        move_mouse(monitor, serial, -316, -333, expect=(324, 67))
        monitor.command("mouse_button 1")
        move_mouse(monitor, serial, 476, 23, expect=(800, 90))
        monitor.command("mouse_button 0")
        serial.wait_for("[wm] drag end Files rect", EVENT_TIMEOUT)
        time.sleep(0.2)
        monitor.command("screendump %s" % SHOTS["dragged"], settle=0.4)
        log("stage: Files window dragged over Terminal (raised)")

        # --- open the start menu -----------------------------------------
        # The cursor is at (800,90); at 1280x800 the centred Start button
        # centre is (552,776).
        move_mouse(monitor, serial, -248, 686, expect=(552, 776))
        monitor.command("mouse_button 1")
        monitor.command("mouse_button 0")
        serial.wait_for("[menu] open", EVENT_TIMEOUT)
        time.sleep(0.2)
        monitor.command("screendump %s" % SHOTS["menu"], settle=0.4)
        log("stage: start menu open")

        # --- click "Terminal" (raises it again), type help ---------------
        # First menu tile centre is (502,517).
        move_mouse(monitor, serial, -50, -259, expect=(502, 517))
        monitor.command("mouse_button 1")
        monitor.command("mouse_button 0")
        serial.wait_for("[wm] focus Terminal", EVENT_TIMEOUT)
        for key in ("h", "e", "l", "p"):
            monitor.command("sendkey %s" % key, settle=0.08)
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("[term] cmd=help", EVENT_TIMEOUT)
        # Also show the simulated PE execution output in the same window.
        for key in ("d", "e", "m", "o", "dot", "e", "x", "e"):
            monitor.command("sendkey %s" % key, settle=0.06)
        monitor.command("sendkey ret", settle=0.1)
        serial.wait_for("[term] cmd=demo.exe", EVENT_TIMEOUT)
        time.sleep(0.3)
        monitor.command("screendump %s" % SHOTS["terminal"], settle=0.4)
        log("stage: terminal command captured")

        # --- quit: Ctrl+Q powers the machine off -------------------------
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
    if "[gui] PANIC" in text:
        fail("guest panicked; see %s" % SERIAL_LOG)
    required = [
        r"\[gop\] \d+x\d+ pitch=\d+ layout=\w+",
        r"\[boot\] ExitBootServices OK",
        r"\[ps2\] keyboard \+ mouse ready, mouse packets: (3-byte|4-byte \(wheel\))",
        r"\[gui\] splash",
        r"\[gui\] desktop ready: \d+x\d+",
        r"\[wm\] drag start Files cursor \d+,\d+",
        r"\[wm\] drag end Files rect Some\(\d+x\d+\+\d+,\d+\)",
        r"\[menu\] open",
        r"\[wm\] focus Terminal",
        r"\[term\] cmd=help",
        r"\[term\] cmd=demo.exe",
        r"\[gui\] exit requested",
    ]
    for pattern in required:
        if not re.search(pattern, text):
            fail("serial log is missing %r" % pattern)

    match = re.search(r"\[gop\] (\d+)x(\d+)", text)
    gop_width, gop_height = int(match.group(1)), int(match.group(2))

    shots = {name: analyze(name, path) for name, path in SHOTS.items()}
    for shot in shots.values():
        if (shot["width"], shot["height"]) != (gop_width, gop_height):
            fail(
                "%s is %dx%d but GOP reported %dx%d"
                % (
                    shot["path"],
                    shot["width"],
                    shot["height"],
                    gop_width,
                    gop_height,
                )
            )
        if shot["non_blank"] < shot["total"] // 2:
            fail("%s is mostly blank (%d/%d)" % (shot["path"], shot["non_blank"], shot["total"]))
        if shot["unique_colors"] < 20:
            fail("%s has only %d unique colours" % (shot["path"], shot["unique_colors"]))

    pairs = [
        ("splash", "desktop", 100_000),
        ("desktop", "dragged", 10_000),
        ("dragged", "menu", 5_000),
        ("menu", "terminal", 5_000),
    ]
    diffs = {}
    for a, b, minimum in pairs:
        count = diff(shots[a], shots[b])
        diffs[(a, b)] = count
        if count < minimum:
            fail(
                "%s and %s differ in only %d pixels (need %d)"
                % (a, b, count, minimum)
            )

    # Targeted pixel checks: these prove the right thing is on screen, not
    # just that "something changed".
    t = (17 * 255) // 33
    expected_start = tuple(
        (a * (255 - t) + b * t) // 255
        for a, b in zip(START_TOP, START_BOTTOM)
    )
    if pixel(shots["desktop"], 538, 776) != expected_start:
        fail("desktop: start button gradient missing at 538,776")
    if count_color(shots["desktop"], WINDOW_CLIENT) < 10_000:
        fail("desktop: light Files/Terminal client surfaces missing")
    if count_color(shots["dragged"], WINDOW_CLIENT) < 10_000:
        fail("dragged: light Files client surface missing")
    # (800,340) is blank File Manager client area below the rows; Files is
    # raised above Terminal there after the drag. (1200,320) remains
    # Terminal's dark client.
    if pixel(shots["dragged"], 800, 340) != WINDOW_CLIENT:
        fail("dragged: Files is not above Terminal at 800,340")
    if pixel(shots["dragged"], 1200, 320) != TERM_BG:
        fail("dragged: Terminal dark client missing at 1200,320")
    if pixel(shots["menu"], 640, 424) != (0xFF, 0xFF, 0xFF):
        fail("menu: Start menu search pill missing at 640,424")
    # After clicking Terminal in the menu it is raised above the moved Files.
    if pixel(shots["terminal"], 900, 310) != TERM_BG:
        fail("terminal: Terminal was not raised above Files at 900,310")
    if count_color(shots["terminal"], TERM_BG) < 10_000:
        fail("terminal: terminal background not visible")
    if count_color(shots["terminal"], TERM_FG) < 40:
        fail("terminal: no terminal text pixels (help output missing)")

    log("")
    log("=== serial (tail) ===")
    lines = [line for line in text.splitlines() if line.strip()]
    for line in lines[-24:]:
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
        "PASS: splash, desktop, window drag, start menu and terminal verified "
        "by screendump; PS/2 mouse + keyboard driven through the QEMU monitor; "
        "ACPI poweroff (QEMU exit 0)"
    )
    log("artifacts: %s" % ARTIFACTS)


if __name__ == "__main__":
    main()
