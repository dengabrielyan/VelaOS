#!/usr/bin/env bash
# Static and reproducibility checks for the independently built Win64 GUI
# fixtures. Does not run any executable.  Default mode only reads the PE files;
# --rebuild additionally runs build.sh and verifies that the bytes are stable.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$script_dir"

rebuild=0
if [[ ${1:-} == --rebuild ]]; then
    rebuild=1
elif [[ $# -ne 0 ]]; then
    echo "usage: $0 [--rebuild]" >&2
    exit 2
fi

apps=(gui_paint gui_events gui_timer)
before="$(mktemp -d "$script_dir/.verify-before.XXXXXX")"
trap 'rm -rf -- "$before"' EXIT

if (( rebuild )); then
    for app in "${apps[@]}"; do
        cp -p "$script_dir/$app.exe" "$before/$app.exe"
    done
    "$script_dir/build.sh"
    for app in "${apps[@]}"; do
        cmp -s "$before/$app.exe" "$script_dir/$app.exe" || {
            echo "FAIL: $app.exe is not reproducible" >&2
            exit 1
        }
    done
    echo "PASS: reproducible rebuild (byte-identical)"
fi

python3 - "${apps[@]}" <<'PY'
import hashlib
import struct
import sys
from pathlib import Path

ALLOWED_DLLS = {"kernel32.dll", "user32.dll", "gdi32.dll"}
MAX_BYTES = 64 * 1024
FIXTURES = Path(__file__).resolve().parent if "__file__" in globals() else Path.cwd()

def u16(data, off):
    return struct.unpack_from("<H", data, off)[0]

def u32(data, off):
    return struct.unpack_from("<I", data, off)[0]

def cstr(data, off):
    end = data.index(b"\0", off)
    return data[off:end].decode("ascii")

def rva_to_off(data, sections, rva):
    for name, vsize, raw_off, raw_size, va, flags in sections:
        span = max(vsize, raw_size)
        if raw_size > 0 and va <= rva < va + span:
            # Raw data is what the import/name readers need.
            off = raw_off + (rva - va)
            if off < len(data):
                return off
    raise ValueError(f"RVA {rva:#x} is not backed by a section")

def parse_pe(path):
    data = path.read_bytes()
    assert len(data) <= MAX_BYTES, f"file is {len(data)} bytes (>64 KiB)"
    assert data[:2] == b"MZ", "missing MZ header"
    pe = u32(data, 0x3C)
    assert data[pe:pe + 4] == b"PE\0\0", "missing PE signature"
    coff = pe + 4
    machine = u16(data, coff)
    nsec = u16(data, coff + 2)
    opt_size = u16(data, coff + 16)
    chars = u16(data, coff + 18)
    assert machine == 0x8664, f"machine {machine:#x} is not AMD64"
    assert chars & 0x0002, "file is not an executable image"
    assert not (chars & 0x2000), "fixture must be an EXE, not a DLL"
    opt = coff + 20
    assert u16(data, opt) == 0x20B, "not PE32+"
    entry = u32(data, opt + 16)
    size_image = u32(data, opt + 56)
    subsystem = u16(data, opt + 68)
    assert subsystem == 2, f"subsystem {subsystem}, expected Windows GUI (2)"
    assert 0 < size_image <= MAX_BYTES, f"SizeOfImage {size_image:#x} exceeds 64 KiB"
    assert size_image % 0x1000 == 0, "SizeOfImage is not page aligned"
    num_dirs = u32(data, opt + 108)
    dirs = [ (u32(data, opt + 112 + i * 8), u32(data, opt + 116 + i * 8)) for i in range(min(num_dirs, 16)) ]
    for idx, label in ((3, "exception/.pdata"), (9, "TLS"), (13, "delay imports"), (14, "CLR")):
        if idx < len(dirs) and dirs[idx][1] != 0:
            raise AssertionError(f"unexpected non-empty {label} data directory")
    sec_off = opt + opt_size
    sections = []
    text = None
    for i in range(nsec):
        off = sec_off + i * 40
        name = cstr(data, off)
        vsize = u32(data, off + 8)
        va = u32(data, off + 12)
        raw_size = u32(data, off + 16)
        raw_off = u32(data, off + 20)
        flags = u32(data, off + 36)
        sections.append((name, vsize, raw_off, raw_size, va, flags))
        if flags & 0x20000000 and flags & 0x80000000:
            raise AssertionError(f"section {name} is both writable and executable")
        if name == ".text":
            assert flags & 0x20000000 and not (flags & 0x80000000), ".text is not RX"
        if name in (".data", ".bss"):
            assert flags & 0x80000000 and not (flags & 0x20000000), ".data is not RW"
        if name == ".rdata":
            assert not (flags & 0x20000000) and not (flags & 0x80000000), ".rdata is writable or executable"
        if name == ".text":
            assert raw_off + raw_size <= len(data), ".text exceeds file size"
            text = data[raw_off:raw_off + raw_size]
            assert va <= entry < va + max(vsize, raw_size), "entry point is outside .text"
    assert text is not None, "no .text section"
    assert b"\x0f\x05" not in text, "direct syscall instruction found in .text"
    assert b"\xcd\x80" not in text, "direct int 0x80 found in .text"

    imports = []
    if len(dirs) > 1 and dirs[1][0] != 0:
        imp_rva, imp_size = dirs[1]
        imp_off = rva_to_off(data, sections, imp_rva)
        while True:
            ilt = u32(data, imp_off)
            name_rva = u32(data, imp_off + 12)
            iat = u32(data, imp_off + 16)
            if ilt == 0 and name_rva == 0 and iat == 0:
                break
            dll = cstr(data, rva_to_off(data, sections, name_rva)).lower()
            assert dll in ALLOWED_DLLS, f"unexpected DLL import: {dll}"
            thunk_rva = ilt or iat
            thunk_off = rva_to_off(data, sections, thunk_rva)
            names = []
            while True:
                value = struct.unpack_from("<Q", data, thunk_off)[0]
                if value == 0:
                    break
                assert value & (1 << 63) == 0, "ordinal import is not allowed"
                hint_name_off = rva_to_off(data, sections, value & 0x7FFFFFFF)
                name = cstr(data, hint_name_off + 2)
                names.append(name)
                thunk_off += 8
            imports.append((dll, names))
            imp_off += 20
    assert imports, "fixture has no imports"
    for dll, names in imports:
        assert names, f"{dll} has no named imports"
        for name in names:
            assert name.isascii() and name and not name[0].isdigit(), f"bad import {dll}!{name}"
    return len(data), size_image, entry, imports, chars

for fixture in ("gui_paint", "gui_events", "gui_timer"):
    path = (FIXTURES / f"{fixture}.exe").resolve()
    size, image, entry, imports, chars = parse_pe(path)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    print(f"PASS: {fixture}.exe file={size} SizeOfImage={image:#x} entry={entry:#x} sha256={digest}")
    for dll, names in imports:
        print(f"      {dll}: {', '.join(names)}")
PY

if command -v objdump >/dev/null 2>&1; then
    for app in "${apps[@]}"; do
        objdump -p "$script_dir/$app.exe" >/dev/null
    done
    echo "PASS: objdump -p parsed all fixtures"
else
    echo "FAIL: objdump is required for the contract verification" >&2
    exit 1
fi
