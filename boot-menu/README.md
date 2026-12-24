# rustos-bootmenu

UEFI boot manager for RustOS. It is a `#![no_std]` UEFI application for
`x86_64-unknown-uefi`, built with stable Rust and **zero external crates**.
All UEFI access is raw: hand-written `#[repr(C)]` tables and function-pointer
offsets from the UEFI specification.

On the external disk's ESP it is installed as `EFI/BOOT/BOOTX64.EFI` and
chain-loads `EFI/RustOS/rustos-boot.efi` from the same volume.

## Menu

```
RustOS Boot Manager
[1] Boot RustOS (\EFI\RustOS\rustos-boot.efi)  [default]
[2] Reboot
[3] Shut down
```

A five-second countdown runs (10 ms polls via `BootServices->Stall`). Input is
read non-blocking from COM1 (`LSR` 0x3FD bit 0, data 0x3F8) for `1`, `2`, `3`,
plus `Enter`; the UEFI `ConIn` queue is checked as a fallback because OVMF's
terminal driver may already have consumed the serial byte. On timeout entry
`[1]` is booted.

The menu is written both to COM1 directly and through `ConOut`
(`OutputString`, the second function pointer after `Reset`), so it is visible
on a real display and over serial. Under OVMF `ConOut` itself mirrors to the
serial port, so menu lines appear twice in the serial log; that duplication is
inherent to running both output paths in this firmware.

## Chain-loading

1. `HandleProtocol(ImageHandle, LoadedImage)` -> `DeviceHandle`.
2. `HandleProtocol(DeviceHandle, SimpleFileSystem)` -> `OpenVolume` -> root.
3. `OpenFile("\EFI\RustOS\rustos-boot.efi", read-only)`, read the whole file
   into a page allocation until `Read` returns zero bytes, `Close`.
4. `LoadImage(FALSE, ImageHandle, NULL, buffer, size, &child)`.
   If the firmware rejects that, a `File(...)` device path is derived from our
   own `LoadedImage.FilePath` and `LoadImage` opens the file itself.
5. `StartImage(child, &exit_data_size, &exit_data)`.

`[2]`/`[3]` call `RuntimeServices->ResetSystem` (`EfiResetWarm` /
`EfiResetShutdown`) at offset 0x68.

## Build and run

```sh
./run.sh
```

This builds the app, stages `esp/EFI/BOOT/BOOTX64.EFI` plus the
`work/proto/uefi-hello` placeholder at `esp/EFI/RustOS/rustos-boot.efi`, and runs:

```sh
timeout 30 qemu-system-x86_64 -machine q35 -m 256M -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 -net none \
  -serial stdio -display none -no-reboot
```

Key input can be reproduced with a delayed pipe (an immediate pipe is sent
before the guest is ready and is lost):

```sh
BOOTMENU_INPUT=2 ./run.sh      # reboot
BOOTMENU_INPUT=3 ./run.sh      # shut down
BOOTMENU_INPUT=$'\r' ./run.sh  # Enter -> boot [1]
```

## Verified in QEMU + OVMF

- Auto-boot: menu, 5 s countdown, `LoadImage` via memory buffer, `StartImage`
  of the placeholder, which prints `HELLO FROM RUST UEFI`.
- `1` and `Enter`: same chain-load path.
- `2`: `EfiResetWarm`; QEMU exits with status 0 (`-no-reboot`).
- `3`: `EfiResetShutdown`; QEMU exits with status 0.
- Missing payload: `ERROR: OpenFile failed, status=0x800000000000000E` and a
  clean return to firmware.
- Device-path fallback: a temporary forced-failure build loaded the payload via
  the file device path and started it.
- Key input: verified with a delayed COM1 pipe. Temporary instrumentation
  showed the byte was consumed by the direct COM1 read, not the `ConIn`
  fallback. Immediate piped input is lost before the guest is ready.

Not verified: the menu on a physical display. `ConOut` output is confirmed only
indirectly: OVMF's `ConOut` mirrors to COM1, and every menu line appears twice
in the serial log (once from COM1, once from `ConOut`).

## Files

- `Cargo.toml`, `.cargo/config.toml` - crate and UEFI target configuration.
- `src/main.rs` - entry point, menu, countdown, input, reset.
- `src/uefi.rs` - raw UEFI structures/offsets, ConOut UTF-16 helper.
- `src/serial.rs` - COM1 init, output, non-blocking input.
- `src/loader.rs` - file read via Simple File System, `LoadImage`/`StartImage`,
  file device path fallback.
- `run.sh` - build, ESP staging and QEMU test.
- `esp/` - generated staging directory (created by `run.sh`).
