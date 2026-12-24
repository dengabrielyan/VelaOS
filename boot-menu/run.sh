#!/usr/bin/env bash
# Build rustos-bootmenu, stage a vvfat ESP and run it in QEMU+OVMF.
#
#   ./run.sh                      # auto-boot [1] after the 5 s countdown
#   BOOTMENU_INPUT=2 ./run.sh      # send '2' (reboot) after BOOTMENU_DELAY s
#   BOOTMENU_INPUT=$'\r' ./run.sh  # send Enter (boot [1])
#
# The payload placeholder is the uefi-hello app from work/proto/uefi-hello.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
cd "$SCRIPT_DIR"

REPO_ROOT=$(cd ../../.. && pwd)
PLACEHOLDER="$REPO_ROOT/work/proto/uefi-hello/target/x86_64-unknown-uefi/release/uefi-hello.efi"
OVMF=${OVMF:-/usr/share/ovmf/OVMF.fd}
QEMU=${QEMU:-qemu-system-x86_64}

if [ "${1:-}" != "--no-build" ]; then
    cargo build --release
fi

if [ ! -f "$PLACEHOLDER" ]; then
    echo "run.sh: missing placeholder payload: $PLACEHOLDER" >&2
    echo "run.sh: build it with: (cd \"$REPO_ROOT/work/proto/uefi-hello\" && cargo build --release)" >&2
    exit 1
fi

mkdir -p esp/EFI/BOOT esp/EFI/RustOS
cp target/x86_64-unknown-uefi/release/rustos-bootmenu.efi esp/EFI/BOOT/BOOTX64.EFI
cp "$PLACEHOLDER" esp/EFI/RustOS/rustos-boot.efi

qemu_args=(
    -machine q35
    -m 256M
    -bios "$OVMF"
    -drive format=raw,file=fat:rw:esp,if=ide,index=0
    -net none
    -serial stdio
    -display none
    -no-reboot
)

status=0
if [ -n "${BOOTMENU_INPUT:-}" ]; then
    ( sleep "${BOOTMENU_DELAY:-5}"; printf '%s' "$BOOTMENU_INPUT" ) |
        timeout 30 "$QEMU" "${qemu_args[@]}" || status=$?
else
    timeout 30 "$QEMU" "${qemu_args[@]}" || status=$?
fi

if [ "$status" -eq 124 ]; then
    echo "[run.sh] QEMU stopped by the 30 s timeout" >&2
fi
exit "$status"
