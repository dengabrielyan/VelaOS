#!/usr/bin/env python3
"""Boot the rustos-mouse selftest in headless QEMU and verify IRQ12 delivery.

QEMU exposes COM1 and the monitor on unix sockets.  After the guest prints
`[mouse] IRQ12 ready`, this driver injects relative movement and button
changes with the monitor's `mouse_move`/`mouse_button` commands.  The guest
must decode those packets in its IRQ12 handler (not by polling), print each
event, and finish with `MOUSE IRQ12 SELFTEST OK` followed by ACPI shutdown.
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
    HERE, "target", "x86_64-unknown-uefi", "release", "rustos-mouse-selftest.efi"
)
OVMF = "/usr/share/ovmf/OVMF.fd"
SERIAL_LOG = os.path.join(ARTIFACTS, "serial.log")

PID = os.getpid()
SERIAL_SOCK = "/tmp/rustos-mouse-serial-%d.sock" % PID
MONITOR_SOCK = "/tmp/rustos-mouse-monitor-%d.sock" % PID

BOOT_TIMEOUT = 120.0
EVENT_TIMEOUT = 30.0
EXIT_TIMEOUT = 30.0


def log(message):
    print(message, flush=True)


def fail(message):
    print("FAIL: " + message, file=sys.stderr, flush=True)
    raise SystemExit(1)


def prepare():
    if not os.path.isfile(EFI):
        fail("selftest EFI not built: %s" % EFI)
    if not os.path.isfile(OVMF):
        fail("OVMF firmware not found at %s" % OVMF)
    os.makedirs(ARTIFACTS, exist_ok=True)
    if os.path.isdir(ESP):
        shutil.rmtree(ESP)
    boot_dir = os.path.join(ESP, "EFI", "BOOT")
    os.makedirs(boot_dir)
    shutil.copyfile(EFI, os.path.join(boot_dir, "BOOTX64.EFI"))
    for path in (SERIAL_SOCK, MONITOR_SOCK, SERIAL_LOG):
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
            time.sleep(0.02)
        tail = bytes(self.data[-1600:]).decode("utf-8", "replace")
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


def verify(text):
    events = re.findall(
        r"\[mouse\] event #(\d+) dx=(-?\d+) dy=(-?\d+) wheel=(-?\d+) "
        r"left=(true|false) right=(true|false) middle=(true|false)",
        text,
    )
    if len(events) < 4:
        fail("expected at least 4 decoded events, got %d" % len(events))
    if not any(int(dx) or int(dy) for _, dx, dy, *_ in events):
        fail("no event carried non-zero movement")
    if not any(left == "true" for *_, left, _right, _middle in events):
        fail("no event carried the left button")
    match = re.search(
        r"\[mouse\] irqs=(\d+) bytes=(\d+) events=(\d+) dropped=(\d+) "
        r"unexpected=(\d+) spurious=(\d+)",
        text,
    )
    if match is None:
        fail("final IRQ statistics line is missing")
    irqs, byte_count, event_count = (int(match.group(i)) for i in (1, 2, 3))
    if irqs <= 0:
        fail("IRQ12 counter is zero - events did not arrive by interrupt")
    if byte_count < 12:
        fail("only %d auxiliary bytes were received" % byte_count)
    if event_count < 4:
        fail("handler decoded only %d events" % event_count)
    if "MOUSE IRQ12 SELFTEST OK" not in text:
        fail("guest did not print MOUSE IRQ12 SELFTEST OK")
    log(
        "verified: %d decoded events, IRQ12 count %d, %d aux bytes"
        % (len(events), irqs, byte_count)
    )


def main():
    prepare()
    qemu_cmd = [
        "qemu-system-x86_64",
        "-machine",
        "q35",
        "-m",
        "256M",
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

        serial.wait_for("[mouse] IRQ12 ready", BOOT_TIMEOUT)
        log("guest ready; injecting PS/2 events through the QEMU monitor")

        # Relative movement and a left-button press/release. Small deltas fit
        # one PS/2 packet each.
        monitor.command("mouse_move 40 -20")
        monitor.command("mouse_button 1")
        monitor.command("mouse_move 15 25")
        monitor.command("mouse_button 0")
        monitor.command("mouse_move -10 5")

        serial.wait_for("MOUSE IRQ12 SELFTEST OK", EVENT_TIMEOUT)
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
        for path in (SERIAL_SOCK, MONITOR_SOCK):
            try:
                os.unlink(path)
            except FileNotFoundError:
                pass

    if exit_code != 0:
        fail("QEMU did not exit cleanly (status %r); ACPI shutdown failed?" % (exit_code,))

    text = open(SERIAL_LOG, "rb").read().decode("utf-8", "replace")
    if "PANIC" in text:
        fail("guest panicked; see %s" % SERIAL_LOG)
    verify(text)

    log("")
    log("=== serial output ===")
    log(text.rstrip())
    log("")
    log("PASS: IRQ12 delivered PS/2 mouse movement and button events; ACPI poweroff")
    log("serial log: %s" % SERIAL_LOG)


if __name__ == "__main__":
    main()
