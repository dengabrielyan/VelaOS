#!/usr/bin/env python3
"""Boot an already-built RustOS kernel EFI and verify integrated NIC bring-up.

Usage:
    python3 selftest/kernel_smoke.py --kernel <path/to/rustos-kernel-v3.efi>

Builds a private temporary GPT/FAT32 boot image with the trusted project
mkdisk tool, boots it under QEMU q35/OVMF with e1000 user-mode NAT
(snapshot=on), waits for `[net] READY` and the drivers registry to bind
`network-e1000-adapter` as active, then quits via QMP.  With
`--require-net-stack` it also verifies DHCP/IPv4 exchange through the
kernel net stack; `--exercise-link` toggles the link via QMP.  The
`--absent-nic` mode boots without a NIC and checks the safe fallback.
All sockets/image/logs live in one TemporaryDirectory.
"""

from __future__ import annotations

import argparse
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
ROOT = HERE.parents[1]
MK_DISK = ROOT / "kernel-v3" / "tools" / "mkdisk.py"
OVMF = os.environ.get("OVMF", "/usr/share/ovmf/OVMF.fd")
QEMU = os.environ.get("QEMU", "qemu-system-x86_64")


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr, flush=True)
    raise SystemExit(1)


class SocketText:
    def __init__(self, path: Path, qmp: bool = False):
        deadline = time.time() + 10.0
        while True:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                sock.connect(str(path))
                sock.setblocking(False)
                self.sock = sock
                break
            except OSError:
                sock.close()
                if time.time() >= deadline:
                    raise
                time.sleep(0.05)
        self.data = bytearray()
        self.buffer = bytearray()
        self.qmp = qmp
        self.serial_id = 0
        if qmp:
            greeting = self._qmp_read(10.0)
            if "QMP" not in greeting:
                raise RuntimeError(f"bad QMP greeting: {greeting!r}")
            self.command("qmp_capabilities")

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

    def text(self) -> str:
        return self.data.decode("utf-8", "replace")

    def _qmp_read(self, timeout: float) -> dict:
        deadline = time.time() + timeout
        while True:
            newline = self.buffer.find(b"\n")
            if newline >= 0:
                line = bytes(self.buffer[:newline])
                del self.buffer[: newline + 1]
                return json.loads(line.decode("utf-8"))
            if time.time() >= deadline:
                raise RuntimeError("QMP read timeout")
            ready, _, _ = select.select([self.sock], [], [], 0.1)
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
        self.serial_id += 1
        request_id = f"nic-kernel-{self.serial_id}"
        message: dict = {"execute": execute, "id": request_id}
        if arguments is not None:
            message["arguments"] = arguments
        self.sock.sendall((json.dumps(message) + "\n").encode())
        deadline = time.time() + 10.0
        while True:
            reply = self._qmp_read(max(0.1, deadline - time.time()))
            if reply.get("id") != request_id:
                continue
            if "error" in reply:
                raise RuntimeError(f"QMP {execute} failed: {reply['error']}")
            return reply.get("return")

    def close(self) -> None:
        self.sock.close()


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--artifact", type=Path, default=None)
    parser.add_argument(
        "--net-only",
        action="store_true",
        help="wait only for [net] READY (adapter test without drivers registry)",
    )
    parser.add_argument(
        "--require-net-stack",
        action="store_true",
        help="also wait for net-stack init, link up, DHCP bound and IPv4 config",
    )
    parser.add_argument(
        "--exercise-link",
        action="store_true",
        help="toggle e1000 link down/up via QMP and verify net-stack notices both",
    )
    parser.add_argument(
        "--absent-nic",
        action="store_true",
        help="boot without any NIC and verify the kernel's safe no-NIC fallback",
    )
    args = parser.parse_args()
    if args.absent_nic and (args.require_net_stack or args.exercise_link or args.net_only):
        fail("--absent-nic cannot be combined with NIC exchange flags")
    kernel = args.kernel.resolve()
    if not kernel.is_file():
        fail(f"kernel EFI not found: {kernel}")
    if not Path(OVMF).is_file():
        fail(f"OVMF not found: {OVMF}")
    if shutil.which(QEMU) is None:
        fail(f"QEMU not found: {QEMU}")
    if not MK_DISK.is_file():
        fail(f"mkdisk tool not found: {MK_DISK}")

    with tempfile.TemporaryDirectory(prefix="rustos-net-kernel-") as tmp_name:
        tmp = Path(tmp_name)
        disk = tmp / "boot.img"
        serial_path = tmp / "serial.sock"
        qmp_path = tmp / "qmp.sock"
        mk = subprocess.run(
            [sys.executable, str(MK_DISK), "--kernel", str(kernel), "-o", str(disk)],
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        if mk.returncode != 0:
            raise RuntimeError(f"mkdisk failed:\n{mk.stdout}")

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
            f"file={disk},format=raw,if=ide,index=0,snapshot=on",
        ]
        if not args.absent_nic:
            command += [
                "-netdev",
                "user,id=net0",
                "-device",
                "e1000,netdev=net0",
            ]
        else:
            command += ["-net", "none"]
        command += [
            "-serial",
            f"unix:{serial_path},server=on,wait=off",
            "-qmp",
            f"unix:{qmp_path},server=on,wait=off",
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
            serial = SocketText(serial_path)
            qmp = SocketText(qmp_path, qmp=True)
            markers = (
                "[net] READY driver=e1000 mac=",
                "state=active driver=network-e1000-adapter owner=nic kind=adapter",
            )
            deadline = time.time() + args.timeout
            seen_net = False
            seen_driver = False
            seen_stack_init = False
            seen_link_up = False
            seen_dhcp_bound = False
            seen_ipv4 = False
            seen_nic_none = False
            seen_stack_no_nic = False
            seen_desktop = False
            while time.time() < deadline:
                serial.pump(0.05)
                text = serial.text()
                if "PANIC" in text or "NIC probe failed" in text:
                    raise RuntimeError("guest reported NIC/kernel failure")
                if markers[0] in text:
                    seen_net = True
                if markers[1] in text:
                    seen_driver = True
                if "[net] stack init mode=dhcp nic=yes" in text:
                    seen_stack_init = True
                if "[net] link up mac=" in text:
                    seen_link_up = True
                if "[net] dhcp bound ip=" in text:
                    seen_dhcp_bound = True
                if "[net] ipv4 ip=" in text:
                    seen_ipv4 = True
                if "[gui] desktop ready" in text:
                    seen_desktop = True
                if "[net] NIC none" in text:
                    seen_nic_none = True
                if "[net] stack init mode=dhcp nic=no" in text:
                    seen_stack_no_nic = True
                stack_ready = not args.require_net_stack or (
                    seen_stack_init
                    and seen_link_up
                    and seen_dhcp_bound
                    and seen_ipv4
                    and seen_desktop
                )
                if args.absent_nic:
                    target_ready = seen_nic_none and seen_stack_no_nic and seen_desktop
                else:
                    target_ready = (
                        seen_net and (args.net_only or seen_driver) and stack_ready
                    )
                if target_ready:
                    break
                if proc.poll() is not None:
                    raise RuntimeError(f"QEMU exited early with {proc.returncode}")
            else:
                raise RuntimeError(
                    f"timed out waiting for NET READY + active registry; seen net={seen_net} "
                    f"driver={seen_driver} stack_init={seen_stack_init} "
                    f"link_up={seen_link_up} dhcp={seen_dhcp_bound} "
                    f"ipv4={seen_ipv4} nic_none={seen_nic_none} "
                    f"stack_no_nic={seen_stack_no_nic} desktop={seen_desktop}; "
                    f"tail:\n{serial.text()[-5000:]}"
                )
            if args.exercise_link:
                serial.pump(0.2)
                before = len(serial.text())
                link_name = None
                last_error: RuntimeError | None = None
                for candidate in ("net0", "e1000.0"):
                    try:
                        qmp.command(
                            "set_link", {"name": candidate, "up": False}
                        )
                        link_name = candidate
                        break
                    except RuntimeError as error:
                        last_error = error
                if link_name is None:
                    raise RuntimeError(
                        f"QMP set_link down failed: {last_error}"
                    )
                wait_deadline = time.time() + 15.0
                while time.time() < wait_deadline:
                    serial.pump(0.05)
                    if "[net] link down" in serial.text()[before:]:
                        break
                    if proc.poll() is not None:
                        raise RuntimeError(
                            "QEMU exited while waiting for net-stack link down"
                        )
                else:
                    raise RuntimeError(
                        "net-stack did not report link down; tail:\n"
                        f"{serial.text()[-4000:]}"
                    )
                before = len(serial.text())
                qmp.command("set_link", {"name": link_name, "up": True})
                wait_deadline = time.time() + 15.0
                while time.time() < wait_deadline:
                    serial.pump(0.05)
                    if "[net] link up mac=" in serial.text()[before:]:
                        break
                    if proc.poll() is not None:
                        raise RuntimeError(
                            "QEMU exited while waiting for net-stack link up"
                        )
                else:
                    raise RuntimeError(
                        "net-stack did not report link up; tail:\n"
                        f"{serial.text()[-4000:]}"
                    )

            qmp.command("quit")
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
            serial.pump(0.2)
            text = serial.text()
            if args.artifact is not None:
                args.artifact.parent.mkdir(parents=True, exist_ok=True)
                args.artifact.write_text(text)
            print(text, end="" if text.endswith("\n") else "\n")
            for line in text.splitlines():
                if (
                    "[net] READY" in line
                    or "[net] NIC none" in line
                    or "[net] stack init" in line
                    or "[net] link up mac=" in line
                    or "[net] dhcp bound" in line
                    or "[net] ipv4 ip=" in line
                    or "state=active driver=network-e1000-adapter" in line
                ):
                    print("MATCH: " + line.strip())
            for bad in ("PANIC", "NIC probe failed", "FAILED"):
                if bad in text:
                    raise RuntimeError(f"serial output contains failure marker {bad!r}")
            if args.net_only:
                print("PASS: integrated kernel e1000 probe ([net] READY)")
            elif args.absent_nic:
                print("PASS: integrated kernel boots safely without NIC")
            elif args.require_net_stack:
                print(
                    "PASS: integrated kernel e1000 + drivers active + net-stack "
                    "DHCP/IPv4 exchange"
                    + (" + QMP link down/up" if args.exercise_link else "")
                )
            else:
                print(
                    "PASS: integrated kernel e1000 probe + drivers registry active "
                    "(network-e1000-adapter)"
                )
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
    except Exception as error:  # noqa: BLE001
        fail(str(error))
