# boot-next - RustOS boot manager v2

`rustos-bootmenu-next` is a `#![no_std]` UEFI application for
`x86_64-unknown-uefi` (stable Rust 1.98.1, **zero external crates**). It is the
next-generation boot manager: the real RustOS kernel is the default entry and
the working M0 PE demo stays available as a fallback.

All UEFI access is raw: hand-written `#[repr(C)]` tables and function-pointer
offsets from the UEFI specification (the bindings are adapted from the M0
`boot-menu`, which stays untouched).

## Menu

```
RustOS Boot Manager (next)
[1] Boot RustOS Kernel (\EFI\RustOS\kernel.efi)  [default]
[2] Boot M0 PE demo (\EFI\RustOS\rustos-boot.efi)
[3] Reboot
[4] Shut down
```

- A five-second countdown runs (10 ms `Stall` polls); on timeout entry `[1]`
  is booted. Keys `1`/`2`/`3`/`4` and `Enter` select immediately
  (`Enter` = `[1]`).
- The menu is written to COM1 directly **and** through `ConOut`, so it is
  visible on a display and over serial. Under OVMF `ConOut` mirrors to the
  serial port, so every menu line appears twice in the serial log; that
  duplication is inherent to driving both output paths in this firmware.
- Input is read non-blocking from COM1 (`LSR` 0x3FD bit 0, data 0x3F8) first,
  with the UEFI `ConIn` queue as fallback (OVMF's terminal driver may already
  have consumed the byte).

## Chain-loading

For both payloads the manager:

1. `HandleProtocol(ImageHandle, LoadedImage)` -> `DeviceHandle`.
2. `HandleProtocol(DeviceHandle, SimpleFileSystem)` -> `OpenVolume` -> root.
3. `OpenFile(path, read-only)`, reads the whole file into a page allocation
   until `Read` returns zero bytes, `Close`.
4. `LoadImage(FALSE, ImageHandle, NULL, buffer, size, &child)`; if the firmware
   rejects that, a `File(...)` device path is derived from our own
   `LoadedImage.FilePath` and `LoadImage` opens the file itself.
5. `StartImage(child, &exit_data_size, &exit_data)`.

`[1]` loads `\EFI\RustOS\kernel.efi`. If the file is missing or cannot be
loaded/started, the manager prints the failing stage and `EFI_STATUS`, then
falls back to `[2]` (`\EFI\RustOS\rustos-boot.efi`). If the fallback also
fails, it prints both statuses and returns to the firmware without crashing.

`[3]`/`[4]` call `RuntimeServices->ResetSystem` (`EfiResetWarm` /
`EfiResetShutdown`) at offset 0x68.

## Build

```sh
cd outputs/rustos/boot-next
cargo build --release
```

Output: `target/x86_64-unknown-uefi/release/rustos-bootmenu-next.efi`.
`cargo fmt --check` and `cargo clippy --release` are clean.

## Test with a vvfat ESP (QEMU + OVMF)

`run.sh` stages `esp/EFI/BOOT/BOOTX64.EFI` (this menu),
`esp/EFI/RustOS/kernel.efi` (placeholder `work/proto/uefi-hello` by default)
and `esp/EFI/RustOS/rustos-boot.efi` (the existing `rustos-boot` binary), then
runs:

```sh
timeout 30 qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

```sh
./run.sh                          # default [1] after the countdown
BOOTMENU_INPUT=1 ./run.sh         # [1] kernel
BOOTMENU_INPUT=$'\r' ./run.sh     # Enter -> [1] kernel
BOOTMENU_INPUT=2 ./run.sh         # [2] M0 PE demo
BOOTMENU_INPUT=3 ./run.sh         # [3] reboot  (QEMU exits 0)
BOOTMENU_INPUT=4 ./run.sh         # [4] shutdown (QEMU exits 0)
KERNEL=/path/to/kernel.efi ./run.sh
```

Input must be delayed (`BOOTMENU_DELAY`, default 5 s): an immediate pipe is
sent before the guest is ready and is lost. `TIMEOUT` overrides the 30 s QEMU
timeout.

Observed serial output (excerpt, default `[1]` with the placeholder):

```
RustOS Boot Manager (next)
[1] Boot RustOS Kernel (\EFI\RustOS\kernel.efi)  [default]
[2] Boot M0 PE demo (\EFI\RustOS\rustos-boot.efi)
[3] Reboot
[4] Shut down
Booting [1] in 5s (press 1/2/3/4 or Enter) ...
...
Booting [1] RustOS kernel ...
Loading RustOS kernel (\EFI\RustOS\kernel.efi) ...
rustos-bootmenu: payload loaded via memory buffer
HELLO FROM RUST UEFI
```

`[2]` prints the `rustos-boot` loader trace and
`Hello from a real PE32+ .exe running on bare metal (no Windows)!`, then
`[rustos-boot] ExitProcess(0)` and powers QEMU off (exit status 0).

Missing-kernel fallback (verified by deleting `kernel.efi` from the staged ESP):

```
ERROR: cannot boot RustOS kernel: OpenFile failed, status=0x800000000000000E
Kernel boot failed; falling back to the M0 PE demo [2] ...
Loading M0 PE demo (\EFI\RustOS\rustos-boot.efi) ...
...
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[rustos-boot] ExitProcess(0)
```

## Package the kernel image

`make-kernel-image.sh` builds the boot menu (unless `--no-build`) and packs a
GPT disk with one FAT32 ESP:

| ESP path | Source |
|---|---|
| `EFI/BOOT/BOOTX64.EFI` | `target/x86_64-unknown-uefi/release/rustos-bootmenu-next.efi` |
| `EFI/RustOS/kernel.efi` | `--kernel PATH`, else `outputs/rustos/kernel/target/x86_64-unknown-uefi/release/rustos-kernel.efi` when it exists, else the `uefi-hello` placeholder |
| `EFI/RustOS/rustos-boot.efi` | `outputs/rustos/rustos-boot/target/x86_64-unknown-uefi/release/rustos-boot.efi` |
| `EFI/RustOS/demo.exe` | `outputs/rustos/fixtures/demo.exe` |

```sh
./make-kernel-image.sh
./make-kernel-image.sh --kernel /path/to/rustos-kernel.efi
./make-kernel-image.sh --size 128M --no-build
./make-kernel-image.sh --m0 /path/rustos-boot.efi --demo /path/demo.exe
```

Outputs in `dist/`:

- `rustos-kernel.img` (64 MiB by default) + `rustos-kernel.img.sha256`
- `rustos-kernel-esp.img` (bare ESP, for `dd` onto a partition) + `.sha256`
- `SHA256SUMS` - both images
- `manifest.env` - resolved source paths (`BOOT_SRC`, `KERNEL_SRC`,
  `OS_SRC`, `DEMO_SRC`, `PLACEHOLDER`, `SIZE`, ...)
- `payload/` - the exact EFI tree embedded in the image

The image is deterministic (fixed GPT GUIDs, volume id, timestamps): equal
inputs give the same sha256.

### Boot the raw image as a hard disk

```sh
timeout 30 qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive file=dist/rustos-kernel.img,format=raw,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

Observed:

```
BdsDxe: loading Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
BdsDxe: starting Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
RustOS Boot Manager (next)
...
Loading RustOS kernel (\EFI\RustOS\kernel.efi) ...
HELLO FROM RUST UEFI
```

`timeout` kills QEMU (exit 124) because the placeholder never exits. Add
`snapshot=on` to the `-drive` option for a non-destructive boot: OVMF writes
`\NvVars` into the ESP when the image is writable, which changes the image and
invalidates its checksum. Rerun `./make-kernel-image.sh` afterwards if you
booted it writable.

## Integration notes for the parent

- When the real kernel is ready at
  `outputs/rustos/kernel/target/x86_64-unknown-uefi/release/rustos-kernel.efi`,
  just rerun `./make-kernel-image.sh`: it is picked up automatically (or pass
  `--kernel PATH`). The menu already boots it by default; no menu change is
  needed.
- Install without root: copy `dist/rustos-kernel.img` (or the payload tree) to
  the mounted external volume's `RustOS/` folder as ordinary files (for
  example `<mount-point>/RustOS/`). This does not make the physical disk
  bootable by itself.
- Install to an ESP (root, later, on the user's request):
  `sudo dd if=dist/rustos-kernel-esp.img of=/dev/sda1 bs=4M conv=fsync` after
  making `/dev/sda1` an ESP, or use the existing
  `outputs/rustos/tools/install-to-disk.sh --method dd`. Never write the raw
  image to `/dev/sda`; `/dev/sda2` (NTFS data) must stay untouched.
- `EFI/BOOT/BOOTX64.EFI` is this menu, so any firmware booting the ESP gets
  the kernel by default and the M0 demo on `[2]`.

## Verified

- `cargo build --release`, `cargo fmt --check`, `cargo clippy --release`
  (clean).
- vvfat ESP: default `[1]`, key `1`, and `Enter` chain-load the placeholder
  and print `HELLO FROM RUST UEFI`.
- vvfat ESP: `[2]` boots `rustos-boot`, prints the demo line and
  `ExitProcess(0)`, QEMU exits 0.
- vvfat ESP: `[3]` and `[4]` exit QEMU with status 0.
- Missing `kernel.efi`: clear error then automatic M0 fallback (QEMU exits 0).
- Corrupt `kernel.efi`: `LoadImage` error (`0x8000000000000003`) then the same
  M0 fallback (QEMU exits 0).
- `dist/rustos-kernel.img`: GPT valid (`sgdisk -v`), FAT32 valid
  (`fsck.fat -vn`), boots as a hard disk in QEMU+OVMF and runs the
  placeholder kernel (`./make-kernel-image.sh --kernel <uefi-hello>`).
- Real-kernel integration: when `outputs/rustos/kernel/.../rustos-kernel.efi`
  exists, `make-kernel-image.sh` packages it automatically and the menu
  chain-loads it from the raw image (its own `RustOS kernel v0.1.0` banner is
  printed). One build of the kernel completed `KERNEL SELFTEST OK` and powered
  QEMU off through this path; a later rebuild hung inside its own fault demo.
  The kernel is owned by another agent and is still changing - boot-next's
  part (load + start) is what was verified.

## Not verified

- The menu on a physical display (`ConOut` is only confirmed indirectly: OVMF
  mirrors it to COM1, and every menu line appears twice in the serial log).
- The real kernel booting to completion: the kernel is under active
  development by another agent (see above). Re-run `./make-kernel-image.sh`
  after it is rebuilt and boot `dist/rustos-kernel.img` to re-check.
- Installing the ESP to a real disk (not run: requires root and would modify
  `/dev/sda1`).

## Files

- `Cargo.toml`, `.cargo/config.toml` - crate and UEFI target configuration.
- `src/main.rs` - entry point, menu, countdown, input, kernel/M0 boot,
  fallback, reset.
- `src/uefi.rs` - raw UEFI structures/offsets, ConOut UTF-16 helper.
- `src/serial.rs` - COM1 init, output, non-blocking input.
- `src/loader.rs` - file read via Simple File System, `LoadImage` /
  `StartImage`, file device path fallback.
- `mkdisk_next.py` - adapted copy of `outputs/rustos/tools/mkdisk.py` that
  also packs `EFI/RustOS/kernel.efi` (the original is untouched).
- `make-kernel-image.sh` - build + package + checksums.
- `run.sh` - build, vvfat ESP staging and QEMU test.
- `test.sh` - automated QEMU regression checks.
- `esp/`, `dist/`, `target/` - generated.
