#!/usr/bin/env bash
# Build the RustOS kernel v0.2 UEFI application, stage it as the removable-media
# boot application on a FAT ESP directory, boot it in QEMU+OVMF and drive the
# persistent serial shell with delayed input.
#
#   ./run.sh                         # help/paging/mem/ticks/shutdown
#   SHELL_INPUT=$'ticks\nshutdown\n' ./run.sh
#   SELFTEST=1 ./run.sh              # shell 'selftest' (checks + poweroff)
#   NO_INPUT=1 ./run.sh              # just boot; Ctrl-A X / timeout to stop
#
# Serial output is tee'd to serial.log. Exit status is 0 only when QEMU
# exited 0 (ACPI poweroff) and every expected marker is in the log.
set -euo pipefail
cd "$(dirname "$0")"

TARGET=x86_64-unknown-uefi
EFI=target/$TARGET/release/rustos-kernel-v2.efi
ESP=esp
LOG=${LOG:-serial.log}
DELAY=${SHELL_DELAY:-8}
TIMEOUT=${TIMEOUT:-45}
OVMF=${OVMF:-/usr/share/ovmf/OVMF.fd}
QEMU=${QEMU:-qemu-system-x86_64}

if [ "${1:-}" != "--no-build" ]; then
    cargo build --release --target "$TARGET" --features uefi
fi

mkdir -p "$ESP/EFI/BOOT"
cp "$EFI" "$ESP/EFI/BOOT/BOOTX64.EFI"

qemu_args=(
    -machine q35
    -m 512M
    -bios "$OVMF"
    -drive "format=raw,file=fat:rw:$ESP,if=ide,index=0"
    -net none
    -serial stdio
    -display none
    -no-reboot
)

status=0
if [ -n "${NO_INPUT:-}" ]; then
    set +e
    timeout "$TIMEOUT" "$QEMU" "${qemu_args[@]}" 2>&1 | tee "$LOG"
    status=${PIPESTATUS[0]}
    set -e
    # Boot-only mode: the timeout is the expected way to stop.
    if [ "$status" -eq 124 ]; then
        echo "[run.sh] boot-only run stopped by the ${TIMEOUT}s timeout (expected)"
        exit 0
    fi
    exit "$status"
else
    if [ -n "${SELFTEST:-}" ]; then
        INPUT=${SHELL_INPUT:-$'selftest\n'}
    else
        INPUT=${SHELL_INPUT:-$'help\npaging\nmem\nticks\nshutdown\n'}
    fi
    # Delayed input: the guest must be inside the shell before the bytes
    # arrive (OVMF itself and the kernel boot take a few seconds). The pipe is
    # closed after the last command, which QEMU tolerates.
    set +e
    { sleep "$DELAY"; printf '%s' "$INPUT"; } \
        | timeout "$TIMEOUT" "$QEMU" "${qemu_args[@]}" 2>&1 | tee "$LOG"
    status=${PIPESTATUS[1]}
    set -e
fi

if [ "$status" -eq 124 ]; then
    echo "[run.sh] QEMU was killed by the ${TIMEOUT}s timeout" >&2
fi

require() {
    if ! grep -qa "$1" "$LOG"; then
        echo "[run.sh] MISSING from serial log: $1" >&2
        failed=1
    fi
}

failed=0
require "PAGING: CR3 0x"                 # kernel owns CR3 (old -> new printed)
require "PAGING: CR3 confirmed active"
require "PAGING TEST: OK"                # map/write/read/unmap/#PF proof
require "PAGING: timer still works"      # interrupts after the CR3 switch
require "rustos> "                      # the shell prompt
if [ -n "${SELFTEST:-}" ]; then
    require "SELFTEST: frame alloc"
    require "SELFTEST: heap"
    require "SELFTEST: timer advanced"
    require "KERNEL SELFTEST OK"
else
    require "commands:"                 # help output
    require "MEM: frames"
    require "TICKS: "
fi
require "SHUTDOWN: ACPI S5 poweroff"     # clean shutdown command

if [ "$status" -ne 0 ]; then
    echo "[run.sh] QEMU exited with status $status (expected 0 after ACPI poweroff)" >&2
    failed=1
fi
if [ "$failed" -ne 0 ]; then
    echo "[run.sh] FAILED (serial log: $LOG)" >&2
    exit 1
fi

echo "[run.sh] OK: CR3 owned, mapping test OK, shell commands answered, clean poweroff (QEMU exit 0)"
