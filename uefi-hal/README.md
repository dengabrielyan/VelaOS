# rustos-uefi-hal

Raw UEFI support library for `x86_64-unknown-uefi`. `#![no_std]`, no external
crates, stable Rust 1.98.1.

## Layout

| File | Contents |
| --- | --- |
| `src/types.rs` | `HANDLE`, `UINTN`, `BOOLEAN`, `CHAR16`, `EFI_GUID`, `EFI_MEMORY_DESCRIPTOR`, memory/allocate/reset/search constants, `EFI_PAGE_SIZE` |
| `src/status.rs` | `EFI_STATUS` type, success/error/warning codes, `efi_error()`, `efi_warning()`, `efi_code()` |
| `src/tables.rs` | `EFI_TABLE_HEADER`, `EFI_SYSTEM_TABLE`, `EFI_BOOT_SERVICES`, `EFI_RUNTIME_SERVICES` with compile-time offset assertions |
| `src/protocols.rs` | LoadedImage, SimpleTextInput/Output, SimpleFileSystem and FileProtocol structs plus their GUIDs |
| `src/uefi.rs` | Safe `Uefi` wrapper: page allocation, stall, watchdog, console output, shutdown/reboot, `halt()` |
| `src/serial.rs` | COM1 (16550) driver: `init`, `write_byte(s)`, `write_str`, `try_read_byte`, `read_byte`, `serial_print!`/`serial_println!` |
| `selftest/` | UEFI application that exercises the library in QEMU+OVMF |

## ABI notes

* The Boot Services and Runtime Services tables are declared field by field in
  UEFI order. Slots not used by this HAL are `*mut c_void` so every following
  offset stays exact.
* Key offsets are enforced at compile time, e.g. `AllocatePages` at 40,
  `HandleProtocol` at 152, `LoadImage` at 200, `ExitBootServices` at 232,
  `LocateProtocol` at 320, `CopyMem` at 352 in `EFI_BOOT_SERVICES`;
  `ResetSystem` at 104 in `EFI_RUNTIME_SERVICES`; `BootServices` at 96 in
  `EFI_SYSTEM_TABLE`.

## API summary

```rust
let uefi = unsafe { Uefi::from_system_table(system_table) };
let pages = uefi.allocate_pages(2)?;   // AllocateAnyPages + EfiLoaderData, zeroed
uefi.free_pages(pages, 2)?;
uefi.stall(10_000)?;
uefi.disable_watchdog()?;
uefi.console_write("hello\n")?;       // ConOut, UTF-16, \n -> \r\n
uefi.shutdown();                      // ResetSystem(EfiResetShutdown), never returns
// uefi.reboot();                    // ResetSystem(EfiResetCold)

let serial = Serial::new();
serial.init();                       // COM1, 115200 8N1
serial.write_str("hello\r\n");
if let Some(byte) = serial.try_read_byte() { /* ... */ }
let byte = serial.read_byte();        // blocking
```

The raw tables are available through `Uefi::boot_services()` and
`Uefi::runtime_services()`; `Uefi::system_table()` returns the system table.

## Build and check

```sh
cargo check --manifest-path outputs/rustos/uefi-hal/Cargo.toml \
    --target x86_64-unknown-uefi
cargo test --manifest-path outputs/rustos/uefi-hal/Cargo.toml \
    --target x86_64-unknown-linux-gnu      # host unit tests
cargo clippy --manifest-path outputs/rustos/uefi-hal/Cargo.toml \
    --target x86_64-unknown-uefi -- -D warnings
```

## Selftest in QEMU + OVMF

`selftest/run-qemu.sh` builds the app, copies it to a FAT ESP directory and
runs QEMU. The equivalent manual command:

```sh
cargo build --manifest-path outputs/rustos/uefi-hal/selftest/Cargo.toml \
    --target x86_64-unknown-uefi --release
mkdir -p esp/EFI/BOOT
cp target/x86_64-unknown-uefi/release/selftest.efi esp/EFI/BOOT/BOOTX64.EFI
timeout 25 qemu-system-x86_64 -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
    -net none -serial stdio -display none -no-reboot
```

Observed serial output (QEMU exits with code 0 before the timeout because
`ResetSystem(EfiResetShutdown)` powers the machine off):

```text
UEFI-HAL selftest: start
AllocatePages(2 pages) -> 0xe71b000
fresh pages zeroed: true
marker verified over 8192 bytes: true
page-boundary markers: true
FreePages: ok
UEFI-HAL OK
shutdown via ResetSystem(EfiResetShutdown)
```
