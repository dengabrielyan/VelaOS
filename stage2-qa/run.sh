#!/usr/bin/env bash
# Build the RustOS Stage-2 GUI ESP and verify it in QEMU+OVMF.
#
#   ./run.sh                          build + auto verification (GUI if the
#                                     kernel has a GUI, console otherwise)
#   ./run.sh --mode gui --strict-pixels   full GUI acceptance
#   ./run.sh --fallback               also boot the M0 fallback (menu [2])
#   ./run.sh --install --mode gui     write /dev/sda1 and boot the real disk
#                                     (refused unless the kernel is GUI-ready)
#   ./run.sh --no-build --mode gui    verify the image already in dist/
#
# Every argument after the ones consumed here is passed to
# verify-stage2.py; the build step is make-stage2-esp.py (no arguments).
set -euo pipefail
cd "$(dirname "$0")"

BUILD=1
ARGS=()
for arg in "$@"; do
    case "$arg" in
        --no-build) BUILD=0 ;;
        *) ARGS+=("$arg") ;;
    esac
done

if [[ "$BUILD" == 1 ]]; then
    echo "== 1/2 build: make-stage2-esp.py =="
    ./make-stage2-esp.py
fi

echo "== 2/2 verify: verify-stage2.py ${ARGS[*]:-} =="
exec ./verify-stage2.py "${ARGS[@]}"
