#!/usr/bin/env python3
"""Boot the console selftest in headless QEMU and verify video + keyboard.

QEMU runs with `-display none`, the serial port on a unix socket and the
monitor on another unix socket.  We wait for the guest to announce that it is
ready for keys, inject keys with the monitor's `sendkey`, capture screen dumps
with `screendump`, and finally check that the serial log contains the decoded
keys and that the PPM screenshots are non-blank and changed between the two
captures.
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
ARTIFACTS = os.path.join(HERE, "artifacts")
ESP = os.path.join(HERE, "esp")
EFI = os.path.join(
    HERE, "target", "x86_64-unknown-uefi", "release", "rustos-console-selftest.efi"
)
OVMF = "/usr/share/ovmf/OVMF.fd"

SERIAL_SOCK = "/tmp/rustos-console-serial.sock"
MONITOR_SOCK = "/tmp/rustos-console-monitor.sock"
SERIAL_LOG = os.path.join(ARTIFACTS, "serial.log")
SHOT_BEFORE = os.path.join(ARTIFACTS, "screen-before.ppm")
SHOT_AFTER = os.path.join(ARTIFACTS, "screen-after.ppm")

BOOT_TIMEOUT = 120.0
KEY_TIMEOUT = 20.0
EXIT_TIMEOUT = 30.0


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
    for path in (SERIAL_SOCK, MONITOR_SOCK, SERIAL_LOG, SHOT_BEFORE, SHOT_AFTER):
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass


def connect(path, timeout=10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.connect(path)
            sock.setblocking(False)
            return sock
        except (FileNotFoundError, ConnectionRefusedError, OSError):
            sock.close()
            time.sleep(0.05)
    raise RuntimeError("could not connect to %s" % path)


class Serial:
    """Reads the serial socket continuously and keeps the whole log."""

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

    def wait_for(self, needle, timeout):
        if isinstance(needle, str):
            needle = needle.encode()
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump()
            if needle in self.data:
                return
            time.sleep(0.05)
        tail = bytes(self.data[-800:]).decode("utf-8", "replace")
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

    def command(self, command, settle=0.2):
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
        fail("%s is truncated: %d pixel bytes, expected %d" % (path, len(pixels), width * height * 3))
    return width, height, pixels


def analyze(path):
    width, height, pixels = read_ppm(path)
    colors = set()
    non_blank = 0
    background = 0
    for off in range(0, len(pixels), 3):
        px = pixels[off : off + 3]
        colors.add(px)
        if px != b"\x00\x00\x00":
            non_blank += 1
        if px == b"\x00\x00\xaa":  # DARK_BLUE console background
            background += 1
    return {
        "path": path,
        "width": width,
        "height": height,
        "unique_colors": len(colors),
        "non_blank": non_blank,
        "background": background,
        "pixels": pixels,
    }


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
        monitor_sock = connect(MONITOR_SOCK)
        serial = Serial(connect(SERIAL_SOCK))
        monitor = Monitor(monitor_sock)

        serial.wait_for("READY-FOR-KEYS", BOOT_TIMEOUT)
        log("serial: guest is ready for keys")
        time.sleep(0.5)
        monitor.command("screendump %s" % SHOT_BEFORE, settle=1.0)

        monitor.command("sendkey h")
        serial.wait_for("[kbd] 'h'", KEY_TIMEOUT)
        monitor.command("sendkey i")
        serial.wait_for("[kbd] 'i'", KEY_TIMEOUT)
        # Shift+1 exercises the Shift modifier end to end.
        monitor.command("sendkey shift-1")
        serial.wait_for("[kbd] '!'", KEY_TIMEOUT)
        time.sleep(0.5)
        monitor.command("screendump %s" % SHOT_AFTER, settle=1.0)

        monitor.command("sendkey ret")
        serial.wait_for("KBD-DONE", KEY_TIMEOUT)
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
    required = [
        r"\[gop\] \d+x\d+ pitch=\d+ layout=\w+ base=0x[0-9a-f]+",
        r"\[boot\] ExitBootServices OK",
        r"\[kbd\] i8042 initialized",
        r"\[kbd\] 'h' \(0x68\)",
        r"\[kbd\] 'i' \(0x69\)",
        r"\[kbd\] '!' \(0x21\)",
        r"\[kbd\] Enter \(0x0a\)",
        r"KBD-DONE keys=4",
    ]
    for pattern in required:
        if not re.search(pattern, text):
            fail("serial log is missing %r" % pattern)

    match = re.search(r"\[gop\] (\d+)x(\d+)", text)
    gop_width, gop_height = int(match.group(1)), int(match.group(2))
    before = analyze(SHOT_BEFORE)
    after = analyze(SHOT_AFTER)
    for shot in (before, after):
        if (shot["width"], shot["height"]) != (gop_width, gop_height):
            fail(
                "%s is %dx%d but GOP reported %dx%d"
                % (shot["path"], shot["width"], shot["height"], gop_width, gop_height)
            )
        if shot["non_blank"] == 0:
            fail("%s is completely blank" % shot["path"])
        if shot["unique_colors"] < 8:
            fail("%s has only %d unique colours" % (shot["path"], shot["unique_colors"]))
        if shot["background"] < 1000:
            fail("%s does not show the console background colour" % shot["path"])
    diff = sum(
        1
        for i in range(0, len(before["pixels"]), 3)
        if before["pixels"][i : i + 3] != after["pixels"][i : i + 3]
    )
    # The echo area is small: three glyphs plus the cursor moved are ~70
    # pixels on a 1280x800 screen. 40 still proves the screen changed.
    if diff < 40:
        fail("screenshots differ in only %d pixels; keyboard echo not visible?" % diff)

    log("")
    log("=== serial (tail) ===")
    lines = [line for line in text.splitlines() if line.strip()]
    for line in lines[-14:]:
        log(line)
    log("")
    log("=== screenshot verification ===")
    for shot in (before, after):
        log(
            "%s: %dx%d, %d unique colours, %d non-black pixels, %d background pixels"
            % (
                os.path.basename(shot["path"]),
                shot["width"],
                shot["height"],
                shot["unique_colors"],
                shot["non_blank"],
                shot["background"],
            )
        )
    log("screens changed in %d pixels between the two captures" % diff)
    log("")
    log("PASS: video (GOP framebuffer + screendump) and keyboard (PS/2 sendkey) verified")
    log("artifacts: %s" % ARTIFACTS)


if __name__ == "__main__":
    main()
