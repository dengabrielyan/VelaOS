#!/usr/bin/env python3
"""Isolated QEMU+OVMF verification for the RustOS capture adapter.

Each run uses a fresh temporary directory (unique boot image, log and serial
pipe), `snapshot=on` for the boot disk, `-net none`, `-display none`, and a
capture configuration produced by the repository's `vm/capture.sh`. No host
camera, microphone or audio device is ever attached.

Scenarios (`--scenario`):
  off           no fw_cfg file -> capture stays off, no activity markers
  virtual-test  RUSTOS_CAPTURE_MODE=virtual-test -> selftest + live cycle PASS
  virtual       RUSTOS_CAPTURE_MODE=virtual -> configured, still off
  hda-silent    RUSTOS_CAPTURE_MODE=hda-silent -> QEMU HDA with `none` audio
                backend; capture reports hardware untested and refuses enable
  bad-args      malformed guest string -> rejected, everything stays off

Exit code 0 only when every expected and forbidden marker check passed and
QEMU shut down through ACPI with status 0.
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time

DEFAULT_OVMF = "/usr/share/ovmf/OVMF.fd"

EXPECT_COMMON = [
    "SHUTDOWN: ACPI S5 poweroff",
]
REJECT_COMMON = [
    "RustOS KERNEL PANIC",
    "CPU EXCEPTION",
    "KERNEL SELFTEST FAILED",
    "SELFTEST FAIL",
    "LIVE FAIL",
]

SCENARIOS = {
    "off": {
        "mode": "off",
        "expect": [
            "[capture] init: audio=off video=off selftest=0",
            "[capture] microphone: no source configured (off)",
            "[capture] camera: no source configured (off)",
        ],
        "reject": [
            "[capture] SELFTEST",
            "[capture] LIVE",
            "[capture] microphone ON",
            "[capture] camera preview ON",
            "[capture] preview frame",
        ],
    },
    "virtual-test": {
        "mode": "virtual-test",
        "expect": [
            "[capture] init: audio=virtual video=virtual selftest=1",
            "[capture] check ok: initially OFF: audio poll does not touch the controller",
            "[capture] check ok: initially OFF: camera poll does not touch the transport",
            "[capture] audio: OFF released wav=19244 B frames=4800 crc32=0xaa34dd8b",
            "[capture] video: frame 1 MJPEG 64x48 bytes=954 pts=0 fid=0",
            "[capture] video: frame 2 MJPEG 64x48 bytes=945 pts=67 fid=1",
            "[capture] SELFTEST PASS checks=19 failures=0 pcm_blocks=10 wav=19244 B frames=4800 crc32=0xaa34dd8b video_frames=3",
            "[capture] microphone ON (explicit enable): source=virtual",
            "[capture] microphone OFF (released):",
            "[capture] live audio: source=virtual active=0",
            "[capture] camera preview ON (explicit enable): source=virtual format=MJPEG 64x48",
            "[capture] preview frame 1: MJPEG 64x48 954 B pts=0 fid=0",
            "[capture] camera preview OFF (released): frames=2",
            "[capture] live camera: source=virtual active=0 frames=2 last=64x48",
            "[capture] LIVE PASS",
        ],
        "reject": [
            "check FAIL:",
            "payloads=6 errors=1",
        ],
    },
    "virtual": {
        "mode": "virtual",
        "expect": [
            "[capture] init: audio=virtual video=virtual selftest=0",
            "[capture] microphone: source=virtual synthetic PCM",
            "[capture] camera: source=virtual UVC",
        ],
        "reject": [
            "[capture] SELFTEST",
            "[capture] LIVE",
            "[capture] microphone ON",
            "[capture] camera preview ON",
            "[capture] preview frame",
        ],
    },
    "hda-silent": {
        "mode": "hda-silent",
        "expect": [
            "[audio] READY: Intel HDA codec=0",
            "capture=disabled (1 read-only ADC attachment(s))",
            "[capture] init: audio=hda video=off selftest=1",
            "[capture] microphone: source=hda hardware untested",
            "[capture] camera: no source configured (off)",
            "[capture] SELFTEST PASS checks=19 failures=0",
            "[capture] microphone enable refused: not available",
            "[capture] live audio: source=hda enable_refused=1 indicator=0 result=ok",
            "[capture] camera preview enable refused: not available",
            "[capture] live camera: source=off enable_refused=1 indicator=0 result=ok",
            "[capture] LIVE PASS",
        ],
        "reject": [
            "[capture] live audio: source=hda enable_refused=0",
            "[capture] microphone ON (explicit enable): source=hda",
            "[capture] camera preview ON",
        ],
    },
    "bad-args": {
        "mode": "virtual",
        "guest_args": "audio=virtual,video=virtual,selftest=1,bogus=1",
        "expect": [
            "[capture] configuration rejected: unknown key",
            "[capture] init: audio=off video=off selftest=0",
            "[capture] microphone: no source configured (off)",
            "[capture] camera: no source configured (off)",
        ],
        "reject": [
            "[capture] SELFTEST",
            "[capture] LIVE",
            "[capture] microphone ON",
            "[capture] camera preview ON",
        ],
    },
}


def capture_args_from_script(root, mode, guest_args=None):
    env = dict(os.environ)
    env["RUSTOS_CAPTURE_MODE"] = mode
    if guest_args is not None:
        env["RUSTOS_CAPTURE_GUEST_ARGS"] = guest_args
    else:
        env.pop("RUSTOS_CAPTURE_GUEST_ARGS", None)
    script = os.path.join(root, "vm", "capture.sh")
    cmd = [
        "bash",
        "-c",
        'source "$1" || exit 9; for a in "${RUSTOS_CAPTURE_ARGS[@]}"; do printf "%s\\0" "$a"; done',
        "_",
        script,
    ]
    out = subprocess.run(cmd, env=env, check=True, stdout=subprocess.PIPE).stdout
    return [part.decode() for part in out.split(b"\0") if part]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rustos-root", required=True, help="RustOS source tree (contains kernel-v3/tools/mkdisk.py, vm/capture.sh)")
    parser.add_argument("--kernel", required=True, help="kernel EFI binary to boot")
    parser.add_argument("--scenario", required=True, choices=sorted(SCENARIOS))
    parser.add_argument("--gui", action="store_true", help="kernel is the GUI build (wait for [gui] desktop ready)")
    parser.add_argument("--artifacts", help="directory to copy the serial log into (optional)")
    parser.add_argument("--timeout", type=float, default=90.0)
    args = parser.parse_args()

    spec = SCENARIOS[args.scenario]
    qemu = os.environ.get("QEMU", "qemu-system-x86_64")
    ovmf = os.environ.get("OVMF", DEFAULT_OVMF)
    if not os.path.exists(ovmf):
        sys.exit("OVMF not found: %s" % ovmf)
    if not os.path.exists(args.kernel):
        sys.exit("kernel EFI not found: %s" % args.kernel)
    if shutil.which(qemu) is None:
        sys.exit("QEMU not found: %s" % qemu)

    work = tempfile.mkdtemp(prefix="rustos-capture-qemu-")
    disk = os.path.join(work, "boot.img")
    log_path = os.path.join(work, "serial.log")
    mkdisk = os.path.join(args.rustos_root, "kernel-v3", "tools", "mkdisk.py")
    mk = subprocess.run(
        [sys.executable, mkdisk, "--kernel", args.kernel, "-o", disk],
        cwd=os.path.join(args.rustos_root, "kernel-v3"),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if mk.returncode != 0:
        sys.exit("mkdisk failed:\n" + mk.stdout)

    extra = capture_args_from_script(args.rustos_root, spec["mode"], spec.get("guest_args"))
    cmd = [
        qemu,
        "-machine", "q35",
        "-m", "512M",
        "-bios", ovmf,
        "-drive", "file=%s,format=raw,if=ide,index=0,snapshot=on" % disk,
        "-net", "none",
        "-display", "none",
        "-serial", "stdio",
        "-no-reboot",
    ] + extra
    print("[qemu_test] scenario=%s gui=%s extra=%r" % (args.scenario, args.gui, extra), flush=True)
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        bufsize=1,
    )
    lines = []
    ready = threading.Event()
    lock = threading.Lock()
    # Text shells print "shell ready (type 'help')" as a complete line before
    # the unterminated "rustos> " prompt, which stdio buffering may hold back.
    prompt = "[gui] desktop ready" if args.gui else "shell ready (type 'help')"

    def reader():
        for raw in proc.stdout:
            line = raw.rstrip("\r\n")
            lines.append(line)
            if prompt in line:
                ready.set()
            if line:
                print(line, flush=True)

    thread = threading.Thread(target=reader, daemon=True)
    thread.start()
    started = time.time()
    ready_at = None
    shutdown_sent = False
    timed_out = False
    while True:
        with lock:
            text = "\n".join(lines)
        if ready.is_set() and ready_at is None:
            ready_at = time.time()
        finished_work = ("[capture] LIVE PASS" in text) or (
            spec["mode"] in ("off", "virtual") and ready.is_set()
        )
        # Give the shell a moment to enter its input loop before typing.
        if (
            not shutdown_sent
            and ready.is_set()
            and finished_work
            and ready_at is not None
            and time.time() - ready_at > 0.7
        ):
            try:
                proc.stdin.write("shutdown\n")
                proc.stdin.flush()
            except (BrokenPipeError, OSError):
                pass
            shutdown_sent = True
        if proc.poll() is not None:
            break
        if time.time() - started > args.timeout:
            timed_out = True
            proc.kill()
            break
        time.sleep(0.05)
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        timed_out = True
        proc.kill()
        proc.wait()
    thread.join(timeout=5)
    text = "\n".join(lines)
    with open(log_path, "w", encoding="utf-8") as f:
        f.write(text + "\n")
    if args.artifacts:
        os.makedirs(args.artifacts, exist_ok=True)
        shutil.copyfile(log_path, os.path.join(args.artifacts, "capture-qemu-%s%s.log" % (
            args.scenario, "-gui" if args.gui else "")))

    failures = []
    if timed_out:
        failures.append("QEMU timed out after %.0fs" % args.timeout)
    if proc.returncode != 0:
        failures.append("QEMU exit status %s" % proc.returncode)
    for needle in EXPECT_COMMON + spec["expect"]:
        if needle not in text:
            failures.append("missing marker: %r" % needle)
    for needle in REJECT_COMMON + spec["reject"]:
        if needle in text:
            failures.append("forbidden marker present: %r" % needle)
    # Sanity: the host-device safety net must never reject our own args.
    for arg in extra:
        if "usb-host" in arg:
            failures.append("usb-host passed through")

    if failures:
        print("[qemu_test] FAIL scenario=%s (%d issue(s)); log: %s" % (
            args.scenario, len(failures), log_path))
        for item in failures:
            print("  - " + item)
        sys.exit(1)
    print("[qemu_test] PASS scenario=%s%s exit=0 log=%s" % (
        args.scenario, " (gui)" if args.gui else "", log_path))


if __name__ == "__main__":
    main()
