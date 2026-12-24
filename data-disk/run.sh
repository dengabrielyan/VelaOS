#!/usr/bin/env bash
# Reproduce all checks: host tests, UEFI build, autonomous QEMU smoke.
set -euo pipefail
cd "$(dirname "$0")"
# Keep the sequential policy even when the script is invoked directly.
export CARGO_BUILD_JOBS=2

./test.sh

echo "== building UEFI selftest (release) =="
nice -n 10 cargo build --quiet --release \
    --manifest-path selftest/Cargo.toml \
    --target x86_64-unknown-uefi

echo "== autonomous QEMU q35 + OVMF smoke =="
exec python3 selftest/drive_qemu.py
