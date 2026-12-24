#!/usr/bin/env bash
# Build the FAT32 test disk and the self-test, then boot it in QEMU + OVMF.
#
#   ./run.sh              # full build + boot
#   ./run.sh --no-build   # reuse esp/ and build/test.img
#
# The ESP (boot disk) is QEMU's vvfat view of esp/ on IDE index 0; the FAT32
# test image is the second AHCI/SATA drive on IDE index 1. The self-test scans
# every AHCI port and picks the disk carrying /SENTINEL.TXT.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
cd "$SCRIPT_DIR"

QEMU=${QEMU:-qemu-system-x86_64}
OVMF=${OVMF:-/usr/share/ovmf/OVMF.fd}
TIMEOUT=${TIMEOUT:-60}
TARGET=x86_64-unknown-uefi
LOG=build/serial.log

mkdir -p build esp/EFI/BOOT

if [ "${1:-}" != "--no-build" ]; then
    echo "[run.sh] building the FAT32 test disk"
    python3 mktestdisk.py --image build/test.img --manifest build/testdisk.env
    # Independent check of the generated filesystem when dosfstools exists.
    if command -v fsck.vfat >/dev/null; then
        fsck.vfat -n build/test.img
    fi

    # shellcheck disable=SC1091
    . build/testdisk.env
    echo "[run.sh] marker FNV1a64: $TEST_KERNEL_FNV"

    echo "[run.sh] building the self-test for $TARGET"
    RUSTOS_STORAGE_EXPECTED_FNV="$TEST_KERNEL_FNV" \
        cargo build --release --target "$TARGET" -p storage-selftest

    cp "target/$TARGET/release/storage-selftest.efi" esp/EFI/BOOT/BOOTX64.EFI
fi

echo "[run.sh] ESP: $(ls -l esp/EFI/BOOT/BOOTX64.EFI | awk '{print $5}') bytes"
echo "[run.sh] test disk: $(ls -l build/test.img | awk '{print $5}') bytes"
echo "[run.sh] booting QEMU (timeout ${TIMEOUT}s)"

set +e
timeout "$TIMEOUT" "$QEMU" \
    -machine q35 -m 256M \
    -bios "$OVMF" \
    -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
    -drive file=build/test.img,format=raw,if=ide,index=1 \
    -net none \
    -serial stdio \
    -display none \
    -no-reboot 2>&1 | tee "$LOG"
status=${PIPESTATUS[0]}
set -e

if [ "$status" -eq 124 ]; then
    echo "[run.sh] QEMU did not exit within ${TIMEOUT}s" >&2
fi
if ! grep -q "STORAGE SELFTEST OK" "$LOG"; then
    echo "[run.sh] FAILED: 'STORAGE SELFTEST OK' not found in $LOG" >&2
    exit 1
fi
if [ "$status" -ne 0 ]; then
    echo "[run.sh] FAILED: QEMU exit status $status" >&2
    exit 1
fi
echo "[run.sh] OK: QEMU exited 0 and the self-test reported success"
