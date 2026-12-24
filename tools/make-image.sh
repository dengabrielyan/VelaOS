#!/usr/bin/env bash
# make-image.sh - build the RustOS bootable disk image from the real
# artifacts when they exist (boot-menu, rustos-boot), otherwise from the
# placeholder UEFI hello app so the image is still bootable for validation.
#
# Outputs (in ./dist):
#   rustos.img           64 MiB GPT disk with one FAT32 ESP (boot as hard disk)
#   rustos.img.sha256
#   rustos-esp.img       the bare FAT32 ESP (63 MiB, for dd onto /dev/sda1)
#   rustos-esp.img.sha256
#   manifest.env         resolved source files (used by stage-external.sh)
#
# Extra arguments are passed to mkdisk.py, e.g.:
#   ./make-image.sh --size 128M
#   ./make-image.sh --boot-menu /path/to/boot-menu.efi --os /path/to/rustos-boot.efi
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
dist="$here/dist"
size=${RUSTOS_IMAGE_SIZE:-64M}

mkdir -p -- "$dist"

python3 "$here/mkdisk.py" \
    -o "$dist/rustos.img" \
    --esp-only "$dist/rustos-esp.img" \
    --manifest "$dist/manifest.env" \
    --payload-dir "$dist/payload" \
    --size "$size" \
    "$@"

(
    cd -- "$dist"
    sha256sum rustos.img     > rustos.img.sha256
    sha256sum rustos-esp.img > rustos-esp.img.sha256
)

cat <<EOF

Built:
  $dist/rustos.img
  $dist/rustos-esp.img

Boot the raw image as a hard disk in QEMU + OVMF:

  timeout 25 qemu-system-x86_64 -machine q35 -m 256M \\
    -bios /usr/share/ovmf/OVMF.fd \\
    -drive file=$dist/rustos.img,format=raw,if=ide,index=0 \\
    -net none -serial stdio -display none -no-reboot

Stage to the external disk:
  $here/stage-external.sh
EOF
