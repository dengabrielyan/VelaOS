# stage1-qa - Stage-1 ESP assembly, install and boot verification

This directory owns the final Stage-1 QA pipeline for RustOS:

1. **assemble** the boot ESP from boot-next + the unified kernel + the M0
   fallback and validate the GPT/FAT32;
2. **boot** the resulting disk image in QEMU+OVMF (`snapshot=on`,
   `cache=none`) and assert the serial markers;
3. **install** the ESP on `/dev/sda1` (only with an explicit `--install`) and
   boot the real `/dev/sda` the same way, proving `/dev/sda2` was not touched.

Everything is Python 3 standard library + the tools already on the machine
(`qemu-system-x86_64`, OVMF, `sgdisk`, `fsck.vfat`, `dd`).  No mtools, no
root-only helpers, no loop mounts.

## Files

| File | Purpose |
|---|---|
| `make-stage1-esp.py` | Builds `dist/rustos-stage1.img` (GPT disk) and `dist/rustos-stage1-esp.img` (bare ESP), writes `manifest.env` + `SHA256SUMS`, validates them. |
| `verify-stage1.py` | Boots the image (and with `--install` installs + boots `/dev/sda`), checks the markers, saves the serial logs under `artifacts/`. |
| `dist/` | The built images, manifest and checksums. |
| `artifacts/` | Serial logs and the pre-install backup of `/dev/sda1`. |

When staged to an external NTFS volume (`<mount-point>/RustOS/`) the generic
names are suffixed with `.stage1-qa` to avoid
clobbering the files already there: `README.stage1-qa.md`,
`SHA256SUMS.stage1-qa`, `manifest.stage1-qa.env`, `stage1-install-run.log`.
The 128 MiB `sda1-before-install.img` backup stays in the workspace
`artifacts/` directory.

## Build

The GPT+FAT32 writer is reused from `../boot-next/mkdisk_next.py` (imported as
a module; its sha256 is recorded in `manifest.env`).

```sh
cd outputs/rustos/stage1-qa

# kernel-v3 is auto-detected once it is built:
./make-stage1-esp.py

# or an explicit kernel (what was tested today, kernel-v2):
./make-stage1-esp.py --kernel ../kernel-v2/target/x86_64-unknown-uefi/release/rustos-kernel-v2.efi
```

Auto-detect order: `--kernel PATH` > `outputs/rustos/kernel-v3/target/
x86_64-unknown-uefi/release/rustos-kernel-v3.efi` > a single `*.efi` in that
release directory > hard error with a hint.  boot-next, the M0 loader and
`demo.exe` are resolved the same way (all overridable).

The ESP layout is exactly:

```
EFI/BOOT/BOOTX64.EFI        boot-next (RustOS Boot Manager)
EFI/RustOS/kernel.efi       unified kernel
EFI/RustOS/rustos-boot.efi  M0 fallback loader
EFI/RustOS/demo.exe        M0 PE demo
```

The build is deterministic (fixed GUIDs, volume id and timestamps in
`mkdisk_next.py`): equal inputs give equal sha256.

### Validation done by the builder

* `sgdisk -v dist/rustos-stage1.img` - must report no problem;
* `fsck.vfat -n dist/rustos-stage1-esp.img` - must exit 0;
* a built-in read-only FAT32 reader re-reads every file from the ESP and
  compares it byte-for-byte with the input payload (`OK` per file), so a
  truncated or mixed-up file is caught before anything is installed.

## Verify the image (no disk writes)

```sh
./verify-stage1.py --input $'selftest\n' --input-delay 12
```

Exact QEMU command it runs:

```sh
qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
  -drive file=dist/rustos-stage1.img,format=raw,if=ide,index=0,snapshot=on,cache=none \
  -net none -serial stdio -display none -no-reboot
```

Serial output goes to `artifacts/stage1-image.log`.  `--input` is needed for
kernels with an interactive shell (`selftest` makes kernel-v2 run its checks
and power off); kernel v0.1 needs no input.  `--fallback` additionally boots
menu entry `[2]` and asserts the M0 PE demo.

### Markers

| id | regex | required |
|---|---|---|
| `boot-manager` | `RustOS Boot Manager` | always |
| `kernel-banner` | `RustOS kernel vX.Y.Z` | always |
| `success` | `KERNEL SELFTEST OK` or `STAGE1 OK` | always |
| QEMU exit | status 0 (ACPI poweroff) | always |
| `own-cr3` | `CR3 ... 0x...` | reported; `--strict`/`--require own-cr3` |
| `console` | framebuffer/text console ready | reported; `--require console` |
| `shell` | `rustos> ` | reported; `--strict`/`--require shell` |

`--strict` makes `own-cr3` and `shell` required (the console stays "if
present" unless `--require console` is given) - use it for the kernel-v3
acceptance run.  On failure the script prints a diff (which marker is
missing, the last 20 log lines, the QEMU status) and exits 1.

## Install on /dev/sda1 and boot the real disk

**This writes `/dev/sda1`.**  It never formats `/dev/sda`, never writes
`/dev/sda2`, never changes the GPT.

```sh
./verify-stage1.py --install --fallback --input $'selftest\n' --input-delay 12
```

Preflight (all enforced, any failure aborts before the write):

* `/dev/sda1` is a block device, GPT type `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`
  (EFI System Partition) and at least 128 MiB - it is currently exactly 128 MiB;
* it is not mounted, the ESP image fits in it, and `SHA256SUMS` matches;
* `sgdisk -v /dev/sda` is clean.

Then it records `/dev/sda2`'s identity (`PARTUUID`, filesystem `UUID`, type,
size) and `/dev/sda1`'s `PARTUUID`, and:

1. `dd if=dist/rustos-stage1-esp.img of=/dev/sda1 bs=4M conv=fsync`
   (the only write);
2. reads the partition back, compares sha256 with the image and runs
   `fsck.vfat -n /dev/sda1`;
3. re-checks `/dev/sda2`'s identity and the GPT - any change is a hard error;
4. boots the real disk:

   ```sh
   qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
     -drive file=/dev/sda,format=raw,if=ide,index=0,snapshot=on,cache=none \
     -net none -serial stdio -display none -no-reboot
   ```

   with the same marker checks (`artifacts/stage1-sda.log`, plus
   `artifacts/stage1-sda-fallback.log` with `--fallback`).

`sda1-before-install.img` in `artifacts/` is the 128 MiB content of `/dev/sda1`
before the test install.  Manual restore (not done automatically):

```sh
dd if=artifacts/sda1-before-install.img of=/dev/sda1 bs=4M conv=fsync
```

## Observed results (24.12.2026, kernel-v2 payload)

```
$ ./make-stage1-esp.py --kernel .../rustos-kernel-v2.efi
disk      : dist/rustos-stage1.img (262144 sectors, 128.0 MiB)
ESP       : LBA 2048..260095 (126.0 MiB)
FAT32     : 253984 clusters of 512 bytes, 2016 FAT sectors x 2 FATs
  EFI/BOOT/BOOTX64.EFI         8192 bytes  sha256 a385b6708b2b03c9...
  EFI/RustOS/kernel.efi       36864 bytes  sha256 137903937b5626df...
  EFI/RustOS/rustos-boot.efi  23552 bytes  sha256 75c33ce2b376cdc4...
  EFI/RustOS/demo.exe         2560 bytes  sha256 8dfd4c70b85536f5...
sgdisk -v  : No problems found. 4029 free sectors (2.0 MiB) available ...
fsck.vfat  : fsck.fat 4.2 ... 8 files, 143/253984 clusters
wrote dist/rustos-stage1.img (134217728 bytes, sha256 06d04a69330453e6...)
wrote dist/rustos-stage1-esp.img (132120576 bytes, sha256 50ada8f80c3905db...)
```

`verify-stage1.py --input $'selftest\n' --input-delay 12`:

```
  OK      boot-manager   /RustOS Boot Manager/          (required)
  OK      kernel-banner  /RustOS kernel v\d+\.\d+\.\d+/  (required)
  OK      own-cr3        /(?i)CR3[^\n]*0x[0-9a-f]+/      (optional)
  absent  console        ...                            (optional)
  OK      shell          /rustos> /                     (optional)
  OK      success        /(KERNEL SELFTEST OK|STAGE1 OK)/ (required)
  OK      qemu exit status 0
```

Serial excerpt (`artifacts/stage1-image.log`, identical to
`artifacts/stage1-sda.log` for the real disk):

```
RustOS Boot Manager (next)
[1] Boot RustOS Kernel (\EFI\RustOS\kernel.efi)  [default]
...
Booting [1] RustOS kernel ...
Loading RustOS kernel (\EFI\RustOS\kernel.efi) ...
  RustOS kernel v0.2.0 - x86_64 UEFI stub
RustOS kernel v0.2.0: taking over the machine
PAGING: CR3 0x000000001f801000 (firmware) -> 0x0000000000140000 (kernel PML4), still executing
PAGING: CR3 confirmed active, code/stack/data reachable through our tables
RustOS v0.2.0 shell ready (type 'help')
rustos> selftest
SELFTEST: frame alloc/write/read/free OK
SELFTEST: heap alloc/write/read/free OK
SELFTEST: timer advanced 479 -> 481 ticks
KERNEL SELFTEST OK
SHUTDOWN: ACPI S5 poweroff (q35 PM1a_CNT=0x604)
```

M0 fallback (`--fallback`, menu `[2]`):

```
Loading M0 PE demo (\EFI\RustOS\rustos-boot.efi) ...
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[rustos-boot] ExitProcess(0)
```

Install run (`artifacts/install-run.log`):

```
/dev/sda2 identity before: {'PARTUUID': '<partition-uuid>',
                            'UUID': '<filesystem-uuid>', 'TYPE': 'ntfs',
                            'bytes': <size>}
/dev/sda1 PARTUUID before: <partition-uuid>
/dev/sda1: 128 MiB, ESP, image 132120576 bytes - fits
dd: 132120576 bytes (132 MB, 126 MiB) copied, 4.02083 s, 33 MB/s
read-back (buffered) 132120576 bytes from /dev/sda1: sha256 50ada8f8...efbda9
read-back OK: /dev/sda1 matches rustos-stage1-esp.img
fsck.vfat -n /dev/sda1: ... 8 files, 143/253984 clusters
/dev/sda2 identity after : {... identical ...}
OK: /dev/sda2 untouched (...); GPT unchanged
== real disk boot (/dev/sda) ==  ... all markers OK, QEMU exit 0
== M0 fallback on /dev/sda (menu [2]) == ... OK, QEMU exit 0
verify-stage1: OK
```

## Verified vs not verified

Verified today (kernel-v2 payload):

* GPT and FAT32 validity (`sgdisk -v`, `fsck.vfat -n`) and byte-exact ESP
  contents;
* the disk image boots in QEMU+OVMF with `snapshot=on,cache=none`: boot-next
  menu -> kernel -> own CR3 -> shell -> `KERNEL SELFTEST OK` -> ACPI poweroff
  (QEMU exit 0);
* M0 fallback boots from the same ESP (image and real disk);
* `/dev/sda1` install: dd + read-back + fsck, `/dev/sda2` identity unchanged,
  GPT unchanged;
* the real `/dev/sda` boots the new ESP with the same markers and exit 0.

Not verified / open:

* **kernel-v3** did not exist yet; `./make-stage1-esp.py` will pick it up
  automatically and `./verify-stage1.py --strict` is the acceptance run.
  The `console` marker regex may need adjusting to kernel-v3's exact text.
* real hardware boot (only QEMU+OVMF was tested); Secure Boot is off.
* the NTFS filesystem content is only protected by identity checks - the
  script never reads or writes `/dev/sda2` data.
* the framebuffer console marker is absent for kernel-v2 (it has no console);
  it is reported, not failed, without `--strict`.

## Risks and notes

* **`/dev/sda1` currently contains the kernel-v2 Stage-1 ESP** (the install
  test was run because the payload was a working kernel).  The M0 fallback is
  part of that ESP.  The previous content is backed up in
  `artifacts/sda1-before-install.img` (sha256
  `b3b8bbe686fb257e6e06595ce009c2dbe539040dd6c2d16768177e3856056325`).
* If the post-install boot fails, the script reports it but does **not**
  auto-restore `/dev/sda1` - restore the backup manually after deciding.
* `/dev/sda` rejects `O_DIRECT` reads (`dd iflag=direct`: EINVAL), so the
  read-back falls back to a buffered read; the `cache=none` QEMU boot is the
  on-disk proof.  `blockdev --flushbufs` needs root and is not available.
* The FAT BPB records 2048 hidden sectors (the in-image partition start)
  while `/dev/sda1` starts at LBA 34.  This is cosmetic for UEFI (it booted
  fine) but is not a perfect match for the real partition.
* The ESP image is 126 MiB inside the 128 MiB `/dev/sda1`; the last 2 MiB of
  the partition keep their previous bytes.  `fsck.vfat -n` is still clean.
* OVMF with `-bios` writes `\NvVars` into a writable ESP.  All QEMU runs here
  use `snapshot=on`, so neither the image nor `/dev/sda` is modified by them.
* `qemu-system-x86_64` and `/usr/share/ovmf/OVMF.fd` must exist; both are
  present.
