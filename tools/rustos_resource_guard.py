#!/usr/bin/env python3
"""Small local guard against concurrent RustOS build/QEMU storms."""

from __future__ import annotations

import json
import os
import signal
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOG = Path("/tmp/rustos-resource-guard.log")
STATE = Path("/tmp/rustos-resource-guard.json")
PIDFILE = Path("/tmp/rustos-resource-guard.pid")
STOPFILE = Path("/tmp/rustos-resource-guard.stop")
QEMU_LIMIT = 1
MIN_AVAILABLE_KIB = 1_900_000
CRITICAL_AVAILABLE_KIB = 1_100_000


def log(message: str) -> None:
    stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    try:
        with LOG.open("a", encoding="utf-8") as stream:
            stream.write(f"{stamp} {message}\n")
    except OSError:
        pass


def memory_kib() -> tuple[int, int]:
    values: dict[str, int] = {}
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if ":" in line:
                key, value = line.split(":", 1)
                values[key] = int(value.strip().split()[0])
    except (OSError, ValueError, IndexError):
        return 0, 0
    return values.get("MemAvailable", 0), values.get("SwapFree", 0)


def process_info(pid: int) -> tuple[str, str, str] | None:
    base = Path(f"/proc/{pid}")
    try:
        cmd_raw = (base / "cmdline").read_bytes().replace(b"\0", b" ")
        cmd = cmd_raw.decode("utf-8", "replace").strip()
        cwd = os.readlink(base / "cwd")
        comm = (base / "comm").read_text().strip()
        return cmd, cwd, comm
    except OSError:
        return None


def terminate(pid: int, reason: str) -> None:
    log(f"terminate pid={pid} reason={reason}")
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    except OSError as error:
        log(f"terminate failed pid={pid} error={error}")


def scan() -> tuple[list[tuple[int, str, str]], list[tuple[int, str, str]]]:
    qemu: list[tuple[int, str, str]] = []
    heavy: list[tuple[int, str, str]] = []
    me = os.getpid()
    for item in Path("/proc").iterdir():
        if not item.name.isdigit():
            continue
        pid = int(item.name)
        if pid == me:
            continue
        info = process_info(pid)
        if info is None:
            continue
        cmd, cwd, comm = info
        low = cmd.lower()
        rustos_qemu = (
            comm.startswith("qemu-system")
            and ("rustos" in low or "velaos" in low or "/dist/rustos" in low)
        )
        if rustos_qemu:
            qemu.append((pid, cmd, cwd))
            continue
        in_project = cwd == str(ROOT) or cwd.startswith(str(ROOT) + os.sep)
        compiler = comm in {"cargo", "rustc", "rustdoc", "clang", "ld.lld", "lld"}
        if compiler and (in_project or str(ROOT) in cmd or "rustos" in low):
            heavy.append((pid, cmd, cwd))
    return qemu, heavy


def main() -> None:
    PIDFILE.write_text(f"{os.getpid()}\n")
    try:
        STOPFILE.unlink()
    except FileNotFoundError:
        pass
    log(f"started pid={os.getpid()} root={ROOT}")
    while not STOPFILE.exists():
        qemu, heavy = scan()
        available, swap_free = memory_kib()
        actions: list[str] = []
        if len(qemu) > QEMU_LIMIT:
            for pid, _cmd, _cwd in sorted(qemu)[QEMU_LIMIT:]:
                terminate(pid, "more than one RustOS QEMU")
                actions.append(f"extra-qemu:{pid}")
            qemu = qemu[:QEMU_LIMIT]
        if available and available < MIN_AVAILABLE_KIB:
            for pid, _cmd, _cwd in qemu:
                terminate(pid, f"MemAvailable={available}KiB")
                actions.append(f"low-memory-qemu:{pid}")
            qemu = []
        if available and available < CRITICAL_AVAILABLE_KIB:
            for pid, _cmd, _cwd in heavy:
                terminate(pid, f"critical MemAvailable={available}KiB")
                actions.append(f"critical-build:{pid}")
        STATE.write_text(
            json.dumps(
                {
                    "time": int(time.time()),
                    "mem_available_kib": available,
                    "swap_free_kib": swap_free,
                    "qemu_pids": [item[0] for item in qemu],
                    "heavy_pids": [item[0] for item in heavy],
                    "actions": actions,
                },
                ensure_ascii=False,
            )
        )
        time.sleep(2)
    log("stopped")


if __name__ == "__main__":
    main()
