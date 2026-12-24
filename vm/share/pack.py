#!/usr/bin/env python3
"""Build a canonical read-only RUSHARE1 transfer disk from an explicit folder.

Only regular files and directories below --input are considered. Symlinks and
special files are rejected and never followed, so the packer cannot escape the
selected folder. Paths are UTF-8, validated per component, sorted by UTF-8
bytes, and each file carries a streaming SHA-256 digest.
"""

import argparse
import hashlib
import os
import stat
import struct
import sys
import tempfile
import zlib

SECTOR = 512
MAGIC = b"RUSHARE1"
VERSION = 1
MAX_NAME_BYTES = 96
MAX_PATH_BYTES = 512
MAX_DEPTH = 16
MAX_ENTRIES = 4096


class PackError(Exception):
    pass


def validate_relative_path(rel):
    try:
        raw = rel.encode("utf-8")
    except UnicodeEncodeError as exc:
        raise PackError(f"path is not valid UTF-8: {rel!r}") from exc
    if not raw or len(raw) > MAX_PATH_BYTES:
        raise PackError(f"path length out of range: {rel!r}")
    if rel.startswith("/") or rel.endswith("/"):
        raise PackError(f"absolute or trailing slash path: {rel!r}")
    parts = rel.split("/")
    if len(parts) > MAX_DEPTH:
        raise PackError(f"path is deeper than {MAX_DEPTH}: {rel!r}")
    for part in parts:
        part_bytes = part.encode("utf-8")
        if not part or part in (".", ".."):
            raise PackError(f"invalid path component in {rel!r}")
        if len(part_bytes) > MAX_NAME_BYTES:
            raise PackError(f"name exceeds {MAX_NAME_BYTES} UTF-8 bytes: {part!r}")
        if any(ch in part for ch in ("/", "\\", "\x00")):
            raise PackError(f"invalid character in name: {part!r}")
    return raw


def scan_folder(root):
    """Return sorted [(relative_path, kind, size)] for dirs and files."""
    records = []

    def visit(directory, prefix):
        try:
            entries = sorted(os.scandir(directory), key=lambda e: e.name)
        except OSError as exc:
            raise PackError(f"cannot list {directory}: {exc}") from exc
        for entry in entries:
            rel = entry.name if not prefix else prefix + "/" + entry.name
            raw = validate_relative_path(rel)
            try:
                info = entry.stat(follow_symlinks=False)
            except OSError as exc:
                raise PackError(f"cannot stat {rel}: {exc}") from exc
            mode = info.st_mode
            if stat.S_ISLNK(mode):
                raise PackError(
                    f"refusing symlink inside share folder: {rel!r} "
                    "(only explicitly contained regular files are allowed)"
                )
            if stat.S_ISDIR(mode):
                records.append((raw, rel, 1, 0, entry.path))
                visit(entry.path, rel)
            elif stat.S_ISREG(mode):
                records.append((raw, rel, 2, info.st_size, entry.path))
            else:
                raise PackError(
                    f"refusing special file inside share folder: {rel!r}"
                )
            if len(records) > MAX_ENTRIES:
                raise PackError(f"more than {MAX_ENTRIES} entries")

    visit(root, "")
    records.sort(key=lambda item: item[0])
    # Sorting by full path puts every parent directory before its children.
    return records


def hash_regular_file(path, expected_size, rel):
    digest = hashlib.sha256()
    total = 0
    try:
        fd = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            os.close(fd)
            raise PackError(f"not a regular file: {rel!r}")
        with os.fdopen(fd, "rb") as file:
            while True:
                chunk = file.read(128 * 1024)
                if not chunk:
                    break
                digest.update(chunk)
                total += len(chunk)
    except OSError as exc:
        raise PackError(f"cannot read {rel!r}: {exc}") from exc
    if total != expected_size:
        raise PackError(f"file changed while packing: {rel!r}")
    return digest.digest()


def build_pack(input_dir, output_path):
    if not os.path.isdir(input_dir):
        raise PackError(f"input folder does not exist: {input_dir}")
    real_input = os.path.realpath(input_dir)
    real_output = os.path.abspath(output_path)
    if real_output == real_input or real_output.startswith(real_input + os.sep):
        raise PackError("output image must be outside the inbound folder")
    if real_input == os.path.sep:
        raise PackError("refusing to export the filesystem root")
    home = os.path.realpath(os.path.expanduser("~"))
    if real_input == home:
        raise PackError(
            "refusing to export the whole home directory; choose an explicit "
            "inbound folder"
        )

    records = scan_folder(real_input)
    described = []
    manifest_len = 0
    for raw_path, rel, kind, size, full_path in records:
        sha = b"\x00" * 32
        if kind == 2:
            sha = hash_regular_file(full_path, size, rel)
        described.append((raw_path, rel, kind, size, sha, full_path))
        manifest_len += 48 + len(raw_path)

    manifest_sectors = max(1, (manifest_len + SECTOR - 1) // SECTOR)
    data_start_lba = 1 + manifest_sectors
    next_data_lba = data_start_lba
    manifest = bytearray()
    data_records = []
    for raw_path, rel, kind, size, sha, full_path in described:
        data_lba = 0
        if kind == 2:
            data_lba = next_data_lba
            next_data_lba += (size + SECTOR - 1) // SECTOR
            data_records.append((data_lba, size, sha, full_path, rel))
        manifest += struct.pack(
            "<HBBQI32s",
            len(raw_path),
            kind,
            0,
            size,
            data_lba,
            sha,
        )
        manifest += raw_path
        if len(manifest) > manifest_len:
            raise PackError("internal manifest size mismatch")
    if len(manifest) != manifest_len:
        raise PackError("internal manifest size mismatch")
    image_sectors = next_data_lba
    if image_sectors <= 0 or image_sectors > 0xFFFFFFFF:
        raise PackError("share image is too large")

    header = bytearray(SECTOR)
    header[0:8] = MAGIC
    struct.pack_into("<HH", header, 8, VERSION, SECTOR)
    struct.pack_into(
        "<IIIIII",
        header,
        12,
        len(described),
        1,
        manifest_sectors,
        manifest_len,
        data_start_lba,
        image_sectors,
    )
    struct.pack_into(
        "<I", header, 36, zlib.crc32(manifest) & 0xFFFFFFFF
    )
    struct.pack_into(
        "<I", header, 508, zlib.crc32(header[:508]) & 0xFFFFFFFF
    )

    out_dir = os.path.dirname(os.path.abspath(output_path))
    os.makedirs(out_dir, exist_ok=True)
    fd, temp_path = tempfile.mkstemp(prefix=".inbox-", suffix=".img", dir=out_dir)
    try:
        with os.fdopen(fd, "w+b") as out:
            os.fchmod(out.fileno(), 0o600)
            out.truncate(image_sectors * SECTOR)
            out.write(header)
            out.seek(SECTOR)
            out.write(manifest)
            for data_lba, size, expected_sha, full_path, rel in data_records:
                out.seek(data_lba * SECTOR)
                digest = hashlib.sha256()
                copied = 0
                fd_in = os.open(
                    full_path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
                )
                with os.fdopen(fd_in, "rb") as source:
                    while True:
                        chunk = source.read(128 * 1024)
                        if not chunk:
                            break
                        digest.update(chunk)
                        out.write(chunk)
                        copied += len(chunk)
                if copied != size or digest.digest() != expected_sha:
                    raise PackError(
                        f"file changed while writing share image: {rel!r}"
                    )
            out.flush()
            os.fsync(out.fileno())
        os.replace(temp_path, output_path)
        temp_path = None
    finally:
        if temp_path is not None:
            try:
                os.unlink(temp_path)
            except FileNotFoundError:
                pass
    return {
        "entries": len(described),
        "files": len(data_records),
        "bytes": sum(item[1] for item in data_records),
        "image_sectors": image_sectors,
        "manifest_sectors": manifest_sectors,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", required=True, help="explicit inbound folder")
    parser.add_argument("--output", required=True, help="output RUSHARE1 image")
    parser.add_argument("--quiet", action="store_true")
    args = parser.parse_args(argv)
    try:
        summary = build_pack(args.input, args.output)
    except PackError as exc:
        print(f"exchange pack: {exc}", file=sys.stderr)
        return 1
    if not args.quiet:
        print(
            "exchange pack: "
            f"{summary['files']} file(s), {summary['entries']} entrie(s), "
            f"{summary['bytes']} bytes -> {args.output}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
