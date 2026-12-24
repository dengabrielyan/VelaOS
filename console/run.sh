#!/usr/bin/env bash
# Build and test rustos-console:
#   1. host unit tests (font, text semantics, scan code decoding, pixel layout)
#   2. `cargo check` for the UEFI target
#   3. the selftest UEFI app in headless QEMU+OVMF: GOP screen capture via
#      QEMU `screendump` and PS/2 keys injected with QEMU `sendkey`
#
# Exit status: 0 only if every step passed and QEMU shut down cleanly.
set -euo pipefail
cd "$(dirname "$0")"

echo "== 1/3 host tests =="
cargo test --quiet

echo "== 2/3 UEFI target check =="
cargo check --quiet --target x86_64-unknown-uefi

echo "== 3/3 selftest in QEMU =="
cargo build --quiet --release \
    --manifest-path selftest/Cargo.toml \
    --target x86_64-unknown-uefi
exec python3 selftest/drive_qemu.py
