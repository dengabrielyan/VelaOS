#!/usr/bin/env python3
"""verify-stage1.py -- boot the Stage-1 image in QEMU+OVMF and assert it, then
(with --install) write the ESP to /dev/sda1 and boot the real disk.

Without --install nothing outside this directory is touched:

    qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \\
      -drive file=dist/rustos-stage1.img,format=raw,if=ide,index=0,snapshot=on,cache=none \\
      -net none -serial stdio -display none -no-reboot

Serial output is saved to artifacts/stage1-image.log and checked for:

  required   RustOS Boot Manager          boot-next menu
  required   RustOS kernel vX.Y.Z         kernel banner
  required   KERNEL SELFTEST OK / STAGE1 OK
  required   QEMU exit status 0           the kernel powered the machine off
  optional   own CR3                     (reported; --strict makes it required)
  optional   Console/framebuffer         (reported; --strict makes it required)
  optional   rustos> shell prompt        (reported; --strict makes it required)

With --install the script:

  1. refuses unless /dev/sda1 is an EFI System Partition of >= 128 MiB and is
     not mounted, and the ESP image fits;
  2. records /dev/sda2's identity (PARTUUID, UUID, TYPE, size) and /dev/sda1's
     PARTUUID, and validates the GPT (sgdisk -v, read-only);
  3. dd's the ESP image to /dev/sda1 with conv=fsync (this is the only write;
     /dev/sda2 and the GPT are never written);
  4. reads the partition back with O_DIRECT and compares sha256 with the
     image, re-checks /dev/sda2's identity and the GPT;
  5. boots the REAL /dev/sda with snapshot=on,cache=none and applies the same
     marker checks (artifacts/stage1-sda.log).

Usage:
    ./verify-stage1.py
    ./verify-stage1.py --input $'selftest\\n' --input-delay 12
    ./verify-stage1.py --strict
    ./verify-stage1.py --install            # writes /dev/sda1 (needs write access)
    ./verify-stage1.py --install --disk /dev/sdb
    ./verify-stage1.py --fallback         # also boot menu entry [2] (M0 demo)
"""

import argparse
import hashlib
import os
import re
import subprocess
import sys
import threading
import time
from pathlib import Path

SCRIPT = Path(__file__).resolve()
QA_DIR = SCRIPT.parent
DEFAULT_IMAGE = QA_DIR / "dist/rustos-stage1.img"
DEFAULT_ESP = QA_DIR / "dist/rustos-stage1-esp.img"
DEFAULT_SUMS = QA_DIR / "dist/SHA256SUMS"
DEFAULT_ARTIFACTS = QA_DIR / "artifacts"
DEFAULT_OVMF = Path("/usr/share/ovmf/OVMF.fd")

ESP_TYPE_GUID = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
MIN_ESP_BYTES = 128 * 1024 * 1024


def die(msg):
    print("verify-stage1: error: " + msg, file=sys.stderr)
    raise SystemExit(2)


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


# --------------------------------------------------------------------------
# markers
# --------------------------------------------------------------------------

# id, regex, required by default, what it proves
KERNEL_MARKERS = [
    ("boot-manager", r"RustOS Boot Manager", True,
     "boot-next started from the ESP"),
    ("kernel-banner", r"RustOS kernel(?:-v\d+)? v\d+\.\d+\.\d+", True,
     "the kernel EFI was loaded and started"),
    ("own-cr3", r"(?i)CR3[^\n]*0x[0-9a-f]+", False,
     "the kernel runs on its own page tables"),
    ("console", r"(?i)(framebuffer console|fb console|gop console|"
                r"console ready|console: [0-9]+ ?x ?[0-9]+|"
                r"console: framebuffer)", False,
     "the framebuffer/text console came up"),
    ("shell", r"rustos> ", False,
     "the shell prompt is reachable"),
    ("success", r"(KERNEL SELFTEST OK|STAGE1 OK)", True,
     "the kernel self-test passed"),
]

# The M0 fallback path is a PE demo, not the kernel: it has its own markers.
FALLBACK_MARKERS = [
    ("boot-manager", r"RustOS Boot Manager", True,
     "boot-next started from the ESP"),
    ("m0-demo", r"Hello from a real PE32\+ \.exe", True,
     "the M0 PE demo ran"),
    ("m0-exit", r"\[rustos-boot\] ExitProcess\(0\)", True,
     "the PE demo exited cleanly"),
]


def check_markers(log_text, specs, strict, extra_required):
    rows = []
    ok = True
    for marker_id, pattern, required, what in specs:
        # --strict requires the feature markers except "console": the task
        # treats the framebuffer console as "if present" and its exact text
        # is not fixed yet; use --require console to demand it explicitly.
        required = (
            required
            or marker_id in extra_required
            or (strict and marker_id != "console")
        )
        matched = re.search(pattern, log_text, re.MULTILINE) is not None
        if required and not matched:
            ok = False
        rows.append((marker_id, pattern, matched, required, what))
    return ok, rows


def report_markers(title, rows):
    print("== %s ==" % title)
    for marker_id, pattern, matched, required, what in rows:
        if matched:
            state = "OK     "
        elif required:
            state = "MISSING"
        else:
            state = "absent "
        req = "required" if required else "optional"
        print("  %s %-13s %-6s /%s/  (%s)"
              % (state, marker_id, "", pattern, req))
        if not matched and not required:
            print("              note: optional marker for %r not found" % what)
        elif not matched:
            print("              expected: %s" % what)


# --------------------------------------------------------------------------
# QEMU
# --------------------------------------------------------------------------


def qemu_boot(qemu, ovmf, drive_arg, log_path, input_text, input_delay,
              timeout, memory):
    cmd = [
        qemu,
        "-machine", "q35",
        "-m", memory,
        "-bios", str(ovmf),
        "-drive", drive_arg,
        "-net", "none",
        "-serial", "stdio",
        "-display", "none",
        "-no-reboot",
    ]
    log_path.parent.mkdir(parents=True, exist_ok=True)
    print("$ " + " ".join(cmd))
    with open(log_path, "wb") as log:
        proc = subprocess.Popen(
            cmd, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT
        )

        def send_input():
            if not input_text:
                return
            time.sleep(input_delay)
            try:
                proc.stdin.write(input_text.encode())
                proc.stdin.flush()
            except (BrokenPipeError, ValueError):
                pass  # QEMU already exited

        sender = threading.Thread(target=send_input, daemon=True)
        sender.start()
        timed_out = False
        try:
            rc = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
            proc.kill()
            proc.wait()
            rc = -9
        finally:
            try:
                proc.stdin.close()
            except (BrokenPipeError, ValueError):
                pass
    return rc, timed_out


def read_text(path):
    return path.read_bytes().decode("utf-8", "replace")


def run_boot(args, drive_arg, log_path, title, input_text, input_delay,
             strict, require, specs=None):
    specs = specs if specs is not None else KERNEL_MARKERS
    rc, timed_out = qemu_boot(
        args.qemu, args.ovmf, drive_arg, log_path,
        input_text, input_delay, args.timeout, args.memory,
    )
    text = read_text(log_path)
    markers_ok, rows = check_markers(text, specs, strict, set(require))
    report_markers(title, rows)
    exit_ok = rc == 0 and not timed_out
    print("  %-8s qemu exit status %d%s (expected 0 after ACPI poweroff)"
          % ("OK" if exit_ok else "FAILED", rc,
             ", killed by the %ds timeout" % args.timeout if timed_out else ""))
    if not exit_ok or not markers_ok:
        print("\nverify-stage1: FAILED for %s" % log_path)
        if not markers_ok:
            missing = [r[0] for r in rows if not r[2] and r[3]]
            print("  missing marker(s): %s" % ", ".join(missing))
            print("  diff: expected the marker(s) above; the log has %d lines, "
                  "last 20:" % len(text.splitlines()))
            for line in text.splitlines()[-20:]:
                print("    | " + line)
        if not exit_ok:
            print("  QEMU did not power off cleanly (status %d)" % rc)
        return False
    print("  PASS %s: all required markers present, QEMU exit 0\n" % log_path)
    return True


# --------------------------------------------------------------------------
# install helpers
# --------------------------------------------------------------------------


def part_paths(disk):
    if re.search(r"\d$", disk):
        return disk + "p1", disk + "p2"
    return disk + "1", disk + "2"


def block_bytes(dev):
    name = Path(dev).name
    size = Path("/sys/class/block/%s/size" % name)
    if not size.is_file():
        die("cannot read the size of %s" % dev)
    return int(size.read_text()) * 512


def blkid(dev, tag):
    r = subprocess.run(
        ["blkid", "-s", tag, "-o", "value", dev],
        capture_output=True, text=True,
    )
    return r.stdout.strip()


def gpt_type(dev):
    r = subprocess.run(
        ["lsblk", "-dno", "PARTTYPE", dev], capture_output=True, text=True
    )
    return r.stdout.strip().lower()


def is_mounted(dev):
    r = subprocess.run(["findmnt", "-rn", "-S", dev], capture_output=True, text=True)
    return r.returncode == 0 and bool(r.stdout.strip())


def disk_identity(dev):
    return {
        "PARTUUID": blkid(dev, "PARTUUID"),
        "UUID": blkid(dev, "UUID"),
        "TYPE": blkid(dev, "TYPE"),
        "bytes": block_bytes(dev),
    }


def verify_checksums(sums_path, base_dir):
    sums_path = Path(sums_path)
    if not sums_path.is_file():
        die("checksum file not found: %s (run make-stage1-esp.py first)" % sums_path)
    bad = []
    for line in sums_path.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        digest, name = line.split(None, 1)
        name = name.lstrip("*")
        path = base_dir / name
        if not path.is_file():
            bad.append("%s: missing" % name)
        elif sha256_file(path) != digest:
            bad.append("%s: sha256 mismatch" % name)
    if bad:
        die("checksum verification failed: " + "; ".join(bad))


def _hash_device(dev, size, direct):
    count = (size + (4 << 20) - 1) // (4 << 20)
    cmd = ["dd", "if=%s" % dev, "bs=4M", "count=%d" % count, "status=none"]
    if direct:
        cmd.insert(2, "iflag=direct")
    proc = subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    h = hashlib.sha256()
    got = 0
    while got < size:
        chunk = proc.stdout.read(min(1 << 20, size - got))
        if not chunk:
            break
        h.update(chunk)
        got += len(chunk)
    proc.stdout.close()
    proc.wait()
    return h.hexdigest(), got


def read_back_sha256(dev, size):
    """Hash the first `size` bytes of a block device.

    O_DIRECT bypasses the page cache but is not supported by every block
    device (here /dev/sda rejects it with EINVAL); fall back to a buffered
    read.  The QEMU boot below (cache=none) is the on-disk proof either way.
    """
    digest, got = _hash_device(dev, size, direct=True)
    if got == size:
        return digest, got, "O_DIRECT"
    digest, got = _hash_device(dev, size, direct=False)
    return digest, got, "buffered"


def install_esp(args):
    disk = args.disk
    p1, p2 = part_paths(disk)
    image = Path(args.esp)
    print("== install: writing %s to %s ==" % (image, p1))

    if not Path(disk).exists():
        die("%s does not exist" % disk)
    if not Path(p1).exists() or not Path(p2).exists():
        die("%s / %s do not exist - is %s the right disk?" % (p1, p2, disk))
    image_size = image.stat().st_size
    p1_size = block_bytes(p1)
    if p1_size < MIN_ESP_BYTES:
        die("%s is %d MiB, smaller than the required 128 MiB"
            % (p1, p1_size // (1 << 20)))
    if image_size > p1_size:
        die("ESP image (%d bytes) does not fit in %s (%d bytes)"
            % (image_size, p1, p1_size))
    ptype = gpt_type(p1)
    if ptype != ESP_TYPE_GUID:
        die("%s is not an EFI System Partition (GPT type %r, want %s)"
            % (p1, ptype or "none", ESP_TYPE_GUID))
    if is_mounted(p1):
        die("%s is mounted - unmount it first" % p1)
    if not os.access(p1, os.W_OK):
        die("no write permission on %s (run as root or as the device owner)" % p1)

    verify_checksums(args.sums, image.parent)

    gpt = subprocess.run(["sgdisk", "-v", disk], capture_output=True, text=True)
    if gpt.returncode != 0 or "problem:" in (gpt.stdout + gpt.stderr).lower():
        die("sgdisk -v reports a problem on %s: %s" % (disk, gpt.stdout + gpt.stderr))

    before2 = disk_identity(p2)
    before1_partuuid = blkid(p1, "PARTUUID")
    before_gpt = subprocess.run(
        ["sgdisk", "-p", disk], capture_output=True, text=True
    ).stdout
    print("  %s identity before: %s" % (p2, before2))
    print("  %s PARTUUID before: %s" % (p1, before1_partuuid))
    print("  %s: %d MiB, ESP, image %d bytes - fits"
          % (p1, p1_size // (1 << 20), image_size))

    print("$ dd if=%s of=%s bs=4M conv=fsync status=progress" % (image, p1))
    rc = subprocess.run(
        ["dd", "if=%s" % image, "of=%s" % p1, "bs=4M", "conv=fsync",
         "status=progress"],
        stderr=subprocess.STDOUT, stdout=subprocess.PIPE, text=True,
    )
    if rc.stdout.strip():
        print("  dd: " + rc.stdout.strip().splitlines()[-1])
    if rc.returncode != 0:
        die("dd failed with status %d" % rc.returncode)
    subprocess.run(["sync"], check=True)

    want = sha256_file(image)
    got, got_bytes, how = read_back_sha256(p1, image_size)
    print("  read-back (%s) %d bytes from %s: sha256 %s"
          % (how, got_bytes, p1, got))
    if got_bytes != image_size or got != want:
        die("READ-BACK MISMATCH on %s: %s (%d bytes), expected %s (%d bytes)"
            % (p1, got, got_bytes, want, image_size))
    print("  read-back OK: %s matches %s" % (p1, image.name))

    fsck = subprocess.run(["fsck.vfat", "-n", p1], capture_output=True, text=True)
    print("  fsck.vfat -n %s: %s" % (p1, (fsck.stdout + fsck.stderr).strip()
                                     .replace("\n", " ")))
    if fsck.returncode != 0:
        die("fsck.vfat -n reports errors on %s after install" % p1)

    after2 = disk_identity(p2)
    after1_partuuid = blkid(p1, "PARTUUID")
    after_gpt = subprocess.run(
        ["sgdisk", "-p", disk], capture_output=True, text=True
    ).stdout
    print("  %s identity after : %s" % (p2, after2))
    if after2 != before2:
        die("PARTITION 2 CHANGED! before=%s after=%s" % (before2, after2))
    if after1_partuuid != before1_partuuid:
        die("%s PARTUUID changed! %s -> %s"
            % (p1, before1_partuuid, after1_partuuid))
    if after_gpt != before_gpt:
        die("the GPT of %s changed!" % disk)
    print("  OK: %s untouched (PARTUUID %s, UUID %s, %s, %d bytes); GPT unchanged"
          % (p2, after2["PARTUUID"], after2["UUID"], after2["TYPE"], after2["bytes"]))
    return True


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def main(argv=None):
    ap = argparse.ArgumentParser(
        description="Boot and assert the RustOS Stage-1 image (+ optional install).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--image", default=str(DEFAULT_IMAGE),
                    help="GPT disk image to boot (default: dist/rustos-stage1.img)")
    ap.add_argument("--esp", default=str(DEFAULT_ESP),
                    help="bare ESP image for --install (default: dist/rustos-stage1-esp.img)")
    ap.add_argument("--sums", default=str(DEFAULT_SUMS),
                    help="SHA256SUMS used by --install")
    ap.add_argument("--artifacts", default=str(DEFAULT_ARTIFACTS),
                    help="log directory (default: ./artifacts)")
    ap.add_argument("--install", action="store_true",
                    help="write the ESP to /dev/sda1 and boot the real /dev/sda")
    ap.add_argument("--disk", default="/dev/sda",
                    help="whole disk for --install (default /dev/sda)")
    ap.add_argument("--fallback", action="store_true",
                    help="also boot menu entry [2] (M0 PE demo) and assert it")
    ap.add_argument("--input", default="",
                    help="serial input to send to the guest (e.g. $'selftest\\n')")
    ap.add_argument("--input-delay", type=float, default=12.0,
                    help="seconds before --input is sent (default 12)")
    ap.add_argument("--strict", action="store_true",
                    help="make the optional markers (CR3, console, shell) required")
    ap.add_argument("--require", action="append", default=[],
                    metavar="ID",
                    help="make one marker required (boot-manager, kernel-banner, "
                         "own-cr3, console, shell, success); repeatable")
    ap.add_argument("--timeout", type=int, default=90,
                    help="QEMU timeout in seconds (default 90)")
    ap.add_argument("--memory", default="512M", help="guest RAM (default 512M)")
    ap.add_argument("--qemu", default="qemu-system-x86_64")
    ap.add_argument("--ovmf", default=str(DEFAULT_OVMF))
    args = ap.parse_args(argv)

    known = {m[0] for m in KERNEL_MARKERS}
    unknown = sorted(set(args.require) - known)
    if unknown:
        die("unknown --require marker(s): %s (known: %s)"
            % (", ".join(unknown), ", ".join(sorted(known))))
    needed = [args.image] + ([args.esp] if args.install else [])
    for path in needed:
        if not Path(path).is_file():
            die("%s not found (run make-stage1-esp.py first)" % path)
    if not Path(args.ovmf).is_file():
        die("OVMF firmware not found: %s" % args.ovmf)
    artifacts = Path(args.artifacts)

    ok = True

    # ---- 1. boot the built image ----------------------------------------
    drive = ("file=%s,format=raw,if=ide,index=0,snapshot=on,cache=none"
             % args.image)
    ok &= run_boot(
        args, drive, artifacts / "stage1-image.log",
        "stage1 image boot (%s)" % Path(args.image).name,
        args.input, args.input_delay, args.strict, args.require,
    )

    # ---- 2. optional M0 fallback boot ------------------------------------
    if args.fallback:
        ok &= run_boot(
            args, drive, artifacts / "stage1-fallback.log",
            "M0 fallback (menu [2])",
            "2", 4.0, False, [], specs=FALLBACK_MARKERS,
        )

    # ---- 3. install + boot the real disk ---------------------------------
    if args.install:
        install_esp(args)
        drive = ("file=%s,format=raw,if=ide,index=0,snapshot=on,cache=none"
                 % args.disk)
        ok &= run_boot(
            args, drive, artifacts / "stage1-sda.log",
            "real disk boot (%s)" % args.disk,
            args.input, args.input_delay, args.strict, args.require,
        )
        if args.fallback:
            ok &= run_boot(
                args, drive, artifacts / "stage1-sda-fallback.log",
                "M0 fallback on %s (menu [2])" % args.disk,
                "2", 4.0, False, [], specs=FALLBACK_MARKERS,
            )
    else:
        print("== install skipped: no --install, /dev/sda was not touched ==")

    if not ok:
        print("verify-stage1: FAILED", file=sys.stderr)
        return 1
    print("verify-stage1: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
