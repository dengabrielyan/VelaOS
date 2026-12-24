#!/usr/bin/env bash
# Build rustos-bootmenu-next, stage a vvfat ESP and run it in QEMU+OVMF.
#
#   ./run.sh                          # default [1] (kernel) after 5 s
#   BOOTMENU_INPUT=2 ./run.sh         # send '2' after BOOTMENU_DELAY s (M0 demo)
#   BOOTMENU_INPUT=$'\r' ./run.sh     # Enter -> kernel
#   KERNEL=/path/kernel.efi ./run.sh  # use another kernel.efi
#
# Placeholder payloads: work/proto/uefi-hello (kernel.efi) and the existing
# outputs/rustos/rustos-boot binary (rustos-boot.efi).
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
cd "$SCRIPT_DIR"

REPO_ROOT=$(cd ../../.. && pwd)
KERNEL=${KERNEL:-$REPO_ROOT/work/proto/uefi-hello/target/x86_64-unknown-uefi/release/uefi-hello.efi}
M0=${M0:-$REPO_ROOT/outputs/rustos/rustos-boot/target/x86_64-unknown-uefi/release/rustos-boot.efi}
OVMF=${OVMF:-/usr/share/ovmf/OVMF.fd}
QEMU=${QEMU:-qemu-system-x86_64}
TIMEOUT=${TIMEOUT:-30}

if [ "${1:-}" != "--no-build" ]; then
    cargo build --release
fi

for payload in "$KERNEL" "$M0"; do
    if [ ! -f "$payload" ]; then
        echo "run.sh: missing payload: $payload" >&2
        exit 1
    fi
done

mkdir -p esp/EFI/BOOT esp/EFI/RustOS
cp target/x86_64-unknown-uefi/release/rustos-bootmenu-next.efi esp/EFI/BOOT/BOOTX64.EFI
cp "$KERNEL" esp/EFI/RustOS/kernel.efi
cp "$M0" esp/EFI/RustOS/rustos-boot.efi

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
        timeout "$TIMEOUT" "$QEMU" "${qemu_args[@]}" || status=$?
else
    timeout "$TIMEOUT" "$QEMU" "${qemu_args[@]}" || status=$?
fi

if [ "$status" -eq 124 ]; then
    echo "[run.sh] QEMU stopped by the ${TIMEOUT} s timeout" >&2
fi
exit "$status"
