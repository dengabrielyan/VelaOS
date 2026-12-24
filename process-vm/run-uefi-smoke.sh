#!/usr/bin/env bash
# Standalone UEFI/QEMU smoke test for rustos-process-vm.
#
# Safety boundaries:
#   * builds and writes only inside process-vm/ and one unique mktemp dir;
#   * uses its own temporary ESP directory and OVMF firmware;
#   * QEMU runs with -display none, -net none and snapshot=on;
#   * never touches physical disks, /dev/sd*, external volumes or the desktop.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/rustos-process-vm-smoke.XXXXXX")"
cleanup() {
    rm -rf -- "$tmp"
}
trap cleanup EXIT

esp="$tmp/esp"
mkdir -p "$esp/EFI/BOOT"

cargo build --release \
    --manifest-path "$here/uefi-smoke/Cargo.toml" \
    --target x86_64-unknown-uefi

cp "$here/uefi-smoke/target/x86_64-unknown-uefi/release/process-vm-uefi-smoke.efi" \
    "$esp/EFI/BOOT/BOOTX64.EFI"

ovmf="/usr/share/ovmf/OVMF.fd"
if [[ ! -f "$ovmf" ]]; then
    ovmf="/usr/share/OVMF/OVMF_CODE_4M.fd"
fi

log="$tmp/serial.log"
set +e
timeout 40 qemu-system-x86_64 \
    -machine q35 -m 256M \
    -bios "$ovmf" \
    -drive format=raw,file=fat:ro:"$esp",if=ide,index=0,snapshot=on \
    -net none -serial stdio -display none -no-reboot \
    >"$log" 2>&1
qemu_status=$?
set -e

cat "$log"

if [[ $qemu_status -ne 0 ]]; then
    echo "PROCESS-VM UEFI SMOKE: QEMU exited with status $qemu_status" >&2
fi
if ! grep -q "PROCESS-VM UEFI SMOKE OK" "$log"; then
    echo "PROCESS-VM UEFI SMOKE: missing success marker" >&2
    exit 1
fi
if grep -q "PROCESS-VM UEFI SMOKE FAIL" "$log"; then
    echo "PROCESS-VM UEFI SMOKE: failure marker present" >&2
    exit 1
fi
