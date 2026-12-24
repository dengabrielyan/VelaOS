#!/usr/bin/env bash
# Build the multithreaded RustOS kernel as a UEFI application, stage it as the
# removable-media boot application on a FAT ESP directory, and boot it in
# QEMU+OVMF.
#
# Serial output goes to stdout. Exit status is QEMU's (0 after the kernel
# powers the machine off), 124 if the 40-second timeout killed it, or a
# build/staging error.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release --target x86_64-unknown-uefi

ESP=esp
EFI=target/x86_64-unknown-uefi/release/rustos-kernel-mt.efi

rm -rf "$ESP"
mkdir -p "$ESP/EFI/BOOT"
cp "$EFI" "$ESP/EFI/BOOT/BOOTX64.EFI"

exec timeout 40 qemu-system-x86_64 \
    -machine q35 -m 512M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
    -net none \
    -serial stdio \
    -display none \
    -no-reboot
