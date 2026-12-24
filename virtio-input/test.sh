#!/usr/bin/env bash
# Host unit tests plus UEFI-target compilation check for rustos-virtio-input.
set -euo pipefail
cd "$(dirname "$0")"

echo "== host unit tests =="
cargo test --quiet

echo "== UEFI target check =="
cargo check --quiet --target x86_64-unknown-uefi

echo "test.sh: OK"
