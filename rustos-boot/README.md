# rustos-boot

A self-contained UEFI application (`BOOTX64.EFI`) that loads and executes an
embedded Windows PE32+ console executable on bare metal in QEMU + OVMF, with a
minimal `kernel32.dll` implemented in Rust. No Windows, no external crates,
`#![no_std]`, stable Rust.

The embedded program is `../fixtures/demo.exe` (2560 bytes, built from
`work/proto/pe-exe`), which imports `kernel32.dll!GetStdHandle`, `WriteFile`
and `ExitProcess` and prints:

```
Hello from a real PE32+ .exe running on bare metal (no Windows)!
```

## Files

| File | Purpose |
| --- | --- |
| `src/main.rs` | `efi_main`, logging, PE parse, call into the loader, shutdown |
| `src/serial.rs` | COM1 (16550) init, byte output, `core::fmt` adapter, flush |
| `src/uefi.rs` | UEFI SystemTable / BootServices / RuntimeServices layout |
| `src/pe.rs` | Bounds-checked PE32+ parser: headers, sections, imports, relocations |
| `src/loader.rs` | Allocate, map, relocate, resolve imports, call the entry point |
| `src/win32.rs` | `GetStdHandle`, `WriteFile`, `ExitProcess` stubs (`extern "system"`) |
| `run.sh` | Build, stage `esp/EFI/BOOT/BOOTX64.EFI`, boot in QEMU+OVMF (30 s timeout) |
| `test.sh` | Host tests for the PE parser |
| `host-tests/` | Test crate that compiles `src/pe.rs` for the Linux host |

## Build and run

```sh
./run.sh          # QEMU; serial output on stdout
./test.sh         # parser tests on the host
```

`run.sh` is exactly:

```sh
timeout 30 qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

## How it works

1. `efi_main` logs to COM1 and reads `BootServices`/`RuntimeServices` from the
   SystemTable. Table offsets are pinned by compile-time `offset_of!` asserts.
2. `demo.exe` is embedded with `include_bytes!` and parsed. All reads are
   checked slices with checked arithmetic; sections, entry point, import
   descriptors, thunk arrays, names and relocation blocks are validated against
   the file and `SizeOfImage` before anything is loaded.
3. `AllocateAddress(ImageBase)` is tried first. With QEMU's 256 MiB the
   preferred base (`0x140000000`, 5 GiB) is not backed by RAM, so the loader
   falls back to `AllocateAnyPages`, zeroes `SizeOfImage`, copies the headers
   and each section (`min(SizeOfRawData, VirtualSize)`).
4. Because the demo has an empty base-relocation directory, the loader scans
   the mapped sections for 8-byte absolute references into
   `[ImageBase, ImageBase+SizeOfImage)` and refuses to run if any is found.
   (The demo is RIP-relative throughout, so the scan is clean.) If the image
   does have relocations and lands elsewhere, `IMAGE_REL_BASED_DIR64` entries
   are applied; `HIGHLOW` and other types are rejected for PE32+.
5. Imports are resolved by DLL/function name. Each 8-byte IAT slot is
   overwritten with the address of a Rust stub. Unknown DLLs, unknown
   functions and ordinal imports are reported with the DLL/function name.
6. The entry point is called with the Win64 ABI as
   `entry(hinstance = base, reason = 0, reserved = null)`.
7. `ExitProcess(code)` prints `[rustos-boot] ExitProcess(code)`, flushes COM1
   and calls `RuntimeServices::ResetSystem(EfiResetShutdown, ...)`, which makes
   QEMU exit. If the entry point returns instead, its return value is printed.

## Verified

- `./run.sh` in QEMU/OVMF (256 MiB): the demo line is printed, then
  `[rustos-boot] ExitProcess(0)`; QEMU powers off by itself with exit status 0
  (not killed by the timeout).
- Host tests: real demo parses; import table walks to
  `ExitProcess, GetStdHandle, WriteFile`; every truncation and every
  single-byte corruption of the demo is fed to the parser without a panic;
  a synthetic image exercises the relocation-block iterator and rejects a
  malformed block.

## Limitations / not verified

- Only `kernel32.dll` and the three functions above are implemented; ordinal
  imports and other DLLs fail with a clear message.
- The relocation *application* path (`apply_relocations`) is implemented but
  not exercised by the demo, which has no relocation entries.
- The entry-point-returns path is implemented but not exercised (the demo
  calls `ExitProcess`).
- `ExitBootServices` is not called; the PE runs while UEFI boot services are
  still active. This is fine for the demo but a real OS loader would take over
  the machine first.
- No exception/unwind support: `.pdata` is mapped but unused, and a fault in
  the PE would not be handled.
- The "no relocations, moved image" check is a scan for absolute 8-byte
  references; it is a heuristic (conservative: it may reject an image that
  would actually work, never accept one with a detected reference).
