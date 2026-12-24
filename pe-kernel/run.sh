#!/usr/bin/env bash
# Build the `rustos-pe-kernel` UEFI selftest, stage it on a FAT ESP directory
# and boot it in QEMU with OVMF. Serial output goes to stdout; QEMU's exit
# status is the script's exit status (0 after the guest's ACPI S5 shutdown),
# or 124 when the timeout fires.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$here"

cargo build --offline --manifest-path selftest/Cargo.toml --target x86_64-unknown-uefi --release

mkdir -p selftest/esp/EFI/BOOT
cp selftest/target/x86_64-unknown-uefi/release/selftest.efi selftest/esp/EFI/BOOT/BOOTX64.EFI

exec timeout 30 qemu-system-x86_64 \
    -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:selftest/esp,if=ide,index=0 \
    -net none \
    -serial stdio \
    -display none \
    -no-reboot
