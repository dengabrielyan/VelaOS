#!/usr/bin/env python3
"""Headless QEMU/OVMF test of Settings -> real Intel HDA volume/mute controls.

The test boots the GUI kernel with a unique temporary disk, QMP and COM1
sockets, and QEMU's virtual WAV backend (no host sound server). It opens
Start -> Settings with hardware virtio-tablet absolute events, clicks the
real volume/mute controls and requires the guest audio driver to log the
corresponding changes.
"""

import argparse
import json
import os
from pathlib import Path
import select
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import wave


ABS_AXIS_MAX = 32767


def fail(message):
    raise RuntimeError(message)


def raw_axis_for_pixel(pixel, extent_pixels):
    if extent_pixels <= 1:
        return 0
    if not 0 <= pixel < extent_pixels:
        fail(f"pixel {pixel} outside axis extent 0..{extent_pixels - 1}")
    span = extent_pixels - 1
    raw = (pixel * ABS_AXIS_MAX + span - 1) // span
    raw = max(0, min(ABS_AXIS_MAX, raw))
    while raw > 0 and ((raw - 1) * span) // ABS_AXIS_MAX >= pixel:
        raw -= 1
    while raw < ABS_AXIS_MAX and (raw * span) // ABS_AXIS_MAX < pixel:
        raw += 1
    if (raw * span) // ABS_AXIS_MAX != pixel:
        fail(f"cannot encode pixel {pixel}/{span}")
    return raw


class SerialLink:
    def __init__(self, sock):
        self.sock = sock
        self.data = bytearray()
        self.lock = threading.Lock()
        self.closed = False
        self.thread = threading.Thread(target=self._read_loop, daemon=True)
        self.thread.start()

    def _read_loop(self):
        while True:
            try:
                chunk = self.sock.recv(65536)
            except OSError:
                break
            if not chunk:
                break
            with self.lock:
                self.data.extend(chunk)

    def text(self):
        with self.lock:
            return bytes(self.data).decode("utf-8", "replace")

    def wait_for(self, needle, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            text = self.text()
            if needle in text:
                return text
            time.sleep(0.02)
        fail(f"timed out waiting for {needle!r}; serial tail:\n{self.text()[-2000:]}")

    def send(self, payload):
        self.sock.sendall(payload.encode())

    def close(self):
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()


class QmpClient:
    def __init__(self, sock):
        self.sock = sock
        self.reader = sock.makefile("rb")
        self.log = []
        greeting = json.loads(self.reader.readline().decode())
        self.log.append(greeting)
        self.execute("qmp_capabilities")

    def execute(self, command, arguments=None):
        request = {"execute": command}
        if arguments is not None:
            request["arguments"] = arguments
        self.sock.sendall((json.dumps(request) + "\n").encode())
        self.log.append(request)
        while True:
            line = self.reader.readline()
            if not line:
                fail(f"QMP closed while waiting for {command}")
            message = json.loads(line.decode())
            self.log.append(message)
            if "return" in message:
                return message["return"]
            if "error" in message:
                fail(f"QMP {command} failed: {message['error']}")

    def move_abs(self, x, y, width, height, settle=0.20):
        raw_x = raw_axis_for_pixel(x, width)
        raw_y = raw_axis_for_pixel(y, height)
        self.execute("input-send-event", {
            "events": [
                {"type": "abs", "data": {"axis": "x", "value": raw_x}},
                {"type": "abs", "data": {"axis": "y", "value": raw_y}},
            ]
        })
        time.sleep(settle)

    def click_abs(self, x, y, width, height):
        self.move_abs(x, y, width, height, settle=0.18)
        self.execute("input-send-event", {
            "events": [{"type": "btn", "data": {"button": "left", "down": True}}]
        })
        time.sleep(0.12)
        self.execute("input-send-event", {
            "events": [{"type": "btn", "data": {"button": "left", "down": False}}]
        })
        time.sleep(0.18)

    def close(self):
        self.reader.close()
        self.sock.close()


def connect_unix(path, timeout=10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if os.path.exists(path):
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                sock.connect(str(path))
                return sock
            except OSError:
                sock.close()
        time.sleep(0.05)
    fail(f"could not connect to unix socket {path}")


def read_wav(path):
    with wave.open(str(path), "rb") as source:
        params = source.getparams()
        raw = source.readframes(source.getnframes())
    samples = struct.unpack("<%dh" % (len(raw) // 2), raw)
    return params, max((abs(value) for value in samples), default=0)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--workspace", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path)
    args = parser.parse_args()

    workspace = args.workspace.resolve()
    kernel = args.kernel.resolve()
    if not kernel.is_file():
        fail(f"GUI kernel not found: {kernel}")
    qemu = shutil.which("qemu-system-x86_64")
    if not qemu:
        fail("qemu-system-x86_64 not found")
    ovmf = Path(os.environ.get("OVMF", "/usr/share/ovmf/OVMF.fd"))
    if not ovmf.is_file():
        fail(f"OVMF not found: {ovmf}")

    runtime = Path(tempfile.mkdtemp(prefix="rustos-audio-settings-"))
    disk = runtime / "boot.img"
    qmp_sock = runtime / "qmp.sock"
    com1_sock = runtime / "com1.sock"
    wav = runtime / "output.wav"
    serial_log = runtime / "serial.log"
    qemu_log = runtime / "qemu.log"
    try:
        mkdisk = subprocess.run(
            [sys.executable, str(workspace / "kernel-v3/tools/mkdisk.py"),
             "--kernel", str(kernel), "-o", str(disk)],
            text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=90,
        )
        if mkdisk.returncode != 0:
            fail(f"mkdisk failed:\n{mkdisk.stdout}")

        argv = [
            qemu, "-machine", "q35", "-m", "512M", "-bios", str(ovmf),
            "-vga", "none", "-device", "VGA,vgamem_mb=4",
            "-device", "virtio-tablet-pci",
            "-drive", f"file={disk},format=raw,if=ide,index=0,snapshot=on",
            "-net", "none", "-display", "none", "-no-reboot",
            "-qmp", f"unix:{qmp_sock},server=on,wait=off",
            "-serial", f"unix:{com1_sock},server=on,wait=off",
            "-audiodev", f"wav,id=rustos_audio,path={wav},out.frequency=48000,out.channels=2,out.format=s16",
            "-device", "ich9-intel-hda",
            "-device", "hda-output,audiodev=rustos_audio",
        ]
        (runtime / "qemu.argv").write_text("\n".join(argv) + "\n")
        with open(qemu_log, "wb") as log_file:
            proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=log_file,
                                    stderr=subprocess.STDOUT)
        serial = None
        qmp = None
        try:
            serial_sock = connect_unix(com1_sock)
            serial = SerialLink(serial_sock)
            qmp_sock_client = connect_unix(qmp_sock)
            qmp = QmpClient(qmp_sock_client)

            serial.wait_for("[gop] 1280x800", 45.0)
            serial.wait_for("[input] absolute tablet ready", 20.0)
            serial.wait_for("[audio] READY: Intel HDA", 20.0)
            serial.wait_for("[audio] playback complete", 20.0)
            serial.wait_for("[gui] desktop ready", 20.0)

            width, height = 1280, 800
            # Start button centre (work=1280x752; start rect 534,759 36x34).
            qmp.click_abs(552, 779, width, height)
            # Start menu quick-launch Settings button (index 2 at 740,457 24x24).
            qmp.click_abs(752, 469, width, height)
            time.sleep(0.8)

            # Settings window default rect at 1280x800: (282,56,716,640),
            # client (283,91,714,604), content (301,135,678,550).
            # Row 7 (volume): plus button rect (945,377,30,26), centre (960,390).
            qmp.click_abs(960, 390, width, height)
            serial.wait_for("[audio] volume=55% muted=false", 5.0)

            # Row 8 (mute): button rect (885,411,90,26), centre (930,424).
            qmp.click_abs(930, 424, width, height)
            serial.wait_for("[audio] volume=55% muted=true", 5.0)

            # Volume down while muted, then unmute again.
            qmp.click_abs(926, 390, width, height)
            serial.wait_for("[audio] volume=50% muted=true", 5.0)
            qmp.click_abs(930, 424, width, height)
            serial.wait_for("[audio] volume=50% muted=false", 5.0)

            serial.send("shutdown\n")
            deadline = time.monotonic() + 12.0
            while proc.poll() is None and time.monotonic() < deadline:
                time.sleep(0.05)
            if proc.poll() is None:
                fail("QEMU did not exit after shutdown")
            status = proc.wait()
            if status != 0:
                fail(f"QEMU exited with status {status}")
        except Exception:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            raise
        finally:
            if serial is not None:
                serial_log.write_text(serial.text())
                serial.close()
            if qmp is not None:
                (runtime / "qmp.log").write_text(
                    "\n".join(json.dumps(item) for item in qmp.log) + "\n"
                )
                qmp.close()

        text = serial_log.read_text()
        for marker in (
            "[audio] READY: Intel HDA",
            "[audio] capture: no input stream armed, no input pin enabled",
            "[audio] playback complete",
            "[audio] volume=55% muted=false",
            "[audio] volume=55% muted=true",
            "[audio] volume=50% muted=true",
            "[audio] volume=50% muted=false",
            "SHUTDOWN: ACPI S5 poweroff",
        ):
            if marker not in text:
                fail(f"missing serial marker: {marker}")
        if not wav.is_file():
            fail("WAV output was not created")
        params, peak = read_wav(wav)
        if params.framerate != 48000 or params.nchannels != 2 or peak == 0:
            fail(f"unexpected WAV output: {params}, peak={peak}")

        summary = {
            "qemu_status": 0,
            "wav": "output.wav" if args.artifacts else str(wav),
            "sample_rate": params.framerate,
            "channels": params.nchannels,
            "frames": params.nframes,
            "peak": peak,
            "controls": ["volume_up", "mute_on", "volume_down", "mute_off"],
        }
        if args.artifacts:
            stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
            artifacts = args.artifacts.resolve() / f"settings-{stamp}-{os.getpid()}"
            artifacts.mkdir(parents=True)
            for name in ("serial.log", "qmp.log", "qemu.log", "qemu.argv", "output.wav"):
                source = runtime / name
                if source.is_file():
                    shutil.copy2(source, artifacts / name)
            (artifacts / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
            print(f"artifacts: {artifacts}")
        print(
            f"PASS GUI Settings audio: Start -> Settings -> volume/mute -> real HDA; "
            f"WAV {params.framerate} Hz {params.nchannels}ch frames={params.nframes} peak={peak}"
        )
        return 0
    finally:
        shutil.rmtree(runtime, ignore_errors=True)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(f"FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)
