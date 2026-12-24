# RustOS bootable image tools

Builds a bootable GPT disk image with a FAT32 EFI System Partition (ESP),
tests it in QEMU+OVMF, stages it to the external disk, and (optionally, as
root, later) installs it onto `/dev/sda1`.

Everything here is Python 3 stdlib + bash.  No mtools, no root and no loop
mounts are needed to build or stage.

## Files

| File | Purpose |
|---|---|
| `mkdisk.py` | Builds the GPT + FAT32 ESP raw disk image. Writes the GPT itself (protective MBR, primary/backup headers, CRCs) and a FAT32 filesystem with LFN directory entries, without mtools or mkfs. |
| `make-image.sh` | Wrapper: resolves real artifacts (boot-menu, rustos-boot) or falls back to the placeholder hello app, then calls `mkdisk.py`. |
| `stage-external.sh` | Copies README/plan, images, scripts and EFI files into the mounted volume's `RustOS/` folder (ordinary file copies only). |
| `install-to-disk.sh` | **Root-only, destructive on partition 1.** Repurposes `/dev/sda1` (currently MSR) as the ESP. Never touches `/dev/sda2`. Not run automatically. |
| `dist/` | Build output (image, ESP image, checksums, `manifest.env`). |

## Build

```sh
cd outputs/rustos/tools
./make-image.sh                    # 64 MiB image
./make-image.sh --size 128M        # extra args go to mkdisk.py
./make-image.sh --os /path/to/rustos-boot.efi --boot-menu /path/to/boot-menu.efi
```

`make-image.sh` looks for the real artifacts first:

- `outputs/rustos/boot-menu/target/x86_64-unknown-uefi/release/*.efi` → `EFI/BOOT/BOOTX64.EFI`
- `outputs/rustos/rustos-boot/target/x86_64-unknown-uefi/release/rustos-boot.efi` → `EFI/RustOS/rustos-boot.efi`
- `outputs/rustos/fixtures/demo.exe` → `EFI/RustOS/demo.exe`

If the first two are not built yet, the placeholder
`work/proto/uefi-hello/target/x86_64-unknown-uefi/release/uefi-hello.efi`
(prints `HELLO FROM RUST UEFI` on COM1) is used instead, so the image is
always bootable.  The summary prints exactly which file each ESP entry came
from.

Outputs in `dist/`:

- `rustos.img` + `rustos.img.sha256` — 64 MiB GPT disk, one FAT32 ESP
- `rustos-esp.img` + `rustos-esp.img.sha256` — the bare ESP (for `dd` onto a partition)
- `manifest.env` — resolved source paths (used by `stage-external.sh`)
- `payload/EFI/...` — the exact EFI files embedded in the image, staged verbatim

## Boot it in QEMU

```sh
timeout 25 qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive file=dist/rustos.img,format=raw,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

This boots the raw image as a hard disk (not `vvfat`).  Expected serial output
with the placeholder:

```
BdsDxe: loading Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
BdsDxe: starting Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
HELLO FROM RUST UEFI
```

`timeout` kills QEMU after 25 s (exit code 124); the UEFI app does not exit.

Note: with `-bios OVMF.fd` the firmware cannot persist its variables to flash,
so OVMF saves them as `\NvVars` on the ESP.  A read-write boot therefore
changes `rustos.img` (and invalidates its `.sha256`).  Add `snapshot=on` to the
`-drive` option for a non-destructive boot (`readonly=on` is rejected by this
OVMF: "Block node is read-only"), or rerun `./make-image.sh` after booting
before staging/verifying the image.

## Stage to the external disk (no root)

Mount the external volume and point `RUSTOS_EXTERNAL_MOUNT` at it if your
distribution does not mount removable volumes under `/run/media/$USER/`.

```sh
./stage-external.sh
```

This only writes ordinary files inside `<mount-point>/RustOS/`:

```
RustOS/
  README.md            project README (+ PLAN.md if one exists)
  TOOLS-README.md      this file
  rustos.img           bootable disk image
  rustos.img.sha256
  rustos-esp.img       bare ESP image (used by install-to-disk.sh --method dd)
  rustos-esp.img.sha256
  manifest.env
  scripts/             mkdisk.py, make-image.sh, stage-external.sh, install-to-disk.sh
  EFI/BOOT/BOOTX64.EFI
  EFI/RustOS/rustos-boot.efi
  EFI/RustOS/demo.exe
```

It never formats, mounts or writes raw `/dev/sda*`.  Note that **copying files
to the NTFS volume does not make the physical disk bootable**: the firmware
boots the ESP, and the current `/dev/sda1` is a Microsoft Reserved Partition
with no filesystem.  Booting from the physical disk needs the root script
below (or copying the image elsewhere).

## Install to the disk (root, later, for the user)

Read this first.  `/dev/sda1` is 128 MiB with no filesystem; the script will
change its GPT type to EFI System Partition, format it FAT32 and copy the EFI
files.  `/dev/sda2` (NTFS, your data) is never formatted, mounted or written,
and the script verifies its PARTUUID/UUID before and after.

```sh
# dry look at the layout first:
lsblk -o NAME,SIZE,TYPE,FSTYPE,PARTTYPENAME,MOUNTPOINTS /dev/sda

# then, as root (it asks you to type the disk path):
sudo ./install-to-disk.sh

# alternatives:
sudo ./install-to-disk.sh --disk /dev/sdb
sudo ./install-to-disk.sh --method dd      # dd rustos-esp.img onto p1
```

After it finishes, reboot and pick the disk's UEFI entry in the firmware boot
menu.  There is no undo for partition 1.

## Supported sizes and limits

- Disk image: any size >= 40 MiB (`--size`, default 64 MiB). The ESP spans the
  disk minus the GPT areas (34 sectors at each end) and starts at 1 MiB.
- FAT32 only, 512-byte clusters by default (`--sectors-per-cluster`). FAT32
  needs at least 65525 clusters, hence the 40 MiB floor with 512-byte
  clusters.
- One GPT partition (the ESP) is described; the GPT has room for 128.
- File contents must fit in the ESP (~63 MiB by default); the tool errors out
  instead of truncating.
- Long file names are supported (LFN + 8.3 aliases).
- The image is deterministic (fixed GUIDs, volume id and timestamps) unless
  the GUIDs are overridden, so equal inputs yield an equal sha256.
