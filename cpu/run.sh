#!/bin/sh
# Build the rustos-cpu selftest, stage it as EFI/BOOT/BOOTX64.EFI on a FAT
# ESP directory and boot it in QEMU with OVMF.
set -eu
cd "$(dirname "$0")"

TARGET=x86_64-unknown-uefi

cargo build --release --target "$TARGET" --manifest-path selftest/Cargo.toml

mkdir -p esp/EFI/BOOT
cp "selftest/target/$TARGET/release/rustos-cpu-selftest.efi" esp/EFI/BOOT/BOOTX64.EFI

# QEMU also exits with status 0 after a guest panic or a triple fault.
# Require positive evidence from each thread and the final verdict.
log=$(mktemp)
trap 'rm -f "$log"' EXIT
status=0
timeout 25 qemu-system-x86_64 -machine q35 -m 256M -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 -net none \
  -serial stdio -display none -no-reboot >"$log" 2>&1 || status=$?
cat "$log"
[ "$status" -eq 0 ] || exit "$status"
for thread in A B C; do
    grep -Fq "[thread $thread] XMM0/XMM15, MXCSR and DF preserved across IRQ0" "$log"
done
grep -Fq 'CPU SELFTEST OK' "$log"
