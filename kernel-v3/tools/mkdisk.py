#!/usr/bin/env python3
"""Build the GPT + FAT32 ESP image kernel-v3 boots and mounts.

The kernel is the ESP's boot application (`EFI/BOOT/BOOTX64.EFI`) and the
same FAT32 volume is what the AHCI driver mounts on port 0, so `dir`, `cd`
and `type` in the QEMU run read exactly the files packed here.

The GPT and FAT32 writers are reused from `outputs/rustos/boot-next/
mkdisk_next.py` (imported as a module, not modified): Python 3 standard
library only, no mtools, no root, no loop mounts.

Usage:
    ./tools/mkdisk.py --kernel target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi \
        -o build/kernel-v3.img
"""

import argparse
import importlib.util
import sys
import uuid
from pathlib import Path

SCRIPT = Path(__file__).resolve()
KERNEL_DIR = SCRIPT.parents[1]
MKDISK_NEXT = KERNEL_DIR.parent / "boot-next/mkdisk_next.py"

# Files the QEMU shell script reads back through AHCI + FAT32.
TEST_FILES = {
    "EFI/RustOS/HELLO.TXT": b"hello from the kernel-v3 FAT32 volume\n",
    "EFI/RustOS/README.TXT": b"kernel-v3 read-only FAT32 test volume\n",
    "EFI/RustOS/native.exe": (KERNEL_DIR.parent / "fixtures/win64/native.exe").read_bytes(),
    "EFI/RustOS/clock.exe": (KERNEL_DIR.parent / "fixtures/clock/clock.exe").read_bytes(),
    "EFI/RustOS/handles.exe": (KERNEL_DIR.parent / "fixtures/handles/handles.exe").read_bytes(),
    "EFI/RustOS/demo.exe": (KERNEL_DIR.parent / "fixtures/demo.exe").read_bytes(),
    "LongFileNameForLfnTest.txt": b"long file name entry\n",
}


def die(message):
    print("mkdisk: error: " + message, file=sys.stderr)
    raise SystemExit(1)


def load_mkdisk_next():
    if not MKDISK_NEXT.is_file():
        die("missing %s" % MKDISK_NEXT)
    spec = importlib.util.spec_from_file_location("mkdisk_next", MKDISK_NEXT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--probes", type=Path, help="directory of test-only console EXEs")
    ap.add_argument("--kernel", required=True, help="kernel-v3 EFI binary")
    ap.add_argument("-o", "--output", required=True, help="raw GPT disk image")
    ap.add_argument("--size", default="64M", help="disk size (>= 40M)")
    ap.add_argument("--label", default="RUSTOS", help="FAT32 volume label")
    args = ap.parse_args(argv)

    kernel = Path(args.kernel)
    if not kernel.is_file():
        die("kernel not found: %s" % kernel)
    kernel_data = kernel.read_bytes()
    if not kernel_data:
        die("kernel is empty: %s" % kernel)

    mk = load_mkdisk_next()
    total_sectors = mk.parse_size(args.size) // mk.SECTOR
    if total_sectors < 40 * 1024 * 1024 // mk.SECTOR:
        die("--size must be at least 40 MiB")

    first_usable, last_usable = 34, total_sectors - 34
    esp_first = max(first_usable, (1024 * 1024) // mk.SECTOR)
    esp_last = min(last_usable, ((last_usable + 1) // 2048) * 2048 - 1)
    if esp_last < esp_first:
        esp_last = last_usable
    esp_sectors = esp_last - esp_first + 1

    fat = mk.Fat32(esp_sectors, hidden_sectors=esp_first, label=args.label)
    fat.add("EFI/BOOT/BOOTX64.EFI", kernel_data)
    for path, data in TEST_FILES.items():
        fat.add(path, data)
    if args.probes:
        for probe in ("fault", "hang", "retval"):
            fat.add(f"EFI/RustOS/{probe}.exe", (args.probes / f"{probe}.exe").read_bytes())
    esp = fat.build()
    print(
        "FAT32     : %d clusters of %d bytes, %d FAT sectors x %d FATs"
        % (fat.cluster_count, fat.cluster_size, fat.fat_sectors, fat.num_fats)
    )

    disk_guid = mk.guid_bytes(
        str(uuid.uuid5(uuid.NAMESPACE_URL, "rustos:kernel-v3:disk"))
    )
    part_guid = mk.guid_bytes(
        str(uuid.uuid5(uuid.NAMESPACE_URL, "rustos:kernel-v3:esp"))
    )
    mbr, primary, entries, backup_entries, backup = mk.build_gpt_area(
        total_sectors, esp_first, esp_last, disk_guid, part_guid
    )
    image = bytearray(total_sectors * mk.SECTOR)
    image[0:mk.SECTOR] = mbr
    image[1 * mk.SECTOR : 1 * mk.SECTOR + len(primary)] = primary
    image[2 * mk.SECTOR : 2 * mk.SECTOR + len(entries)] = entries
    image[
        (total_sectors - 33) * mk.SECTOR :
        (total_sectors - 33) * mk.SECTOR + len(backup_entries)
    ] = backup_entries
    image[
        (total_sectors - 1) * mk.SECTOR :
        (total_sectors - 1) * mk.SECTOR + len(backup)
    ] = backup
    image[esp_first * mk.SECTOR : esp_first * mk.SECTOR + len(esp)] = esp

    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(image)
    print(
        "wrote %s (%d bytes): ESP LBA %d..%d, kernel %d bytes"
        % (output, len(image), esp_first, esp_last, len(kernel_data))
    )
    for path, data in TEST_FILES.items():
        print("  %-26s %4d bytes" % (path, len(data)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
