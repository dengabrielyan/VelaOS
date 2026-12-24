#!/usr/bin/env bash
# make-kernel-image.sh - package the boot-next chain into a bootable GPT disk.
#
# Builds EFI/BOOT/BOOTX64.EFI from this crate and packs:
#   EFI/RustOS/kernel.efi      RustOS kernel (--kernel PATH, or the real
#                             outputs/rustos/kernel artifact when it exists,
#                             otherwise the uefi-hello placeholder)
#   EFI/RustOS/rustos-boot.efi M0 PE demo loader
#   EFI/RustOS/demo.exe       Windows PE demo payload
#
# Outputs in ./dist:
#   rustos-kernel.img        64 MiB GPT disk with one FAT32 ESP
#   rustos-kernel.img.sha256
#   rustos-kernel-esp.img     bare FAT32 ESP (for dd onto a partition)
#   rustos-kernel-esp.img.sha256
#   SHA256SUMS                all of the above
#   manifest.env              resolved source files
#   payload/                  the EFI tree exactly as packed into the ESP
#
# Usage:
#   ./make-kernel-image.sh
#   ./make-kernel-image.sh --kernel /path/to/rustos-kernel.efi
#   ./make-kernel-image.sh --size 128M --no-build
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(cd -- "$here/../../.." && pwd)
dist="$here/dist"
size=${RUSTOS_IMAGE_SIZE:-64M}

kernel=""
boot_menu=""
m0=""
demo=""
build=1

usage() {
    sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --kernel)    kernel=${2:?--kernel needs a path}; shift 2 ;;
        --kernel=*)  kernel=${1#*=}; shift ;;
        --size)      size=${2:?--size needs a value}; shift 2 ;;
        --size=*)    size=${1#*=}; shift ;;
        --boot-menu) boot_menu=${2:?--boot-menu needs a path}; shift 2 ;;
        --boot-menu=*) boot_menu=${1#*=}; shift ;;
        --m0)        m0=${2:?--m0 needs a path}; shift 2 ;;
        --m0=*)      m0=${1#*=}; shift ;;
        --demo)      demo=${2:?--demo needs a path}; shift 2 ;;
        --demo=*)    demo=${1#*=}; shift ;;
        --no-build)  build=0; shift ;;
        -h|--help)   usage; exit 0 ;;
        *) echo "make-kernel-image.sh: unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

placeholder="$root/work/proto/uefi-hello/target/x86_64-unknown-uefi/release/uefi-hello.efi"

if [ "$build" -eq 1 ]; then
    ( cd "$here" && cargo build --release )
fi

boot_menu=${boot_menu:-$here/target/x86_64-unknown-uefi/release/rustos-bootmenu-next.efi}
if [ -z "$kernel" ]; then
    real_kernel="$root/outputs/rustos/kernel/target/x86_64-unknown-uefi/release/rustos-kernel.efi"
    if [ -f "$real_kernel" ]; then
        kernel=$real_kernel
    else
        kernel=$placeholder
        echo "make-kernel-image.sh: real kernel not found at" >&2
        echo "  $real_kernel" >&2
        echo "  using placeholder: $placeholder" >&2
    fi
fi
m0=${m0:-$root/outputs/rustos/rustos-boot/target/x86_64-unknown-uefi/release/rustos-boot.efi}
demo=${demo:-$root/outputs/rustos/fixtures/demo.exe}

for pair in \
    "boot menu:$boot_menu" \
    "kernel:$kernel" \
    "M0 loader:$m0" \
    "demo PE:$demo" \
    "placeholder:$placeholder"; do
    label=${pair%%:*}
    path=${pair#*:}
    if [ ! -f "$path" ]; then
        echo "make-kernel-image.sh: missing $label: $path" >&2
        exit 1
    fi
done

mkdir -p -- "$dist"

python3 "$here/mkdisk_next.py" \
    -o "$dist/rustos-kernel.img" \
    --esp-only "$dist/rustos-kernel-esp.img" \
    --manifest "$dist/manifest.env" \
    --payload-dir "$dist/payload" \
    --size "$size" \
    --boot-menu "$boot_menu" \
    --kernel "$kernel" \
    --os "$m0" \
    --demo "$demo" \
    --placeholder "$placeholder"

(
    cd -- "$dist"
    sha256sum rustos-kernel.img     > rustos-kernel.img.sha256
    sha256sum rustos-kernel-esp.img > rustos-kernel-esp.img.sha256
    sha256sum rustos-kernel.img rustos-kernel-esp.img > SHA256SUMS
)

cat <<EOF

Built:
  $dist/rustos-kernel.img
  $dist/rustos-kernel-esp.img
  $dist/manifest.env
  $dist/SHA256SUMS

Boot the raw image as a hard disk in QEMU + OVMF:

  timeout 30 qemu-system-x86_64 -machine q35 -m 256M \\
    -bios /usr/share/ovmf/OVMF.fd \\
    -drive file=$dist/rustos-kernel.img,format=raw,if=ide,index=0 \\
    -net none -serial stdio -display none -no-reboot

(Add snapshot=on to the -drive option to keep the image checksum intact:
OVMF writes its NvVars file to the ESP when the image is writable.)
EOF
