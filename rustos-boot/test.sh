#!/usr/bin/env bash
# Run the host-side parser tests (Linux target, not the UEFI target).
set -euo pipefail
cd "$(dirname "$0")/host-tests"
exec cargo test --target x86_64-unknown-linux-gnu
