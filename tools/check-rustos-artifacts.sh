#!/usr/bin/env bash
# Verify that the published RustOS Stage-2 artifacts are internally
# consistent and really contain the kernel from kernel-v3/build.
#
#   ./tools/check-rustos-artifacts.sh
#   ./tools/check-rustos-artifacts.sh --quiet
#
# Exit status:
#   0  all hashes, sizes, FAT kernel contents and freshness checks pass
#   1  a required artifact is missing or stale, or its content differs
#   2  invalid command line
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd -P)"

QUIET=0
for arg in "$@"; do
    case "$arg" in
        --quiet|-q) QUIET=1 ;;
        -h|--help)
            sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            printf 'check-rustos-artifacts: unknown argument: %s\n' "$arg" >&2
            exit 2
            ;;
    esac
done

say() {
    if [[ "$QUIET" -eq 0 ]]; then
        printf '%s\n' "$*"
    fi
}

die() {
    printf 'check-rustos-artifacts: ERROR: %s\n' "$*" >&2
    exit 1
}

require_file() {
    local path="$1"
    [[ -f "$path" ]] || die "missing required file: $path"
    [[ -r "$path" ]] || die "file is not readable: $path"
}

sha256_of() {
    sha256sum -- "$1" | awk '{print $1}'
}

stat_size() {
    stat -c '%s' -- "$1"
}

stat_mtime() {
    stat -c '%Y' -- "$1"
}

manifest_value() {
    local key="$1"
    local value
    value="$(awk -F= -v key="$key" '$1 == key { sub(/^[^=]*=/, ""); print; found=1; exit } END { if (!found) exit 1 }' "$MANIFEST")" \
        || die "manifest.env has no $key"
    printf '%s' "$value"
}

[[ -f "$ROOT/stage2-qa/make-stage2-esp.py" ]] \
    || die "missing stage2-qa/make-stage2-esp.py"
[[ -f "$ROOT/stage2-qa/dist/SHA256SUMS" ]] \
    || die "missing stage2-qa/dist/SHA256SUMS (repack the image first)"

BUILD_EFI="$ROOT/kernel-v3/build/kernel-v3-gui.efi"
TARGET_EFI="$ROOT/kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi"
MANIFEST="$ROOT/stage2-qa/dist/manifest.env"
IMAGE="$ROOT/stage2-qa/dist/rustos-stage2.img"
ESP_IMAGE="$ROOT/stage2-qa/dist/rustos-stage2-esp.img"
SUMS="$ROOT/stage2-qa/dist/SHA256SUMS"

require_file "$BUILD_EFI"
require_file "$MANIFEST"
require_file "$IMAGE"
require_file "$ESP_IMAGE"
require_file "$SUMS"

command -v sha256sum >/dev/null || die "sha256sum is required"
command -v stat >/dev/null || die "stat is required"
command -v python3 >/dev/null || die "python3 is required"

EXPECTED_KERNEL_SHA="$(sha256_of "$BUILD_EFI")"
MANIFEST_KERNEL_SHA="$(manifest_value KERNEL_SHA256)"
MANIFEST_KERNEL_SIZE="$(manifest_value KERNEL_SIZE)"
MANIFEST_GUI_READY="$(manifest_value KERNEL_GUI_READY)"
MANIFEST_IMAGE_SHA="$(manifest_value IMAGE_SHA256)"
MANIFEST_ESP_SHA="$(manifest_value ESP_IMAGE_SHA256)"
MANIFEST_IMAGE_SIZE="$(manifest_value IMAGE_SIZE)"
MANIFEST_ESP_SIZE="$(manifest_value ESP_SIZE)"
MANIFEST_KERNEL_SRC="$(manifest_value KERNEL_SRC)"

[[ "$MANIFEST_KERNEL_SHA" == "$EXPECTED_KERNEL_SHA" ]] \
    || die "manifest KERNEL_SHA256 does not match kernel-v3/build/kernel-v3-gui.efi"
[[ "$MANIFEST_KERNEL_SIZE" == "$(stat_size "$BUILD_EFI")" ]] \
    || die "manifest KERNEL_SIZE does not match kernel-v3/build/kernel-v3-gui.efi"
[[ "$MANIFEST_GUI_READY" == "1" ]] \
    || die "manifest does not declare KERNEL_GUI_READY=1"

[[ "$(stat_size "$IMAGE")" == "$MANIFEST_IMAGE_SIZE" ]] \
    || die "rustos-stage2.img size does not match manifest IMAGE_SIZE"
[[ "$(stat_size "$ESP_IMAGE")" == "$MANIFEST_ESP_SIZE" ]] \
    || die "rustos-stage2-esp.img size does not match manifest ESP_SIZE"

ACTUAL_IMAGE_SHA="$(sha256_of "$IMAGE")"
ACTUAL_ESP_SHA="$(sha256_of "$ESP_IMAGE")"
[[ "$ACTUAL_IMAGE_SHA" == "$MANIFEST_IMAGE_SHA" ]] \
    || die "rustos-stage2.img SHA-256 does not match manifest IMAGE_SHA256"
[[ "$ACTUAL_ESP_SHA" == "$MANIFEST_ESP_SHA" ]] \
    || die "rustos-stage2-esp.img SHA-256 does not match manifest ESP_IMAGE_SHA256"

if ! (cd "$ROOT/stage2-qa/dist" && sha256sum --check --status SHA256SUMS 2>/dev/null); then
    printf 'check-rustos-artifacts: SHA256SUMS mismatch:\n' >&2
    (cd "$ROOT/stage2-qa/dist" && sha256sum --check SHA256SUMS) >&2 || true
    die "stage2-qa/dist/SHA256SUMS does not match the image files"
fi

MANIFEST_KERNEL_SRC_REAL="$(python3 - "$MANIFEST_KERNEL_SRC" <<'PY'
import os
import sys
print(os.path.realpath(sys.argv[1]))
PY
)"
BUILD_EFI_REAL="$(python3 - "$BUILD_EFI" <<'PY'
import os
import sys
print(os.path.realpath(sys.argv[1]))
PY
)"
[[ "$MANIFEST_KERNEL_SRC_REAL" == "$BUILD_EFI_REAL" ]] \
    || die "manifest KERNEL_SRC is not kernel-v3/build/kernel-v3-gui.efi"

if [[ -f "$TARGET_EFI" ]]; then
    TARGET_SHA="$(sha256_of "$TARGET_EFI")"
    [[ "$TARGET_SHA" == "$EXPECTED_KERNEL_SHA" ]] \
        || die "kernel-v3/target EFI differs from kernel-v3/build EFI (stale copy)"
    TARGET_MTIME="$(stat_mtime "$TARGET_EFI")"
    BUILD_MTIME="$(stat_mtime "$BUILD_EFI")"
    if (( TARGET_MTIME > BUILD_MTIME )); then
        die "kernel-v3/target EFI is newer than kernel-v3/build EFI (run rebuild-rustos.sh)"
    fi
else
    say "WARN: kernel-v3/target EFI is absent; skipped target/build freshness check"
fi

BUILD_MTIME="$(stat_mtime "$BUILD_EFI")"
MANIFEST_MTIME="$(stat_mtime "$MANIFEST")"
IMAGE_MTIME="$(stat_mtime "$IMAGE")"
ESP_MTIME="$(stat_mtime "$ESP_IMAGE")"
if (( BUILD_MTIME > MANIFEST_MTIME + 2 )); then
    die "kernel-v3/build/kernel-v3-gui.efi is newer than manifest.env (repack the image)"
fi
if (( BUILD_MTIME > IMAGE_MTIME + 2 || BUILD_MTIME > ESP_MTIME + 2 )); then
    die "dist images are older than kernel-v3/build/kernel-v3-gui.efi (repack the image)"
fi

# Read the kernel straight out of the FAT32 ESP and compare it byte-for-byte
# with the EFI passed to make-stage2-esp.py. This catches a stale manifest or
# an image assembled from the wrong kernel even when all hashes agree with it.
python3 - "$ROOT" "$ESP_IMAGE" "$EXPECTED_KERNEL_SHA" <<'PY' \
    || die "embedded EFI/RustOS/kernel.efi in the ESP does not match kernel-v3/build"
import hashlib
import importlib.util
import os
import sys

root, esp_path, expected = sys.argv[1:4]
tool_path = os.path.join(root, "stage2-qa", "make-stage2-esp.py")
spec = importlib.util.spec_from_file_location("rustos_make_stage2", tool_path)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
with open(esp_path, "rb") as stream:
    files = module.Fat32Reader(stream.read()).files()
required = [
    "EFI/BOOT/BOOTX64.EFI",
    "EFI/RustOS/kernel.efi",
    "EFI/RustOS/rustos-boot.efi",
]
missing = [path for path in required if path not in files]
if missing:
    raise SystemExit("missing paths in ESP: " + ", ".join(missing))
actual = hashlib.sha256(files["EFI/RustOS/kernel.efi"]).hexdigest()
if actual != expected:
    raise SystemExit(
        "ESP kernel sha256=%s expected=%s" % (actual, expected)
    )
PY

say "OK: RustOS Stage-2 artifacts are consistent"
say "    EFI:        $BUILD_EFI"
say "    EFI sha256: $EXPECTED_KERNEL_SHA"
say "    image:      $IMAGE"
say "    image sha:  $ACTUAL_IMAGE_SHA"
say "    ESP sha:    $ACTUAL_ESP_SHA"
say "    manifest:   $MANIFEST"
