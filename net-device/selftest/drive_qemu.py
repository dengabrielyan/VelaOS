#!/usr/bin/env python3
"""Autonomous UEFI/QEMU e1000 smoke test for rustos-net-device.

The guest talks ARP and ICMP to QEMU user-mode NAT's gateway (10.0.2.2), then
the host toggles the emulated e1000 link through QMP: down, verify TX rejects,
up, and repeat ARP/ICMP.  All state stays in a fresh TemporaryDirectory; no
physical host interface or host network setting is touched.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
EFI = (
    HERE
    / "target"
    / "x86_64-unknown-uefi"
    / "release"
    / "rustos-net-device-selftest.efi"
)
OVMF = os.environ.get("OVMF", "/usr/share/ovmf/OVMF.fd")
QEMU = os.environ.get("QEMU", "qemu-system-x86_64")
ARTIFACT = ROOT / "artifacts" / "qemu-e1000-selftest.log"


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr, flush=True)
    raise SystemExit(1)


class Serial:
    def __init__(self, path: Path):
        deadline = time.time() + 10.0
        last_error: OSError | None = None
        while time.time() < deadline:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                sock.connect(str(path))
                sock.setblocking(False)
                self.sock = sock
                break
            except OSError as error:
                last_error = error
                sock.close()
                time.sleep(0.05)
        else:
            raise RuntimeError(f"cannot connect serial socket {path}: {last_error}")
        self.data = bytearray()
        self.text = ""

    def pump(self, timeout: float) -> None:
        ready, _, _ = select.select([self.sock], [], [], max(0.0, timeout))
        if not ready:
            return
        try:
            chunk = self.sock.recv(65536)
        except BlockingIOError:
            return
        if chunk:
            self.data.extend(chunk)
            self.text = self.data.decode("utf-8", "replace")

    def wait_for(self, marker: str, timeout: float, proc: subprocess.Popen) -> None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(0.05)
            if marker in self.text:
                return
            for bad in ("NET DEVICE SELFTEST FAILED", "[net-selftest] PANIC"):
                if bad in self.text:
                    raise RuntimeError(f"guest reported failure while waiting for {marker!r}")
            if proc.poll() is not None:
                # Drain whatever remains before reporting the early exit.
                time.sleep(0.05)
                self.pump(0.1)
                raise RuntimeError(
                    f"QEMU exited ({proc.returncode}) while waiting for {marker!r}"
                )
            time.sleep(0.01)
        raise RuntimeError(f"timeout waiting for {marker!r}; tail:\n{self.text[-4000:]}")

    def drain(self, timeout: float) -> None:
        _ = timeout
        while True:
            before = len(self.data)
            self.pump(0.1)
            if len(self.data) == before:
                break

    def close(self) -> None:
        self.sock.close()


class Qmp:
    def __init__(self, path: Path):
        deadline = time.time() + 10.0
        last_error: OSError | None = None
        while time.time() < deadline:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                sock.connect(str(path))
                sock.setblocking(False)
                self.sock = sock
                break
            except OSError as error:
                last_error = error
                sock.close()
                time.sleep(0.05)
        else:
            raise RuntimeError(f"cannot connect QMP socket {path}: {last_error}")
        self.buffer = bytearray()
        self.serial = 0
        greeting = self._read_message(10.0)
        if "QMP" not in greeting:
            raise RuntimeError(f"bad QMP greeting: {greeting!r}")
        self.command("qmp_capabilities")

    def _read_message(self, timeout: float) -> dict:
        deadline = time.time() + timeout
        while True:
            newline = self.buffer.find(b"\n")
            if newline >= 0:
                line = bytes(self.buffer[:newline])
                del self.buffer[: newline + 1]
                return json.loads(line.decode("utf-8"))
            remaining = deadline - time.time()
            if remaining <= 0:
                raise RuntimeError("QMP read timeout")
            ready, _, _ = select.select([self.sock], [], [], min(0.1, remaining))
            if not ready:
                continue
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                continue
            if not chunk:
                raise RuntimeError("QMP socket closed")
            self.buffer.extend(chunk)

    def command(self, execute: str, arguments: dict | None = None) -> object:
        self.serial += 1
        request_id = f"nic-{self.serial}"
        message: dict = {"execute": execute, "id": request_id}
        if arguments is not None:
            message["arguments"] = arguments
        self.sock.sendall((json.dumps(message) + "\n").encode("utf-8"))
        deadline = time.time() + 15.0
        while True:
            reply = self._read_message(max(0.1, deadline - time.time()))
            if reply.get("id") != request_id:
                continue
            if "error" in reply:
                raise RuntimeError(f"QMP {execute} failed: {reply['error']}")
            return reply.get("return")

    def set_link(self, up: bool) -> str:
        errors = []
        for name in ("net0", "e1000.0"):
            try:
                self.command("set_link", {"name": name, "up": up})
                return name
            except RuntimeError as error:
                errors.append(str(error))
        raise RuntimeError("QMP set_link failed for all NIC names: " + "; ".join(errors))

    def close(self) -> None:
        self.sock.close()


def main() -> None:
    if not EFI.is_file():
        fail(f"selftest EFI missing: {EFI}")
    if not Path(OVMF).is_file():
        fail(f"OVMF not found: {OVMF}")
    if shutil.which(QEMU) is None:
        fail(f"QEMU not found: {QEMU}")
    os.makedirs(ROOT / "artifacts", exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="rustos-net-device-") as tmp_name:
        tmp = Path(tmp_name)
        esp = tmp / "esp"
        boot_dir = esp / "EFI" / "BOOT"
        boot_dir.mkdir(parents=True)
        shutil.copyfile(EFI, boot_dir / "BOOTX64.EFI")
        serial_sock = tmp / "serial.sock"
        qmp_sock = tmp / "qmp.sock"

        command = [
            QEMU,
            "-machine",
            "q35",
            "-m",
            "256M",
            "-bios",
            OVMF,
            "-display",
            "none",
            "-monitor",
            "none",
            "-no-reboot",
            "-drive",
            f"file=fat:rw:{esp},format=raw,if=ide,index=0",
            "-netdev",
            "user,id=net0",
            "-device",
            "e1000,netdev=net0",
            "-serial",
            f"unix:{serial_sock},server=on,wait=off",
            "-qmp",
            f"unix:{qmp_sock},server=on,wait=off",
        ]
        print("$ " + " ".join(command), flush=True)
        proc = subprocess.Popen(
            command,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        serial = None
        qmp = None
        try:
            serial = Serial(serial_sock)
            qmp = Qmp(qmp_sock)
            serial.wait_for("[net-selftest] PHASE1 OK", 75.0, proc)
            link_name = qmp.set_link(False)
            serial.wait_for("[net-selftest] LINK DOWN", 30.0, proc)
            serial.wait_for("[net-selftest] TX_LINK_DOWN_REJECTED", 30.0, proc)
            qmp.set_link(True)
            serial.wait_for("[net-selftest] LINK UP", 30.0, proc)
            serial.wait_for("[net-selftest] RECOVERED arp+icmp+ring41", 90.0, proc)
            serial.wait_for("NET DEVICE SELFTEST OK", 30.0, proc)
            try:
                stdout, _ = proc.communicate(timeout=15)
            except subprocess.TimeoutExpired:
                proc.kill()
                stdout, _ = proc.communicate()
                raise RuntimeError("guest said OK but QEMU did not power off")
            serial.drain(2.0)
            text = serial.text
            ARTIFACT.write_text(text)
            print(text, end="" if text.endswith("\n") else "\n")
            if proc.returncode != 0:
                raise RuntimeError(
                    f"QEMU exit code {proc.returncode}; output: {stdout[-3000:]}"
                )
            required = [
                "[net] READY mac=",
                "[net-selftest] LINK INITIAL UP",
                "[net-selftest] PHASE1 OK",
                "[net-selftest] LINK DOWN",
                "[net-selftest] TX_LINK_DOWN_REJECTED",
                "[net-selftest] LINK UP",
                "[net-selftest] RECOVERED arp+icmp+ring41 rx_frames=44 tx_frames=44",
                "[net-selftest] dropped",
                "NET DEVICE SELFTEST OK",
            ]
            for marker in required:
                if marker not in text:
                    raise RuntimeError(f"serial output missing {marker!r}")
            for marker in ("FAILED", "PANIC", "PROBE ERROR"):
                if marker in text:
                    raise RuntimeError(f"serial output contains failure marker {marker!r}")
            print(
                f"PASS: QEMU e1000 user-NAT ARP/ICMP, QMP link down/up via {link_name}, "
                "TX rejected while down, ARP/ICMP recovered"
            )
        except Exception:
            if serial is not None:
                try:
                    serial.drain(1.0)
                    ARTIFACT.write_text(serial.text)
                    print(serial.text, end="" if serial.text.endswith("\n") else "\n")
                except Exception:
                    pass
            raise
        finally:
            if qmp is not None:
                qmp.close()
            if serial is not None:
                serial.close()
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


if __name__ == "__main__":
    try:
        main()
    except Exception as error:  # noqa: BLE001 - command-line test driver reports cleanly
        fail(str(error))
