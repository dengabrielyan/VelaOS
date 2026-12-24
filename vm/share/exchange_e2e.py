#!/usr/bin/env python3
"""Isolated QEMU/OVMF acceptance for RustOS host <-> guest exchange.

All files, disks, sockets and logs live in a fresh temporary directory.
The boot disk uses snapshot=on; the test never touches physical disks or
host network configuration. Browser download uses a loopback-only HTTP
server reached through QEMU user network at 10.0.2.2.
"""

import argparse
import hashlib
import http.server
import os
import re
import select
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

EXCHANGE_MAGIC = b"RUSTXFER"
HOME_SIZE = 8 * 1024 * 1024
BROWSER_BYTES = 220_000


def log(message):
    print(message, flush=True)


def fail(message, tail=""):
    print("FAIL: " + message, file=sys.stderr, flush=True)
    if tail:
        print(tail, file=sys.stderr, flush=True)
    raise SystemExit(1)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        while True:
            chunk = handle.read(131072)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def make_pattern(length, seed=0):
    return bytes(((index * 29 + seed * 17 + 11) % 251) for index in range(length))


def make_cyrillic_text(minimum=70_000):
    lines = []
    index = 0
    size = 0
    while size < minimum:
        line = f"Строка {index:04}: кириллица, пробелы и UTF-8 в общем файле RustOS.\n"
        lines.append(line)
        size += len(line.encode("utf-8"))
        index += 1
    return "".join(lines).encode("utf-8")


def make_home(path, corrupt=False):
    with open(path, "wb") as handle:
        handle.write(b"RUSTHOME")
        if corrupt:
            handle.seek(512)
            handle.write(b"BROKEN-HOME-METADATA" * 4)
            handle.seek(512 + 129 * 512)
            handle.write(b"BROKEN-SECOND-SLOT" * 4)
        else:
            handle.seek(1024)
            handle.write(b"LEGACY-HOME-SENTINEL" * 16)
        handle.truncate(HOME_SIZE)


class Serial:
    def __init__(self, path):
        self.sock = None
        deadline = time.time() + 10
        while time.time() < deadline:
            try:
                sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                sock.connect(path)
                sock.setblocking(False)
                self.sock = sock
                break
            except OSError:
                try:
                    sock.close()
                except Exception:
                    pass
                time.sleep(0.05)
        if self.sock is None:
            raise RuntimeError("serial socket did not appear")
        self.data = bytearray()

    def pump(self):
        while True:
            ready, _, _ = select.select([self.sock], [], [], 0)
            if not ready:
                return
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                return
            if not chunk:
                return
            self.data.extend(chunk)

    def text(self):
        self.pump()
        return bytes(self.data).decode("utf-8", "replace")

    def mark(self):
        self.pump()
        return len(self.data)

    def wait(self, pattern, timeout=30, start=0, proc=None):
        regex = re.compile(pattern) if isinstance(pattern, str) else pattern
        end = time.time() + timeout
        while time.time() < end:
            self.pump()
            text = bytes(self.data[start:]).decode("utf-8", "replace")
            match = regex.search(text)
            if match:
                return match
            if proc is not None and proc.poll() is not None:
                break
            time.sleep(0.03)
        tail = bytes(self.data[-3000:]).decode("utf-8", "replace")
        raise RuntimeError(f"timeout waiting for {regex.pattern!r}; tail:\n{tail}")


class Monitor:
    def __init__(self, path):
        self.sock = None
        deadline = time.time() + 10
        while time.time() < deadline:
            try:
                sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                sock.connect(path)
                sock.setblocking(False)
                self.sock = sock
                break
            except OSError:
                try:
                    sock.close()
                except Exception:
                    pass
                time.sleep(0.05)
        if self.sock is None:
            raise RuntimeError("monitor socket did not appear")
        time.sleep(0.15)
        self.drain()

    def drain(self):
        while True:
            ready, _, _ = select.select([self.sock], [], [], 0)
            if not ready:
                return
            try:
                if not self.sock.recv(65536):
                    return
            except BlockingIOError:
                return

    def command(self, text, delay=0.08):
        self.drain()
        self.sock.sendall((text + "\n").encode())
        time.sleep(delay)
        self.drain()

    def key(self, name, delay=0.07):
        self.command("sendkey " + name, delay)

    def type_text(self, text, delay=0.025):
        names = {
            " ": "spc",
            ".": "dot",
            "/": "slash",
            ":": "shift-semicolon",
            "-": "minus",
            "_": "shift-minus",
        }
        for ch in text:
            if ch.isupper():
                name = "shift-" + ch.lower()
            else:
                name = names.get(ch, ch)
            self.key(name, delay)

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass


class Session:
    def __init__(self, qdir, name, efi_disk, home_disk, share_args, network, home_readonly=False):
        serial_sock = os.path.join(qdir, f"{name}-serial.sock")
        monitor_sock = os.path.join(qdir, f"{name}-monitor.sock")
        self.log_path = os.path.join(qdir, f"{name}-serial.log")
        for path in (serial_sock, monitor_sock, self.log_path):
            try:
                os.unlink(path)
            except FileNotFoundError:
                pass
        command = [
            "qemu-system-x86_64",
            "-machine", "q35,accel=tcg",
            "-m", "512M",
            "-bios", "/usr/share/ovmf/OVMF.fd",
            "-drive", f"file={efi_disk},format=raw,if=ide,index=0,snapshot=on",
            "-drive", f"file={home_disk},format=raw,if=none,id=rusthome" + (",readonly=on" if home_readonly else ""),
            "-device", "virtio-blk-pci,drive=rusthome,disable-legacy=on",
            *share_args,
        ]
        if network:
            command += ["-netdev", "user,id=net0", "-device", "e1000,netdev=net0"]
        else:
            command += ["-net", "none"]
        command += [
            "-display", "none",
            "-serial", f"unix:{serial_sock},server=on,wait=off",
            "-monitor", f"unix:{monitor_sock},server=on,wait=off",
            "-no-reboot",
        ]
        self.command = command
        self.proc = subprocess.Popen(
            command,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.serial = Serial(serial_sock)
        self.monitor = Monitor(monitor_sock)

    def finish(self, ctrl_q=True):
        if ctrl_q:
            self.monitor.key("ctrl-q", delay=0.2)
        try:
            code = self.proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            self.proc.terminate()
            try:
                code = self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                code = self.proc.wait(timeout=5)
        self.serial.pump()
        self.monitor.close()
        with open(self.log_path, "wb") as handle:
            handle.write(self.serial.data)
        try:
            self.serial.sock.close()
        except Exception:
            pass
        return code

    def open_window_by_search(self, query, marker):
        self.monitor.key("f1", delay=0.15)
        self.serial.wait(r"\[menu\] open", 10)
        self.monitor.type_text(query)
        time.sleep(0.2)
        self.monitor.key("ret", delay=0.15)
        self.serial.wait(marker, 15)

    def shutdown(self, ctrl_q=True):
        code = self.finish(ctrl_q=ctrl_q)
        if code != 0:
            tail = bytes(self.serial.data[-2500:]).decode("utf-8", "replace")
            fail(f"QEMU exited with {code} (expected ACPI clean shutdown 0)", tail)


def run_checked(cmd, env=None):
    result = subprocess.run(cmd, env=env, text=True, capture_output=True)
    if result.returncode != 0:
        fail(f"command failed ({result.returncode}): {' '.join(cmd)}\n{result.stderr}")
    return result.stdout.strip()


def exchange_inspect(exchange_dir, image, *args):
    cmd = [
        "cargo", "run", "--quiet",
        "--manifest-path", os.path.join(exchange_dir, "Cargo.toml"),
        "--example", "exchange_inspect",
        "--", image, *args,
    ]
    return run_checked(cmd)


def assert_hash(exchange_dir, image, path, expected, extracted=None):
    if extracted:
        output = exchange_inspect(exchange_dir, image, "extract", path, extracted)
        got_file = sha256_file(extracted)
        if got_file != expected:
            fail(f"extracted hash mismatch {path}: {got_file} != {expected}")
        log(f"PASS hash {path} {output.split()[0]} bytes={output.split()[1]}")
        return
    output = exchange_inspect(exchange_dir, image, "sha256", path)
    got = output.split()[0]
    if got != expected:
        fail(f"hash mismatch {path}: {got} != {expected}")
    log(f"PASS hash {path} {output}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--efi", required=True, help="built kernel-v3 GUI EFI")
    parser.add_argument("--ovmf", default="/usr/share/ovmf/OVMF.fd")
    parser.add_argument("--large-exe", default="pe-loader/tests/fixtures/large.exe")
    parser.add_argument("--native-exe", default="fixtures/win64/native.exe")
    parser.add_argument("--root", default=os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
    args = parser.parse_args(argv)

    root = os.path.abspath(args.root)
    if not os.path.isfile(args.efi):
        fail(f"EFI not found: {args.efi}")
    if not os.path.isfile(args.ovmf):
        fail(f"OVMF not found: {args.ovmf}")
    large_exe = os.path.join(root, args.large_exe)
    native_exe = os.path.join(root, args.native_exe)
    for path in (large_exe, native_exe):
        if not os.path.isfile(path):
            fail(f"fixture not found: {path}")
    if shutil.which("qemu-system-x86_64") is None:
        fail("qemu-system-x86_64 not found")

    base = "/var/tmp" if os.access("/var/tmp", os.W_OK) else None
    qdir = tempfile.mkdtemp(prefix="rustos-exchange-e2e-", dir=base)
    log(f"workdir: {qdir}")
    inbox = os.path.join(qdir, "inbox")
    docs = os.path.join(inbox, "Документы")
    os.makedirs(docs)
    os.makedirs(os.path.join(qdir, "state"))

    known = {}
    small_txt = "Привет из host inbox.\nКириллица, пробелы и UTF-8.\n".encode()
    large_txt = make_cyrillic_text(70_000)
    image_bin = make_pattern(180_000, 1)
    browser_payload = make_pattern(BROWSER_BYTES, 7)
    files = {
        "Документы/план на год.txt": small_txt,
        "Документы/большой текст с пробелами.txt": large_txt,
        "image.bin": image_bin,
        "Текст.txt": "Верхний регистр\n".encode(),
        "текст.txt": "нижний регистр\n".encode(),
    }
    for rel, data in files.items():
        target = os.path.join(inbox, rel)
        with open(target, "wb") as handle:
            handle.write(data)
        known[rel] = hashlib.sha256(data).hexdigest()
    shutil.copyfile(large_exe, os.path.join(inbox, "large.exe"))
    shutil.copyfile(native_exe, os.path.join(inbox, "native.exe"))
    known["large.exe"] = sha256_file(large_exe)
    known["native.exe"] = sha256_file(native_exe)

    efi_disk = os.path.join(qdir, "boot.img")
    mkdisk = os.path.join(root, "kernel-v3", "tools", "mkdisk.py")
    # The isolated tree used to build the EFI needs boot-next/mkdisk_next.py
    # beside kernel-v3; fall back to the repository copy by running from root.
    run_checked([sys.executable, mkdisk, "--kernel", os.path.abspath(args.efi), "-o", efi_disk])

    home_img = os.path.join(qdir, "home.img")
    make_home(home_img)
    home_before = sha256_file(home_img)

    env = os.environ.copy()
    env.update(
        XDG_DATA_HOME=os.path.join(qdir, "state"),
        RUSTOS_SHARE_DIR=inbox,
        RUSTOS_SHARE_IMAGE=os.path.join(qdir, "inbox.img"),
        RUSTOS_EXCHANGE_IMAGE=os.path.join(qdir, "exchange.img"),
    )
    exchange_script = os.path.join(root, "vm", "exchange.sh")
    arg_output = subprocess.check_output(
        ["bash", "-c", f"source '{exchange_script}'; printf '%s\\0' \"${{RUSTOS_SHARE_ARGS[@]}}\""],
        env=env,
    )
    share_args = [part.decode() for part in arg_output.split(b"\0") if part]
    if len(share_args) != 8:
        fail(f"RUSTOS_SHARE_ARGS expected 8 elements, got {share_args}")
    exchange_img = env["RUSTOS_EXCHANGE_IMAGE"]
    share_img = env["RUSTOS_SHARE_IMAGE"]
    if open(exchange_img, "rb").read(8) != EXCHANGE_MAGIC:
        fail("exchange.img magic mismatch")
    share_hash_before = sha256_file(share_img)

    # ---- Boot 1: host -> guest import and clean persistence ----------------
    session = Session(qdir, "boot1", efi_disk, home_img, share_args, network=False)
    try:
        session.serial.wait(r"\[exchange\] ready persistent=true share=true", 60, proc=session.proc)
        session.serial.wait(r"\[gui\] desktop ready", 60, proc=session.proc)
        log("PASS boot1 exchange ready + desktop ready")
        match = session.serial.wait(
            r"\[exchange\] import imported_files=(\d+) imported_dirs=(\d+) skipped_files=0 imported_bytes=(\d+)",
            10,
        )
        if int(match.group(1)) != 7 or int(match.group(2)) != 1:
            fail(f"unexpected import report: {match.group(0)}")
        log("PASS boot1 imported 7 files, 1 dir")
        text = session.serial.text()
        if "PE-KERNEL:" in text or "Large PE OK" in text:
            fail("imported EXE executed automatically")
        log("PASS boot1 no auto-execution of imported EXE")
    except Exception as error:
        fail(f"boot1: {error}")
    finally:
        code = session.finish(ctrl_q=True) if session.proc.poll() is None else session.proc.returncode
    if code != 0:
        fail(f"boot1 exit code {code}")
    if sha256_file(home_img) != home_before:
        fail("boot1 changed home.img")
    log("PASS boot1 home.img byte-identical")

    listing = exchange_inspect(root + "/exchange", exchange_img, "list")
    log("PASS host inspect after boot1:\n" + listing)
    for rel in ("Документы/большой текст с пробелами.txt", "Документы/план на год.txt"):
        assert_hash(root + "/exchange", exchange_img, "Shared/" + rel, known[rel],
                    extracted=os.path.join(qdir, "extract-" + os.path.basename(rel)))
    assert_hash(root + "/exchange", exchange_img, "Shared/image.bin", known["image.bin"],
                extracted=os.path.join(qdir, "extract-image.bin"))
    assert_hash(root + "/exchange", exchange_img, "Shared/large.exe", known["large.exe"],
                extracted=os.path.join(qdir, "extract-large.exe"))
    assert_hash(root + "/exchange", exchange_img, "Shared/native.exe", known["native.exe"])
    assert_hash(root + "/exchange", exchange_img, "Shared/Текст.txt", known["Текст.txt"])
    assert_hash(root + "/exchange", exchange_img, "Shared/текст.txt", known["текст.txt"])
    if sha256_file(share_img) != share_hash_before:
        fail("read-only host share pack was modified")
    log("PASS boot1 host share pack unchanged")

    # ---- Boot 2: reboot persistence + browser download ---------------------
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), http.server.BaseHTTPRequestHandler)

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/browser.bin":
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(len(browser_payload)))
                self.end_headers()
                self.wfile.write(browser_payload)
            else:
                self.send_response(404)
                self.end_headers()

        def log_message(self, *_):
            pass

    server.RequestHandlerClass = Handler
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    session = Session(qdir, "boot2", efi_disk, home_img, share_args, network=True)
    try:
        session.serial.wait(r"\[exchange\] ready persistent=true share=true generation=2", 60, proc=session.proc)
        session.serial.wait(r"\[gui\] desktop ready", 60, proc=session.proc)
        session.serial.wait(r"\[net\] dhcp bound ip=10\.0\.2\.15", 40, proc=session.proc)
        text = session.serial.text()
        if "skipped_files=7" not in text or "imported_files=0" not in text:
            fail("boot2 did not verify-and-skip all imported files")
        log("PASS boot2 DHCP + persisted Shared files verified without rewriting metadata")

        session.open_window_by_search("browser", r"\[browser\] open")
        session.monitor.key("ctrl-l", delay=0.1)
        url = f"http://10.0.2.2:{port}/browser.bin"
        session.monitor.type_text(url)
        session.monitor.key("ret", delay=0.1)
        session.serial.wait(r"\[browser\] fetch begin id=\d+ kind=nav url=" + re.escape(url), 15, proc=session.proc)
        session.serial.wait(r"\[browser\] loaded id=\d+ status=200 .* bytes=" + str(BROWSER_BYTES), 40, proc=session.proc)
        log("PASS boot2 browser loaded large HTTP page from local host server")
        session.monitor.key("ctrl-d", delay=0.15)
        session.serial.wait(r"\[browser\] fetch begin id=\d+ kind=download url=" + re.escape(url), 15, proc=session.proc)
        session.serial.wait(
            r"\[exchange\] download saved path=Downloads/browser\.bin bytes=" + str(BROWSER_BYTES),
            40,
            proc=session.proc,
        )
        session.serial.wait(
            r"\[browser\] download saved id=\d+ path=Downloads/browser\.bin bytes=" + str(BROWSER_BYTES),
            20,
            proc=session.proc,
        )
        log("PASS boot2 browser download saved atomically to Downloads")
        time.sleep(0.4)
    except Exception as error:
        fail(f"boot2: {error}")
    finally:
        code = session.finish(ctrl_q=True) if session.proc.poll() is None else session.proc.returncode
        server.shutdown()
        server.server_close()
    if code != 0:
        fail(f"boot2 exit code {code}")
    if sha256_file(home_img) != home_before:
        fail("boot2 changed home.img")
    log("PASS boot2 home.img byte-identical")
    assert_hash(root + "/exchange", exchange_img, "Downloads/browser.bin",
                hashlib.sha256(browser_payload).hexdigest(),
                extracted=os.path.join(qdir, "extract-browser.bin"))
    exchange_boot3_before = sha256_file(exchange_img)

    # ---- Boot 3: reboot persistence + explicit large PE launch --------------
    session = Session(qdir, "boot3", efi_disk, home_img, share_args, network=False)
    try:
        session.serial.wait(r"\[exchange\] ready persistent=true share=true generation=3", 60, proc=session.proc)
        session.serial.wait(r"\[gui\] desktop ready", 60, proc=session.proc)
        text = session.serial.text()
        if "skipped_files=7" not in text or "imported_files=0" not in text:
            fail("boot3 did not skip unchanged Shared files")
        if "PE-KERNEL:" in text or "Large PE OK" in text:
            fail("boot3 autoran EXE before explicit activation")
        log("PASS boot3 reboot persistence generation=3, no auto-run")

        session.open_window_by_search("exchange", r"\[exchange\] open")
        session.serial.wait(r"\[exchange\] view root=Downloads", 10, proc=session.proc)
        mark = session.serial.mark()
        session.monitor.key("tab", delay=0.25)
        session.serial.wait(r"\[exchange\] view root=Shared", 10, start=mark, proc=session.proc)
        log("PASS boot3 Exchange switched to Shared via keyboard")
        mark = session.serial.mark()
        session.monitor.key("down", delay=0.15)
        session.monitor.key("ret", delay=0.2)
        session.serial.wait(r"\[exchange\] activate name=large\.exe bytes=104960", 10, start=mark, proc=session.proc)
        session.serial.wait(r"Large PE OK", 30, start=mark, proc=session.proc)
        session.serial.wait(r"PE-KERNEL: large\.exe exited with code 0 \(CPL3\)", 30, start=mark, proc=session.proc)
        log("PASS boot3 explicit large.exe from Shared ran in ring 3 via Exchange")
    except Exception as error:
        fail(f"boot3: {error}")
    finally:
        code = session.finish(ctrl_q=True) if session.proc.poll() is None else session.proc.returncode
    if code != 0:
        fail(f"boot3 exit code {code}")
    if sha256_file(exchange_img) != exchange_boot3_before:
        fail("boot3 unexpectedly modified exchange.img")
    if sha256_file(home_img) != home_before:
        fail("boot3 changed home.img")
    log("PASS boot3 exchange.img and home.img byte-identical after read-only boot")
    assert_hash(root + "/exchange", exchange_img, "Shared/large.exe", known["large.exe"])
    assert_hash(root + "/exchange", exchange_img, "Downloads/browser.bin",
                hashlib.sha256(browser_payload).hexdigest())
    assert_hash(root + "/exchange", exchange_img, "Shared/Документы/большой текст с пробелами.txt",
                known["Документы/большой текст с пробелами.txt"])

    # ---- Boot 4: corrupt home.img must not block or be reformatted ----------
    bad_home = os.path.join(qdir, "home-corrupt.img")
    make_home(bad_home, corrupt=True)
    bad_home_before = sha256_file(bad_home)
    session = Session(qdir, "boot4", efi_disk, bad_home, share_args, network=False)
    try:
        session.serial.wait(r"\[home\] corrupt checkpoints, disk left untouched", 60, proc=session.proc)
        session.serial.wait(r"\[exchange\] ready persistent=true share=true", 40, proc=session.proc)
        session.serial.wait(r"\[gui\] desktop ready", 60, proc=session.proc)
        log("PASS boot4 corrupt home.img left untouched; exchange still ready")
    except Exception as error:
        fail(f"boot4: {error}")
    finally:
        code = session.finish(ctrl_q=True) if session.proc.poll() is None else session.proc.returncode
    if code != 0:
        fail(f"boot4 exit code {code}")
    if sha256_file(bad_home) != bad_home_before:
        fail("boot4 reformatted corrupt home.img")
    log("PASS boot4 corrupt home.img hash unchanged")

    # ---- Boot 5: write failure on read-only home.img is non-fatal -----------
    ro_home = os.path.join(qdir, "home-readonly.img")
    make_home(ro_home)
    ro_home_before = sha256_file(ro_home)
    session = Session(qdir, "boot5", efi_disk, ro_home, share_args, network=False, home_readonly=True)
    try:
        session.serial.wait(r"\[gui\] desktop ready", 60, proc=session.proc)
        mark = session.serial.mark()
        session.monitor.key("ctrl-shift-n", delay=0.2)
        session.monitor.key("ret", delay=0.25)
        session.serial.wait(r"\[home\] write failed", 15, start=mark, proc=session.proc)
        session.serial.wait(r"\[home\] saved=false", 10, start=mark, proc=session.proc)
        log("PASS boot5 home write failure reported honestly without panic")
    except Exception as error:
        fail(f"boot5: {error}")
    finally:
        code = session.finish(ctrl_q=True) if session.proc.poll() is None else session.proc.returncode
    if code != 0:
        fail(f"boot5 exit code {code}")
    if sha256_file(ro_home) != ro_home_before:
        fail("boot5 modified read-only home.img")
    log("PASS boot5 read-only home.img hash unchanged")

    log("EXCHANGE E2E PASS")
    log(f"logs: {qdir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
