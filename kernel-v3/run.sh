#!/usr/bin/env bash
# Build kernel-v3, pack it into a GPT+FAT32 ESP image, boot QEMU+OVMF (q35)
# from that disk and drive the shell over COM1 with delayed input.
#
# The disk is a real GPT+FAT32 ESP (built by tools/mkdisk.py), so AHCI port 0
# is the FAT32 volume the kernel mounts: `dir`, `cd` and `type` read the same
# files the kernel was booted from. PS/2 input is exercised separately with a
# QEMU monitor `sendkey` of `paging`, a command the COM1 script never sends.
#
# Verifies the serial log end to end: UEFI stub, framebuffer console, the
# single rustos-cpu GDT/IDT/PIC/PIT, own CR3, heap after the switch, the
# map/read/unmap/expected-#PF proof, PIT preemption with a background thread,
# VFS mount + dir/cd/type, shell prompt and a clean ACPI shutdown (QEMU exit
# 0). A QEMU monitor socket captures a screendump into artifacts/.
set -euo pipefail
cd "$(dirname "$0")"

TARGET=x86_64-unknown-uefi
EFI=build/kernel-v3-text.efi
mkdir -p build
DISK=build/kernel-v3.img
LOG=${LOG:-serial.log}
DELAY=${SHELL_DELAY:-8}
TIMEOUT=${TIMEOUT:-60}
OVMF=${OVMF:-/usr/share/ovmf/OVMF.fd}
QEMU=${QEMU:-qemu-system-x86_64}
ARTIFACTS=artifacts
MONITOR=$ARTIFACTS/qemu-monitor.sock
SHOT=$ARTIFACTS/kernel-v3-screen.ppm

if [ "${1:-}" != "--no-build" ]; then
    cargo build --release --target "$TARGET" --features uefi
    cp "target/$TARGET/release/rustos-kernel-v3.efi" "$EFI"
fi

mkdir -p build "$ARTIFACTS"
for probe in fault hang retval; do
    as --64 --defsym "$probe=1" tools/pe_probes.S -o build/"$probe".o
    ld -mi386pep -s --no-insert-timestamp --subsystem console -e entry build/"$probe".o -o build/"$probe".exe
done
python3 tools/mkdisk.py --kernel "$EFI" -o "$DISK" --probes build
rm -f "$LOG" "$MONITOR" "$SHOT" "${SHOT%.ppm}.png"

qemu_args=(
    -machine q35
    -m 512M
    -bios "$OVMF"
    -drive "file=$DISK,format=raw,if=ide,index=0,snapshot=on"
    -net none
    -serial stdio
    -display none
    -no-reboot
    -monitor "unix:$MONITOR,server=on,wait=off"
)

# QEMU runs until the guest's ACPI S5 write. The monitor helper injects a PS/2
# command once the shell is up and captures the visible screen after the
# COM1-driven `type HELLO.TXT` has been printed.
(
    for _ in $(seq 1 100); do
        [ -S "$MONITOR" ] && break
        sleep 0.1
    done
    if [ ! -S "$MONITOR" ]; then
        exit 0
    fi
    for _ in $(seq 1 300); do
        grep -qa "shell ready" "$LOG" 2>/dev/null && break
        sleep 0.1
    done
    # PS/2 path: `paging` is sent only here, never over COM1.
    {
        for key in p a g i n g ret; do
            printf 'sendkey %s\n' "$key"
            sleep 0.15
        done
    } | socat - "UNIX-CONNECT:$MONITOR" >/dev/null 2>&1 || true
    # Wait for the COM1 stream to run the PE, then dump the screen.
    for _ in $(seq 1 300); do
        grep -qa "PE-KERNEL: demo.exe exited" "$LOG" 2>/dev/null && break
        sleep 0.1
    done
    sleep 0.2
    if [ -S "$MONITOR" ]; then
        printf 'screendump %s\n' "$SHOT" | socat - "UNIX-CONNECT:$MONITOR" >/dev/null 2>&1 || true
    fi
) &
MONITOR_PID=$!

set +e
{
    sleep "$DELAY"
    printf 'help\n'
    sleep 1
    printf 'dir\n'
    sleep 1
    printf 'cd EFI/RustOS\n'
    sleep 1
    printf 'dir\n'
    sleep 1
    printf 'type HELLO.TXT\n'
    sleep 1
    printf 'run demo.exe\n'
    sleep 1
    printf 'run fault.exe\n'
    sleep 1
    printf 'run hang.exe\n'
    sleep 5
    printf 'run handles.exe\n'
    sleep 1
    printf 'run clock.exe\n'
    sleep 1
    printf 'run native.exe\n'
    sleep 1
    printf 'run retval.exe\n'
    sleep 1
    printf 'run demo.exe\n'
    sleep 1
    printf 'mem\n'
    sleep 1
    printf 'ticks\n'
    sleep 1
    printf 'shutdown\n'
} | timeout "$TIMEOUT" "$QEMU" "${qemu_args[@]}" 2>&1 | tee "$LOG"
status=${PIPESTATUS[1]}
set -e

wait "$MONITOR_PID" || true

if [ -f "$SHOT" ] && command -v magick >/dev/null 2>&1; then
    magick "$SHOT" "${SHOT%.ppm}.png" || true
fi

if [ "$status" -eq 124 ]; then
    echo "[run.sh] QEMU was killed by the ${TIMEOUT}s timeout" >&2
fi

failed=0
require() {
    if ! grep -qa -- "$1" "$LOG"; then
        echo "[run.sh] MISSING from serial log: $1" >&2
        failed=1
    fi
}
reject() {
    if grep -qa -- "$1" "$LOG"; then
        echo "[run.sh] UNEXPECTED in serial log: $1" >&2
        failed=1
    fi
}

require "RustOS kernel-v3"
require "CONSOLE: framebuffer 1280x800"
require "CONSOLE: PS/2 keyboard ready"
require "GDT: rustos-cpu loaded"
require "IDT: 256 gates from rustos-cpu"
require "PIT: one 8254 channel 0 at 100 Hz"
require "PAGING: CR3 0x"
require "PAGING: CR3 confirmed active"
require "PAGING: heap still works after CR3 switch"
require "PAGING TEST: OK"
require "SCHED: PIT preemption"
require "SCHED: preemption OK"
require "PAGING: timer still works after CR3 switch"
# PS/2 keyboard: this command was only injected through the i8042.
require "PML4 entry(s) present"
# VFS over the boot ESP on AHCI port 0.
require 'VFS: mounted "RUSTOS" on port 0'
require "rustos> "
require "RustOS shell commands:"
require "Volume is RUSTOS"
require "Directory of /"
require "cwd is now /EFI/RustOS"
require "Directory of /EFI/RustOS"
require "hello from the kernel-v3 FAT32 volume"
require "Hello from a real PE32+ .exe running on bare metal"
require "PE-KERNEL: demo.exe exited with code 0"
require "image source: FAT32"
require "fault.exe failed: user program faulted: vector 6"
require "hang.exe stopped: time limit"
require "retval.exe exited with code 37"
require "Win64 native OK"
require "Handles OK"
require "handles.exe exited with code 0"
require "Clock OK"
require "clock.exe exited with code 0"
require "native.exe exited with code 42"
reject "image source: embedded fallback"
require "MEM: frames"
require "TICKS: pit="
require "SHUTDOWN: ACPI S5 poweroff"
reject "CPU EXCEPTION"
reject "KERNEL SELFTEST FAILED"
reject "RustOS KERNEL PANIC"
reject "no FAT32 volume mounted"
reject "PE-KERNEL: demo.exe failed"
reject "PE-KERNEL: frame imbalance"
if [[ $(grep -ac 'PE-KERNEL: demo.exe exited with code 0' "$LOG") != 2 ]]; then
    echo "[run.sh] both ring-3 runs must finish successfully" >&2
    failed=1
fi

if [ ! -s "$SHOT" ]; then
    echo "[run.sh] missing QEMU screendump: $SHOT" >&2
    failed=1
fi
if [ "$status" -ne 0 ]; then
    echo "[run.sh] QEMU exited with status $status (expected 0 after ACPI poweroff)" >&2
    failed=1
fi
if [ "$failed" -ne 0 ]; then
    echo "[run.sh] FAILED (serial log: $LOG)" >&2
    exit 1
fi

echo "[run.sh] OK: shell engine, AHCI/FAT32 VFS (dir/cd/type), own CR3, #PF test,"
echo "[run.sh]      PIT preemption, PS/2 + COM1 input, clean ACPI shutdown"
echo "[run.sh] serial log: $LOG"
echo "[run.sh] screendump: $SHOT"
