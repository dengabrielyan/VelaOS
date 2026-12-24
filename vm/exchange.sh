#!/usr/bin/env bash
# Host-side exchange setup for RustOS.
#
# Source this file to define RUSTOS_SHARE_ARGS:
#   source vm/exchange.sh
#   ./vm/run-rustos-vm.sh image
#
# By default only regular files below vm/share/inbox/ are packed. Override
# with RUSTOS_SHARE_DIR=/absolute/explicit/folder. The old home.img is never
# opened or modified here; the persistent exchange disk is a separate 32 MiB
# image in $XDG_DATA_HOME/rustos-vm (or ~/.local/share).

_rustos_exchange_here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"

_rustos_exchange_setup() {
    local here="$_rustos_exchange_here"
    local default_dir=0
    local share_image_was_set=0
    RUSTOS_SHARE_ARGS=()
    RUSTOS_SHARE_ACTIVE=0

    if [[ "${RUSTOS_SHARE_OFF:-0}" == "1" || "${RUSTOS_SHARE_OFF:-0}" == "true" ]]; then
        return 0
    fi

    if [[ -z "${RUSTOS_SHARE_DIR:-}" ]]; then
        RUSTOS_SHARE_DIR="$here/share/inbox"
        default_dir=1
    fi
    if ! command -v python3 >/dev/null 2>&1; then
        echo "exchange: python3 is required to prepare the host share" >&2
        return 1
    fi
    if [[ ! -d "$RUSTOS_SHARE_DIR" ]]; then
        if [[ "$default_dir" == "1" ]]; then
            mkdir -p -- "$RUSTOS_SHARE_DIR" || return 1
        else
            echo "exchange: RUSTOS_SHARE_DIR is not a directory: $RUSTOS_SHARE_DIR" >&2
            return 1
        fi
    fi
    RUSTOS_SHARE_DIR="$(cd -- "$RUSTOS_SHARE_DIR" && pwd -P)" || return 1

    if [[ -z "${RUSTOS_EXCHANGE_IMAGE:-}" ]]; then
        RUSTOS_EXCHANGE_IMAGE="${XDG_DATA_HOME:-$HOME/.local/share}/rustos-vm/exchange.img"
    fi
    if ! python3 - "$RUSTOS_EXCHANGE_IMAGE" <<'PY'
import os
import stat
import sys

SIZE = 32 * 1024 * 1024
MAGIC = b"RUSTXFER"
path = sys.argv[1]
parent = os.path.dirname(os.path.abspath(path))
os.makedirs(parent, exist_ok=True, mode=0o700)
created = False
try:
    fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY | getattr(os, "O_NOFOLLOW", 0), 0o600)
except FileExistsError:
    info = os.lstat(path)
    if (
        not stat.S_ISREG(info.st_mode)
        or info.st_size != SIZE
        or info.st_nlink != 1
    ):
        sys.exit(f"exchange: invalid existing image {path}")
    with open(path, "rb") as image:
        if image.read(8) != MAGIC:
            sys.exit(f"exchange: wrong RUSTXFER signature in {path}")
else:
    created = True
    try:
        with os.fdopen(fd, "wb") as image:
            image.write(MAGIC)
            image.truncate(SIZE)
            image.flush()
            os.fsync(image.fileno())
    except BaseException:
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass
        raise
PY
    then
        return 1
    fi

    if [[ -n "${RUSTOS_SHARE_IMAGE:-}" ]]; then
        share_image_was_set=1
    else
        RUSTOS_SHARE_IMAGE="$here/share/inbox.img"
    fi
    if ! python3 "$here/share/pack.py" \
        --input "$RUSTOS_SHARE_DIR" \
        --output "$RUSTOS_SHARE_IMAGE" \
        --quiet
    then
        echo "exchange: failed to pack $RUSTOS_SHARE_DIR" >&2
        if [[ "$share_image_was_set" == "1" ]]; then
            return 1
        fi
        return 1
    fi

    # Import on the host before QEMU opens the image.  Long guest imports
    # (ChromeSetup is ~13 MiB) issue tens of thousands of individual block
    # requests and were both slow and exposed a wrap bug in the guest driver.
    # The host helper uses the same RUSTXFER format, validates every SHA-256,
    # commits atomically and flushes before the VM starts.
    local importer="${RUSTOS_EXCHANGE_IMPORTER:-$here/bin/rustos-exchange-import}"
    if [[ "${RUSTOS_EXCHANGE_HOST_IMPORT:-1}" != "0" && -x "$importer" ]]; then
        if ! "$importer" "$RUSTOS_SHARE_IMAGE" "$RUSTOS_EXCHANGE_IMAGE"; then
            echo "exchange: host import failed" >&2
            return 1
        fi
    fi

    local exchange_escaped="${RUSTOS_EXCHANGE_IMAGE//,/,,}"
    local share_escaped="${RUSTOS_SHARE_IMAGE//,/,,}"
    RUSTOS_SHARE_ARGS+=(
        -drive "file=${exchange_escaped},format=raw,if=none,id=rustexchange,cache=writeback"
        -device "virtio-blk-pci,drive=rustexchange,disable-legacy=on"
        -drive "file=${share_escaped},format=raw,if=none,id=rustshare,readonly=on"
        -device "virtio-blk-pci,drive=rustshare,disable-legacy=on"
    )
    RUSTOS_SHARE_ACTIVE=1
    return 0
}

if ! _rustos_exchange_setup; then
    if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
        exit 1
    else
        return 1
    fi
fi

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    if [[ "$RUSTOS_SHARE_ACTIVE" == "1" ]]; then
        cat <<EOF
RustOS exchange готов:
  входящая папка: $RUSTOS_SHARE_DIR
  долговременный диск: $RUSTOS_EXCHANGE_IMAGE
  host-pack: $RUSTOS_SHARE_IMAGE
  RUSTOS_SHARE_ARGS: ${#RUSTOS_SHARE_ARGS[@]} QEMU аргумента

Просто:
  1. Положите только выбранные файлы в $RUSTOS_SHARE_DIR
  2. source vm/exchange.sh
  3. ./vm/run-rustos-vm.sh image
  4. В RustOS откройте Files -> Shared (или Downloads для сохранений браузера).
     Файлы не запускаются автоматически; EXE запускается только явным Run.

Отключить обмен на один запуск: RUSTOS_SHARE_OFF=1 ./vm/run-rustos-vm.sh image
EOF
    else
        echo "RustOS exchange отключён (RUSTOS_SHARE_OFF=1)."
    fi
fi

unset _rustos_exchange_here
unset -f _rustos_exchange_setup
