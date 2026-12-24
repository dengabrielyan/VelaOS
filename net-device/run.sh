#!/usr/bin/env bash
# Reproduce host/script checks, UEFI selftest build and autonomous QEMU e1000 run.
set -euo pipefail
cd "$(dirname "$0")"

./test.sh

echo "== building UEFI selftest (release) =="
cargo build --quiet --release \
    --manifest-path selftest/Cargo.toml \
    --target x86_64-unknown-uefi

echo "== autonomous QEMU q35 + OVMF e1000/user-NAT smoke =="
exec python3 selftest/drive_qemu.py
