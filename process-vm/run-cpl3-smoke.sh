#!/usr/bin/env bash
# Standalone UEFI/QEMU proof that ProcessVm user pages enforce guard, RO and
# NX protections with real CPL3 hardware #PF, recovery and a next process.
#
# Safety boundaries: builds inside process-vm/, uses one unique mktemp dir,
# fat:ro ESP, snapshot=on, -display none, -net none; never touches physical
# disks, /dev/sd*, external volumes or shared VM artifacts.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/rustos-process-vm-cpl3.XXXXXX")"
cleanup() {
    rm -rf -- "$tmp"
}
trap cleanup EXIT

esp="$tmp/esp"
mkdir -p "$esp/EFI/BOOT"

cargo build --release \
    --manifest-path "$here/uefi-cpl3-smoke/Cargo.toml" \
    --target x86_64-unknown-uefi

cp "$here/uefi-cpl3-smoke/target/x86_64-unknown-uefi/release/process-vm-uefi-cpl3-smoke.efi" \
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
    echo "CPL3 UEFI SMOKE: QEMU exited with status $qemu_status" >&2
fi
if ! grep -q "PROCESS-VM CPL3 SMOKE OK" "$log"; then
    echo "CPL3 UEFI SMOKE: missing success marker" >&2
    exit 1
fi
if grep -q "PROCESS-VM CPL3 SMOKE FAIL" "$log"; then
    echo "CPL3 UEFI SMOKE: failure marker present" >&2
    exit 1
fi
