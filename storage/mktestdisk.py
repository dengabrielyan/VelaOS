#!/usr/bin/env python3
"""Build the FAT32 test disk used by the RustOS storage self-test.

Python 3 standard library only.  Writes a bare FAT32 volume (no partition
table) with a deterministic file tree, including long file names, nested
directories, an empty file and multi-cluster files.

The image is attached to QEMU as a second IDE/SATA drive; the self-test
identifies it by ``/SENTINEL.TXT`` and then reads ``/EFI/RustOS/kernel.efi``,
whose FNV-1a 64 checksum is written to the manifest so run.sh can pass it to
the Rust build.

Usage:
    python3 mktestdisk.py --image build/test.img --manifest build/testdisk.env
"""

import argparse
import struct
import sys
from pathlib import Path

SECTOR = 512
LABEL = "RUSTOSTEST"

# Deterministic marker payload: its FNV-1a 64 is computed at build time.
MARKER = (
    b"RustOS storage selftest marker v1\n"
    + bytes(((i * 37 + 11) & 0xFF) for i in range(600))
)

SFN_ALLOWED = set("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789$%'-_@~`!(){}^#&")


def die(message):
    print("mktestdisk: error: " + message, file=sys.stderr)
    raise SystemExit(1)


def fnv1a64(data):
    value = 0xCBF29CE484222325
    for byte in data:
        value ^= byte
        value = (value * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


def sfn_checksum(name11):
    value = 0
    for byte in name11:
        value = (((value & 1) << 7) | (value >> 1)) + byte
        value &= 0xFF
    return value


def split_name(name):
    upper = name.upper()
    index = upper.rfind(".")
    if index > 0:
        return upper[:index], upper[index + 1 :]
    return upper, ""


def sanitize(text):
    return "".join(ch if ch in SFN_ALLOWED else "_" for ch in text)


def make_sfn(name, used):
    base, ext = split_name(name)
    base = sanitize(base).strip(" .") or "_"
    ext = sanitize(ext).strip(" .")[:3]
    candidate = base[:8].ljust(8) + ext.ljust(3)
    if len(base) <= 8 and candidate not in used:
        return candidate.encode("ascii")
    for number in range(1, 1_000_000):
        tail = "~%d" % number
        candidate = (base[: max(1, 8 - len(tail))] + tail).ljust(8) + ext.ljust(3)
        if candidate not in used:
            return candidate.encode("ascii")
    die("cannot generate a short name for %r" % name)


def make_lfn(name, sfn11):
    base = sfn11[:8].decode("ascii").rstrip()
    ext = sfn11[8:].decode("ascii").rstrip()
    short = base + ("." + ext if ext else "")
    if name == short:
        return []
    raw = name.encode("utf-16-le")
    units = list(struct.unpack("<%dH" % (len(raw) // 2), raw))
    units.append(0x0000)
    while len(units) % 13:
        units.append(0xFFFF)
    count = len(units) // 13
    checksum = sfn_checksum(sfn11)
    entries = []
    for sequence in range(count, 0, -1):
        chunk = units[(sequence - 1) * 13 : sequence * 13]
        entry = bytearray(32)
        entry[0] = sequence | (0x40 if sequence == count else 0)
        struct.pack_into("<5H", entry, 1, *chunk[0:5])
        entry[11] = 0x0F
        entry[13] = checksum
        struct.pack_into("<6H", entry, 14, *chunk[5:11])
        struct.pack_into("<2H", entry, 28, *chunk[11:13])
        entries.append(bytes(entry))
    return entries


class Node:
    __slots__ = ("name", "is_dir", "data", "parent", "children", "clusters", "sfn", "lfn")

    def __init__(self, name, is_dir, data=b"", parent=None):
        self.name = name
        self.is_dir = is_dir
        self.data = data
        self.parent = parent
        self.children = []
        self.clusters = []
        self.sfn = b""
        self.lfn = []


class Fat32Volume:
    """Minimal FAT32 writer: one volume, contiguous allocation per object."""

    def __init__(self, total_sectors, sectors_per_cluster=1, label=LABEL):
        self.total = total_sectors
        self.spc = sectors_per_cluster
        self.cluster_size = sectors_per_cluster * SECTOR
        self.label = label.upper()[:11].ljust(11)
        self._geometry()
        self.root = Node("", True)
        self.next_cluster = 2

    def _geometry(self):
        reserved, num_fats = 32, 2
        fat = 1
        while True:
            data = self.total - reserved - num_fats * fat
            clusters = data // self.spc
            need = ((clusters + 2) * 4 + SECTOR - 1) // SECTOR
            if need <= fat:
                break
            fat = need
        self.reserved = reserved
        self.num_fats = num_fats
        self.fat_sectors = fat
        self.data_start = reserved + num_fats * fat
        self.cluster_count = (self.total - self.data_start) // self.spc
        if self.cluster_count < 65525:
            die(
                "volume too small for FAT32: %d clusters (need 65525); "
                "increase --size" % self.cluster_count
            )

    def add(self, path, data):
        parts = [part for part in path.replace("\\", "/").split("/") if part]
        if not parts:
            die("empty path")
        node = self.root
        for part in parts[:-1]:
            found = None
            for child in node.children:
                if child.is_dir and child.name.lower() == part.lower():
                    found = child
                    break
            if found is None:
                found = Node(part, True, parent=node)
                node.children.append(found)
            node = found
        name = parts[-1]
        if any(child.name.lower() == name.lower() for child in node.children):
            die("duplicate path: " + path)
        node.children.append(Node(name, False, data=data, parent=node))

    def _walk_dirs(self, node=None):
        if node is None:
            node = self.root
        yield node
        for child in node.children:
            if child.is_dir:
                yield from self._walk_dirs(child)

    def _assign_names(self, directory):
        used = set()
        for child in directory.children:
            sfn = make_sfn(child.name, used)
            used.add(sfn)
            child.sfn = sfn
            child.lfn = make_lfn(child.name, sfn)

    def _entry_count(self, directory):
        count = 1  # end marker
        count += 1 if directory is self.root else 2  # volume label, or "." ".."
        for child in directory.children:
            count += 1 + len(child.lfn)
        return count

    def _alloc(self, count):
        if count == 0:
            return []
        first = self.next_cluster
        last = first + count - 1
        if last > self.cluster_count + 1:
            die("volume full")
        self.next_cluster = last + 1
        return list(range(first, last + 1))

    def _clusters_for(self, size):
        return (size + self.cluster_size - 1) // self.cluster_size

    @staticmethod
    def _dir_entry(name11, attr, cluster, size):
        fat_date = (2026 - 1980) << 9 | 1 << 5 | 1
        entry = bytearray(32)
        entry[0:11] = name11
        entry[11] = attr
        struct.pack_into("<H", entry, 16, fat_date)
        struct.pack_into("<H", entry, 18, fat_date)
        struct.pack_into("<H", entry, 20, (cluster >> 16) & 0xFFFF)
        struct.pack_into("<H", entry, 24, fat_date)
        struct.pack_into("<H", entry, 26, cluster & 0xFFFF)
        struct.pack_into("<I", entry, 28, size)
        return bytes(entry)

    def build(self):
        directories = list(self._walk_dirs())
        for directory in directories:
            self._assign_names(directory)

        self.root.clusters = [2]
        self.next_cluster = 3
        for directory in directories:
            need = max(1, self._clusters_for(self._entry_count(directory) * 32))
            if directory is self.root:
                directory.clusters = [2] + self._alloc(need - 1)
            else:
                directory.clusters = self._alloc(need)

        for directory in directories:
            for child in directory.children:
                if not child.is_dir:
                    child.clusters = self._alloc(self._clusters_for(len(child.data)))

        chains = [directory.clusters for directory in directories]
        chains += [
            child.clusters
            for directory in directories
            for child in directory.children
            if not child.is_dir
        ]
        fat = [0] * (self.cluster_count + 2)
        fat[0] = 0x0FFFFFF8
        fat[1] = 0x0FFFFFFF
        for chain in chains:
            for current, following in zip(chain, chain[1:]):
                fat[current] = following
            if chain:
                fat[chain[-1]] = 0x0FFFFFFF
        fat_bytes = struct.pack("<%dI" % len(fat), *fat)
        fat_bytes = fat_bytes.ljust(self.fat_sectors * SECTOR, b"\0")

        used = sum(len(chain) for chain in chains)
        free_clusters = self.cluster_count - used
        image = bytearray(self.total * SECTOR)
        image[0:SECTOR] = self._boot_sector()
        image[SECTOR : 2 * SECTOR] = self._fsinfo(free_clusters)
        image[6 * SECTOR : 7 * SECTOR] = image[0:SECTOR]
        image[7 * SECTOR : 8 * SECTOR] = image[SECTOR : 2 * SECTOR]
        for index in range(self.num_fats):
            offset = (self.reserved + index * self.fat_sectors) * SECTOR
            image[offset : offset + len(fat_bytes)] = fat_bytes

        def cluster_offset(cluster):
            return (self.data_start + (cluster - 2) * self.spc) * SECTOR

        for directory in directories:
            blob = self._render_dir(directory)
            expected = len(directory.clusters) * self.cluster_size
            if len(blob) != expected:
                die("internal: directory size mismatch")
            offset = cluster_offset(directory.clusters[0])
            image[offset : offset + len(blob)] = blob

        for directory in directories:
            for child in directory.children:
                if child.is_dir:
                    continue
                for index, cluster in enumerate(child.clusters):
                    chunk = child.data[index * self.cluster_size : (index + 1) * self.cluster_size]
                    offset = cluster_offset(cluster)
                    image[offset : offset + len(chunk)] = chunk
        return bytes(image)

    def _render_dir(self, directory):
        out = bytearray()
        if directory is self.root:
            out += self._dir_entry(self.label.encode("ascii"), 0x08, 0, 0)
        else:
            out += self._dir_entry(b".          ", 0x10, directory.clusters[0], 0)
            parent = 0 if directory.parent is self.root else directory.parent.clusters[0]
            out += self._dir_entry(b"..         ", 0x10, parent, 0)
        for child in directory.children:
            for entry in child.lfn:
                out += entry
            if child.is_dir:
                out += self._dir_entry(child.sfn, 0x10, child.clusters[0], 0)
            else:
                cluster = child.clusters[0] if child.clusters else 0
                out += self._dir_entry(child.sfn, 0x20, cluster, len(child.data))
        out += b"\0" * 32
        total = len(directory.clusters) * self.cluster_size
        if len(out) > total:
            die("internal: directory entries overflow")
        return bytes(out).ljust(total, b"\0")

    def _boot_sector(self):
        bs = bytearray(SECTOR)
        bs[0:3] = b"\xEB\x58\x90"
        bs[3:11] = b"RUSTOS  "
        struct.pack_into("<H", bs, 11, SECTOR)
        bs[13] = self.spc
        struct.pack_into("<H", bs, 14, self.reserved)
        bs[16] = self.num_fats
        bs[21] = 0xF8
        struct.pack_into("<H", bs, 24, 63)
        struct.pack_into("<H", bs, 26, 255)
        struct.pack_into("<I", bs, 32, self.total)
        struct.pack_into("<I", bs, 36, self.fat_sectors)
        struct.pack_into("<I", bs, 44, 2)
        struct.pack_into("<H", bs, 48, 1)
        struct.pack_into("<H", bs, 50, 6)
        bs[64] = 0x80
        bs[66] = 0x29
        struct.pack_into("<I", bs, 67, 0x52555354)
        bs[71:82] = self.label.encode("ascii")
        bs[82:90] = b"FAT32   "
        bs[510:512] = b"\x55\xAA"
        return bytes(bs)

    def _fsinfo(self, free_clusters):
        fsinfo = bytearray(SECTOR)
        struct.pack_into("<I", fsinfo, 0, 0x41615252)
        struct.pack_into("<I", fsinfo, 484, 0x61417272)
        struct.pack_into("<I", fsinfo, 488, min(free_clusters, 0xFFFFFFFF))
        struct.pack_into("<I", fsinfo, 492, 0xFFFFFFFF)
        struct.pack_into("<I", fsinfo, 508, 0xAA550000)
        return bytes(fsinfo)


def build_files():
    return [
        ("SENTINEL.TXT", b"RUSTOS-STORAGE-TEST-DISK v1\n"),
        ("EFI/RustOS/kernel.efi", MARKER),
        ("EFI/RustOS/HELLO.TXT", b"hello from the test volume\n"),
        (
            "EFI/RustOS/README.TXT",
            b"RustOS storage self-test volume.\n"
            b"Read by the AHCI + FAT32 driver after ExitBootServices.\n",
        ),
        ("EFI/RustOS/MixedCase.Txt", b"case-insensitive lookup target\n"),
        ("DATA/SUB/NESTED.BIN", bytes((i * 13 + 5) & 0xFF for i in range(5000))),
        ("LongFileNameForLfnTest.txt", b"long file name payload\n"),
        ("EMPTY.BIN", b""),
        ("BIG.BIN", bytes((i * 7 + 1) & 0xFF for i in range(70000))),
    ]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True, help="output raw FAT32 image")
    parser.add_argument("--manifest", help="write KEY=VALUE metadata for run.sh")
    parser.add_argument("--size-mib", type=int, default=64, help="image size in MiB (default 64)")
    parser.add_argument("--sectors-per-cluster", type=int, default=1)
    args = parser.parse_args(argv)

    total_sectors = args.size_mib * 1024 * 1024 // SECTOR
    volume = Fat32Volume(total_sectors, sectors_per_cluster=args.sectors_per_cluster)
    for path, data in build_files():
        volume.add(path, data)
    image = volume.build()

    image_path = Path(args.image)
    image_path.parent.mkdir(parents=True, exist_ok=True)
    image_path.write_bytes(image)
    print(
        "mktestdisk: wrote %s (%d bytes, %d clusters of %d bytes)"
        % (image_path, len(image), volume.cluster_count, volume.cluster_size)
    )
    print(
        "mktestdisk: marker %d bytes, FNV1a64 0x%016x"
        % (len(MARKER), fnv1a64(MARKER))
    )

    if args.manifest:
        manifest = Path(args.manifest)
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text(
            "# generated by mktestdisk.py\n"
            "TEST_IMAGE=%s\n"
            "TEST_KERNEL=EFI/RustOS/kernel.efi\n"
            "TEST_KERNEL_SIZE=%d\n"
            "TEST_KERNEL_FNV=%d\n"
            "TEST_SENTINEL=SENTINEL.TXT\n" % (image_path.resolve(), len(MARKER), fnv1a64(MARKER))
        )
        print("mktestdisk: wrote %s" % manifest)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
