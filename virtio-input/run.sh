#!/usr/bin/env bash
# Full reproduction: host/UEFI checks, UEFI selftest build, then two live
# QEMU+OVMF runs (virtio-tablet-pci present, and tablet absent).
set -euo pipefail
cd "$(dirname "$0")"

./test.sh

echo "== building UEFI selftest (release) =="
cargo build --quiet --release \
    --manifest-path selftest/Cargo.toml \
    --target x86_64-unknown-uefi

echo "== live QEMU q35 + OVMF selftest =="
exec python3 selftest/drive_qemu.py
