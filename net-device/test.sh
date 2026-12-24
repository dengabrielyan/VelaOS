#!/usr/bin/env bash
# Host unit tests, UEFI-target check and vm/network.sh contract checks.
set -euo pipefail
cd "$(dirname "$0")"

echo "== host unit tests =="
cargo test --quiet

echo "== UEFI target check =="
cargo check --quiet --target x86_64-unknown-uefi

echo "== vm/network.sh contract =="
./test-network.sh

echo "test.sh: OK"
