#!/usr/bin/env bash
# Build the kernel with the deliberate-fault demo and verify that the real
# exception handlers for #UD, #DE, #GP, #PF (with CR2) and #DF run.
#
# This is a separate build/boot from run.sh: the normal self-test never faults.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release --features fault-demo

ESP=esp-fault
EFI=target/x86_64-unknown-uefi/release/rustos-kernel.efi
LOG=$(mktemp)

rm -rf "$ESP"
mkdir -p "$ESP/EFI/BOOT"
cp "$EFI" "$ESP/EFI/BOOT/BOOTX64.EFI"

set +e
timeout 30 qemu-system-x86_64 \
    -machine q35 -m 512M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:"$ESP",if=ide,index=0 \
    -net none \
    -serial stdio \
    -display none \
    -no-reboot | tee "$LOG"
status=${PIPESTATUS[0]}
set -e

if [ "$status" -ne 0 ]; then
    echo "fault-demo: qemu exited with $status" >&2
    exit 1
fi

# OVMF emits ANSI escapes before our output; strip them before matching.
CLEAN=$(sed -e 's/\x1b\[[0-9;?=]*[a-zA-Z]//g' "$LOG")

for marker in \
    "EXCEPTION 6 (#UD" \
    "EXCEPTION 0 (#DE" \
    "EXCEPTION 13 (#GP" \
    "EXCEPTION 14 (#PF" \
    "CR2 (faulting address)" \
    "EXCEPTION 8 (#DF" \
    "FAULT DEMO COMPLETE"; do
    if ! grep -qF "$marker" <<<"$CLEAN"; then
        echo "fault-demo: missing expected output: $marker" >&2
        exit 1
    fi
done

echo "fault-demo: OK (all five exception handlers verified)"
