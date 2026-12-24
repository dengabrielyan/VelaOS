#!/usr/bin/env bash
# Host unit tests plus the UEFI-target compilation check.
set -euo pipefail
cd "$(dirname "$0")"
# Resource policy: at most one heavy process and two Cargo jobs.
export CARGO_BUILD_JOBS=2

echo "== host unit tests =="
nice -n 10 cargo test --quiet

echo "== UEFI target check =="
nice -n 10 cargo check --quiet --target x86_64-unknown-uefi

echo "test.sh: OK"
