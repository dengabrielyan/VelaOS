#!/usr/bin/env python3
"""Static Win64 PE import audit against the rustos-win-runtime catalog.

The script reads PE32/PE32+ headers/import tables without executing the files
and without external Python packages. It prints a Markdown application matrix
for repository fixtures and optionally for a directory of trusted host Windows
executables (for example the host's Wine x86_64-windows directory).
"""

from __future__ import annotations

import argparse
import collections
import datetime as dt
import os
import re
import struct
from pathlib import Path
from typing import Iterable


EXPECTED_NEGATIVE = {"missing_imports.exe", "ordinal.exe"}
UEFI_SELFTEST_PASS = {
    "demo.exe",
    "native.exe",
    "handles.exe",
    "winapi_suite.exe",
    "gui_events.exe",
    "gui_paint.exe",
    "gui_timer.exe",
}
REPRESENTATIVE_WINE_APPS = [
    "cmd.exe",
    "find.exe",
    "where.exe",
    "clock.exe",
    "ipconfig.exe",
    "taskkill.exe",
    "attrib.exe",
    "notepad.exe",
    "reg.exe",
    "explorer.exe",
    "powershell.exe",
    "hostname.exe",
    "whoami.exe",
]


def u16(data: bytes, off: int) -> int:
    return struct.unpack_from("<H", data, off)[0]


def u32(data: bytes, off: int) -> int:
    return struct.unpack_from("<I", data, off)[0]


def u64(data: bytes, off: int) -> int:
    return struct.unpack_from("<Q", data, off)[0]


def cstr(data: bytes, off: int) -> str:
    if off < 0 or off >= len(data):
        return "<invalid>"
    end = data.find(b"\0", off)
    if end < 0:
        end = len(data)
    return data[off:end].decode("utf-8", "replace")


class PeInfo:
    def __init__(self, path: Path):
        self.path = path
        self.error: str | None = None
        self.machine = 0
        self.subsystem = 0
        self.pe32_plus = False
        self.managed = False
        self.imports: list[tuple[str, str | None, int | None]] = []
        try:
            self._parse(path.read_bytes())
        except Exception as exc:  # malformed/unreadable input is reported honestly
            self.error = str(exc)

    def _rva_to_offset(self, rva: int, sections: list[tuple[int, int, int, int]]) -> int:
        for va, virtual_size, raw_size, raw_ptr in sections:
            span = max(virtual_size, raw_size)
            if va <= rva < va + span:
                delta = rva - va
                if delta < raw_size:
                    return raw_ptr + delta
        raise ValueError(f"RVA {rva:#x} is not backed by a section")

    def _parse(self, data: bytes) -> None:
        if len(data) < 64 or data[:2] != b"MZ":
            raise ValueError("not a DOS/PE image")
        pe = u32(data, 0x3C)
        if data[pe : pe + 4] != b"PE\0\0":
            raise ValueError("bad PE signature")
        coff = pe + 4
        self.machine = u16(data, coff)
        sections_count = u16(data, coff + 2)
        optional_size = u16(data, coff + 16)
        opt = coff + 20
        magic = u16(data, opt)
        self.pe32_plus = magic == 0x20B
        if magic not in (0x10B, 0x20B):
            raise ValueError(f"unsupported optional header magic {magic:#x}")
        self.subsystem = u16(data, opt + 68)
        dirs = opt + (112 if self.pe32_plus else 96)
        dir_count = u32(data, dirs - 4)
        def directory(index: int) -> tuple[int, int]:
            if index >= dir_count or dirs + (index + 1) * 8 > opt + optional_size:
                return (0, 0)
            off = dirs + index * 8
            return (u32(data, off), u32(data, off + 4))
        self.managed = directory(14)[1] != 0

        sections: list[tuple[int, int, int, int]] = []
        table = opt + optional_size
        for index in range(sections_count):
            off = table + index * 40
            sections.append(
                (
                    u32(data, off + 12),
                    u32(data, off + 8),
                    u32(data, off + 16),
                    u32(data, off + 20),
                )
            )

        import_rva, import_size = directory(1)
        if import_rva == 0 or import_size == 0:
            return
        desc_off = self._rva_to_offset(import_rva, sections)
        max_desc = max(1, min(import_size // 20 + 1, 4096))
        for index in range(max_desc):
            off = desc_off + index * 20
            if off + 20 > len(data):
                break
            raw = data[off : off + 20]
            if raw == b"\0" * 20:
                break
            ilt = u32(data, off)
            name_rva = u32(data, off + 12)
            iat = u32(data, off + 16)
            if name_rva == 0:
                continue
            dll = cstr(data, self._rva_to_offset(name_rva, sections)).lower()
            thunk_rva = ilt if ilt != 0 else iat
            if thunk_rva == 0:
                continue
            thunk_off = self._rva_to_offset(thunk_rva, sections)
            stride = 8 if self.pe32_plus else 4
            for slot in range(65536):
                pos = thunk_off + slot * stride
                if pos + stride > len(data):
                    break
                value = u64(data, pos) if self.pe32_plus else u32(data, pos)
                if value == 0:
                    break
                ordinal_bit = (1 << 63) if self.pe32_plus else (1 << 31)
                if value & ordinal_bit:
                    self.imports.append((dll, None, value & 0xFFFF))
                else:
                    hint_name_rva = value & 0x7FFFFFFF
                    hint_off = self._rva_to_offset(hint_name_rva, sections) + 2
                    self.imports.append((dll, cstr(data, hint_off), None))


def load_catalog(root: Path) -> tuple[dict[str, set[str]], set[str]]:
    catalog_src = (root / "win-runtime/src/catalog.rs").read_text(encoding="utf-8")
    table_match = re.search(
        r"pub static API_SPECS:.*?=\s*&\[(.*?)\n\];", catalog_src, re.S
    )
    if not table_match:
        raise SystemExit("cannot locate API_SPECS in win-runtime/src/catalog.rs")
    consts = {
        "KERNEL32": ["kernel32.dll", "kernelbase.dll"],
        "UCRT": ["ucrtbase.dll", "msvcrt.dll"],
        "USER32": ["user32.dll"],
        "GDI32": ["gdi32.dll"],
    }
    implemented: dict[str, set[str]] = {}
    spec_re = re.compile(
        r"spec!\(\s*([A-Za-z0-9_]+)\s*,\s*([A-Za-z0-9_]+)\s*,\s*\[([^\]]*)\]\s*\)",
        re.S,
    )
    for match in spec_re.finditer(table_match.group(1)):
        _, dll_group, names_group = match.groups()
        names = re.findall(r'"([^"]+)"', names_group)
        for dll in consts.get(dll_group, []):
            implemented.setdefault(dll, set()).update(names)

    thunks_src = (root / "pe-kernel/src/thunks.rs").read_text(encoding="utf-8")
    legacy = re.findall(r'b"([^"]+)"\s*=>\s*Some\(Thunk::', thunks_src)
    for dll in ("kernel32.dll", "kernelbase.dll"):
        implemented.setdefault(dll, set()).update(legacy)

    known_dlls = set(implemented)
    known_dlls.update({"api-ms-win-crt-*", "msvcrt.dll"})
    return implemented, known_dlls


def classify_import(
    implemented: dict[str, set[str]],
    dll: str,
    name: str | None,
    ordinal: int | None,
) -> str | None:
    if name is None:
        return f"ordinal:{dll}#{ordinal} (unsupported ordinal import)"
    dll = dll.lower()
    effective = "ucrtbase.dll" if dll.startswith("api-ms-win-crt-") else dll
    if effective in implemented:
        if name in implemented[effective]:
            return None
        return f"{dll}!{name} (unsupported function)"
    return f"{dll}!{name} (unsupported DLL)"


def scan_pe(
    path: Path,
    implemented: dict[str, set[str]],
) -> dict:
    info = PeInfo(path)
    missing: list[str] = []
    if info.error is None:
        for dll, name, ordinal in info.imports:
            issue = classify_import(implemented, dll, name, ordinal)
            if issue:
                missing.append(issue)
    return {
        "path": path,
        "info": info,
        "total": len(info.imports),
        "missing": missing,
    }


def subsystem_name(value: int) -> str:
    return {2: "Windows GUI", 3: "Windows CUI"}.get(value, f"subsystem {value}")


def machine_name(value: int) -> str:
    return {0x8664: "x86-64", 0x14C: "i386", 0xAA64: "arm64"}.get(
        value, f"{value:#06x}"
    )


def first_missing(result: dict) -> str:
    info: PeInfo = result["info"]
    if info.error:
        return f"parse error: {info.error}"
    return result["missing"][0] if result["missing"] else "-"


def repo_fixture_paths(root: Path) -> list[Path]:
    paths: list[Path] = []
    paths.extend(sorted((root / "fixtures").rglob("*.exe")))
    paths.extend(sorted((root / "win-runtime/fixtures").glob("*.exe")))
    seen = set()
    unique = []
    for path in paths:
        resolved = path.resolve()
        if resolved not in seen:
            seen.add(resolved)
            unique.append(path)
    return unique


def render_markdown(
    root: Path,
    implemented: dict[str, set[str]],
    repo_results: list[dict],
    wine_results: list[dict],
    wine_dir: Path | None,
    show_all_wine: bool,
) -> str:
    lines: list[str] = []
    lines.append("# Win32 application/import matrix")
    lines.append("")
    lines.append(
        "Generated by `python3 win-runtime/tools/import_matrix.py`. "
        "Import data is read from the PE import tables; no listed host executable is run."
    )
    lines.append("")
    lines.append("## Source-derived catalog")
    lines.append("")
    lines.append("| Runtime DLL | Implemented named exports |")
    lines.append("| --- | ---: |")
    for dll in ["kernel32.dll", "kernelbase.dll", "ucrtbase.dll", "msvcrt.dll", "user32.dll", "gdi32.dll"]:
        lines.append(f"| `{dll}` | {len(implemented.get(dll, set()))} |")
    lines.append("")
    lines.append("`kernel32.dll` includes the 13 hand-written legacy thunks; "
                 "`ucrtbase.dll`/`msvcrt.dll` cover the catalog plus `api-ms-win-crt-*` aliases.")
    lines.append("")
    lines.append("## Repository PE fixtures")
    lines.append("")
    lines.append("| Fixture | Subsystem | Machine | Imports | Missing | First missing | Evidence |")
    lines.append("| --- | --- | --- | ---: | ---: | --- | --- |")
    for result in repo_results:
        path: Path = result["path"]
        rel = path.relative_to(root)
        info: PeInfo = result["info"]
        if path.name in EXPECTED_NEGATIVE:
            status = "expected negative; loader rejects before ring 3"
        elif result["missing"]:
            status = "catalog gap"
        elif path.name in UEFI_SELFTEST_PASS:
            status = "UEFI selftest PASS"
        else:
            status = "catalog complete; not in win-api selftest"
        lines.append(
            f"| `{rel}` | {subsystem_name(info.subsystem)} | {machine_name(info.machine)} | "
            f"{result['total']} | {len(result['missing'])} | {first_missing(result)} | {status} |"
        )
    lines.append("")
    if wine_results:
        fully_covered = sum(1 for result in wine_results if not result["missing"])
        lines.append("## Host-installed Windows programs (static audit)")
        lines.append("")
        lines.append(
            f"Directory: `{wine_dir}`. Scanned **{len(wine_results)}** PE files: "
            f"**{fully_covered}** fully covered by the catalog, "
            f"**{len(wine_results) - fully_covered}** with at least one missing import. "
            "These executables were only inspected statically and were not executed in RustOS."
        )
        lines.append("")
        selected = [
            result
            for result in wine_results
            if result["path"].name in REPRESENTATIVE_WINE_APPS
        ]
        if show_all_wine:
            selected = wine_results
        lines.append("| Application | Subsystem | Imports | Missing | First missing | Status |")
        lines.append("| --- | --- | ---: | ---: | --- | --- |")
        for result in selected:
            info: PeInfo = result["info"]
            status = "static catalog complete" if not result["missing"] else "blocked by missing imports"
            lines.append(
                f"| `{result['path'].name}` | {subsystem_name(info.subsystem)} | "
                f"{result['total']} | {len(result['missing'])} | {first_missing(result)} | {status} |"
            )
        lines.append("")
        first_counter: collections.Counter[str] = collections.Counter()
        all_counter: collections.Counter[str] = collections.Counter()
        for result in wine_results:
            if result["missing"]:
                first_counter[result["missing"][0]] += 1
                for issue in result["missing"]:
                    all_counter[issue] += 1
        lines.append("### Top first missing imports across the scan")
        lines.append("")
        lines.append("| Count | Import |")
        lines.append("| ---: | --- |")
        for issue, count in first_counter.most_common(15):
            lines.append(f"| {count} | `{issue}` |")
        lines.append("")
        lines.append("### Top missing imports overall")
        lines.append("")
        lines.append("| Count | Import |")
        lines.append("| ---: | --- |")
        for issue, count in all_counter.most_common(20):
            lines.append(f"| {count} | `{issue}` |")
        lines.append("")
        managed = sum(1 for result in wine_results if result["info"].managed)
        non_x64 = sum(1 for result in wine_results if result["info"].machine != 0x8664)
        pe32 = sum(1 for result in wine_results if not result["info"].pe32_plus)
        lines.append(
            f"Format breakdown in this directory: managed/CLR={managed}, non-x86-64={non_x64}, PE32={pe32}. "
            "RustOS `pe_map::validate` accepts only PE32+ x86-64 and rejects CLI/TLS/delay-import directories and ordinal imports."
        )
        lines.append("")
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--wine-dir", type=Path, default=None)
    parser.add_argument("--all-wine", action="store_true")
    parser.add_argument("--check-repo", action="store_true")
    args = parser.parse_args()

    root = args.root.resolve()
    implemented, _ = load_catalog(root)
    repo_results = [scan_pe(path, implemented) for path in repo_fixture_paths(root)]

    wine_dir = args.wine_dir
    if wine_dir is None:
        candidate = Path("/usr/lib/x86_64-linux-gnu/wine/x86_64-windows")
        if candidate.is_dir():
            wine_dir = candidate
    wine_results: list[dict] = []
    if wine_dir is not None and wine_dir.is_dir():
        wine_results = [
            scan_pe(path, implemented) for path in sorted(wine_dir.glob("*.exe"))
        ]

    print(
        render_markdown(
            root,
            implemented,
            repo_results,
            wine_results,
            wine_dir,
            args.all_wine,
        ),
        end="",
    )

    if args.check_repo:
        failed = False
        for result in repo_results:
            name = result["path"].name
            if name in EXPECTED_NEGATIVE:
                if not result["missing"]:
                    print(f"CHECK FAILED: negative fixture {name} has no missing imports")
                    failed = True
                continue
            if result["missing"]:
                print(f"CHECK FAILED: {result['path']}: {result['missing']}")
                failed = True
        if failed:
            return 1
        print("REPO FIXTURE IMPORT CHECK OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
