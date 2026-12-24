#!/usr/bin/env bash
# install-to-disk.sh - install RustOS onto partition 1 of a disk (ROOT ONLY).
#
# On the current external disk /dev/sda1 is a 128 MiB Microsoft Reserved
# Partition (MSR) with no filesystem, and /dev/sda2 is the NTFS data
# partition.  This script repurposes ONLY partition 1 as an EFI System
# Partition (type C12A7328-F81F-11D2-BA4B-00A0C93EC93B, FAT32) and copies
# the EFI boot files there.  Partition 2 is never formatted, mounted or
# written - its identity is recorded before and checked afterwards.
#
# THIS SCRIPT IS DESTRUCTIVE ON PARTITION 1.  Do not run it unless you mean it.
#
# Usage (as root):
#   sudo ./install-to-disk.sh                 # /dev/sda, format+copy (default)
#   sudo ./install-to-disk.sh --disk /dev/sdb
#   sudo ./install-to-disk.sh --method dd     # write rustos-esp.img to p1
#   sudo ./install-to-disk.sh --yes           # skip the typed confirmation
#
# Options:
#   --disk DEV      target whole disk (default /dev/sda)
#   --method esp|dd default: esp = mkfs.vfat + mount + copy
#                   dd  = dd the bare ESP image (rustos-esp.img) onto p1
#   --source DIR    where EFI/ and rustos-esp.img live (default: this script's
#                   directory, then its parent - the staged layout)
#   --yes           do not ask for typed confirmation (still prints warnings)
#   -h, --help
set -euo pipefail

DISK=/dev/sda
METHOD=esp
SOURCE=""
ASSUME_YES=0
ESP_TYPE_GUID=C12A7328-F81F-11D2-BA4B-00A0C93EC93B

usage() { sed -n '2,29p' "$0" | sed 's/^# \{0,1\}//'; }

die()  { echo "install-to-disk: error: $*" >&2; exit 1; }
warn() { echo "WARNING: $*" >&2; }

while [[ $# -gt 0 ]]; do
    case $1 in
        --disk)   DISK=${2:?--disk needs a value}; shift 2 ;;
        --method) METHOD=${2:?--method needs a value}; shift 2 ;;
        --source) SOURCE=${2:?--source needs a value}; shift 2 ;;
        --yes)    ASSUME_YES=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown argument: $1 (try --help)" ;;
    esac
done

[[ $METHOD == esp || $METHOD == dd ]] || die "--method must be esp or dd"
[[ $EUID -eq 0 ]] || die "must run as root (sudo $0)"

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
SOURCE=${SOURCE:-$here}

# Find a staged file next to the script, one or two levels up.
locate() {
    local d
    for d in "$SOURCE" "$SOURCE/.." "$SOURCE/../.."; do
        if [[ -e $d/$1 ]]; then
            printf '%s/%s\n' "$(cd -- "$d" && pwd -P)" "$1"
            return 0
        fi
    done
    return 1
}

# ---------------------------------------------------------------- layout --
[[ -b $DISK ]] || die "$DISK is not a block device"
if [[ $DISK =~ [0-9]$ ]]; then
    P1="${DISK}p1"; P2="${DISK}p2"
else
    P1="${DISK}1"; P2="${DISK}2"
fi
[[ -b $P1 ]] || die "$P1 (partition 1) does not exist"
[[ -b $P2 ]] || die "$P2 (partition 2) does not exist - is $DISK the right disk?"

if [[ $METHOD == esp ]]; then
    EFI_TREE=$(locate EFI) || die "no EFI/ tree found near $SOURCE (run stage-external.sh first, or pass --source)"
    [[ -f $EFI_TREE/BOOT/BOOTX64.EFI ]] || die "missing $EFI_TREE/BOOT/BOOTX64.EFI"
    [[ -f $EFI_TREE/RustOS/rustos-boot.efi ]] || die "missing $EFI_TREE/RustOS/rustos-boot.efi"
    [[ -f $EFI_TREE/RustOS/demo.exe ]] || die "missing $EFI_TREE/RustOS/demo.exe"
    command -v mkfs.vfat >/dev/null || die "mkfs.vfat not found"
    command -v mount >/dev/null || die "mount not found"
else
    ESP_IMG=$(locate rustos-esp.img) || die "no rustos-esp.img found near $SOURCE (run make-image.sh first)"
    command -v dd >/dev/null || die "dd not found"
fi

# ------------------------------------------------------------- safety checks
if findmnt -rn -S "$P1" >/dev/null 2>&1; then
    die "$P1 is mounted - unmount it first"
fi

p1_size=$(cat "/sys/class/block/$(basename "$P1")/size" 2>/dev/null || true)
[[ -n $p1_size ]] || die "cannot read the size of $P1"
(( p1_size >= 128 * 1024 * 1024 / 512 )) \
    || die "$P1 is smaller than 128 MiB ($(( p1_size * 512 / 1024 / 1024 )) MiB)"

if [[ $METHOD == dd ]]; then
    esp_size=$(stat -c %s -- "$ESP_IMG")
    (( p1_size * 512 >= esp_size )) \
        || die "$P1 ($(( p1_size * 512 / 1024 / 1024 )) MiB) is smaller than $ESP_IMG ($(( esp_size / 1024 / 1024 )) MiB)"
fi

# Record partition 2's identity so we can prove it was not touched.
p2_partuuid=$(blkid -s PARTUUID -o value "$P2" 2>/dev/null || true)
p2_uuid=$(blkid -s UUID -o value "$P2" 2>/dev/null || true)
p2_type=$(blkid -s TYPE -o value "$P2" 2>/dev/null || true)

echo
echo "=== current layout of $DISK ==========================================="
lsblk -o NAME,SIZE,TYPE,FSTYPE,FSVER,LABEL,PARTTYPENAME,MOUNTPOINTS "$DISK"
echo "======================================================================"
echo
echo "Partition 1 ($P1): $(lsblk -dno SIZE "$P1" | tr -d ' '), current type:"
echo "  $(lsblk -no PARTTYPE "$P1" | tr -d ' ') $(lsblk -no PARTTYPENAME "$P1")"
echo "Partition 2 ($P2): $(lsblk -dno SIZE "$P2" | tr -d ' '), ${p2_type:-unknown} - will NOT be touched."
echo
echo "THIS WILL ERASE PARTITION 1 ($P1) AND NOTHING ELSE:"
echo
echo "  * GPT type of $P1 is changed to EFI System Partition"
echo "    ($ESP_TYPE_GUID)"
echo "  * $P1 is formatted FAT32 (label RUSTOS)"
echo "  * EFI/BOOT/BOOTX64.EFI, EFI/RustOS/rustos-boot.efi and"
echo "    EFI/RustOS/demo.exe are copied onto it (method: $METHOD)"
if [[ $METHOD == dd ]]; then
    echo "    (dd of $ESP_IMG onto $P1)"
fi
echo
echo "  * $P2 (NTFS data) is NOT formatted, mounted or written."
echo "  * There is NO UNDO.  The firmware sees $P1 as an ESP after a reboot."
echo
echo "If that is not what you want, press Ctrl-C now."

if (( ! ASSUME_YES )); then
    echo
    read -r -p "Type the disk path ($DISK) to continue: " answer
    [[ $answer == "$DISK" ]] || die "aborted (typed '$answer')"
fi

# ----------------------------------------------------- repurpose partition 1
echo
echo ">> setting the GPT type of $P1 to EFI System Partition"
if command -v sgdisk >/dev/null; then
    sgdisk --typecode=1:"$ESP_TYPE_GUID" "$DISK"
elif command -v parted >/dev/null; then
    parted -s "$DISK" set 1 esp on
elif command -v fdisk >/dev/null; then
    # fdisk GPT type menu: 1 = EFI System
    printf 't\n1\n1\nw\n' | fdisk "$DISK"
else
    die "none of sgdisk, parted, fdisk found - cannot set the GPT type"
fi

if command -v partprobe >/dev/null; then
    partprobe "$DISK" 2>/dev/null \
        || warn "partprobe failed (kernel busy?); the type change still applies at next boot"
fi

echo ">> new type of $P1: $(lsblk -no PARTTYPE "$P1" | tr -d ' ')"

if [[ $METHOD == esp ]]; then
    echo ">> mkfs.vfat -F 32 -n RUSTOS $P1"
    mkfs.vfat -F 32 -n RUSTOS "$P1"

    mnt=$(mktemp -d)
    install_cleanup() {
        if mountpoint -q "$mnt"; then umount "$mnt" || true; fi
        rmdir "$mnt" 2>/dev/null || true
    }
    trap install_cleanup EXIT

    echo ">> mounting $P1 on $mnt"
    mount "$P1" "$mnt"

    mkdir -p "$mnt/EFI/BOOT" "$mnt/EFI/RustOS"
    cp -v -- "$EFI_TREE/BOOT/BOOTX64.EFI"       "$mnt/EFI/BOOT/"
    cp -v -- "$EFI_TREE/RustOS/rustos-boot.efi" "$mnt/EFI/RustOS/"
    cp -v -- "$EFI_TREE/RustOS/demo.exe"        "$mnt/EFI/RustOS/"
    sync

    echo ">> contents of the new ESP:"
    find "$mnt" -type f -printf '   %P %s bytes\n' | sort

    umount "$mnt"
    rmdir "$mnt"
    trap - EXIT
else
    echo ">> dd if=$ESP_IMG of=$P1 bs=4M conv=fsync status=progress"
    dd if="$ESP_IMG" of="$P1" bs=4M conv=fsync status=progress
fi
sync

# ------------------------------------------------------------- final checks
echo
echo ">> verifying partition 2 was not touched"
p2_partuuid_after=$(blkid -s PARTUUID -o value "$P2" 2>/dev/null || true)
p2_uuid_after=$(blkid -s UUID -o value "$P2" 2>/dev/null || true)
if [[ $p2_partuuid_after != "$p2_partuuid" || $p2_uuid_after != "$p2_uuid" ]]; then
    die "PARTITION 2 CHANGED ($p2_partuuid/$p2_uuid -> $p2_partuuid_after/$p2_uuid_after)!"
fi
echo "   OK: $P2 unchanged (PARTUUID ${p2_partuuid:-?}, UUID ${p2_uuid:-?})"

echo
echo "=== done ============================================================="
lsblk -o NAME,SIZE,TYPE,FSTYPE,LABEL,PARTTYPENAME,MOUNTPOINTS "$DISK"
echo "Reboot, open the firmware boot menu (often F12/F11/Esc) and choose the"
echo "UEFI entry for this disk.  $P2 keeps its data."
