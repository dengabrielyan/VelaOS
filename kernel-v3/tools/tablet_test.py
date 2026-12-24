#!/usr/bin/env python3
"""Boot the desktop with a real virtio tablet, then exercise all four corners."""
from pathlib import Path
import json
import os
import re
import socket
import subprocess
import tempfile
import time

root = Path(__file__).resolve().parents[1]
log = root / "artifacts/tablet-serial.log"
disk = root / "build/kernel-v3-gui.img"
log.unlink(missing_ok=True)


def wait_for(fragment):
    for _ in range(500):
        output = log.read_text(errors="replace") if log.exists() else ""
        if fragment in output:
            return output
        if "PANIC" in output or proc.poll() is not None:
            break
        time.sleep(0.05)
    raise RuntimeError("Missing %s\n%s" % (fragment, output[-900:]))


def request(command, **args):
    channel.write(json.dumps(dict(execute=command, arguments=args)).encode() + b"\n")
    while True:
        reply = json.loads(channel.readline())
        if "error" in reply:
            raise RuntimeError(reply)
        if "return" in reply:
            return reply["return"]


def move(x, y):
    events = []
    for axis, pos, extent in (("x", x, width), ("y", y, height)):
        events.append(dict(type="abs", data=dict(axis=axis, value=round(pos * 32767 / (extent - 1)))))
    request("input-send-event", events=events)
    time.sleep(0.12)


def left(down):
    request("input-send-event", events=[dict(type="btn", data=dict(button="left", down=down))])
    time.sleep(0.13)


with tempfile.TemporaryDirectory() as tmp, socket.socket(socket.AF_UNIX) as sock:
    monitor = tmp + "/qmp"
    proc = subprocess.Popen([
        os.getenv("QEMU","qemu-system-x86_64"), "-machine", "q35", "-m", "512M",
        "-bios", os.getenv("OVMF","/usr/share/ovmf/OVMF.fd"),
        "-drive", f"file={disk},if=ide,format=raw,snapshot=on",
        "-net", "none", "-display", "none", "-no-reboot",
        "-serial", f"file:{log}", "-device", "virtio-tablet-pci",
        "-qmp", f"unix:{monitor},server=on,wait=off",
    ])
    try:
        output = wait_for("[gui] desktop ready")
        assert "[input] absolute tablet ready" in output, output[-700:]
        width, height = map(int,re.search(r"desktop ready: (\d+)x(\d+)",output).groups())
        sock.settimeout(5)
        sock.connect(monitor)
        channel = sock.makefile("rwb", buffering=0)
        assert "QMP" in json.loads(channel.readline())
        request("qmp_capabilities")
        for x, y in [(0, 0), (width-1, 0), (0, height-1), (width-1, height-1)]:
            move(x,y)
        move(54,41)
        left(True)
        move(width-1,height-1)
        left(False)
        assert "[wm] open Terminal" not in log.read_text(errors="replace")
        move(54,41)
        left(True)
        left(False)
        wait_for("[wm] open Terminal")
        move((width - 212)//2 + 18, height - 24)
        left(True)
        left(False)
        output = wait_for("[menu] open")
        assert output.count("[wm] open Terminal") == 1 and "tablet stopped" not in output
        request("human-monitor-command", **{"command-line":"sendkey ctrl-q"})
        wait_for("[gui] exit requested")
        assert proc.wait(timeout=10) == 0
        print("PASS: tablet, corners, cancel, shortcut, Start, poweroff")
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)
