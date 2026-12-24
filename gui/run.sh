#!/usr/bin/env bash
# Build and run the RustOS GUI selftest.
#
#   ./run.sh          interactive desktop in a GTK QEMU window
#   ./run.sh --test   headless automated test with screendump verification
#   TEST=1 ./run.sh   same as --test
#
# Exit status: 0 only if every step passed and QEMU shut down cleanly.
set -euo pipefail
cd "$(dirname "$0")"

TEST_MODE=0
if [[ "${1:-}" == "--test" || "${TEST:-0}" == "1" ]]; then
    TEST_MODE=1
fi

echo "== 1/3 host tests =="
cargo test --quiet

echo "== 2/3 UEFI target check =="
cargo check --quiet --target x86_64-unknown-uefi

echo "== 3/3 build selftest UEFI application =="
cargo build --quiet --release \
    --manifest-path selftest/Cargo.toml \
    --target x86_64-unknown-uefi
mkdir -p selftest/esp/EFI/BOOT artifacts
cp selftest/target/x86_64-unknown-uefi/release/rustos-gui-selftest.efi \
    selftest/esp/EFI/BOOT/BOOTX64.EFI

if [[ "$TEST_MODE" == 1 ]]; then
    exec python3 selftest/drive_qemu.py
fi

echo "== interactive QEMU (GTK): poke the desktop, Ctrl+Q in the guest quits =="
exec qemu-system-x86_64 \
    -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:selftest/esp,if=ide,index=0 \
    -net none \
    -display gtk,gl=off \
    -serial file:artifacts/serial-interactive.log \
    -monitor none \
    -no-reboot
