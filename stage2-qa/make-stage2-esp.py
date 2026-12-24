#!/usr/bin/env python3
"""make-stage2-esp.py -- assemble the RustOS Stage-2 (GUI) boot ESP.

Stage 2 proves the graphical desktop and its apps, so the ESP is the Stage-1
boot chain plus a predictable file set the GUI File Manager / terminal can
list, and a manifest that says whether the kernel is actually GUI-ready:

    EFI/BOOT/BOOTX64.EFI          boot-next (RustOS Boot Manager)
    EFI/RustOS/kernel.efi         GUI kernel (kernel-v3 by default)
    EFI/RustOS/rustos-boot.efi    M0 fallback loader
    EFI/RustOS/demo.exe          M0 PE demo payload
    EFI/RustOS/HELLO.TXT         stage-2 console/terminal test text
    TESTDATA/README.TXT          File Manager test file
    TESTDATA/HELLO.TXT
    TESTDATA/NOTES.TXT
    TESTDATA/DEMO/DEMO.TXT
    TESTDATA/DEMO/SUB/ONE.TXT
    LongFileNameForGuiTest.txt   LFN test at the volume root

The GPT + FAT32 writer is reused from ../boot-next/mkdisk_next.py (imported
as a module; its sha256 is recorded in the manifest).  Python 3 standard
library only -- no mtools, no root, no loop mounts.

The kernel is classified by scanning its bytes for the markers a GUI or a
console kernel prints.  A kernel that is not GUI-ready is still accepted
(the Stage-1 console kernel is useful evidence), but the build and the
manifest are labelled PLACEHOLDER, and verify-stage2.py reports the GUI
acceptance as NOT PROVEN for such a run.

After building the image is validated independently:

  * sgdisk -v on the GPT disk image (no problems),
  * fsck.vfat -n on the ESP image (clean FAT32),
  * a read-only FAT32 reader re-reads every file from the ESP and compares
    its bytes with the input payload.

Usage:
    ./make-stage2-esp.py
    ./make-stage2-esp.py --kernel <path.efi>
    ./make-stage2-esp.py --kernel ../gui/selftest/target/x86_64-unknown-uefi/release/rustos-gui-selftest.efi
    ./make-stage2-esp.py --size 128M --out-dir dist

Outputs (in --out-dir, default ./dist):
    rustos-stage2.img       GPT disk image with one FAT32 ESP (QEMU test)
    rustos-stage2-esp.img   bare FAT32 ESP (dd target for /dev/sda1)
    manifest.env            resolved sources, kind, sizes, sha256
    SHA256SUMS              checksums of the two images
"""

import argparse
import hashlib
import importlib.util
import struct
import subprocess
import sys
import uuid
from pathlib import Path

SCRIPT = Path(__file__).resolve()
QA_DIR = SCRIPT.parent
REPO_ROOT = SCRIPT.parents[3]

DEFAULT_MKDISK = REPO_ROOT / "outputs/rustos/boot-next/mkdisk_next.py"
DEFAULT_BOOT_MENU = (
    REPO_ROOT
    / "outputs/rustos/boot-next/target/x86_64-unknown-uefi/release/rustos-bootmenu-next.efi"
)
DEFAULT_KERNEL_V3 = (
    REPO_ROOT
    / "outputs/rustos/kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi"
)
DEFAULT_M0 = (
    REPO_ROOT
    / "outputs/rustos/rustos-boot/target/x86_64-unknown-uefi/release/rustos-boot.efi"
)
DEFAULT_DEMO = REPO_ROOT / "outputs/rustos/fixtures/demo.exe"

ESP_TYPE_GUID = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"

# Markers scanned in the kernel EFI to decide whether the payload can show a
# GUI.  Both sets may be present in an integrated kernel: GUI wins.
GUI_SIGNATURES = [
    b"[gui] desktop ready",
    b"[gui] ready - poke",
    b"[gui] splash",
    b"GUI desktop ready",
    b"Start menu",
]
CONSOLE_SIGNATURES = [
    b"rustos> ",
    b"RustOS kernel",
    b"framebuffer console",
]

# The predictable test file set (path in the ESP -> content).
TEST_FILES = {
    "EFI/RustOS/HELLO.TXT": (
        "hello from the RustOS Stage-2 FAT32 volume\n"
    ),
    "TESTDATA/README.TXT": (
        "RustOS Stage-2 File Manager test data.\n"
        "If you can read this from the GUI, FAT32 read-only VFS works.\n"
    ),
    "TESTDATA/HELLO.TXT": "RUSTOS-STAGE2-FILE-OK\n",
    "TESTDATA/NOTES.TXT": (
        "notes.txt\n"
        "- 1280x800 desktop\n"
        "- start menu, terminal, file manager\n"
        "- drag this window\n"
    ),
    "TESTDATA/DEMO/DEMO.TXT": "demo directory\n",
    "TESTDATA/DEMO/SUB/ONE.TXT": "one\n",
    "LongFileNameForGuiTest.txt": "long file name test\n",
}


def die(msg):
    print("make-stage2-esp: error: " + msg, file=sys.stderr)
    raise SystemExit(1)


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_payload(path, what):
    p = Path(path)
    if not p.is_file():
        die("%s not found: %s" % (what, p))
    data = p.read_bytes()
    if not data:
        die("%s is empty: %s" % (what, p))
    return data


def classify_kernel(data, override=None):
    """Return (kind, gui_signatures_found, console_signatures_found)."""
    gui = [s.decode("ascii", "replace") for s in GUI_SIGNATURES if s in data]
    con = [s.decode("ascii", "replace") for s in CONSOLE_SIGNATURES if s in data]
    if override:
        return override, gui, con
    if gui:
        return "gui", gui, con
    if con:
        return "console", gui, con
    return "placeholder", gui, con


# --------------------------------------------------------------------------
# FAT32 read-back (verification only)
#
# Copied from ../stage1-qa/make-stage1-esp.py so this directory stays
# self-contained; the source tool's sha256 is recorded in the manifest.
# --------------------------------------------------------------------------


class Fat32Reader:
    """Minimal read-only FAT32 reader: file path -> bytes."""

    def __init__(self, data):
        self.data = data
        if len(data) < 512 or data[510:512] != b"\x55\xAA":
            raise ValueError("not a FAT image (no 0x55AA boot signature)")
        (self.bps,) = struct.unpack_from("<H", data, 11)
        self.spc = data[13]
        (reserved,) = struct.unpack_from("<H", data, 14)
        self.nfats = data[16]
        (self.fat_sectors,) = struct.unpack_from("<I", data, 36)
        (self.root_cluster,) = struct.unpack_from("<I", data, 44)
        if (
            self.bps not in (512, 1024, 2048, 4096)
            or self.spc < 1
            or self.spc & (self.spc - 1)
        ):
            raise ValueError("implausible FAT32 geometry")
        self.cluster_size = self.bps * self.spc
        self.fat_off = reserved * self.bps
        self.data_off = (reserved + self.nfats * self.fat_sectors) * self.bps
        if self.data_off >= len(data):
            raise ValueError("FAT32 data area outside the image")

    def _fat(self, cluster):
        off = self.fat_off + cluster * 4
        if off + 4 > len(self.data):
            raise ValueError("FAT entry %d outside the image" % cluster)
        return struct.unpack_from("<I", self.data, off)[0] & 0x0FFFFFFF

    def _chain(self, cluster):
        out, seen = [], set()
        while 2 <= cluster < 0x0FFFFFF8:
            if cluster in seen:
                raise ValueError("FAT loop at cluster %d" % cluster)
            seen.add(cluster)
            out.append(cluster)
            cluster = self._fat(cluster)
        return out

    def _cluster(self, cluster):
        off = self.data_off + (cluster - 2) * self.cluster_size
        chunk = self.data[off : off + self.cluster_size]
        if len(chunk) != self.cluster_size:
            raise ValueError("cluster %d outside the image" % cluster)
        return chunk

    def _read_chain(self, cluster):
        return b"".join(self._cluster(c) for c in self._chain(cluster))

    @staticmethod
    def _lfn_text(entry):
        raw = entry[1:11] + entry[14:26] + entry[28:32]
        return raw.decode("utf-16-le", "replace")

    def _entries(self, first_cluster):
        raw = self._read_chain(first_cluster)
        lfn = {}
        for i in range(0, len(raw), 32):
            e = raw[i : i + 32]
            if e[0] == 0x00:
                break
            if e[0] == 0xE5:
                lfn = {}
                continue
            attr = e[11]
            if attr == 0x0F:  # long file name
                lfn[e[0] & 0x1F] = self._lfn_text(e)
                continue
            if attr & 0x08:  # volume label
                lfn = {}
                continue
            base = e[0:8].decode("latin-1").rstrip()
            ext = e[8:11].decode("latin-1").rstrip()
            if base in (".", ".."):
                lfn = {}
                continue
            name = base + ("." + ext if ext else "")
            if lfn:
                name = "".join(lfn[k] for k in sorted(lfn))
                name = name.split("\x00")[0].rstrip("\uffff")
            lfn = {}
            start = struct.unpack_from("<H", e, 26)[0] | (
                struct.unpack_from("<H", e, 20)[0] << 16
            )
            (size,) = struct.unpack_from("<I", e, 28)
            yield name, attr, start, size

    def files(self):
        out = {}

        def walk(cluster, prefix):
            for name, attr, start, size in self._entries(cluster):
                path = prefix + name
                if attr & 0x10:
                    walk(start, path + "/")
                else:
                    data = self._read_chain(start)[:size] if size else b""
                    if path in out:
                        raise ValueError("duplicate FAT path %r" % path)
                    out[path] = data

        walk(self.root_cluster, "")
        return out


# --------------------------------------------------------------------------
# input resolution
# --------------------------------------------------------------------------


def resolve_efi(explicit, default, what):
    if explicit:
        p = Path(explicit)
        if not p.is_file():
            die("%s not found: %s" % (what, p))
        return p
    if default.is_file():
        return default
    # tolerate a renamed artifact in the same release directory
    if default.parent.is_dir():
        cands = sorted(default.parent.glob("*.efi"))
        if len(cands) == 1:
            return cands[0]
        if cands:
            print(
                "make-stage2-esp: %s: %s not found, %d .efi candidates %s"
                % (what, default.name, len(cands), [c.name for c in cands]),
                file=sys.stderr,
            )
    return None


def load_module(path, name):
    p = Path(path)
    if not p.is_file():
        die("%s not found: %s" % (name, p))
    spec = importlib.util.spec_from_file_location(name, p)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def main(argv=None):
    ap = argparse.ArgumentParser(
        description="Build the RustOS Stage-2 GPT disk + GUI boot ESP.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--kernel", metavar="PATH",
                    help="GUI kernel EFI (default: auto-detect kernel-v3)")
    ap.add_argument("--boot-menu", metavar="PATH",
                    help="boot-next EFI for EFI/BOOT/BOOTX64.EFI")
    ap.add_argument("--m0", metavar="PATH", help="M0 fallback loader EFI")
    ap.add_argument("--demo", metavar="PATH", help="M0 demo.exe payload")
    ap.add_argument("--mkdisk", metavar="PATH", default=str(DEFAULT_MKDISK),
                    help="mkdisk_next.py to reuse (default: boot-next's)")
    ap.add_argument("--kind", choices=["auto", "gui", "console", "placeholder"],
                    default="auto",
                    help="override the kernel classification (default: auto)")
    ap.add_argument("--size", default="128M",
                    help="disk image size (default 128M: its ESP fits /dev/sda1)")
    ap.add_argument("--out-dir", default=str(QA_DIR / "dist"),
                    help="output directory (default: ./dist)")
    ap.add_argument("--label", default="RUSTOS", help="FAT volume label")
    ap.add_argument("--skip-qemu-note", action="store_true",
                    help="do not print the QEMU command hint")
    args = ap.parse_args(argv)

    # ---- resolve payloads ------------------------------------------------
    boot_menu = resolve_efi(args.boot_menu, DEFAULT_BOOT_MENU, "boot-next EFI")
    if boot_menu is None:
        die(
            "boot-next EFI not found: %s\n"
            "  build it (cd outputs/rustos/boot-next && cargo build --release)"
            " or pass --boot-menu PATH" % DEFAULT_BOOT_MENU
        )
    kernel = resolve_efi(args.kernel, DEFAULT_KERNEL_V3, "GUI kernel EFI")
    if kernel is None:
        die(
            "GUI kernel EFI not found: %s\n"
            "  build kernel-v3 (cd outputs/rustos/kernel-v3 && cargo build"
            " --release --target x86_64-unknown-uefi --features uefi)\n"
            "  or pass --kernel PATH" % DEFAULT_KERNEL_V3
        )
    m0 = resolve_efi(args.m0, DEFAULT_M0, "M0 fallback loader")
    if m0 is None:
        die("M0 fallback loader not found: %s" % DEFAULT_M0)
    demo = Path(args.demo) if args.demo else DEFAULT_DEMO
    if not demo.is_file():
        die("demo.exe not found: %s" % demo)

    boot_data = read_payload(boot_menu, "boot-next EFI")
    kernel_data = read_payload(kernel, "GUI kernel EFI")
    m0_data = read_payload(m0, "M0 fallback loader")
    demo_data = read_payload(demo, "demo.exe")
    native_data = read_payload(DEFAULT_DEMO.parent / "win64/native.exe", "native.exe")
    clock_data = read_payload(DEFAULT_DEMO.parent / "clock/clock.exe", "clock.exe")
    handles_data = read_payload(DEFAULT_DEMO.parent / "handles/handles.exe", "handles.exe")

    kind, gui_sigs, con_sigs = classify_kernel(
        kernel_data, None if args.kind == "auto" else args.kind
    )
    gui_ready = kind == "gui"

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    image = out_dir / "rustos-stage2.img"
    esp_image = out_dir / "rustos-stage2-esp.img"
    manifest = out_dir / "manifest.env"
    sums = out_dir / "SHA256SUMS"

    print("kernel kind: %s%s" % (kind.upper(),
                                "" if gui_ready else "  <- GUI NOT READY: placeholder run"))
    if gui_sigs:
        print("  GUI markers in kernel    : %s" % ", ".join(gui_sigs))
    if con_sigs:
        print("  console markers in kernel: %s" % ", ".join(con_sigs))

    # ---- assemble GPT + FAT32 by reusing mkdisk_next ---------------------
    mkdisk = load_module(args.mkdisk, "mkdisk_next")
    mkdisk_sha = sha256_file(args.mkdisk)
    print("mkdisk_next: %s (sha256 %s)" % (args.mkdisk, mkdisk_sha[:16]))
    print("boot-next  : %s" % boot_menu)
    print("kernel     : %s" % kernel)
    print("M0 fallback: %s" % m0)
    print("demo.exe   : %s" % demo)

    size = mkdisk.parse_size(args.size)
    total_sectors = size // mkdisk.SECTOR
    if total_sectors < 40 * 1024 * 1024 // mkdisk.SECTOR:
        die("--size must be at least 40 MiB")
    first_usable, last_usable = 34, total_sectors - 34
    esp_first = max(first_usable, (1024 * 1024) // mkdisk.SECTOR)
    esp_last = min(last_usable, ((last_usable + 1) // 2048) * 2048 - 1)
    if esp_last < esp_first:
        esp_last = last_usable
    esp_sectors = esp_last - esp_first + 1

    fat = mkdisk.Fat32(esp_sectors, hidden_sectors=2048,
                       label=args.label, sectors_per_cluster=1)
    fat.add("EFI/BOOT/BOOTX64.EFI", boot_data)
    fat.add("EFI/RustOS/kernel.efi", kernel_data)
    fat.add("EFI/RustOS/rustos-boot.efi", m0_data)
    fat.add("EFI/RustOS/demo.exe", demo_data)
    fat.add("EFI/RustOS/native.exe", native_data)
    fat.add("EFI/RustOS/clock.exe", clock_data)
    fat.add("EFI/RustOS/handles.exe", handles_data)
    test_data = {}
    for rel, text in TEST_FILES.items():
        data = text.encode("utf-8")
        test_data[rel] = data
        fat.add(rel, data)
    esp = fat.build()

    disk_guid = uuid.uuid5(uuid.NAMESPACE_URL, "rustos:stage2:disk")
    part_guid = uuid.uuid5(uuid.NAMESPACE_URL, "rustos:stage2:esp")
    mbr, primary, entries, backup_entries, backup = mkdisk.build_gpt_area(
        total_sectors, esp_first, esp_last,
        disk_guid.bytes_le, part_guid.bytes_le,
    )
    img = bytearray(total_sectors * mkdisk.SECTOR)
    img[0:mkdisk.SECTOR] = mbr
    img[1 * mkdisk.SECTOR:1 * mkdisk.SECTOR + len(primary)] = primary
    img[2 * mkdisk.SECTOR:2 * mkdisk.SECTOR + len(entries)] = entries
    img[(total_sectors - 33) * mkdisk.SECTOR:
        (total_sectors - 33) * mkdisk.SECTOR + len(backup_entries)] = backup_entries
    img[(total_sectors - 1) * mkdisk.SECTOR:
        (total_sectors - 1) * mkdisk.SECTOR + len(backup)] = backup
    img[esp_first * mkdisk.SECTOR: esp_first * mkdisk.SECTOR + len(esp)] = esp

    image.write_bytes(img)
    esp_image.write_bytes(esp)
    print("disk      : %s (%d sectors, %.1f MiB)"
          % (image, total_sectors, total_sectors * 512 / 1024 / 1024))
    print("ESP       : LBA %d..%d (%.1f MiB)"
          % (esp_first, esp_last, esp_sectors * 512 / 1024 / 1024))
    print("FAT32     : %d clusters of %d bytes, %d FAT sectors x %d FATs"
          % (fat.cluster_count, fat.cluster_size, fat.fat_sectors, fat.num_fats))

    # ---- validate GPT ----------------------------------------------------
    sgdisk = subprocess.run(
        ["sgdisk", "-v", str(image)], capture_output=True, text=True
    )
    gpt_report = (sgdisk.stdout + sgdisk.stderr).strip()
    print("sgdisk -v  : " + (gpt_report.replace("\n", " ") or "(no output)"))
    if sgdisk.returncode != 0 or "problem:" in gpt_report.lower():
        die("sgdisk -v reported a problem with %s" % image)
    part_info = subprocess.run(
        ["sgdisk", "-p", str(image)], capture_output=True, text=True
    )

    # ---- validate FAT32 --------------------------------------------------
    fsck = subprocess.run(
        ["fsck.vfat", "-n", str(esp_image)], capture_output=True, text=True
    )
    fsck_report = (fsck.stdout + fsck.stderr).strip()
    print("fsck.vfat  : " + (fsck_report.replace("\n", " ") or "(no output)"))
    if fsck.returncode != 0:
        die("fsck.vfat -n reported errors in %s" % esp_image)

    # ---- read the ESP back and compare every file ------------------------
    expected = {
        "EFI/BOOT/BOOTX64.EFI": boot_data,
        "EFI/RustOS/kernel.efi": kernel_data,
        "EFI/RustOS/rustos-boot.efi": m0_data,
        "EFI/RustOS/demo.exe": demo_data,
        "EFI/RustOS/native.exe": native_data,
        "EFI/RustOS/clock.exe": clock_data,
        "EFI/RustOS/handles.exe": handles_data,
    }
    expected.update(test_data)
    try:
        found = Fat32Reader(esp_image.read_bytes()).files()
    except ValueError as exc:
        die("cannot read the ESP back: %s" % exc)
    missing = sorted(set(expected) - set(found))
    extra = sorted(set(found) - set(expected))
    if missing or extra:
        die("ESP content mismatch: missing=%s unexpected=%s"
            % (missing or "none", extra or "none"))
    print("ESP files  :")
    for path in sorted(expected):
        got = found[path]
        want = expected[path]
        if got != want:
            die("ESP file %s differs: %d bytes sha256 %s, expected %d bytes sha256 %s"
                % (path, len(got), sha256_bytes(got), len(want), sha256_bytes(want)))
        print("  %-30s %8d bytes  sha256 %s  OK"
              % (path, len(got), sha256_bytes(got)))

    # ---- manifest + checksums -------------------------------------------
    image_sha = sha256_file(image)
    esp_sha = sha256_file(esp_image)
    lines = [
        "# generated by outputs/rustos/stage2-qa/make-stage2-esp.py",
        "STAGE2_QA=1",
        "IMAGE=%s" % image.resolve(),
        "ESP_IMAGE=%s" % esp_image.resolve(),
        "IMAGE_SHA256=%s" % image_sha,
        "ESP_IMAGE_SHA256=%s" % esp_sha,
        "IMAGE_SIZE=%d" % image.stat().st_size,
        "ESP_SIZE=%d" % esp_image.stat().st_size,
        "SIZE=%s" % args.size,
        "LABEL=%s" % args.label,
        "MKDISK=%s" % Path(args.mkdisk).resolve(),
        "MKDISK_SHA256=%s" % mkdisk_sha,
        "BOOT_MENU_SRC=%s" % boot_menu.resolve(),
        "BOOT_MENU_SHA256=%s" % sha256_bytes(boot_data),
        "KERNEL_SRC=%s" % kernel.resolve(),
        "KERNEL_SHA256=%s" % sha256_bytes(kernel_data),
        "KERNEL_SIZE=%d" % len(kernel_data),
        "KERNEL_KIND=%s" % kind,
        "KERNEL_GUI_READY=%d" % (1 if gui_ready else 0),
        "KERNEL_GUI_MARKERS=%s" % (",".join(gui_sigs) or "-"),
        "KERNEL_CONSOLE_MARKERS=%s" % (",".join(con_sigs) or "-"),
        "M0_SRC=%s" % m0.resolve(),
        "M0_SHA256=%s" % sha256_bytes(m0_data),
        "DEMO_SRC=%s" % demo.resolve(),
        "DEMO_SHA256=%s" % sha256_bytes(demo_data),
        "TEST_FILES=%s" % ",".join(sorted(test_data)),
    ]
    manifest.write_text("\n".join(lines) + "\n", encoding="utf-8")
    sums.write_text(
        "%s  rustos-stage2.img\n%s  rustos-stage2-esp.img\n" % (image_sha, esp_sha),
        encoding="utf-8",
    )

    print("manifest   : %s" % manifest)
    print("checksums  : %s" % sums)
    print("wrote %s (%d bytes, sha256 %s)" % (image, image.stat().st_size, image_sha))
    print("wrote %s (%d bytes, sha256 %s)"
          % (esp_image, esp_image.stat().st_size, esp_sha))
    if part_info.returncode == 0:
        print(part_info.stdout.strip())
    if not gui_ready:
        print(
            "\nNOTE: the kernel is %s, not GUI-ready -- this image is a PLACEHOLDER\n"
            "      Stage-2 run: it proves the boot chain, disk and QEMU harness, not\n"
            "      the GUI desktop. Rebuild when kernel-v3 has a GUI." % kind
        )
    if not args.skip_qemu_note:
        print(
            "\nnext: ./verify-stage2.py   (boots the image in QEMU+OVMF with"
            " snapshot=on, cache=none, drives mouse/keyboard through the monitor)"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
