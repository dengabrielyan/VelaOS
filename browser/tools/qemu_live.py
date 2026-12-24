#!/usr/bin/env python3
"""Isolated QEMU/OVMF browser live smoke test for RustOS.

This harness owns its temporary directory, boot image, exchange image, HTTP
server, QMP socket, serial log and screenshots.  It never starts the shared
VM scripts and never touches physical disks or the host network configuration.
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
import re
import select
import socket
import struct
import subprocess
import threading
import time
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OVMF = Path("/usr/share/ovmf/OVMF.fd")
PAYLOAD_LEN = 131072 + 37  # >48 KiB, exercises R06
PAYLOAD = bytes(
    ((i * 37 + (i >> 8) * 11 + 0x5a) & 0xff) if i % 17 else b"RUSTOS-LIVE!"[i % 12]
    for i in range(PAYLOAD_LEN)
)


def make_page(title: str, body: str) -> bytes:
    return (
        "<!doctype html><html><head><meta charset=\"utf-8\">"
        f"<title>{title}</title></head><body><h1>{title}</h1>{body}</body></html>"
    ).encode("utf-8")


PAGE_ONE = make_page(
    "RustOS Live Browser",
    "<p>Привет, мир! Это локальная настоящая HTTP-страница.</p>"
    "<p><a href=\"/file.bin\" download>download file</a> and "
    "<a href=\"/page2.html\">next page</a>.</p>",
)
PAGE_TWO = make_page(
    "Second Live Page",
    "<p>Second local HTTP page for Back/Forward/Reload.</p>"
    "<p><a href=\"/page.html\">home</a></p>",
)


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, _fmt, *_args):
        return

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/page.html":
            status, ctype, body, extra = 200, "text/html; charset=utf-8", PAGE_ONE, ""
        elif path == "/page2.html":
            status, ctype, body, extra = 200, "text/html; charset=utf-8", PAGE_TWO, ""
        elif path == "/file.bin":
            status, ctype, body, extra = 200, "application/octet-stream", PAYLOAD, ""
        elif path == "/missing":
            status, ctype, body, extra = 404, "text/plain", b"missing\n", ""
        elif path == "/redirect":
            status, ctype, body, extra = 302, "text/plain", b"", "Location: /page.html\r\n"
        elif path == "/slow.bin":
            body = PAYLOAD[: 65536]
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.end_headers()
            for start in range(0, len(body), 4096):
                try:
                    self.wfile.write(body[start : start + 4096])
                    self.wfile.flush()
                except BrokenPipeError:
                    return
                time.sleep(0.12)
            return
        else:
            status, ctype, body, extra = 404, "text/plain", b"not found\n", ""
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        if extra:
            self.send_header(extra.split(":", 1)[0], extra.split(":", 1)[1].strip())
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.wfile.flush()


class LocalHttp:
    def __init__(self):
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_args):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)


class QMP:
    def __init__(self, path: Path, timeout: float = 10.0):
        self.path = path
        self.timeout = timeout
        deadline = time.monotonic() + timeout
        while True:
            try:
                self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                self.sock.connect(str(path))
                break
            except OSError:
                self.sock.close()
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)
        self.sock.setblocking(False)
        self.buf = bytearray()
        self.next_id = 1
        self._readline()
        self.cmd("qmp_capabilities")

    def _readline(self):
        deadline = time.monotonic() + self.timeout
        while True:
            pos = self.buf.find(b"\n")
            if pos >= 0:
                line = bytes(self.buf[: pos + 1])
                del self.buf[: pos + 1]
                return line.decode("utf-8", "replace")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("QMP response timeout")
            ready, _, _ = select.select([self.sock], [], [], remaining)
            if not ready:
                raise TimeoutError("QMP response timeout")
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("QMP closed")
            self.buf.extend(chunk)

    def cmd(self, name, args=None):
        request_id = str(self.next_id)
        self.next_id += 1
        request = {"execute": name, "id": request_id}
        if args is not None:
            request["arguments"] = args
        self.sock.sendall((json.dumps(request, separators=(",", ":")) + "\n").encode())
        deadline = time.monotonic() + self.timeout
        while True:
            response = json.loads(self._readline())
            if "event" in response or response.get("id") != request_id:
                continue
            if "error" in response:
                raise RuntimeError(f"QMP {name}: {response['error']}")
            return response.get("return")

    # The browser repaints its whole client on each address-bar edit.  Keep
    # QMP keystrokes slower than that software repaint so the 16-byte PS/2
    # buffer cannot drop a burst under TCG (the first live attempt lost the
    # middle of the URL when keys were 73 ms apart; 250 ms gives a full
    # repaint plenty of headroom and is still fine for a smoke test).
    def key(self, codes, hold_ms=30, post_ms=220):
        keys = [{"type": "qcode", "data": code} for code in codes]
        self.cmd("send-key", {"keys": keys, "hold-time": hold_ms})
        time.sleep((hold_ms + post_ms) / 1000.0)

    def type_ascii(self, text):
        shifted = {
            "!": "1", '"': "apostrophe", "#": "3", "$": "4", "%": "5",
            "&": "7", "'": "apostrophe", "(": "9", ")": "0", "*": "8",
            "+": "equal", ",": "comma", "-": "minus", ".": "dot", "/": "slash",
            ":": "semicolon", ";": "semicolon", "<": "comma", "=": "equal",
            ">": "dot", "?": "slash", "@": "2", "[": "bracket_left",
            "\\": "backslash", "]": "bracket_right", "_": "minus", "`": "grave_accent",
            "{": "bracket_left", "|": "backslash", "}": "bracket_right", "~": "grave_accent",
        }
        unshifted = {" ": "spc", ".": "dot", "/": "slash", "-": "minus", "=": "equal", ";": "semicolon", ",": "comma"}
        for ch in text:
            if ch.isalpha():
                if ch.isupper():
                    self.key(["shift", ch.lower()])
                else:
                    self.key([ch])
            elif ch.isdigit():
                self.key([ch])
            elif ch in unshifted:
                self.key([unshifted[ch]])
            elif ch in shifted:
                self.key(["shift", shifted[ch]])
            else:
                raise ValueError(f"unsupported QMP key {ch!r}")

    def mouse_rel(self, dx, dy):
        while dx or dy:
            sx = max(-80, min(80, dx))
            sy = max(-80, min(80, dy))
            events = []
            if sx:
                events.append({"type": "rel", "data": {"axis": "x", "value": sx}})
            if sy:
                events.append({"type": "rel", "data": {"axis": "y", "value": sy}})
            self.cmd("input-send-event", {"events": events})
            dx -= sx
            dy -= sy
            if dx or dy:
                time.sleep(0.01)

    def click_left(self):
        self.cmd("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": True}}]})
        time.sleep(0.06)
        self.cmd("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": False}}]})
        time.sleep(0.12)

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


def read_log(path: Path) -> str:
    return path.read_text("utf-8", "replace") if path.exists() else ""


def wait_marker(path: Path, proc, patterns, timeout=20.0, start=0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        text = read_log(path)
        window = text[start:]
        for pattern in patterns:
            if re.search(pattern, window):
                return text
        if proc.poll() is not None:
            raise RuntimeError(f"QEMU exited {proc.returncode} while waiting for {patterns}:\n{text[-4000:]}")
        time.sleep(0.1)
    raise TimeoutError(f"timeout waiting for {patterns}; tail:\n{read_log(path)[-4000:]}")


def parse_gop(serial: str):
    match = re.search(r"\[gop\]\s+(\d+)x(\d+)", serial)
    if not match:
        match = re.search(r"\[gui\].*?:\s*(\d+)x(\d+)", serial)
    if not match:
        raise RuntimeError("could not find GOP resolution in serial")
    return int(match.group(1)), int(match.group(2))


def browser_geometry(width, height):
    """Mirror gui::layout::default_window_rect and browser geometry."""
    def clamp(v, lo, hi):
        return max(lo, min(hi, v))
    work_h = max(0, height - 48)
    w = clamp(width * 62 // 100, 480, 980)
    h = clamp(work_h * 68 // 100, 380, 660)
    wx = (width - w) // 2
    wy = (work_h - h) // 2
    # Window client rect: border 1, title 34; viewer_bounds subtracts radius 10.
    cx, cy = wx + 1, wy + 1 + 34
    cw, ch = w - 2, h - 2 - 34
    bw, bh = cw, max(0, ch - 10)
    toolbar_h = min(44, bh)
    remaining = max(0, bh - toolbar_h)
    footer_h = 22 if remaining >= 44 else 0
    content_h = max(0, remaining - footer_h)
    content = (cx, cy + toolbar_h, cw, content_h)
    list_w = min(38, cw)
    list_btn = (cx + cw - 6 - list_w, cy + toolbar_h // 2 - 14, list_w, 28)
    return {"client": (cx, cy, cw, ch), "bounds": (cx, cy, bw, bh),
            "content": content, "list": list_btn}


def verify_exchange(image: Path, expected_names: list[str]):
    data = image.read_bytes()
    if len(data) < 32 * 1024 * 1024 or data[:8] != b"RUSTXFER":
        raise RuntimeError("exchange image signature/size invalid")

    def crc32(blob):
        return zlib.crc32(blob) & 0xffffffff

    slots = []
    for slot in (512, 576):
        header = data[slot * 512 : (slot + 1) * 512]
        if header[:8] != b"RUSTXFER":
            continue
        version, header_size = struct.unpack_from("<HH", header, 8)
        generation = struct.unpack_from("<I", header, 12)[0]
        if version != 1 or header_size != 64:
            continue
        total_sectors = struct.unpack_from("<I", header, 16)[0]
        if total_sectors != 65536:
            continue
        # Metadata layout: 1 header sector + 63 payload sectors (32 FAT,
        # 28 entry, 3 padding); the next slot starts at LBA 576.
        payload_start = (slot + 1) * 512
        payload = data[payload_start : payload_start + 63 * 512]
        stored_payload_crc = struct.unpack_from("<I", header, 52)[0]
        stored_header_crc = struct.unpack_from("<I", header, 56)[0]
        if crc32(payload) != stored_payload_crc or crc32(header[:56]) != stored_header_crc:
            continue
        slots.append((generation, payload))
    if not slots:
        raise RuntimeError("no valid exchange metadata generation")
    generation, payload = max(slots, key=lambda item: item[0])
    fat = struct.unpack_from("<" + "H" * (12288 + 1), payload, 0)
    entries_offset = 32 * 512
    slots_entries = []
    for i in range(128):
        raw = payload[entries_offset + i * 112 : entries_offset + (i + 1) * 112]
        parent = struct.unpack_from("<H", raw, 0)[0]
        kind = raw[2]
        name_len = raw[3]
        first_cluster = struct.unpack_from("<H", raw, 4)[0]
        size = struct.unpack_from("<I", raw, 8)[0]
        name = raw[16 : 16 + name_len].decode("utf-8", "replace")
        entries = slots_entries
        entries.append({"id": i, "parent": parent, "kind": kind, "first_cluster": first_cluster, "size": size, "name": name})
    files = {}
    for entry in slots_entries:
        if entry["parent"] != 1 or entry["kind"] != 2:
            continue
        remaining = entry["size"]
        cluster = entry["first_cluster"]
        chunks = []
        while remaining:
            if cluster == 0 or cluster > 12288:
                raise RuntimeError(f"bad cluster chain for {entry['name']}")
            lba = 1024 + (cluster - 1) * 8
            take = min(remaining, 4096)
            chunks.append(data[lba * 512 : lba * 512 + take])
            remaining -= take
            nxt = fat[cluster]
            if remaining and (nxt == 0xffff or nxt == 0):
                raise RuntimeError("short cluster chain")
            cluster = nxt
        files[entry["name"]] = b"".join(chunks)
    for name in expected_names:
        if name not in files:
            raise RuntimeError(f"missing Downloads/{name}; have {sorted(files)}")
    if any(name not in files for name in files if name not in expected_names):
        extra = sorted(set(files) - set(expected_names))
        raise RuntimeError(f"unexpected files in Downloads: {extra}; generation={generation}")
    return generation, files


def launch(kernel_efi: Path, work: Path, exchange: Path, port: int, name: str):
    boot = work / f"{name}.boot.img"
    subprocess.run(
        ["python3", str(ROOT / "kernel-v3/tools/mkdisk.py"), "--kernel", str(kernel_efi), "-o", str(boot)],
        check=True,
        stdout=subprocess.DEVNULL,
    )
    serial = work / f"{name}.serial.log"
    qemu_log = work / f"{name}.qemu.log"
    qmp_path = work / f"{name}.qmp.sock"
    serial.unlink(missing_ok=True)
    qmp_path.unlink(missing_ok=True)
    argv = [
        "qemu-system-x86_64", "-machine", "q35", "-m", "512M", "-bios", str(OVMF),
        "-drive", f"file={boot},format=raw,if=ide,index=0,snapshot=on",
        "-drive", f"file={exchange},format=raw,if=none,id=rustexchange,cache=writeback",
        "-device", "virtio-blk-pci,drive=rustexchange,disable-legacy=on",
        "-netdev", "user,id=net0", "-device", "e1000,netdev=net0",
        "-display", "none",
        "-qmp", f"unix:{qmp_path},server=on,wait=off",
        "-serial", f"file:{serial}",
        "-no-reboot",
    ]
    log_file = qemu_log.open("wb")
    proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=log_file, stderr=subprocess.STDOUT)
    return proc, serial, qmp_path, qemu_log, argv


def stop(proc, qmp):
    if qmp is not None:
        try:
            qmp.cmd("quit")
        except Exception:
            pass
        qmp.close()
    try:
        proc.wait(timeout=8)
    except subprocess.TimeoutExpired:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=2)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--workdir", type=Path, required=True)
    parser.add_argument("--exchange", type=Path, default=None)
    args = parser.parse_args()
    work = args.workdir.resolve()
    work.mkdir(parents=True, exist_ok=True)
    exchange = args.exchange.resolve() if args.exchange else work / "exchange.img"
    if not exchange.exists():
        with exchange.open("wb") as f:
            f.write(b"RUSTXFER")
            f.truncate(32 * 1024 * 1024)
    results = []

    with LocalHttp() as http_server:
        port = http_server.port
        base = f"http://10.0.2.2:{port}"
        first_saved_name = None
        for boot_index in (1, 2):
            name = f"boot{boot_index}"
            proc, serial, qmp_path, qemu_log, argv = launch(args.kernel, work, exchange, port, name)
            qmp = None
            try:
                wait_marker(serial, proc, [r"\[gui\] desktop ready"], timeout=45)
                qmp = QMP(qmp_path, timeout=10)
                width, height = parse_gop(read_log(serial))
                geo = browser_geometry(width, height)
                results.append({"boot": boot_index, "size": [width, height], "geometry": geo})

                # Wait for the QEMU user-net DHCP lease before navigating.
                wait_marker(serial, proc, [r"\[net\] dhcp bound"], timeout=20)

                # Open Browser through the real Start menu search.
                mark = len(read_log(serial))
                qmp.key(["f1"])
                qmp.type_ascii("browser")
                qmp.key(["ret"])
                wait_marker(serial, proc, [r"\[browser\] open"], timeout=12, start=mark)
                time.sleep(1.0)

                # Load page, navigate, back/forward and reload through the UI.
                mark = len(read_log(serial))
                qmp.key(["ctrl", "l"])
                time.sleep(0.5)
                qmp.type_ascii(f"{base}/page.html")
                qmp.key(["ret"])
                wait_marker(
                    serial, proc,
                    [r"\[browser\] loaded (?:title=RustOS Live Browser|id=)"],
                    timeout=20, start=mark,
                )
                mark = len(read_log(serial))
                qmp.key(["ctrl", "l"])
                time.sleep(0.5)
                qmp.type_ascii(f"{base}/page2.html")
                qmp.key(["ret"])
                wait_marker(
                    serial, proc,
                    [r"\[browser\] loaded (?:title=Second Live Page|id=)"],
                    timeout=20, start=mark,
                )
                mark = len(read_log(serial))
                qmp.key(["left"])
                wait_marker(
                    serial, proc,
                    [r"\[browser\] loaded (?:title=RustOS Live Browser|id=)"],
                    timeout=20, start=mark,
                )
                mark = len(read_log(serial))
                qmp.key(["right"])
                wait_marker(
                    serial, proc,
                    [r"\[browser\] loaded (?:title=Second Live Page|id=)"],
                    timeout=20, start=mark,
                )
                mark = len(read_log(serial))
                qmp.key(["ctrl", "r"])
                wait_marker(
                    serial, proc,
                    [r"\[browser\] loaded (?:title=Second Live Page|id=)"],
                    timeout=20, start=mark,
                )

                # Real large download via Ctrl+D (Get toolbar hotkey).
                mark = len(read_log(serial))
                qmp.key(["ctrl", "l"])
                time.sleep(0.5)
                qmp.type_ascii(f"{base}/file.bin")
                qmp.key(["ret"])
                wait_marker(serial, proc, [r"\[browser\] loaded id="], timeout=20, start=mark)
                mark = len(read_log(serial))
                qmp.key(["ctrl", "d"])
                wait_marker(serial, proc, [r"\[browser\] download saved id="], timeout=25, start=mark)
                saved_line = re.search(
                    r"\[browser\] download saved id=\d+ path=Downloads/(.+?) bytes=(\d+)",
                    read_log(serial)[mark:],
                )
                if not saved_line:
                    raise RuntimeError("download saved marker lacks path/bytes")
                saved_name = saved_line.group(1)
                saved_bytes = int(saved_line.group(2))
                if saved_bytes != len(PAYLOAD):
                    raise RuntimeError(f"serial saved bytes {saved_bytes} != payload {len(PAYLOAD)}")

                # 404 download must fail without publishing a file.
                mark = len(read_log(serial))
                qmp.key(["ctrl", "l"])
                time.sleep(0.5)
                qmp.type_ascii(f"{base}/missing")
                qmp.key(["ret"])
                wait_marker(
                    serial, proc,
                    [r"\[browser\] (?:headers id=\d+ status=404|error .*HttpStatus\(404\))"],
                    timeout=20, start=mark,
                )
                mark = len(read_log(serial))
                qmp.key(["ctrl", "d"])
                wait_marker(serial, proc, [r"\[browser\] download http_error id=\d+ status=404"], timeout=20, start=mark)

                if boot_index == 1:
                    first_saved_name = saved_name
                    # Programmatic screenshot for pixel checks; no human/IMAGE input.
                    shot = work / "shot1.ppm"
                    qmp.cmd("screendump", {"filename": str(shot)})
                    if not shot.exists():
                        raise RuntimeError("QEMU did not create screendump")
                    shot_bytes = shot.read_bytes()
                    if not shot_bytes.startswith(b"P6"):
                        raise RuntimeError("screendump is not binary PPM")
                    results[-1]["screenshot_bytes"] = len(shot_bytes)
                    shot.unlink()
                elif saved_name == first_saved_name:
                    raise RuntimeError(
                        f"second boot reused download name {saved_name!r}; expected collision-safe suffix"
                    )

                stop(proc, qmp)
                qmp = None
                expected_files = (
                    [saved_name]
                    if boot_index == 1
                    else [first_saved_name, saved_name]
                )
                gen, files = verify_exchange(exchange, expected_files)
                if files[saved_name] != PAYLOAD:
                    raise RuntimeError(f"saved bytes mismatch for {saved_name}")
                results[-1].update({"saved_name": saved_name, "generation": gen, "serial": str(serial), "qemu_log": str(qemu_log), "argv": " ".join(argv)})
                print(json.dumps(results[-1], ensure_ascii=False))
            finally:
                if proc.poll() is None:
                    stop(proc, qmp)
                elif qmp is not None:
                    qmp.close()
    out = work / "result.json"
    out.write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"RESULT {out}")


if __name__ == "__main__":
    main()
