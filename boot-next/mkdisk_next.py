#!/usr/bin/env python3
"""mkdisk_next.py -- build a bootable GPT + FAT32 (ESP) raw disk image for
the RustOS boot-next chain.

Python 3 standard library only.  Both the GPT (protective MBR, primary and
backup headers, CRCs) and the FAT32 filesystem are written directly: no
mtools, no root, no loop mounts, no mkfs.

The ESP (EFI System Partition) contains:

    /EFI/BOOT/BOOTX64.EFI        boot manager (boot-next)
    /EFI/RustOS/kernel.efi       RustOS kernel (or placeholder)
    /EFI/RustOS/rustos-boot.efi  M0 PE demo loader
    /EFI/RustOS/demo.exe        Windows PE demo payload

Usage
-----
    python3 mkdisk_next.py -o dist/rustos-kernel.img --size 64M

By default the real artifacts are picked up when they exist:

    outputs/rustos/boot-next/target/x86_64-unknown-uefi/release/*.efi
    outputs/rustos/rustos-boot/target/x86_64-unknown-uefi/release/rustos-boot.efi
    outputs/rustos/fixtures/demo.exe

otherwise work/proto/uefi-hello/target/x86_64-unknown-uefi/release/uefi-hello.efi
is used so the image is still bootable for validation.

Supported sizes / limits
------------------------
* Disk image: any size >= 40 MiB (default 64 MiB).  The ESP spans the disk
  minus the two GPT areas (34 sectors at each end) and is aligned to 1 MiB.
* FAT32 is always used.  The FAT32 minimum of 65525 clusters with 512-byte
  clusters needs an ESP of ~33 MiB, hence the 40 MiB floor.
* Files must fit in the ESP (~63 MiB in the default image); the tool refuses
  to build (it never silently truncates).
* One GPT partition entry is used (the ESP).  The GPT itself has room for 128.
* Output is deterministic (fixed GUIDs, volume id and timestamps) unless the
  GUIDs are overridden, so equal inputs give an equal sha256.
"""

import argparse
import hashlib
import shlex
import struct
import sys
import uuid
import zlib
from pathlib import Path

SECTOR = 512
ESP_TYPE_GUID = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B"
ESP_NAME = "EFI System Partition"

SCRIPT = Path(__file__).resolve()
# outputs/rustos/tools/mkdisk.py  ->  repository root
REPO_ROOT = SCRIPT.parents[3]

DEFAULT_PLACEHOLDER = (
    REPO_ROOT
    / "work/proto/uefi-hello/target/x86_64-unknown-uefi/release/uefi-hello.efi"
)
DEFAULT_DEMO = REPO_ROOT / "outputs/rustos/fixtures/demo.exe"
DEFAULT_OS = (
    REPO_ROOT
    / "outputs/rustos/rustos-boot/target/x86_64-unknown-uefi/release/rustos-boot.efi"
)
DEFAULT_BOOT_MENU_DIR = (
    REPO_ROOT / "outputs/rustos/boot-next/target/x86_64-unknown-uefi/release"
)


# --------------------------------------------------------------------------
# small helpers
# --------------------------------------------------------------------------


def die(msg):
    print("mkdisk: error: " + msg, file=sys.stderr)
    raise SystemExit(1)


def parse_size(text):
    """Parse '64M', '64MiB', '128k' or a plain byte count."""
    t = text.strip().lower()
    mult = 1
    for suffix, m in (
        ("kib", 1024),
        ("mib", 1024**2),
        ("gib", 1024**3),
        ("kb", 1000),
        ("mb", 1000**2),
        ("gb", 1000**3),
        ("k", 1024),
        ("m", 1024**2),
        ("g", 1024**3),
        ("b", 1),
    ):
        if t.endswith(suffix):
            mult = m
            t = t[: -len(suffix)]
            break
    try:
        value = int(t, 0)
    except ValueError:
        die("cannot parse size %r" % text)
    return value * mult


def guid_bytes(text):
    """GUID string -> 16 bytes in GPT (mixed-endian) layout."""
    try:
        return uuid.UUID(text).bytes_le
    except (ValueError, AttributeError):
        die("invalid GUID %r" % text)


def read_file(path, what):
    p = Path(path)
    if not p.is_file():
        die("%s not found: %s" % (what, p))
    data = p.read_bytes()
    if not data:
        die("%s is empty: %s" % (what, p))
    return data


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


# --------------------------------------------------------------------------
# GPT
# --------------------------------------------------------------------------


def gpt_header(my_lba, alt_lba, first_usable, last_usable, disk_guid,
               entries_lba, entries_crc):
    hdr = struct.pack(
        "<8sIIIIQQQQ16sQIII",
        b"EFI PART",       # signature
        0x00010000,        # revision 1.0
        92,                # header size
        0,                 # header CRC32 (patched below)
        0,                 # reserved
        my_lba,
        alt_lba,
        first_usable,
        last_usable,
        disk_guid,
        entries_lba,
        128,               # number of partition entries
        128,               # size of one entry
        entries_crc,
    )
    crc = zlib.crc32(hdr) & 0xFFFFFFFF
    return hdr[:16] + struct.pack("<I", crc) + hdr[20:]


def gpt_part_entry(type_guid, unique_guid, first_lba, last_lba, name):
    name_utf16 = name.encode("utf-16-le")[:72].ljust(72, b"\0")
    return (
        type_guid
        + unique_guid
        + struct.pack("<QQQ", first_lba, last_lba, 0)  # attrs
        + name_utf16
    )


def protective_mbr(total_sectors):
    mbr = bytearray(SECTOR)
    # one 0xEE entry covering the whole disk, CHS fields are dummies
    mbr[446:462] = struct.pack(
        "<B3sB3sII",
        0x00,
        b"\x00\x02\x00",          # start CHS
        0xEE,                     # GPT protective type
        b"\xff\xff\xff",          # end CHS
        1,                        # start LBA
        min(total_sectors - 1, 0xFFFFFFFF),
    )
    mbr[510:512] = b"\x55\xAA"
    return bytes(mbr)


def build_gpt_area(total_sectors, esp_first, esp_last, disk_guid, part_guid):
    """Return (mbr, primary_header, entries, backup_entries, backup_header)."""
    entries = bytearray(128 * 128)
    entries[0:128] = gpt_part_entry(
        guid_bytes(ESP_TYPE_GUID), part_guid, esp_first, esp_last, ESP_NAME
    )
    entries = bytes(entries)
    entries_crc = zlib.crc32(entries) & 0xFFFFFFFF

    first_usable = 34
    last_usable = total_sectors - 34
    if esp_first < first_usable or esp_last > last_usable:
        die("ESP [%d, %d] outside the GPT usable range [%d, %d]"
            % (esp_first, esp_last, first_usable, last_usable))

    primary = gpt_header(1, total_sectors - 1, first_usable, last_usable,
                         disk_guid, 2, entries_crc)
    backup = gpt_header(total_sectors - 1, 1, first_usable, last_usable,
                        disk_guid, total_sectors - 33, entries_crc)
    return protective_mbr(total_sectors), primary, entries, entries, backup


# --------------------------------------------------------------------------
# FAT32
# --------------------------------------------------------------------------


class Node:
    __slots__ = ("name", "is_dir", "data", "parent", "children",
                 "first_cluster", "clusters", "sfn", "lfn")

    def __init__(self, name, is_dir, data=b"", parent=None):
        self.name = name
        self.is_dir = is_dir
        self.data = data
        self.parent = parent
        self.children = []
        self.first_cluster = 0
        self.clusters = []
        self.sfn = b""
        self.lfn = []


SFN_ALLOWED = set("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789$%'-_@~`!(){}^#&")


def sfn_checksum(name11):
    s = 0
    for b in name11:
        s = (((s & 1) << 7) | (s >> 1)) + b
        s &= 0xFF
    return s


def sfn_string(name11):
    base = name11[:8].decode("ascii").rstrip()
    ext = name11[8:].decode("ascii").rstrip()
    return base + ("." + ext if ext else "")


class Fat32:
    """Minimal, spec-shaped FAT32 writer (one volume, no fragmentation)."""

    CLUSTER_MIN = 65525
    CLUSTER_MAX = 0x0FFFFFF4

    def __init__(self, total_sectors, hidden_sectors=2048, label="RUSTOS",
                 sectors_per_cluster=1, volume_id=0x52555354):
        self.total = total_sectors
        self.hidden = hidden_sectors
        self.spc = sectors_per_cluster
        self.cluster_size = sectors_per_cluster * SECTOR
        self.label = label.upper()[:11].ljust(11)
        self.volume_id = volume_id
        self._geometry()
        self.root = Node("", True)
        self._next = 2

    # -- geometry ----------------------------------------------------------
    def _geometry(self):
        reserved, nfats = 32, 2
        fat = 1
        while True:
            data = self.total - reserved - nfats * fat
            clusters = data // self.spc
            need = ((clusters + 2) * 4 + SECTOR - 1) // SECTOR
            if need <= fat:
                break
            fat = need
        self.reserved = reserved
        self.num_fats = nfats
        self.fat_sectors = fat
        self.data_start = reserved + nfats * fat
        self.cluster_count = (self.total - self.data_start) // self.spc
        if self.cluster_count < self.CLUSTER_MIN:
            die(
                "ESP too small for a spec-conforming FAT32: %d clusters "
                "(need >= %d). Increase --size (>= 40 MiB)."
                % (self.cluster_count, self.CLUSTER_MIN)
            )
        if self.cluster_count > self.CLUSTER_MAX:
            die("ESP too large for FAT32 (%d clusters)" % self.cluster_count)

    # -- tree --------------------------------------------------------------
    def add(self, path, data):
        parts = [p for p in path.replace("\\", "/").split("/") if p]
        if not parts:
            die("empty path")
        node = self.root
        for p in parts[:-1]:
            found = None
            for c in node.children:
                if c.is_dir and c.name.lower() == p.lower():
                    found = c
                    break
            if found is None:
                found = Node(p, True, parent=node)
                node.children.append(found)
            node = found
        name = parts[-1]
        if any(c.name.lower() == name.lower() for c in node.children):
            die("duplicate path in ESP: %s" % path)
        node.children.append(Node(name, False, data=data, parent=node))

    def _walk_dirs(self, node=None):
        if node is None:
            node = self.root
        yield node
        for c in node.children:
            if c.is_dir:
                yield from self._walk_dirs(c)

    # -- names -------------------------------------------------------------
    def _assign_names(self, d):
        used = set()
        for c in d.children:
            sfn = self._make_sfn(c.name, used)
            used.add(sfn)
            c.sfn = sfn
            c.lfn = self._make_lfn(c.name, sfn)

    @staticmethod
    def _split(name):
        up = name.upper()
        idx = up.rfind(".")
        if idx > 0:
            return up[:idx], up[idx + 1:]
        return up, ""

    @staticmethod
    def _sanitize(s):
        return "".join(ch if ch in SFN_ALLOWED else "_" for ch in s)

    def _make_sfn(self, name, used):
        base, ext = self._split(name)
        base = self._sanitize(base).strip(" .") or "_"
        ext = self._sanitize(ext).strip(" .")[:3]
        candidate = base[:8].ljust(8) + ext.ljust(3)
        if len(base) <= 8 and candidate not in used:
            return candidate.encode("ascii")
        for n in range(1, 1_000_000):
            tail = "~%d" % n
            b = base[: max(1, 8 - len(tail))] + tail
            candidate = b.ljust(8) + ext.ljust(3)
            if candidate not in used:
                return candidate.encode("ascii")
        die("cannot generate short name for %r" % name)

    def _make_lfn(self, name, sfn11):
        if name == sfn_string(sfn11):
            return []
        raw = name.encode("utf-16-le")
        units = list(struct.unpack("<%dH" % (len(raw) // 2), raw))
        units.append(0x0000)
        while len(units) % 13:
            units.append(0xFFFF)
        count = len(units) // 13
        chk = sfn_checksum(sfn11)
        out = []
        for seq in range(count, 0, -1):
            chunk = units[(seq - 1) * 13: seq * 13]
            e = bytearray(32)
            e[0] = seq | (0x40 if seq == count else 0)
            struct.pack_into("<5H", e, 1, *chunk[0:5])
            e[11] = 0x0F          # LFN attribute
            e[12] = 0
            e[13] = chk
            struct.pack_into("<6H", e, 14, *chunk[5:11])
            struct.pack_into("<H", e, 26, 0)
            struct.pack_into("<2H", e, 28, *chunk[11:13])
            out.append(bytes(e))
        return out

    def _entry_count(self, d):
        n = 1  # end marker
        n += 1 if d is self.root else 2  # volume label, or "." + ".."
        for c in d.children:
            n += 1 + len(c.lfn)
        return n

    # -- allocation --------------------------------------------------------
    def _alloc(self, n):
        if n == 0:
            return []
        first = self._next
        last = first + n - 1
        if last > self.cluster_count + 1:
            die("ESP is full (%d clusters)" % self.cluster_count)
        self._next = last + 1
        return list(range(first, last + 1))

    def _nclusters(self, size):
        return (size + self.cluster_size - 1) // self.cluster_size

    # -- directory entry ---------------------------------------------------
    def _dir_entry(self, name11, attr, cluster, size):
        # fixed timestamp 2026-01-01 00:00:00 keeps the image deterministic
        fat_time = 0
        fat_date = (2026 - 1980) << 9 | 1 << 5 | 1
        e = bytearray(32)
        e[0:11] = name11
        e[11] = attr
        e[12] = 0                      # NTRes
        e[13] = 0                      # CrtTimeTenth
        struct.pack_into("<H", e, 14, fat_time)   # CrtTime
        struct.pack_into("<H", e, 16, fat_date)   # CrtDate
        struct.pack_into("<H", e, 18, fat_date)   # LstAccDate
        struct.pack_into("<H", e, 20, (cluster >> 16) & 0xFFFF)  # FstClusHI
        struct.pack_into("<H", e, 22, fat_time)   # WrtTime
        struct.pack_into("<H", e, 24, fat_date)   # WrtDate
        struct.pack_into("<H", e, 26, cluster & 0xFFFF)          # FstClusLO
        struct.pack_into("<I", e, 28, size)
        return bytes(e)

    # -- build -------------------------------------------------------------
    def build(self):
        dirs = list(self._walk_dirs())
        for d in dirs:
            self._assign_names(d)

        # 1. directory cluster chains, root first (root must start at 2)
        self.root.clusters = [2]
        self._next = 3
        for d in dirs:
            need = max(1, self._nclusters(self._entry_count(d) * 32))
            if d is self.root:
                d.clusters = [2] + self._alloc(need - 1)
            else:
                d.clusters = self._alloc(need)
            d.first_cluster = d.clusters[0]

        # 2. file data clusters
        for d in dirs:
            for c in d.children:
                if not c.is_dir:
                    c.clusters = self._alloc(self._nclusters(len(c.data)))
                    c.first_cluster = c.clusters[0] if c.clusters else 0

        # 3. FAT
        chains = [d.clusters for d in dirs]
        chains += [c.clusters for d in dirs for c in d.children if not c.is_dir]
        fat = [0] * (self.cluster_count + 2)
        fat[0] = 0x0FFFFFF8
        fat[1] = 0x0FFFFFFF
        for ch in chains:
            for a, b in zip(ch, ch[1:]):
                fat[a] = b
            if ch:
                fat[ch[-1]] = 0x0FFFFFFF
        fat_bytes = struct.pack("<%dI" % len(fat), *fat)
        fat_bytes = fat_bytes.ljust(self.fat_sectors * SECTOR, b"\0")

        # 4. assemble
        img = bytearray(self.total * SECTOR)
        img[0:SECTOR] = self._boot_sector()
        free = self.cluster_count - sum(len(ch) for ch in chains)
        fsinfo = self._fsinfo(free)
        img[1 * SECTOR:2 * SECTOR] = fsinfo
        img[6 * SECTOR:7 * SECTOR] = img[0:SECTOR]   # backup boot sector
        img[7 * SECTOR:8 * SECTOR] = fsinfo          # backup FSInfo
        for i in range(self.num_fats):
            off = (self.reserved + i * self.fat_sectors) * SECTOR
            img[off:off + len(fat_bytes)] = fat_bytes

        def cluster_offset(cl):
            return (self.data_start + (cl - 2) * self.spc) * SECTOR

        for d in dirs:
            blob = self._render_dir(d)
            expected = len(d.clusters) * self.cluster_size
            if len(blob) != expected:  # internal consistency
                die("internal: directory size mismatch")
            # directories are contiguous by construction
            img[cluster_offset(d.clusters[0]):
                cluster_offset(d.clusters[0]) + len(blob)] = blob

        for d in dirs:
            for c in d.children:
                if c.is_dir:
                    continue
                for i, cl in enumerate(c.clusters):
                    chunk = c.data[i * self.cluster_size:(i + 1) * self.cluster_size]
                    off = cluster_offset(cl)
                    img[off:off + len(chunk)] = chunk
        return bytes(img)

    def _render_dir(self, d):
        out = bytearray()
        if d is self.root:
            out += self._dir_entry(self.label.encode("ascii"), 0x08, 0, 0)
        else:
            out += self._dir_entry(b".          ", 0x10, d.first_cluster, 0)
            parent = 0 if d.parent is self.root else d.parent.first_cluster
            out += self._dir_entry(b"..         ", 0x10, parent, 0)
        for c in d.children:
            for e in c.lfn:
                out += e
            if c.is_dir:
                out += self._dir_entry(c.sfn, 0x10, c.first_cluster, 0)
            else:
                out += self._dir_entry(c.sfn, 0x20, c.first_cluster, len(c.data))
        out += b"\0" * 32  # end marker
        total = len(d.clusters) * self.cluster_size
        if len(out) > total:
            die("internal: directory entries overflow")
        return bytes(out).ljust(total, b"\0")

    def _boot_sector(self):
        bs = bytearray(SECTOR)
        bs[0:3] = b"\xEB\x58\x90"
        bs[3:11] = b"RUSTOS  "                 # OEM name
        struct.pack_into("<H", bs, 11, SECTOR)  # bytes per sector
        bs[13] = self.spc
        struct.pack_into("<H", bs, 14, self.reserved)
        bs[16] = self.num_fats
        struct.pack_into("<H", bs, 17, 0)       # root entries (FAT32: 0)
        struct.pack_into("<H", bs, 19, 0)       # total sectors 16 (FAT32: 0)
        bs[21] = 0xF8                          # media
        struct.pack_into("<H", bs, 22, 0)       # FAT size 16 (FAT32: 0)
        struct.pack_into("<H", bs, 24, 63)      # sectors per track
        struct.pack_into("<H", bs, 26, 255)     # heads
        struct.pack_into("<I", bs, 28, self.hidden)
        struct.pack_into("<I", bs, 32, self.total)
        struct.pack_into("<I", bs, 36, self.fat_sectors)
        struct.pack_into("<H", bs, 40, 0)       # ext flags
        struct.pack_into("<H", bs, 42, 0)       # FS version
        struct.pack_into("<I", bs, 44, 2)       # root cluster
        struct.pack_into("<H", bs, 48, 1)       # FSInfo sector
        struct.pack_into("<H", bs, 50, 6)       # backup boot sector
        bs[64] = 0x80                          # drive number
        bs[66] = 0x29                          # boot signature
        struct.pack_into("<I", bs, 67, self.volume_id)
        bs[71:82] = self.label.encode("ascii")
        bs[82:90] = b"FAT32   "
        # 90..510: boot code left as zeros (UEFI never executes it)
        bs[510:512] = b"\x55\xAA"
        return bytes(bs)

    @staticmethod
    def _fsinfo(free_clusters):
        s = bytearray(SECTOR)
        struct.pack_into("<I", s, 0, 0x41615252)
        struct.pack_into("<I", s, 484, 0x61417272)
        struct.pack_into("<I", s, 488, min(free_clusters, 0xFFFFFFFF))
        struct.pack_into("<I", s, 492, 0xFFFFFFFF)  # next free hint unknown
        struct.pack_into("<I", s, 508, 0xAA550000)
        return bytes(s)


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def resolve_boot_menu(arg):
    if arg:
        return Path(arg)
    if DEFAULT_BOOT_MENU_DIR.is_dir():
        cands = sorted(DEFAULT_BOOT_MENU_DIR.glob("*.efi"))
        for p in cands:
            if p.name == "boot-menu.efi":
                return p
        if cands:
            return cands[0]
    return None


def main(argv=None):
    ap = argparse.ArgumentParser(
        description="Build a bootable GPT+FAT32 ESP disk image for RustOS.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("-o", "--output", required=True, help="raw disk image to write")
    ap.add_argument("--esp-only", metavar="PATH",
                    help="also write the bare FAT32 ESP (for dd to /dev/sda1)")
    ap.add_argument("--manifest", metavar="PATH",
                    help="write a shell-sourceable manifest of the resolved files")
    ap.add_argument("--payload-dir", metavar="DIR",
                    help="also write the EFI payload tree exactly as packed "
                         "into the ESP (EFI/BOOT/BOOTX64.EFI, ...)")
    ap.add_argument("--size", default="64M",
                    help="disk size, default 64M (>= 40M)")
    ap.add_argument("--boot-menu", metavar="EFI",
                    help="EFI app for EFI/BOOT/BOOTX64.EFI")
    ap.add_argument("--os", metavar="EFI",
                    help="EFI app for EFI/RustOS/rustos-boot.efi")
    ap.add_argument("--kernel", metavar="EFI",
                    help="EFI app for EFI/RustOS/kernel.efi "
                         "(default: the placeholder)")
    ap.add_argument("--demo", metavar="EXE",
                    help="PE executable for EFI/RustOS/demo.exe")
    ap.add_argument("--placeholder", metavar="EFI",
                    help="EFI app used when --boot-menu/--os are missing")
    ap.add_argument("--label", default="RUSTOS")
    ap.add_argument("--sectors-per-cluster", type=int, default=1)
    ap.add_argument("--hidden-sectors", type=int, default=2048,
                    help="partition start LBA recorded in the FAT BPB")
    ap.add_argument("--disk-guid", default=str(uuid.uuid5(uuid.NAMESPACE_URL, "rustos:disk")))
    ap.add_argument("--part-guid", default=str(uuid.uuid5(uuid.NAMESPACE_URL, "rustos:esp")))
    args = ap.parse_args(argv)

    size = parse_size(args.size)
    total_sectors = size // SECTOR
    if total_sectors < 40 * 1024 * 1024 // SECTOR:
        die("--size must be at least 40 MiB")

    # ---- resolve inputs --------------------------------------------------
    placeholder = Path(args.placeholder) if args.placeholder else DEFAULT_PLACEHOLDER
    demo = Path(args.demo) if args.demo else DEFAULT_DEMO
    os_efi = Path(args.os) if args.os else DEFAULT_OS
    if not os_efi.is_file():
        os_efi = None
    kernel_efi = Path(args.kernel) if args.kernel else None
    if kernel_efi is not None and not kernel_efi.is_file():
        die("kernel EFI app not found: %s" % kernel_efi)
    boot_menu = resolve_boot_menu(args.boot_menu)

    placeholder_data = read_file(placeholder, "placeholder EFI app")
    demo_data = read_file(demo, "demo.exe")

    boot_src = boot_menu if boot_menu and boot_menu.is_file() else placeholder
    os_src = os_efi if os_efi else placeholder
    kernel_src = kernel_efi if kernel_efi else placeholder
    boot_data = read_file(boot_src, "boot menu EFI app")
    os_data = read_file(os_src, "OS loader EFI app")
    kernel_data = read_file(kernel_src, "kernel EFI app")

    # ---- partition -------------------------------------------------------
    first_usable, last_usable = 34, total_sectors - 34
    esp_first = max(first_usable, (1024 * 1024) // SECTOR)  # 1 MiB alignment
    # keep the end on a 2048-sector boundary as well (cosmetic, but avoids
    # sgdisk's "doesn't end on a 2048-sector boundary" caution)
    esp_last = min(last_usable, ((last_usable + 1) // 2048) * 2048 - 1)
    if esp_last < esp_first:
        esp_last = last_usable
    esp_sectors = esp_last - esp_first + 1
    print("disk      : %s (%d sectors, %.1f MiB)"
          % (args.output, total_sectors, total_sectors * SECTOR / 1024 / 1024))
    print("ESP       : LBA %d..%d (%.1f MiB)"
          % (esp_first, esp_last, esp_sectors * SECTOR / 1024 / 1024))

    fat = Fat32(esp_sectors, hidden_sectors=args.hidden_sectors,
                label=args.label,
                sectors_per_cluster=args.sectors_per_cluster)
    fat.add("EFI/BOOT/BOOTX64.EFI", boot_data)
    fat.add("EFI/RustOS/kernel.efi", kernel_data)
    fat.add("EFI/RustOS/rustos-boot.efi", os_data)
    fat.add("EFI/RustOS/demo.exe", demo_data)
    esp = fat.build()
    print("FAT32     : %d clusters of %d bytes, %d FAT sectors x %d FATs"
          % (fat.cluster_count, fat.cluster_size, fat.fat_sectors, fat.num_fats))

    # ---- GPT + image -----------------------------------------------------
    mbr, primary, entries, backup_entries, backup = build_gpt_area(
        total_sectors, esp_first, esp_last,
        guid_bytes(args.disk_guid), guid_bytes(args.part_guid))
    img = bytearray(total_sectors * SECTOR)
    img[0:SECTOR] = mbr
    img[1 * SECTOR:1 * SECTOR + len(primary)] = primary
    img[2 * SECTOR:2 * SECTOR + len(entries)] = entries
    img[(total_sectors - 33) * SECTOR:
        (total_sectors - 33) * SECTOR + len(backup_entries)] = backup_entries
    img[(total_sectors - 1) * SECTOR:
        (total_sectors - 1) * SECTOR + len(backup)] = backup
    img[esp_first * SECTOR: esp_first * SECTOR + len(esp)] = esp

    out = Path(args.output)
    out.write_bytes(img)
    if args.esp_only:
        Path(args.esp_only).write_bytes(esp)

    # ---- summary ---------------------------------------------------------
    print("files in ESP:")
    for path, src, data in (
        ("EFI/BOOT/BOOTX64.EFI", boot_src, boot_data),
        ("EFI/RustOS/kernel.efi", kernel_src, kernel_data),
        ("EFI/RustOS/rustos-boot.efi", os_src, os_data),
        ("EFI/RustOS/demo.exe", demo, demo_data),
    ):
        print("  %-26s %6d bytes  sha256 %s  (%s)"
              % (path, len(data), hashlib.sha256(data).hexdigest()[:16], src))
    print("wrote %s (%d bytes, sha256 %s)"
          % (out, len(img), sha256_file(out)))
    if args.esp_only:
        print("wrote %s (%d bytes, sha256 %s)"
              % (args.esp_only, len(esp), sha256_file(args.esp_only)))
    if args.manifest:
        values = {
            "IMAGE": out.resolve(),
            "ESP_IMAGE": Path(args.esp_only).resolve() if args.esp_only else "",
            "BOOT_SRC": Path(boot_src).resolve(),
            "KERNEL_SRC": Path(kernel_src).resolve(),
            "OS_SRC": Path(os_src).resolve(),
            "DEMO_SRC": Path(demo).resolve(),
            "PLACEHOLDER": Path(placeholder).resolve(),
            "SIZE": args.size,
        }
        with open(args.manifest, "w", encoding="utf-8") as f:
            f.write("# generated by mkdisk_next.py\n")
            for key, value in values.items():
                f.write("%s=%s\n" % (key, shlex.quote(str(value))))
        print("wrote %s" % args.manifest)
    if args.payload_dir:
        base = Path(args.payload_dir)
        for rel, data in (
            ("EFI/BOOT/BOOTX64.EFI", boot_data),
            ("EFI/RustOS/kernel.efi", kernel_data),
            ("EFI/RustOS/rustos-boot.efi", os_data),
            ("EFI/RustOS/demo.exe", demo_data),
        ):
            dst = base / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_bytes(data)
        print("wrote EFI payload tree under %s" % base)
    return 0


if __name__ == "__main__":
    sys.exit(main())
