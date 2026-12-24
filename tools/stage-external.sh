#!/usr/bin/env bash
# stage-external.sh - copy the README/plan, the built image, the scripts and
# the EFI files into the RustOS folder on the mounted external NTFS volume.
#
# It ONLY writes ordinary files under:
#   <mounted-volume>/RustOS/
# It never formats, mounts or writes raw /dev/sda*, and needs no root.
#
# Set RUSTOS_EXTERNAL_MOUNT to the mounted external volume. The default is
# /run/media/$USER/RustOS; override it if your mount point differs:
#   RUSTOS_EXTERNAL_MOUNT="/media/$USER/External" ./stage-external.sh
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd -- "$here/../../.." && pwd)
dist="$here/dist"
manifest="$dist/manifest.env"

mount_root=${RUSTOS_EXTERNAL_MOUNT:-"/run/media/${USER:-user}/RustOS"}
target=${RUSTOS_EXTERNAL_DIR:-"$mount_root/RustOS"}

die() { echo "stage-external: error: $*" >&2; exit 1; }
warn() { echo "stage-external: warning: $*" >&2; }

[[ -f $manifest ]] || die "missing $manifest - run ./make-image.sh first"
# shellcheck disable=SC1090
source "$manifest"

[[ -d $mount_root ]] || die "external volume is not mounted at: $mount_root"
[[ -w $mount_root ]] || die "no write permission on: $mount_root"

# Safety: never write anywhere on the volume except the RustOS folder.
case $target in
    "$mount_root"/*) ;;
    *) die "refusing to write outside $mount_root: $target" ;;
esac

mkdir -p -- "$target/scripts" "$target/EFI/BOOT" "$target/EFI/RustOS"

copy() { # copy <src> <dst-relative>
    local src=$1 dst=$target/$2
    [[ -f $src ]] || die "missing source file: $src"
    cp -f -- "$src" "$dst"
    printf '  %-40s <- %s\n' "$2" "$src"
}

echo "staging into: $target"

# docs (the "plan" is the project README; a PLAN.md is staged when present)
copy "$repo/outputs/rustos/README.md" "README.md"
for plan in "$repo/outputs/rustos/PLAN.md" "$repo/outputs/rustos/plan.md" \
            "$repo/PLAN.md" "$repo/plan.md"; do
    if [[ -f $plan ]]; then
        copy "$plan" "PLAN.md"
        break
    fi
done
copy "$here/README.md" "TOOLS-README.md"

# images + checksums
copy "$IMAGE" "rustos.img"
copy "$IMAGE.sha256" "rustos.img.sha256"
if [[ -n ${ESP_IMAGE:-} && -f $ESP_IMAGE ]]; then
    copy "$ESP_IMAGE" "rustos-esp.img"
    copy "$ESP_IMAGE.sha256" "rustos-esp.img.sha256"
fi
copy "$manifest" "manifest.env"

# scripts
for script in mkdisk.py make-image.sh stage-external.sh install-to-disk.sh; do
    copy "$here/$script" "scripts/$script"
done
chmod +x -- "$target/scripts/"*.sh "$target/scripts/mkdisk.py" 2>/dev/null || true

# EFI payload exactly as packed into the ESP (dist/payload is written by
# mkdisk.py from the very bytes embedded in the image, so staging cannot race
# with other agents rebuilding their artifacts)
payload="$dist/payload"
[[ -f $payload/EFI/BOOT/BOOTX64.EFI ]] || die "missing $payload - run ./make-image.sh"
copy "$payload/EFI/BOOT/BOOTX64.EFI" "EFI/BOOT/BOOTX64.EFI"
copy "$payload/EFI/RustOS/rustos-boot.efi" "EFI/RustOS/rustos-boot.efi"
copy "$payload/EFI/RustOS/demo.exe" "EFI/RustOS/demo.exe"

sync

echo "verifying the copied files..."
verify_copy() { # <src> <dst>
    [[ -f $1 && -f $2 ]] || return 0
    local a b
    a=$(sha256sum -- "$1" | cut -d' ' -f1)
    b=$(sha256sum -- "$2" | cut -d' ' -f1)
    [[ $a == "$b" ]] || die "copy mismatch: $2 ($b != $a)"
    echo "  ok: $(basename -- "$2") matches the source ($a)"
}
verify_copy "$IMAGE" "$target/rustos.img"
if [[ -n ${ESP_IMAGE:-} ]]; then
    verify_copy "$ESP_IMAGE" "$target/rustos-esp.img"
fi
verify_copy "$payload/EFI/BOOT/BOOTX64.EFI" "$target/EFI/BOOT/BOOTX64.EFI"
verify_copy "$payload/EFI/RustOS/rustos-boot.efi" "$target/EFI/RustOS/rustos-boot.efi"
verify_copy "$payload/EFI/RustOS/demo.exe" "$target/EFI/RustOS/demo.exe"

if ! ( cd -- "$dist" && sha256sum -c --status rustos.img.sha256 ); then
    warn "$IMAGE no longer matches its recorded .sha256"
    warn "  (booting the image in QEMU lets OVMF write \\NvVars into the ESP;"
    warn "   run ./make-image.sh to rebuild, or boot with readonly=on)"
fi

echo
echo "done. Contents of $target:"
find "$target" -type f -printf '  %-55P %8s bytes\n' | sort
