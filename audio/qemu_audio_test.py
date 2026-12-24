#!/usr/bin/env python3
"""Headless QEMU/OVMF acceptance for real RustOS Intel HDA playback.

Every scenario gets a fresh temporary disk (snapshot=on), serial log and,
when applicable, its own QEMU `wav` audiodev file. No host sound server,
microphone or physical disk is opened.
"""

import argparse
import json
import math
import os
from pathlib import Path
import selectors
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import wave


def fail(message):
    raise RuntimeError(message)


class QemuRun:
    def __init__(self, argv, serial_path):
        self.argv = argv
        self.serial_path = serial_path
        self.buffer = bytearray()
        self.lock = threading.Lock()
        self.proc = subprocess.Popen(
            argv,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            bufsize=0,
        )
        with open(serial_path, "wb") as out:
            while True:
                chunk = self.proc.stdout.read(4096)
                if not chunk:
                    break
                out.write(chunk)
                out.flush()
                with self.lock:
                    self.buffer.extend(chunk)

    def wait_for(self, needle, timeout):
        if isinstance(needle, str):
            needle = needle.encode()
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self.lock:
                if needle in self.buffer:
                    return
            if self.proc.poll() is not None:
                break
            time.sleep(0.02)
        with self.lock:
            tail = bytes(self.buffer[-1800:]).decode("utf-8", "replace")
        fail(f"timed out waiting for {needle!r}; serial tail:\n{tail}")

    def send(self, data):
        self.proc.stdin.write(data.encode())
        self.proc.stdin.flush()

    def finish(self, timeout=12.0):
        self.proc.stdin.close()
        deadline = time.monotonic() + timeout
        while self.proc.poll() is None and time.monotonic() < deadline:
            time.sleep(0.05)
        if self.proc.poll() is None:
            self.proc.kill()
            fail("QEMU did not exit after ACPI shutdown")
        return self.proc.wait()


def make_disk(workspace, kernel, disk):
    tool = workspace / "kernel-v3" / "tools" / "mkdisk.py"
    result = subprocess.run(
        [sys.executable, str(tool), "--kernel", str(kernel), "-o", str(disk)],
        cwd=str(workspace),
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=90,
    )
    if result.returncode != 0:
        fail(f"mkdisk failed:\n{result.stdout}")


def read_wav(path):
    with wave.open(str(path), "rb") as source:
        params = source.getparams()
        raw = source.readframes(source.getnframes())
    if params.comptype != "NONE" or params.sampwidth != 2:
        fail(f"unexpected WAV encoding: {params}")
    samples = struct.unpack("<%dh" % (len(raw) // 2), raw)
    left = samples[0::2]
    right = samples[1::2]
    peak = max((abs(value) for value in samples), default=0)
    return params, left, right, peak


def tone_power(samples, rate, frequency, start, count):
    if count <= 0 or start + count > len(samples):
        return 0.0
    real = 0.0
    imag = 0.0
    omega = 2.0 * math.pi * frequency / rate
    for index in range(count):
        value = samples[start + index] / 32768.0
        angle = omega * index
        real += value * math.cos(angle)
        imag -= value * math.sin(angle)
    return (real * real + imag * imag) / (count * count)


def run_scenario(
    run_dir,
    workspace,
    kernel,
    qemu,
    ovmf,
    name,
    guest_config=None,
    audio=True,
    muted=False,
):
    scenario = run_dir / name
    scenario.mkdir()
    disk = scenario / "audio.img"
    serial = scenario / "serial.log"
    wav = scenario / "output.wav"
    make_disk(workspace, kernel, disk)

    argv = [
        qemu,
        "-machine",
        "q35",
        "-m",
        "512M",
        "-bios",
        str(ovmf),
        "-drive",
        f"file={disk},format=raw,if=ide,index=0,snapshot=on",
        "-net",
        "none",
        "-display",
        "none",
        "-no-reboot",
        "-serial",
        "stdio",
        "-monitor",
        "none",
    ]
    if audio:
        argv += [
            "-audiodev",
            f"wav,id=rustos_audio,path={wav},out.frequency=48000,out.channels=2,out.format=s16",
            "-device",
            "ich9-intel-hda",
            "-device",
            "hda-output,audiodev=rustos_audio",
        ]
    if guest_config:
        argv += ["-fw_cfg", f"name=opt/rustos/audio,string={guest_config}"]

    (scenario / "qemu.argv").write_text("\n".join(argv) + "\n")
    with open(scenario / "qemu.log", "wb") as qemu_log:
        proc = subprocess.Popen(
            argv,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=qemu_log,
            bufsize=0,
        )
        runner = QemuRun.__new__(QemuRun)
        runner.proc = proc
        runner.buffer = bytearray()
        runner.lock = threading.Lock()
        runner.serial_path = serial

        def reader():
            with open(serial, "wb") as out:
                while True:
                    chunk = proc.stdout.read(4096)
                    if not chunk:
                        break
                    out.write(chunk)
                    out.flush()
                    with runner.lock:
                        runner.buffer.extend(chunk)

        thread = threading.Thread(target=reader, daemon=True)
        thread.start()
        try:
            if audio:
                runner.wait_for("[audio] playback complete", 35.0)
                runner.wait_for("rustos> ", 5.0)
            else:
                runner.wait_for("[audio] NO-CARD: no Intel HDA controller", 35.0)
                runner.wait_for("rustos> ", 5.0)
            runner.send("shutdown\n")
            status = runner.finish()
            thread.join(timeout=2.0)
        except Exception:
            proc.kill()
            proc.wait()
            thread.join(timeout=2.0)
            raise

    text = serial.read_bytes().decode("utf-8", "replace")
    if status != 0:
        fail(f"{name}: QEMU exit status {status}")
    if "[audio] capture: no input stream armed" not in text and audio:
        fail(f"{name}: capture guard marker missing")
    if "KERNEL SELFTEST FAILED" in text or "PANIC" in text:
        fail(f"{name}: kernel failure in serial log")

    summary = {
        "name": name,
        "qemu_status": status,
        "serial": str(serial),
        "argv": argv,
    }
    if audio:
        if not wav.is_file():
            fail(f"{name}: WAV output was not created")
        params, left, right, peak = read_wav(wav)
        if params.framerate != 48000 or params.nchannels != 2:
            fail(f"{name}: unexpected WAV format {params}")
        if len(left) != len(right):
            fail(f"{name}: stereo channel mismatch")
        summary.update(
            {
                "wav": str(wav),
                "sample_rate": params.framerate,
                "channels": params.nchannels,
                "frames": len(left),
                "peak": peak,
                "nonzero": sum(1 for value in left if value != 0),
            }
        )
        if muted:
            if peak != 0 or any(value != 0 for value in left + right):
                fail(f"{name}: muted output is not digital silence (peak {peak})")
        else:
            if peak == 0 or len(left) < 2400:
                fail(f"{name}: no usable signal (peak {peak}, frames {len(left)})")
            # First note is 880 Hz over its first 70 ms. Check spectral energy
            # after the short fade so distortion/noise alone cannot pass.
            window_start = 480
            window_count = 2400
            fundamental = tone_power(left, 48000, 880, window_start, window_count)
            neighbours = max(
                tone_power(left, 48000, 440, window_start, window_count),
                tone_power(left, 48000, 1760, window_start, window_count),
            )
            if fundamental <= neighbours * 4.0 or fundamental <= 1e-5:
                fail(
                    f"{name}: expected 880 Hz first-note energy, "
                    f"fundamental={fundamental:.8f} neighbours={neighbours:.8f}"
                )
            summary["tone_880_power"] = fundamental
            summary["tone_neighbour_power"] = neighbours
    return summary


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--workspace", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--kernel", type=Path)
    parser.add_argument("--artifacts", type=Path)
    args = parser.parse_args()
    workspace = args.workspace.resolve()
    kernel = args.kernel or (
        workspace
        / "kernel-v3"
        / "target"
        / "x86_64-unknown-uefi"
        / "release"
        / "rustos-kernel-v3.efi"
    )
    kernel = kernel.resolve()
    if not kernel.is_file():
        fail(f"kernel not found: {kernel}")
    qemu = shutil.which("qemu-system-x86_64")
    if not qemu:
        fail("qemu-system-x86_64 not found")
    ovmf = Path(os.environ.get("OVMF", "/usr/share/ovmf/OVMF.fd"))
    if not ovmf.is_file():
        fail(f"OVMF not found: {ovmf}")

    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    if args.artifacts:
        run_dir = args.artifacts.resolve() / f"{stamp}-{os.getpid()}"
        run_dir.mkdir(parents=True)
    else:
        run_dir = Path(tempfile.mkdtemp(prefix="rustos-audio-qa-"))

    summary = {"run_dir": str(run_dir), "kernel": str(kernel), "results": []}
    volume_100_peak = None
    scenarios = [
        ("signal_volume_100", "volume=100;notify=1", True, False, (5000, 7600)),
        ("signal_volume_25", "volume=25;notify=1", True, False, (900, 2100)),
        ("muted_silence", "volume=100;mute=1;notify=1", True, True, (0, 0)),
        ("no_card", None, False, False, None),
    ]
    try:
        for name, config, audio, muted, peak_range in scenarios:
            result = run_scenario(
                run_dir, workspace, kernel, qemu, ovmf, name, config, audio, muted
            )
            if peak_range is not None and not muted:
                low, high = peak_range
                if not low <= result["peak"] <= high:
                    fail(
                        f"{name}: peak {result['peak']} outside expected {low}..={high}"
                    )
            if name == "signal_volume_100":
                volume_100_peak = result["peak"]
            if name == "signal_volume_25":
                ratio = result["peak"] / volume_100_peak
                if not 0.20 <= ratio <= 0.30:
                    fail(f"volume ratio {ratio:.3f} outside 0.20..=0.30")
                result["ratio_to_100"] = ratio
            summary["results"].append(result)
            print(
                f"PASS {name}: status={result['qemu_status']} "
                + (
                    f"peak={result['peak']} frames={result['frames']}"
                    if "peak" in result
                    else "no-card diagnostic present"
                )
            )
    finally:
        (run_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(f"ALL AUDIO SCENARIOS PASS: {run_dir}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(f"FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)
