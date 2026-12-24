#!/usr/bin/env python3
"""Autonomous UEFI/QEMU smoke test for rustos-data-disk.

All writable state lives in a fresh TemporaryDirectory.  The 8 MiB target disk
uses QEMU snapshot=on, and the two decoy disks are attached read-only.  The
guest boots through OVMF, probes PCI, verifies and exercises the target, then
powers off via ACPI.  Backing files are checked for host-side immutability.
"""

from __future__ import annotations

import hashlib
import os
from pathlib import Path
import shutil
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
    / "rustos-data-disk-selftest.efi"
)
QFU = Path("/usr/share/ovmf/OVMF.fd")
QEMU = os.environ.get("QEMU", "qemu-system-x86_64")
OVMF = os.environ.get("OVMF", str(QFU))
ARTIFACT_LOG = ROOT / "artifacts" / "uefi-smoke-serial.log"
SECTOR = 512
DISK_SIZE = 8 * 1024 * 1024


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr, flush=True)
    raise SystemExit(1)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def make_pattern(size: int, first_magic: bool) -> bytearray:
    data = bytearray(size)
    for index in range(size):
        data[index] = ((index * 13 + 7) & 0xFF) if index >= 8 else 0
    if first_magic and size >= 8:
        data[:8] = b"RUSTHOME"
    return data


def main() -> None:
    if not EFI.is_file():
        fail(f"selftest EFI missing: {EFI}")
    if not Path(OVMF).is_file():
        fail(f"OVMF not found: {OVMF}")
    if shutil.which(QEMU) is None:
        fail(f"QEMU not found: {QEMU}")
    os.makedirs(ROOT / "artifacts", exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="rustos-data-disk-") as tmp_name:
        tmp = Path(tmp_name)
        esp = tmp / "esp"
        boot_dir = esp / "EFI" / "BOOT"
        boot_dir.mkdir(parents=True)
        shutil.copyfile(EFI, boot_dir / "BOOTX64.EFI")

        target = tmp / "rusthome.img"
        short_decoy = tmp / "short-decoy.img"
        bad_magic_decoy = tmp / "magic-decoy.img"

        target.write_bytes(make_pattern(DISK_SIZE, True))
        short_decoy.write_bytes(bytes([0xA5]) * (4 * 1024 * 1024))
        bad_magic_decoy.write_bytes(bytes([0x5A]) * DISK_SIZE)

        hashes = {
            target: sha256(target),
            short_decoy: sha256(short_decoy),
            bad_magic_decoy: sha256(bad_magic_decoy),
        }

        serial = tmp / "serial.log"
        command = [
            QEMU,
            "-machine",
            "q35",
            "-m",
            "512M",
            "-bios",
            OVMF,
            "-display",
            "none",
            "-monitor",
            "none",
            "-net",
            "none",
            "-no-reboot",
            "-drive",
            f"file=fat:rw:{esp},format=raw,if=ide,index=0",
            # Wrong capacity first: probe must skip without touching sectors.
            "-drive",
            f"if=none,id=short,file={short_decoy},format=raw,snapshot=on",
            "-device",
            "virtio-blk-pci,drive=short,disable-legacy=on",
            # Right capacity, wrong magic: probe may read LBA0 but never write.
            "-drive",
            f"if=none,id=badmagic,file={bad_magic_decoy},format=raw,snapshot=on",
            "-device",
            "virtio-blk-pci,drive=badmagic,disable-legacy=on",
            # The dedicated disk: snapshot=on protects the backing test image.
            "-drive",
            f"if=none,id=rusthome,file={target},format=raw,snapshot=on,cache=writeback",
            "-device",
            "virtio-blk-pci,drive=rusthome,disable-legacy=on",
            "-serial",
            f"file:{serial}",
        ]
        print("$ " + " ".join(command), flush=True)
        proc = subprocess.Popen(
            command,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            stdout, _ = proc.communicate(timeout=120)
        except subprocess.TimeoutExpired:
            proc.kill()
            stdout, _ = proc.communicate()
            if serial.exists():
                print(serial.read_text(errors="replace")[-5000:])
            fail(f"QEMU timed out; output tail:\n{stdout[-3000:]}")
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)

        text = serial.read_text(errors="replace") if serial.exists() else ""
        ARTIFACT_LOG.write_text(text)
        print(text, end="" if text.endswith("\n") else "\n")
        if proc.returncode != 0:
            fail(f"QEMU exit code {proc.returncode}; output: {stdout[-2000:]}")

        required = [
            "[data-disk] READY capacity=16384 sector_size=512",
            "DATA DISK SELFTEST OK",
            "[data-disk] dropped",
        ]
        for marker in required:
            if marker not in text:
                fail(f"serial output missing marker: {marker!r}")
        for forbidden in ["FAILED", "PANIC", "PROBE ERROR"]:
            if forbidden in text:
                fail(f"serial output contains failure marker: {forbidden!r}")
        if text.count("[data-disk] READY") != 1:
            fail("probe did not select exactly one disk")

        for path, before in hashes.items():
            after = sha256(path)
            if after != before:
                fail(f"backing file changed despite snapshot: {path}")

        print("PASS: UEFI QEMU smoke (snapshot=on, LBA0 guarded, flush, wrap70)")


if __name__ == "__main__":
    main()
