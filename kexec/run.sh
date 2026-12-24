#!/usr/bin/env bash
# Build the post-UEFI selftest, stage it on a FAT ESP and boot it in QEMU+OVMF.
# Serial output (COM1) goes to stdout. Exit status is QEMU's, or 124 on timeout.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --manifest-path selftest/Cargo.toml --release --target x86_64-unknown-uefi

mkdir -p esp/EFI/BOOT
cp selftest/target/x86_64-unknown-uefi/release/rustos-kexec-selftest.efi \
    esp/EFI/BOOT/BOOTX64.EFI

exec timeout 30 qemu-system-x86_64 \
    -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
    -net none \
    -serial stdio \
    -display none \
    -no-reboot
