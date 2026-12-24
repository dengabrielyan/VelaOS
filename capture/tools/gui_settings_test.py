#!/usr/bin/env python3
"""Drive the real GUI Settings window and verify capture integration.

Isolated QEMU+OVMF run (fresh temp dir, `snapshot=on`, `-net none`,
`-display none`, `RUSTOS_CAPTURE_MODE=virtual`): capture starts OFF; the test
opens Start -> searches "Settings" -> opens the Settings window, navigates the
real focus rows with the keyboard and toggles microphone recording and camera
preview through `SystemAction`s. It verifies serial evidence that each stream
starts only on the explicit toggle and releases on the second toggle, and it
saves screendumps of the Settings window while recording and previewing.

No host camera, microphone, audio backend or physical device is attached.
"""

import argparse
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from qemu_test import DEFAULT_OVMF, capture_args_from_script  # noqa: E402


class SerialReader:
    def __init__(self, proc):
        self.proc = proc
        self.lines = []
        self.lock = threading.Lock()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self):
        for raw in self.proc.stdout:
            line = raw.rstrip("\r\n")
            with self.lock:
                self.lines.append(line)
            print(line, flush=True)

    def text(self):
        with self.lock:
            return "\n".join(self.lines)

    def wait(self, needle, timeout, start=0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            with self.lock:
                if needle in "\n".join(self.lines[start:]):
                    return True
            if self.proc.poll() is not None:
                break
            time.sleep(0.05)
        return False

    def mark(self):
        with self.lock:
            return len(self.lines)


class Monitor:
    def __init__(self, path, timeout=30.0):
        deadline = time.time() + timeout
        self.sock = None
        while time.time() < deadline:
            if os.path.exists(path):
                try:
                    self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                    self.sock.connect(path)
                    self.sock.settimeout(0.2)
                    break
                except OSError:
                    self.sock = None
            time.sleep(0.05)
        if self.sock is None:
            raise RuntimeError("monitor socket not available: %s" % path)
        time.sleep(0.1)
        try:
            self.sock.recv(4096)
        except OSError:
            pass

    def command(self, line, settle=0.08):
        self.sock.sendall((line + "\n").encode())
        time.sleep(settle)
        try:
            while True:
                self.sock.recv(4096)
        except OSError:
            pass

    def sendkey(self, key, settle=0.09):
        self.command("sendkey %s" % key, settle)

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rustos-root", required=True)
    parser.add_argument("--kernel", required=True, help="GUI kernel EFI binary with capture::bind_usb wiring")
    parser.add_argument("--artifacts", help="directory to copy logs/screendumps into")
    parser.add_argument("--timeout", type=float, default=90.0)
    args = parser.parse_args()
    qemu = os.environ.get("QEMU", "qemu-system-x86_64")
    ovmf = os.environ.get("OVMF", DEFAULT_OVMF)
    if not os.path.exists(args.kernel):
        sys.exit("kernel EFI not found: %s" % args.kernel)
    if shutil.which(qemu) is None:
        sys.exit("QEMU not found: %s" % qemu)

    work = tempfile.mkdtemp(prefix="rustos-capture-gui-")
    disk = os.path.join(work, "boot.img")
    log_path = os.path.join(work, "serial.log")
    monitor_path = os.path.join(work, "monitor.sock")
    mkdisk = os.path.join(args.rustos_root, "kernel-v3", "tools", "mkdisk.py")
    mk = subprocess.run(
        [sys.executable, mkdisk, "--kernel", args.kernel, "-o", disk],
        cwd=os.path.join(args.rustos_root, "kernel-v3"),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if mk.returncode != 0:
        sys.exit("mkdisk failed:\n" + mk.stdout)

    extra = capture_args_from_script(args.rustos_root, "virtual")
    cmd = [
        qemu,
        "-machine", "q35",
        "-m", "512M",
        "-bios", ovmf,
        "-drive", "file=%s,format=raw,if=ide,index=0,snapshot=on" % disk,
        "-net", "none",
        "-display", "none",
        "-serial", "stdio",
        "-monitor", "unix:%s,server=on,wait=off" % monitor_path,
        "-no-reboot",
    ] + extra
    print("[gui_settings] qemu extra=%r" % (extra,), flush=True)
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        bufsize=1,
    )
    serial = SerialReader(proc)
    failures = []

    def expect(mark, needle, timeout=12.0, label=None):
        if not serial.wait(needle, timeout, start=mark):
            failures.append("missing serial marker: %r (%s)" % (needle, label or ""))

    def reject(needle):
        if needle in serial.text():
            failures.append("forbidden serial marker: %r" % needle)

    monitor = None
    timed_out = False
    try:
        if not serial.wait("[gui] desktop ready", args.timeout):
            failures.append("desktop did not become ready")
            raise RuntimeError("boot failure")
        # Capture must be off before any explicit UI toggle.
        if "[capture] microphone ON" in serial.text() or "[capture] camera preview ON" in serial.text():
            failures.append("capture started during boot without explicit user action")
        if "[capture] usb transport bound" not in serial.text():
            failures.append("capture::bind_usb was not called by the GUI")

        monitor = Monitor(monitor_path)
        # Open Start menu with Ctrl+Esc (real UI shortcut), search Settings.
        mark = serial.mark()
        monitor.sendkey("ctrl-esc", settle=0.3)
        expect(mark, "[menu] open", 4.0, "start menu")
        for key in ["s", "e", "t", "t", "i", "n", "g", "s"]:
            monitor.sendkey(key, settle=0.16)
        mark = serial.mark()
        monitor.sendkey("ret", settle=0.3)
        expect(mark, "[wm] open Settings", 6.0, "settings window")
        time.sleep(0.6)

        # Row order of interactive controls: 6 output, 7 volume, 8 mute,
        # 10 mic selector, 11 mic toggle, 12 camera selector, 13 camera toggle.
        # Initial focus depends on which controls are enabled (without HDA the
        # audio rows are skipped, so focus starts at 10). End moves focus to
        # the last enabled row before 13: row 12 because the virtual camera is
        # available. Up then lands on the microphone toggle (row 11) in every
        # configuration where the camera is available.
        monitor.sendkey("end", settle=0.25)
        monitor.sendkey("up", settle=0.25)
        # Explicit microphone enable via Enter on row 11.
        mark = serial.mark()
        monitor.sendkey("ret", settle=0.3)
        expect(mark, "[capture] microphone ON (explicit enable)", 6.0, "mic on via Settings")
        expect(mark, "[capture] microphone enabled=1", 6.0, "release action log")
        monitor.command("screendump %s" % os.path.join(work, "settings-mic-on.ppm"), settle=0.35)
        # Let some PCM accumulate, then disable with the same toggle.
        time.sleep(0.5)
        mark = serial.mark()
        monitor.sendkey("ret", settle=0.3)
        expect(mark, "[capture] microphone OFF (released)", 6.0, "mic off via Settings")
        expect(mark, "[capture] microphone enabled=0", 6.0, "release action log off")
        # Row 11 -> 12 (camera selector) -> 13 (camera toggle).
        monitor.sendkey("down", settle=0.25)
        monitor.sendkey("down", settle=0.25)
        mark = serial.mark()
        monitor.sendkey("ret", settle=0.25)
        expect(mark, "[capture] camera preview ON (explicit enable)", 6.0, "camera preview on via Settings")
        expect(mark, "[capture] camera enabled=1", 6.0, "release action log camera on")
        expect(mark, "[capture] preview frame 1: MJPEG 64x48", 8.0, "first preview frame")
        monitor.command("screendump %s" % os.path.join(work, "settings-camera-on.ppm"), settle=0.35)
        time.sleep(0.4)
        mark = serial.mark()
        monitor.sendkey("ret", settle=0.25)
        expect(mark, "[capture] camera preview OFF (released)", 6.0, "camera preview off via Settings")
        expect(mark, "[capture] camera enabled=0", 6.0, "release action log camera off")
        monitor.command("screendump %s" % os.path.join(work, "settings-after-stop.ppm"), settle=0.3)

        # Ask the GUI's COM1 fallback to shut down cleanly through ACPI S5.
        try:
            proc.stdin.write("shutdown\n")
            proc.stdin.flush()
        except OSError:
            pass
        deadline = time.time() + 15.0
        while time.time() < deadline and proc.poll() is None:
            time.sleep(0.05)
        if proc.poll() is None:
            timed_out = True
            proc.kill()
    except RuntimeError:
        pass
    finally:
        if monitor is not None:
            monitor.close()
        if proc.poll() is None:
            proc.kill()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        serial.thread.join(timeout=5)

    text = serial.text()
    with open(log_path, "w", encoding="utf-8") as f:
        f.write(text + "\n")
    if args.artifacts:
        os.makedirs(args.artifacts, exist_ok=True)
        shutil.copyfile(log_path, os.path.join(args.artifacts, "capture-qemu-gui-settings.log"))
        for name in ("settings-mic-on.ppm", "settings-camera-on.ppm", "settings-after-stop.ppm"):
            src = os.path.join(work, name)
            if os.path.exists(src):
                shutil.copyfile(src, os.path.join(args.artifacts, name))

    if timed_out:
        failures.append("QEMU did not exit after shutdown")
    if proc.returncode != 0:
        failures.append("QEMU exit status %s" % proc.returncode)
    for marker in ("RustOS KERNEL PANIC", "CPU EXCEPTION", "SELFTEST FAIL", "LIVE FAIL"):
        reject(marker)
    # The explicit toggles must be the only ON transitions; after OFF there
    # must be no further preview frame lines.
    tail = text.split("[capture] camera preview OFF (released)", 1)
    if len(tail) == 2 and "[capture] preview frame" in tail[1]:
        # poll() can print a final frame line in the same serial batch before
        # the OFF line; after the OFF line nothing should be emitted.
        failures.append("preview frames continued after camera OFF")

    if failures:
        print("[gui_settings] FAIL (%d issue(s)) log=%s" % (len(failures), log_path))
        for item in failures:
            print("  - " + item)
        sys.exit(1)
    print("[gui_settings] PASS log=%s" % log_path)


if __name__ == "__main__":
    main()
