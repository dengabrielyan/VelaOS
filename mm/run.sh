#!/usr/bin/env bash
# Build the UEFI selftest, put it on a FAT ESP directory and boot it in
# QEMU with OVMF. Serial output goes to the terminal.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
esp="$here/selftest/esp"

cargo build --release --manifest-path "$here/selftest/Cargo.toml" \
    --target x86_64-unknown-uefi

mkdir -p "$esp/EFI/BOOT"
cp "$here/selftest/target/x86_64-unknown-uefi/release/mm-selftest.efi" \
    "$esp/EFI/BOOT/BOOTX64.EFI"

exec timeout 25 qemu-system-x86_64 \
    -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:"$esp",if=ide,index=0 \
    -net none -serial stdio -display none -no-reboot
