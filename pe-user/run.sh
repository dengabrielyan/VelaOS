#!/usr/bin/env bash
# Build the PE-at-CPL3 selftest, install it as the default boot entry of a FAT
# ESP directory and boot it in QEMU with OVMF. Serial output goes to stdout.
# Exit status is QEMU's, or 124 on timeout.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$here"

cargo build --manifest-path selftest/Cargo.toml --target x86_64-unknown-uefi --release

mkdir -p esp/EFI/BOOT
cp selftest/target/x86_64-unknown-uefi/release/selftest.efi esp/EFI/BOOT/BOOTX64.EFI

exec timeout 30 qemu-system-x86_64 \
    -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
    -net none \
    -serial stdio \
    -display none \
    -no-reboot
