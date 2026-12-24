#!/usr/bin/env python3
"""Live UEFI/QEMU test driver for rustos-virtio-input.

By default two QEMU runs are performed under q35 + OVMF:

1. Tablet run: virtio-keyboard-pci, virtio-mouse-pci and virtio-tablet-pci are
   present.  The guest must skip the keyboard and relative mouse, bring up the
   tablet, and decode QMP `input-send-event` traffic.  QMP drives four corners,
   centre, return motion, single-axis retention, buttons, drag/release, wheel,
   and 40 additional packets to force virtqueue descriptor recycling beyond the
   queue size (8).
2. No-tablet run: virtio keyboard and relative mouse are present but no tablet.
   The guest must report Ok(None) / NO-DEVICE without touching PS/2 or panicking.

`--pxb` runs an additional/standalone tablet case behind a q35 pxb-pcie root
bus (`bus_nr=2`), a pcie-root-port and downstream bus 3.
"""

import json
import os
import re
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
ARTIFACTS = os.path.join(ROOT, "artifacts")
ESP = None
EFI = os.path.join(
    HERE,
    "target",
    "x86_64-unknown-uefi",
    "release",
    "rustos-virtio-input-selftest.efi",
)
OVMF = "/usr/share/ovmf/OVMF.fd"

WIDTH = 1024
HEIGHT = 768
QUEUE_SIZE = 8

BOOT_TIMEOUT = 120.0
PACKET_TIMEOUT = 15.0
EXIT_TIMEOUT = 30.0

PACKET_RE = re.compile(
    r"\[pointer\] packet #(\d+) x=(\d+) y=(\d+) "
    r"left=(true|false) right=(true|false) middle=(true|false) wheel=(-?\d+)"
)

FATAL_MARKERS = (
    "VIRTIO INPUT SELFTEST FAILED",
    "[virtio-input-selftest] PANIC",
    "[virtio-input] POLL ERROR",
    "[virtio-input] PROBE ERROR",
    "[virtio-input] SHUTDOWN ERROR",
)


def log(message):
    print(message, flush=True)


def fail(message):
    print("FAIL: " + message, file=sys.stderr, flush=True)
    raise SystemExit(1)


def prepare():
    global ESP
    if not os.path.isfile(EFI):
        fail("selftest EFI not built: %s" % EFI)
    if not os.path.isfile(OVMF):
        fail("OVMF firmware not found at %s" % OVMF)
    os.makedirs(ARTIFACTS, exist_ok=True)
    ESP = tempfile.mkdtemp(prefix="rustos-virtio-input-esp-")
    boot_dir = os.path.join(ESP, "EFI", "BOOT")
    os.makedirs(boot_dir)
    shutil.copyfile(EFI, os.path.join(boot_dir, "BOOTX64.EFI"))


def connect_unix(path, timeout=10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            sock.connect(path)
            sock.setblocking(False)
            return sock
        except OSError:
            sock.close()
            time.sleep(0.05)
    raise RuntimeError("could not connect to %s" % path)


def cleanup_socket(path):
    try:
        os.unlink(path)
    except FileNotFoundError:
        pass


def terminate_process(proc):
    if proc.poll() is not None:
        return proc.returncode
    proc.terminate()
    try:
        return proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        return proc.wait(timeout=5)


class Serial:
    def __init__(self, sock, log_path):
        self.sock = sock
        self.file = open(log_path, "wb")
        self.byte_buffer = bytearray()
        self.lines = []
        self.scan_index = 0
        self.closed = False

    def pump(self, timeout=0.0):
        deadline = time.time() + timeout
        while True:
            remaining = deadline - time.time()
            wait = 0.0 if timeout == 0.0 else max(0.0, min(0.05, remaining))
            ready, _, _ = select.select([self.sock], [], [], wait)
            if not ready:
                return
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                return
            if not chunk:
                return
            self.file.write(chunk)
            self.file.flush()
            self.byte_buffer.extend(chunk)
            while True:
                newline = self.byte_buffer.find(b"\n")
                if newline < 0:
                    break
                raw = bytes(self.byte_buffer[:newline])
                del self.byte_buffer[: newline + 1]
                line = raw.decode("utf-8", "replace").rstrip("\r")
                self.lines.append(line)

    def wait_for_line(self, predicate, timeout, description):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(0.05)
            while self.scan_index < len(self.lines):
                line = self.lines[self.scan_index]
                self.scan_index += 1
                for marker in FATAL_MARKERS:
                    if marker in line:
                        raise RuntimeError(
                            "guest reported failure while waiting for %s: %s"
                            % (description, line)
                        )
                if predicate(line):
                    return line
            time.sleep(0.01)
        tail = "\n".join(self.lines[-12:])
        raise RuntimeError(
            "timed out waiting for %s; last lines:\n%s" % (description, tail)
        )

    def wait_for_contains(self, needle, timeout, description=None):
        if description is None:
            description = repr(needle)
        return self.wait_for_line(lambda line: needle in line, timeout, description)

    def send(self, data):
        deadline = time.time() + 5.0
        view = memoryview(data)
        while view:
            _, writable, _ = select.select([], [self.sock], [], max(0.0, deadline - time.time()))
            if not writable:
                raise RuntimeError("timed out writing serial socket")
            try:
                sent = self.sock.send(view)
            except BlockingIOError:
                continue
            view = view[sent:]

    def close(self):
        if not self.closed:
            self.closed = True
            self.file.flush()
            self.file.close()
            self.sock.close()


class Qmp:
    def __init__(self, sock):
        self.sock = sock
        self.buffer = bytearray()
        self.next_id = 1
        greeting = self._read_message(10.0)
        if "QMP" not in greeting:
            raise RuntimeError("unexpected QMP greeting: %r" % (greeting,))
        self.command("qmp_capabilities")

    def _read_message(self, timeout):
        deadline = time.time() + timeout
        while True:
            newline = self.buffer.find(b"\n")
            if newline >= 0:
                line = bytes(self.buffer[:newline])
                del self.buffer[: newline + 1]
                return json.loads(line.decode("utf-8"))
            remaining = deadline - time.time()
            if remaining <= 0:
                raise RuntimeError("timed out reading QMP message")
            ready, _, _ = select.select([self.sock], [], [], min(0.1, remaining))
            if not ready:
                continue
            try:
                chunk = self.sock.recv(65536)
            except BlockingIOError:
                continue
            if not chunk:
                raise RuntimeError("QMP socket closed")
            self.buffer.extend(chunk)

    def command(self, execute, arguments=None):
        request_id = "rvi-%d" % self.next_id
        self.next_id += 1
        message = {"execute": execute, "id": request_id}
        if arguments is not None:
            message["arguments"] = arguments
        self.sock.sendall((json.dumps(message) + "\n").encode("utf-8"))
        deadline = time.time() + 15.0
        while True:
            reply = self._read_message(max(0.1, deadline - time.time()))
            if reply.get("id") != request_id:
                # Asynchronous QMP events (e.g. RTC_CHANGE) are ignored.
                continue
            if "error" in reply:
                raise RuntimeError(
                    "QMP %s failed: %s" % (execute, reply["error"])
                )
            return reply.get("return")

    def close(self):
        self.sock.close()


def scale_axis(raw, minimum, maximum, extent):
    if maximum <= minimum or extent == 0:
        return 0
    clamped = max(minimum, min(maximum, raw))
    return ((clamped - minimum) * extent) // (maximum - minimum)


def parse_ready(line):
    fields = {}
    for key in (
        "queue_size",
        "x_min",
        "x_max",
        "y_min",
        "y_max",
        "width",
        "height",
    ):
        match = re.search(r"%s=(-?\d+)" % key, line)
        if match is None:
            raise RuntimeError("READY line missing %s: %s" % (key, line))
        fields[key] = int(match.group(1))
    return fields


DEFAULT_TABLET_DEVICES = [
    "-device",
    "virtio-keyboard-pci",
    "-device",
    "virtio-mouse-pci",
    "-device",
    "virtio-tablet-pci",
]

NO_TABLET_DEVICES = [
    "-device",
    "virtio-keyboard-pci",
    "-device",
    "virtio-mouse-pci",
]

PXB_TABLET_DEVICES = [
    "-device",
    "virtio-keyboard-pci",
    "-device",
    "virtio-mouse-pci",
    "-device",
    "pxb-pcie,id=pxb0,bus=pcie.0,bus_nr=2",
    "-device",
    "pcie-root-port,id=rp0,bus=pxb0,chassis=1,slot=0",
    "-device",
    "virtio-tablet-pci,bus=rp0",
]


def start_qemu(serial_path, qmp_path, devices):
    command = [
        "qemu-system-x86_64",
        "-machine",
        "q35",
        "-m",
        "256M",
        "-bios",
        OVMF,
        "-drive",
        "format=raw,file=fat:ro:%s,if=ide,index=0,snapshot=on" % ESP,
        "-net",
        "none",
        "-display",
        "none",
    ]
    command += list(devices)
    command += [
        "-serial",
        "unix:%s,server,nowait" % serial_path,
        "-no-reboot",
    ]
    if qmp_path is not None:
        command += ["-qmp", "unix:%s,server=on,wait=off" % qmp_path]
    log("$ " + " ".join(command))
    return subprocess.Popen(command)


def run_tablet_case(case_name="tablet", devices=DEFAULT_TABLET_DEVICES, expected_pci=None):
    serial_path = "/tmp/rustos-virtio-input-%d-%s-serial.sock" % (os.getpid(), case_name)
    qmp_path = "/tmp/rustos-virtio-input-%d-%s-qmp.sock" % (os.getpid(), case_name)
    log_name = "tablet-serial.log" if case_name == "tablet" else "%s-serial.log" % case_name
    log_path = os.path.join(ARTIFACTS, log_name)
    for path in (serial_path, qmp_path, log_path):
        cleanup_socket(path)

    proc = start_qemu(serial_path, qmp_path, devices)
    serial = None
    qmp = None
    exit_code = None
    try:
        serial = Serial(connect_unix(serial_path), log_path)
        qmp = Qmp(connect_unix(qmp_path))

        serial.wait_for_contains("[virtio-input] READY", BOOT_TIMEOUT)
        ready_line = serial.lines[serial.scan_index - 1]
        ready = parse_ready(ready_line)
        log("guest ready: %s" % ready_line.strip())
        device_lines = [
            line for line in serial.lines if "[virtio-input] DEVICE " in line
        ]
        if not device_lines:
            raise RuntimeError("guest did not log the discovered PCI device")
        if expected_pci is not None and expected_pci not in device_lines[-1]:
            raise RuntimeError(
                "expected discovered device containing %s, got %s"
                % (expected_pci, device_lines[-1])
            )
        if ready["queue_size"] != QUEUE_SIZE:
            raise RuntimeError(
                "negotiated queue_size=%d, expected %d"
                % (ready["queue_size"], QUEUE_SIZE)
            )
        if ready["width"] != WIDTH or ready["height"] != HEIGHT:
            raise RuntimeError("guest geometry mismatch: %r" % (ready,))
        if ready["x_max"] <= ready["x_min"] or ready["y_max"] <= ready["y_min"]:
            raise RuntimeError("degenerate tablet axis range: %r" % (ready,))

        x_min, x_max = ready["x_min"], ready["x_max"]
        y_min, y_max = ready["y_min"], ready["y_max"]

        def expected_x(raw):
            return scale_axis(raw, x_min, x_max, WIDTH - 1)

        def expected_y(raw):
            return scale_axis(raw, y_min, y_max, HEIGHT - 1)

        # Any packets already printed before READY would be unexpected for a
        # fresh tablet; fail loudly rather than hiding lost synchronization.
        for line in serial.lines:
            if "[pointer] packet #" in line:
                raise RuntimeError("packet appeared before READY: %s" % line)

        expected_sequence = 0
        packet_count = 0
        # Before either absolute axis is reported the decoder starts at the
        # screen centre and keeps that coordinate for the untouched axis.
        current_x = WIDTH // 2
        current_y = HEIGHT // 2
        left = False
        right = False
        middle = False
        coordinates = {}
        history = []

        def inject(events):
            qmp.command("input-send-event", {"events": events})

        def next_packet():
            nonlocal expected_sequence, packet_count
            expected_sequence += 1
            line = serial.wait_for_line(
                lambda l: "[pointer] packet #" in l,
                PACKET_TIMEOUT,
                "packet #%d" % expected_sequence,
            )
            match = PACKET_RE.search(line)
            if match is None:
                raise RuntimeError("malformed packet line: %s" % line)
            seq = int(match.group(1))
            if seq != expected_sequence:
                raise RuntimeError(
                    "packet sequence jumped: expected #%d, got #%d (%s)"
                    % (expected_sequence, seq, line)
                )
            packet = {
                "seq": seq,
                "x": int(match.group(2)),
                "y": int(match.group(3)),
                "left": match.group(4) == "true",
                "right": match.group(5) == "true",
                "middle": match.group(6) == "true",
                "wheel": int(match.group(7)),
                "line": line,
            }
            packet_count += 1
            history.append(packet)
            return packet

        def check_packet(packet, x, y, wheel=0):
            if packet["x"] != x or packet["y"] != y:
                raise RuntimeError(
                    "coordinate mismatch at #%d: expected (%d,%d), got (%d,%d)"
                    % (packet["seq"], x, y, packet["x"], packet["y"])
                )
            if packet["left"] != left or packet["right"] != right or packet["middle"] != middle:
                raise RuntimeError(
                    "button mismatch at #%d: expected l=%s r=%s m=%s, got %s"
                    % (
                        packet["seq"],
                        left,
                        right,
                        middle,
                        packet["line"],
                    )
                )
            if packet["wheel"] != wheel:
                raise RuntimeError(
                    "wheel mismatch at #%d: expected %d, got %d"
                    % (packet["seq"], wheel, packet["wheel"])
                )

        def send_abs(axis, raw, expect_wheel=0):
            nonlocal current_x, current_y
            inject(
                [
                    {
                        "type": "abs",
                        "data": {"axis": axis, "value": raw},
                    }
                ]
            )
            if axis == "x":
                current_x = expected_x(raw)
            else:
                current_y = expected_y(raw)
            packet = next_packet()
            check_packet(packet, current_x, current_y, expect_wheel)
            return packet

        def send_btn(button, down, expect_packet=True, wheel=0):
            nonlocal left, right, middle
            inject(
                [
                    {
                        "type": "btn",
                        "data": {"button": button, "down": down},
                    }
                ]
            )
            if button == "left":
                left = down
            elif button == "right":
                right = down
            elif button == "middle":
                middle = down
            if expect_packet:
                packet = next_packet()
                check_packet(packet, current_x, current_y, wheel)
                return packet
            return None

        # Button-only first packets must not jump the pointer to (0, 0).
        send_btn("left", True)
        send_btn("left", False)

        # The first absolute event is X-only: Y must still be at its initial
        # centre (512, 384), not at zero, until the first Y event arrives.
        send_abs("x", 0)
        # Now Y=0 arrives and completes the top-left corner.
        send_abs("y", 0)
        # Four corners and return to top-left.  Changing one axis at a time
        # proves that the other axis retains its previous coordinate.
        corners = {"top_left": (0, 0)}
        send_abs("x", 32767)
        corners["top_right"] = (WIDTH - 1, 0)
        send_abs("y", 32767)
        corners["bottom_right"] = (WIDTH - 1, HEIGHT - 1)
        send_abs("x", 0)
        corners["bottom_left"] = (0, HEIGHT - 1)
        send_abs("y", 0)
        coordinates["corners"] = corners

        center_x_raw = 16384
        center_y_raw = 16384
        quarter_x_raw = 8192
        three_quarter_y_raw = 24576

        # Centre: establish both axes, then move one axis at a time back and
        # forth to test retention and return motion.
        send_abs("x", center_x_raw)
        send_abs("y", center_y_raw)
        center = (current_x, current_y)
        send_abs("x", quarter_x_raw)
        send_abs("y", three_quarter_y_raw)
        send_abs("x", center_x_raw)
        send_abs("y", center_y_raw)
        coordinates["center"] = center

        # Press, drag (held button moves), release.
        send_btn("left", True)
        drag_x_raw = three_quarter_y_raw
        drag_y_raw = quarter_x_raw
        send_abs("x", drag_x_raw)
        send_abs("y", drag_y_raw)
        send_btn("left", False)

        # Right and middle buttons.
        send_btn("right", True)
        send_btn("right", False)
        send_btn("middle", True)
        send_btn("middle", False)

        # QMP represents wheel motion as wheel-up/wheel-down button events;
        # QEMU's virtio tablet converts them into EV_REL/REL_WHEEL.
        send_btn("wheel-up", True, expect_packet=True, wheel=1)
        send_btn("wheel-up", False, expect_packet=False)
        send_btn("wheel-down", True, expect_packet=True, wheel=-1)
        send_btn("wheel-down", False, expect_packet=False)

        # Stress queue recycling: 40 more synchronized packets, each changing
        # one axis.  Queue capacity is 8; every descriptor must be recycled.
        stress_packets = 40
        for index in range(stress_packets):
            if index % 2 == 0:
                raw = (index * 4093 + 1237) % 32768
                send_abs("x", raw)
            else:
                raw = (index * 8191 + 777) % 32768
                send_abs("y", raw)

        coordinates["stress_packets"] = stress_packets
        coordinates["total_packets"] = packet_count
        log(
            "injected %d synchronized packets (queue capacity %d)"
            % (packet_count, QUEUE_SIZE)
        )

        # Verify the guest log contains no fatal lines so far.
        for line in serial.lines:
            for marker in FATAL_MARKERS:
                if marker in line:
                    raise RuntimeError("fatal guest line: %s" % line)

        # Signal completion over COM1 RX and wait for the guest's summary and
        # clean ACPI shutdown.
        serial.send(b"DONE\n")
        stats_line = serial.wait_for_contains(
            "[virtio-input] stats", EXIT_TIMEOUT, "guest summary stats"
        )
        final_line = serial.wait_for_line(
            lambda l: (
                "VIRTIO INPUT SELFTEST OK" in l
                or "VIRTIO INPUT SELFTEST FAILED" in l
            ),
            EXIT_TIMEOUT,
            "final selftest marker",
        )
        if "VIRTIO INPUT SELFTEST OK" not in final_line:
            raise RuntimeError("guest failed: %s" % final_line)

        exit_code = proc.wait(timeout=EXIT_TIMEOUT)
        if exit_code != 0:
            raise RuntimeError("QEMU exited with status %r" % (exit_code,))

        # Parse summary counters and verify queue recycling/malformed counts.
        stats = {}
        for match in re.finditer(r"([a-z_]+)=(\d+)", stats_line):
            stats[match.group(1)] = int(match.group(2))
        required_stats = (
            "used_descriptors",
            "malformed_events",
            "notifications",
            "max_used_batch",
            "decoder_raw_events",
            "decoder_packets",
            "decoder_dropped",
        )
        for key in required_stats:
            if key not in stats:
                raise RuntimeError("stats line missing %s: %s" % (key, stats_line))
        if stats["malformed_events"] != 0:
            raise RuntimeError("malformed events: %d" % stats["malformed_events"])
        if stats["decoder_dropped"] != 0:
            raise RuntimeError("SYN_DROPPED observed: %d" % stats["decoder_dropped"])
        if stats["decoder_packets"] != packet_count:
            raise RuntimeError(
                "guest decoded %d packets, host injected %d"
                % (stats["decoder_packets"], packet_count)
            )
        if stats["used_descriptors"] < QUEUE_SIZE * 8:
            raise RuntimeError(
                "descriptor recycling not exercised: %d used"
                % stats["used_descriptors"]
            )
        if stats["used_descriptors"] != stats["decoder_raw_events"]:
            raise RuntimeError(
                "not every used descriptor carried one 8-byte event: used=%d raw=%d"
                % (stats["used_descriptors"], stats["decoder_raw_events"])
            )
        if stats["max_used_batch"] > QUEUE_SIZE:
            raise RuntimeError(
                "max_used_batch %d exceeds queue size %d"
                % (stats["max_used_batch"], QUEUE_SIZE)
            )
        if stats["notifications"] <= 0:
            raise RuntimeError("driver never rang the notify MMIO register")

        # Verify packet sequence is complete and monotonic in the final log.
        logged_sequences = [
            int(match.group(1))
            for line in serial.lines
            if (match := PACKET_RE.search(line))
        ]
        if logged_sequences != list(range(1, packet_count + 1)):
            raise RuntimeError(
                "packet sequence gap in serial log: %r" % (logged_sequences[:20],)
            )
        if "NO-DEVICE" in "\n".join(serial.lines):
            raise RuntimeError("tablet run unexpectedly reported NO-DEVICE")

        log(
            "verified tablet: %d packets, %d raw events, %d descriptors recycled, "
            "max_used_batch=%d, %d notifies"
            % (
                packet_count,
                stats["decoder_raw_events"],
                stats["used_descriptors"],
                stats["max_used_batch"],
                stats["notifications"],
            )
        )
        log("%s serial log: %s" % (case_name, log_path))
    finally:
        if serial is not None:
            serial.close()
        if qmp is not None:
            qmp.close()
        if proc.poll() is None:
            exit_code = terminate_process(proc)
        elif exit_code is None:
            exit_code = proc.returncode
        cleanup_socket(serial_path)
        cleanup_socket(qmp_path)


def run_no_tablet_case():
    serial_path = "/tmp/rustos-virtio-input-%d-notablet-serial.sock" % os.getpid()
    log_path = os.path.join(ARTIFACTS, "no-tablet-serial.log")
    for path in (serial_path, log_path):
        cleanup_socket(path)

    proc = start_qemu(serial_path, None, NO_TABLET_DEVICES)
    serial = None
    try:
        serial = Serial(connect_unix(serial_path), log_path)
        serial.wait_for_contains(
            "VIRTIO INPUT SELFTEST NO-DEVICE (PS/2 FALLBACK PRESERVED)",
            BOOT_TIMEOUT,
            "no-device fallback marker",
        )
        exit_code = proc.wait(timeout=EXIT_TIMEOUT)
        if exit_code != 0:
            raise RuntimeError("no-tablet QEMU exited with status %r" % (exit_code,))
        text = "\n".join(serial.lines)
        if "DEVICE: none (PS/2 fallback preserved)" not in text:
            raise RuntimeError("guest did not log clean no-device device status")
        if "VIRTIO INPUT SELFTEST OK" in text:
            raise RuntimeError("no-tablet run incorrectly reported OK")
        log("verified no-tablet run: clean no-device result, PS/2 fallback preserved")
        log("no-tablet serial log: %s" % log_path)
    finally:
        if serial is not None:
            serial.close()
        if proc.poll() is None:
            terminate_process(proc)
        cleanup_socket(serial_path)


def main():
    prepare()
    try:
        if "--pxb" in sys.argv[1:]:
            log("=== RustOS virtio-input live pxb bridge/root-bus case ===")
            run_tablet_case(
                case_name="pxb-tablet",
                devices=PXB_TABLET_DEVICES,
                expected_pci="pci=3:0.0",
            )
            log("")
            log("PASS: tablet behind q35 pxb bus_nr=2 -> pcie-root-port -> bus 3")
            return
        log("=== RustOS virtio-input live tablet case ===")
        run_tablet_case()
        log("")
        log("=== RustOS virtio-input no-tablet fallback case ===")
        run_no_tablet_case()
        log("")
        log("PASS: virtio-tablet-pci absolute pointer selftest and no-device fallback")
    finally:
        if ESP is not None:
            shutil.rmtree(ESP, ignore_errors=True)


if __name__ == "__main__":
    try:
        main()
    except Exception as error:  # noqa: BLE001 - command-line driver reports cleanly
        fail(str(error))
