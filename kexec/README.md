# rustos-kexec

`rustos-kexec` is a `no_std` x86-64 PE32+ executor for a kernel context that
has already taken over the machine. It maps a Windows `.exe` into caller-owned
memory, applies base relocations, resolves imports through a callback, patches
the PE32+ IAT and calls the PE entry point with the Win64 ABI.

The included selftest is a UEFI application that calls `ExitBootServices`, then
runs the embedded `../fixtures/demo.exe` with **no UEFI Boot Services and no
Windows** present.

## Layout

| Path | Purpose |
| --- | --- |
| `src/lib.rs` | Public API and crate documentation |
| `src/loader.rs` | PE validation, mapping, relocation, import patching, entry call |
| `src/context.rs` | Win64 entry/exit context trampoline |
| `src/kernel32.rs` | `GetStdHandle`, `WriteFile`, `ExitProcess` stubs |
| `src/api.rs` | `KexecApi` callback interface and active-API storage |
| `src/error.rs` | `KexecError` |
| `selftest/` | `x86_64-unknown-uefi` post-`ExitBootServices` selftest |
| `run.sh` | Build the selftest, stage an ESP and boot it in QEMU+OVMF |

## Kernel integration API

```rust
use rustos_kexec::{run_pe, KexecApi, ImportSymbol, KexecError};

let exit_code: u32 = run_pe(pe_bytes, &mut my_api)?;
```

`KexecApi` supplies the host services:

| Callback | Contract |
| --- | --- |
| `allocate_image(size, alignment)` | Return at least `size` bytes, 4 KiB aligned, valid until `run_pe` returns. A bump allocator over permanent memory is the intended kernel use. |
| `write_output(bytes)` | Receives `WriteFile` data. |
| `resolve_import(dll, symbol)` | Return an absolute IAT address for a named or ordinal import. |
| `exit_process(code)` | Handle `ExitProcess`. To return to `run_pe`, call `exit_current_image(code)`. |

`kernel32_stub(name)` resolves the three implemented functions:

- `kernel32.dll!GetStdHandle` returns pseudo handles for stdin/stdout/stderr.
- `kernel32.dll!WriteFile` forwards the buffer to `write_output`.
- `kernel32.dll!ExitProcess` calls `exit_process`.

The exported stubs are `extern "system"` functions (`GetStdHandle`, `WriteFile`,
`ExitProcess`) so a resolver can install their addresses directly.

### Clean `ExitProcess` return

Before calling the PE entry point, the trampoline saves the Win64 nonvolatile
state and the caller's stack pointer:

- `RSP`
- `RBX`, `RBP`, `RSI`, `RDI`
- `R12`, `R13`, `R14`, `R15`
- `XMM6`-`XMM15`

`ExitProcess(code)` reaches `exit_current_image(code)`, which restores that
state and returns from the trampoline to `run_pe`, with `code` in `EAX`. The PE's
own stack frames, and anything it would have done after `ExitProcess`, are
abandoned. If the PE entry point returns normally, its `EAX` is returned
instead. Volatile registers are not preserved, as the Win64 ABI permits.

## Selftest

The selftest:

1. Initializes COM1 and disables the UEFI watchdog.
2. Reads the memory map and calls `ExitBootServices` with a map-key retry loop.
3. From a static 64 KiB bump region, maps the embedded `demo.exe`.
4. Resolves its imports to the three kernel32 stubs.
5. Runs the PE and receives `ExitProcess(0)` back as a normal `run_pe` result.
6. Prints `KEXEC SELFTEST OK` and powers off through ACPI port `0x604`
   (`outw(0x604, 0x2000)` on q35), with a halt fallback.

## Commands and results

```sh
cd outputs/rustos/kexec
cargo test
cargo check --target x86_64-unknown-uefi
./run.sh
```

- `cargo test`: 4 tests passed (context return/exit trampoline, malformed and
  wrong-architecture rejection, demo IAT patching, kernel32 resolver surface).
- `cargo check --target x86_64-unknown-uefi`: passed.
- `./run.sh`: QEMU exited with status 0 in about 2 seconds, before the 30-second
  timeout.

`run.sh` executes the required QEMU command after staging `BOOTX64.EFI`:

```sh
timeout 30 qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

Observed serial output (OVMF's terminal escape sequences and its `BdsDxe`
boot lines are omitted; the application output is verbatim):

```text
[kexec-selftest] rustos-kexec post-UEFI PE32+ selftest
[kexec-selftest] leaving UEFI Boot Services
[kexec-selftest] memory map: 5472 bytes, 48 byte descriptors, version 1, key 0x4c6
[kexec-selftest] ExitBootServices succeeded
[kexec-selftest] now running with no UEFI Boot Services
[kexec-selftest] demo.exe: 2560 bytes
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[kexec-selftest] ExitProcess(0) -> restoring kernel context
[kexec-selftest] run_pe returned exit code 0
KEXEC SELFTEST OK
[kexec-selftest] ACPI shutdown via port 0x604
```

## Verified

- A native PE32+ `.exe` runs after `ExitBootServices` under QEMU/OVMF.
- The demo string is emitted through the `WriteFile` -> `KexecApi` path.
- `ExitProcess(0)` returns cleanly through the context trampoline and
  `run_pe` reports exit code 0.
- ACPI q35 shutdown works and QEMU exits 0.
- Host unit tests cover the trampoline's normal-return and `ExitProcess`
  paths, import patching into the real demo IAT, malformed/wrong-arch
  rejection and the kernel32 resolver.

## Limitations / not verified

- Only x86-64 PE32+ is accepted; PE32 and non-AMD64 machines are rejected.
- Only the three `kernel32.dll` functions above exist. No other DLLs, ordinal
  imports, delay imports, API sets, TLS, threads, SEH/unwind, heap or user mode.
- The PE runs in ring 0 with kernel privileges. There is no address-space or
  privilege isolation.
- The executor is single-threaded and non-reentrant. One image may run at a
  time; a second `run_pe` returns `KexecError::Reentrant`. The context
  trampoline uses a single global saved-context area.
- Image memory must be executable. The library does not change page
  permissions; on an NX-enabled kernel the caller must map the image region
  executable. The QEMU/OVMF selftest's UEFI image `.bss` is executable in this
  environment.
- A fault inside the PE is not recoverable: `.pdata` is mapped but no Windows
  exception handling is installed. Malformed headers/imports are rejected with
  typed errors before entry, but bad runtime pointers are the PE's ABI
  responsibility.
- The no-relocation safety check is a conservative scan for 8-byte absolute
  self-references. The demo has no relocation directory and is position
  independent; the relocation-application path is not exercised by this demo.
- The halt fallback after a failed ACPI shutdown was not observed (ACPI
  shutdown succeeded). Physical hardware, SMP, and real Windows images were not
  tested.
