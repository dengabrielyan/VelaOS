# RustOS kernel-pe - native PE32+ execution inside the real kernel

`kernel-pe` is the RustOS kernel (based on the working `../kernel` v0.1
vertical slice) with `rustos-kexec` integrated into the kernel proper: after
the UEFI stub calls `ExitBootServices` and the kernel owns the GDT/TSS, IDT,
PIC/PIT, frame allocator, heap and interrupts, it runs the embedded
`../fixtures/demo.exe` in ring 0 and catches `ExitProcess(0)` as a normal
return value. Interrupts are verified before and after the PE run, then the
kernel powers the machine off through ACPI S5.

- Stable Rust 1.98.1, `#![no_std]`, `#![no_main]`.
- No external crates: only `core`, plus local path dependencies on
  `../kexec` (which depends on `../pe-loader`).
- UEFI application `rustos-kernel-pe.efi` (target `x86_64-unknown-uefi`).
- Single core, ring 0 only.

## Build, run, test

```sh
./run.sh                                            # release build + QEMU/OVMF boot (QEMU exits 0)
cargo check --target x86_64-unknown-uefi             # type-check the UEFI binary
cargo test                                          # 20 host unit tests in the kernel modules
cd host-tests && cargo test                          # 23 host tests
```

`run.sh` builds release, stages `esp/EFI/BOOT/BOOTX64.EFI` and runs exactly:

```sh
timeout 35 qemu-system-x86_64 -machine q35 -m 512M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

Observed results on this machine (QEMU 10.2.1, OVMF):

- `./run.sh`: QEMU exited with status **0** after ~2 s, well before the
  35-second timeout. Repeated three times with the same result.
- `cargo check --target x86_64-unknown-uefi`: passed.
- `cargo test`: **20 passed, 0 failed** (host target).
- `cd host-tests && cargo test`: **23 passed, 0 failed**.

## Boot flow

1. **UEFI stub** (`src/main.rs`, `src/uefi.rs`): COM1 banner, watchdog off,
   `GetMemoryMap` into a 64 KiB static buffer, `ExitBootServices` (with a
   map-key refresh/retry loop). Interrupts are masked immediately afterwards.
2. **CPU takeover** (`src/gdt.rs`, `src/idt.rs`, `src/pic.rs`): own GDT with a
   64-bit TSS and an IST1 stack for `#DF`, own 256-entry IDT with exception and
   IRQ stubs, 8259A remapped to vectors 32..47 (only IRQ0 unmasked), 8254 PIT
   channel 0 in mode 3 at ~100 Hz.
3. **Memory** (`src/memory.rs`, `src/frame.rs`, `src/heap.rs`): the saved UEFI
   map becomes a bitmap physical frame allocator (low 1 MiB and the boot stack
   reserved), a 256 KiB heap is carved from 64 contiguous frames, and both are
   exercised for real (`FRAME TEST`, `HEAP TEST`, `MEMORY TESTS`).
4. **Interrupts**: `sti`, then the kernel waits for **20 hardware timer ticks**
   with `hlt`. The counter is incremented only by the IRQ0 handler, so this
   proves the PIT/PIC/IDT path is live before any foreign code runs.
5. **PE execution** (`src/pehost.rs`, `src/peimage.rs`): `rustos_kexec::run_pe`
   maps the embedded `demo.exe`, patches its IAT and calls its entry point.
6. **After the PE**: wait 5 more ticks, print the before/after counter, run one
   more kernel heap action, print `KERNEL PE SELFTEST OK`, then ACPI S5.

## PE integration design

`KernelPeApi` implements `rustos_kexec::KexecApi` with kernel services:

| Callback | Implementation |
| --- | --- |
| `allocate_image` | **The kernel's own frame allocator** (`FrameAllocator::alloc_contiguous`): `ceil(SizeOfImage / 4096)` frames, 4 KiB aligned. The frames are never freed, so the returned `&'static mut [u8]` stays valid for the rest of the kernel's life. |
| `write_output` | COM1, via `serial::write_bytes` (bare LF expanded to CRLF; existing CRLF left alone). |
| `resolve_import` | `kernel32.dll` named imports go to `rustos_kexec::kernel32_stub` (`GetStdHandle`, `WriteFile`, `ExitProcess`); any other DLL, unknown function or ordinal is a typed `KexecError`. |
| `exit_process` | Prints `[kernel-pe] ExitProcess(n) -> restoring the kernel context`, then `rustos_kexec::exit_current_image(n)`, which restores the saved Win64 context and returns from `run_pe` with `n`. |

The demo image is embedded with `include_bytes!("../../fixtures/demo.exe")`,
so the kernel needs no filesystem or boot-services access to find it. The PE
runs in ring 0 on the kernel's stack with interrupts enabled; there is no
address-space or privilege isolation. `demo.exe` has no base relocations, so
the loader's position-independent check runs instead of relocation
application.

## Observed serial output (ANSI stripped, OVMF boot lines omitted, QEMU exit 0)

```text
============================================================
  RustOS+PE kernel v0.1.0 - x86_64 UEFI stub
============================================================
UEFI stub: watchdog disabled (status 0x0)
UEFI stub: memory map 5472 bytes, 114 descriptor(s) of 48 bytes, version 1
UEFI stub: conventional RAM 463 MiB in 11 range(s), highest end 0x1fec6000, MMIO 0 MiB
UEFI stub: ExitBootServices succeeded, firmware is gone

RustOS+PE kernel v0.1.0: taking over the machine
GDT: loaded (5 entries), CS=0x0008 SS=0x0010 TR=0x0018
IDT: 256 entries, 48 handlers (vectors 0-47), loaded with lidt
PIC: remapped to vectors 32..47, IRQ0 unmasked (masks master=0xfe slave=0xff)
PIT: channel 0 mode 3 programmed, ~100 Hz
memory map: 114 descriptor(s), 463 MiB conventional in 11 range(s), highest end 0x1fec6000
frames: 130758 managed (510 MiB), 118421 free (462 MiB), 12337 in use
reserved: low 1 MiB, boot stack 0x1fc8e000..0x1fe9f000; kernel image, firmware page tables
          and MMIO are not conventional memory, so never allocated
heap: 0x100000..0x140000 (256 KiB) from 64 contiguous frames, 256 KiB free
FRAME TEST: OK (alloc 5, free 5, 118357 free frames restored, 0x141000 reusable)
HEAP TEST: OK (3 allocs, 4 frees, 256 KiB free in 1 coalesced block)
MEMORY TESTS: OK
interrupts enabled (RFLAGS.IF=true), waiting for PIT IRQ0 with hlt
[kernel-pe] timer: 20 hardware ticks observed before the PE (PIT IRQ0 live)
[kernel-pe] running embedded demo.exe (2560 bytes)
[kernel-pe] image: 16384 bytes in 4 frame(s) at 0x140000 from the kernel frame allocator
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[kernel-pe] ExitProcess(0) -> restoring the kernel context
[kernel-pe] run_pe returned exit code 0
[kernel-pe] timer after the PE: 21 -> 26 (+5 ticks), interrupts still live
[kernel-pe] post-PE kernel action: heap alloc/write/read/free OK

KERNEL PE SELFTEST OK
ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)
```

Frame addresses and counters vary slightly between boots; the markers above
do not.

## Verified

- The kernel boots under QEMU/OVMF, takes over after `ExitBootServices`, and
  installs its own GDT/TSS/IDT/PIC/PIT.
- Hardware timer ticks advance both before and after the PE run (20 ticks
  before, +5 ticks after), with interrupts enabled.
- The embedded native PE32+ `demo.exe` executes in kernel space, reached
  through the kernel's frame allocator for image memory, and its `WriteFile`
  output appears on COM1.
- `ExitProcess(0)` returns cleanly through the kexec context trampoline;
  `run_pe` reports exit code 0 and the kernel continues.
- A post-PE kernel heap alloc/write/read/free action succeeds.
- ACPI S5 poweroff on q35 works and QEMU exits 0 (three consecutive runs).
- Host tests cover the pure additions (`peimage` geometry/deadline/exit
  policy, newline expansion) plus the upstream memory-map, frame and heap
  modules, and cross-check `demo.exe`'s geometry and imports against the real
  binary with `pe-loader`.

## Limitations / not verified

- **The PE runs in ring 0 with full kernel privileges.** There is no user
  mode, no separate address space and no page-permission change for the
  image; the firmware identity mapping is reused as is.
- Only three `kernel32.dll` functions exist (`GetStdHandle`, `WriteFile`,
  `ExitProcess`). No other DLLs, ordinals, delay imports, API sets, TLS,
  threads, SEH/unwind, Windows heap or registry.
- `demo.exe` has no base relocations, so the relocation-application path is
  not exercised here (the no-relocation position-independent check is).
- The image frames are intentionally never returned to the allocator; one
  PE run per boot is the supported model (`run_pe` is non-reentrant).
- A fault inside the PE is not recoverable: the kernel exception handler
  prints the frame and halts. No Windows exception handling is installed.
- The interrupt stub preserves all general-purpose registers, but not
  XMM/YMM state. `demo.exe` contains no SSE instructions, so this is untested
  rather than proven safe for arbitrary PEs.
- No paging changes, SMP, APIC, scheduler, filesystem or drivers. Single
  core, legacy PIC/PIT only.
- Verified only under QEMU 10.2.1 + OVMF on x86_64; not tested on physical
  hardware.

## Files

- `Cargo.toml` - UEFI binary plus local `rustos-kexec` path dependency.
- `run.sh` - release build, ESP staging, QEMU boot.
- `src/main.rs` - UEFI stub, static memory map, `ExitBootServices`, panic
  handler.
- `src/uefi.rs` - minimal UEFI ABI used by the stub.
- `src/serial.rs`, `src/port.rs` - COM1 console and x86 port I/O.
- `src/gdt.rs` - GDT, TSS, IST1 for `#DF`.
- `src/idt.rs` - IDT, exception/IRQ stubs, tick counter.
- `src/pic.rs` - 8259A remap/mask/EOI and 8254 PIT.
- `src/memmap.rs` - UEFI memory-map parsing.
- `src/frame.rs` - bitmap frame allocator.
- `src/heap.rs` - first-fit free-list heap.
- `src/memory.rs` - memory setup, allocator/heap tests, post-PE kernel action.
- `src/kernel.rs` - post-UEFI sequence: timer check, PE run, post-PE check,
  shutdown.
- `src/pehost.rs` - `KexecApi` over kernel services and the embedded
  `demo.exe`.
- `src/peimage.rs` - pure, host-tested PE hosting helpers.
- `host-tests/` - host test harness that compiles the kernel's pure modules.
