#!/usr/bin/env python3
"""Host-side CPU/RSS/I/O sampler for one RustOS QEMU process."""

from __future__ import annotations

import argparse
import os
import time
from pathlib import Path


def read_ticks(pid: int) -> tuple[int, dict[int, int], str]:
    tasks: dict[int, int] = {}
    names: dict[int, str] = {}
    try:
        for tid in os.listdir(f"/proc/{pid}/task"):
            if not tid.isdigit():
                continue
            try:
                raw = Path(f"/proc/{pid}/task/{tid}/stat").read_text()
                rest = raw[raw.rfind(")") + 2 :].split()
                tasks[int(tid)] = int(rest[11]) + int(rest[12])
                names[int(tid)] = Path(f"/proc/{pid}/task/{tid}/comm").read_text().strip()
            except (OSError, ValueError, IndexError):
                pass
    except OSError:
        pass
    status = ""
    try:
        status = Path(f"/proc/{pid}/status").read_text()
    except OSError:
        pass
    return sum(tasks.values()), tasks, status


def field(status: str, key: str) -> str:
    prefix = key + ":"
    for line in status.splitlines():
        if line.startswith(prefix):
            return line[len(prefix) :].strip()
    return ""


def io_bytes(pid: int) -> tuple[int, int]:
    try:
        values = {}
        for line in Path(f"/proc/{pid}/io").read_text().splitlines():
            key, value = line.split(":", 1)
            values[key] = int(value.strip())
        return values.get("rchar", 0), values.get("wchar", 0)
    except (OSError, ValueError):
        return 0, 0


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--pid", type=int, required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--interval", type=float, default=0.5)
    parser.add_argument("--serial")
    args = parser.parse_args()
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    start = time.monotonic()
    prev_total, prev_tasks, _ = read_ticks(args.pid)
    prev_read, prev_write = io_bytes(args.pid)
    prev_serial = Path(args.serial).stat().st_size if args.serial and Path(args.serial).exists() else 0
    with output.open("w", encoding="utf-8", buffering=1) as stream:
        stream.write("# rustos-host-perf-v1 pid=%d interval=%.3f\n" % (args.pid, args.interval))
        stream.write("elapsed_s,total_cpu_pct,top_threads,cpu_ticks_delta,rss_kib,threads,rchar_delta,wchar_delta,serial_size\n")
        while True:
            time.sleep(args.interval)
            total, tasks, status = read_ticks(args.pid)
            if not tasks:
                stream.write(f"{time.monotonic()-start:.3f},EXITED\n")
                break
            current_read, current_write = io_bytes(args.pid)
            serial_size = Path(args.serial).stat().st_size if args.serial and Path(args.serial).exists() else 0
            cpu_delta = total - prev_total
            ticks_per_second = os.sysconf(os.sysconf_names["SC_CLK_TCK"])
            cpu_pct = 100.0 * cpu_delta / (ticks_per_second * args.interval)
            deltas = sorted(
                ((tid, value - prev_tasks.get(tid, value)) for tid, value in tasks.items()),
                key=lambda item: item[1],
                reverse=True,
            )
            top = ";".join(f"{tid}:{delta}" for tid, delta in deltas[:4] if delta)
            stream.write(
                "%.3f,%.1f,%s,%d,%s,%s,%d,%d,%d\n"
                % (
                    time.monotonic() - start,
                    cpu_pct,
                    top,
                    cpu_delta,
                    field(status, "VmRSS").split(" ")[0] if field(status, "VmRSS") else "0",
                    field(status, "Threads") or "0",
                    current_read - prev_read,
                    current_write - prev_write,
                    serial_size,
                )
            )
            prev_total, prev_tasks = total, tasks
            prev_read, prev_write = current_read, current_write
            prev_serial = serial_size


if __name__ == "__main__":
    main()
