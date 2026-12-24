#!/usr/bin/env bash
# RustOS Desktop MVP launcher.
#
#   ./run-gui.sh          build the GUI kernel and open an SDL QEMU window
#   ./run-gui.sh --test   build and run the deterministic monitor-driven test
#   ./run-gui.sh --no-build ...   reuse the existing EFI binary
#
# The disk is the same GPT+FAT32 ESP as `run.sh`, so the GUI terminal's
# `dir`/`cd`/`type` and the File Manager read a real FAT32 volume.
set -euo pipefail
cd "$(dirname "$0")"

TARGET=x86_64-unknown-uefi
EFI=build/kernel-v3-gui.efi
mkdir -p build
DISK=build/kernel-v3-gui.img
OVMF=${OVMF:-/usr/share/ovmf/OVMF.fd}
QEMU=${QEMU:-qemu-system-x86_64}
MODE=${1:-interactive}
if [ "$MODE" = "--no-build" ]; then
    MODE=${2:-interactive}
    NO_BUILD=1
else
    NO_BUILD=0
fi

if [ "$NO_BUILD" -eq 0 ]; then
    cargo build --release --target "$TARGET" --features uefi,gui
    cp "target/$TARGET/release/rustos-kernel-v3.efi" "$EFI"
fi

mkdir -p build artifacts
python3 tools/mkdisk.py --kernel "$EFI" -o "$DISK"

if [ "$MODE" = "--test" ] || [ "$MODE" = "test" ]; then
    exec python3 tools/gui_test.py
fi

source ../vm/display.sh
source ../vm/network.sh
source ../vm/capture.sh
source ../vm/audio.sh
source ../vm/home.sh
source ../vm/exchange.sh
exec "$QEMU" \
    -machine q35 \
    -m 512M \
    -bios "$OVMF" \
    -drive "file=$DISK,format=raw,if=ide,index=0,snapshot=on" \
    "${RUSTOS_NET_ARGS[@]}" \
    "${RUSTOS_CAPTURE_ARGS[@]}" \
    "${RUSTOS_AUDIO_ARGS[@]}" \
    -serial stdio \
    "${RUSTOS_HOME_ARGS[@]}" "${RUSTOS_SHARE_ARGS[@]}" \
    "${RUSTOS_POINTER_ARGS[@]}" -display "$RUSTOS_DISPLAY" \
    -no-reboot
