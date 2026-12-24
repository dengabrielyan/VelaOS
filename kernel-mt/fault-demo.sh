#!/usr/bin/env bash
# Build the multithreaded kernel with the optional #UD demo and boot it in
# QEMU+OVMF. The rustos-cpu exception handler prints the register frame; the
# demo's fatal hook then powers the machine off so QEMU exits 0.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release --target x86_64-unknown-uefi --features fault-demo

ESP=esp-fault
EFI=target/x86_64-unknown-uefi/release/rustos-kernel-mt.efi

rm -rf "$ESP"
mkdir -p "$ESP/EFI/BOOT"
cp "$EFI" "$ESP/EFI/BOOT/BOOTX64.EFI"

exec timeout 40 qemu-system-x86_64 \
    -machine q35 -m 512M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:esp-fault,if=ide,index=0 \
    -net none \
    -serial stdio \
    -display none \
    -no-reboot
