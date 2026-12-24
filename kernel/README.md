# RustOS kernel - x86_64 vertical slice

A real, bootable x86_64 kernel delivered as a UEFI application
(`rustos-kernel.efi`, target `x86_64-unknown-uefi`). The UEFI stub sets up COM1,
disables the watchdog, saves the firmware memory map into a static buffer and
calls `ExitBootServices`. After that the kernel owns the machine: its own GDT
and TSS, IDT with exception handlers, remapped 8259A PIC, programmed 8254 PIT,
a physical frame allocator, a kernel heap, and a deterministic boot self-test
that powers the machine off through ACPI.

- Stable Rust 1.98.1, `#![no_std]`, `#![no_main]`.
- No external crates: only `core` (host tests use `std`).
- Single core, ring 0 only.

## Build, run, test

```sh
./run.sh          # release build + QEMU/OVMF boot self-test (exits 0 on ACPI poweroff)
./fault-demo.sh   # separate build that deliberately triggers all five exception classes

cd host-tests && cargo test   # 15 host unit tests for memory-map parsing, frame allocator, heap
```

`run.sh` builds release, stages `esp/EFI/BOOT/BOOTX64.EFI`, and runs exactly:

```sh
timeout 30 qemu-system-x86_64 -machine q35 -m 512M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

## Boot flow

1. **UEFI stub** (`src/main.rs`, `src/uefi.rs`): COM1 banner, watchdog off,
   `GetMemoryMap` into a 64 KiB static buffer (retries on
   `EFI_BUFFER_TOO_SMALL` and rejects a map larger than the buffer),
   `ExitBootServices`. If the firmware rejects the map key, the map is fetched
   again and the call retried. Interrupts are masked immediately afterwards.
2. **CPU takeover** (`src/gdt.rs`, `src/idt.rs`, `src/pic.rs`): load a 5-entry
   GDT (null, kernel code `0x08`, kernel data `0x10`, 64-bit TSS `0x18`) and
   reload CS/DS/ES/SS/FS/GS; load a 104-byte TSS whose IST1 is an 8 KiB static
   stack used by `#DF`; load a 256-entry IDT (vectors 0-47 populated, all others
   not present); remap the PIC to vectors 32..47 and unmask only IRQ0; program
   PIT channel 0 in mode 3 for ~100 Hz.
3. **Memory** (`src/memory.rs`, `src/frame.rs`, `src/heap.rs`): parse the saved
   map, free `EfiConventionalMemory` ranges into a bitmap allocator, reserve the
   low 1 MiB and the boot stack, carve a 256 KiB heap out of 64 contiguous
   frames, then run write/read and alloc/free tests on both.
4. **Interrupts**: `sti`, then the kernel waits in `hlt` and prints a heartbeat
   every 100 hardware timer ticks. The tick counter is incremented only by the
   IRQ0 handler in `src/idt.rs`, so a spin counter cannot fake it.
5. **Self-test**: after 300 ticks (3 heartbeats) it prints
   `KERNEL SELFTEST OK` and writes ACPI S5 to the q35 PM1a control port
   (`outw(0x604, 0x2000)`), so QEMU exits with status 0.

## Observed serial output (ANSI stripped, QEMU exit status 0)

```text
============================================================
  RustOS kernel v0.1.0 - x86_64 UEFI stub
============================================================
UEFI stub: watchdog disabled (status 0x0)
UEFI stub: memory map 5472 bytes, 114 descriptor(s) of 48 bytes, version 1
UEFI stub: conventional RAM 463 MiB in 11 range(s), highest end 0x1fec6000, MMIO 0 MiB
UEFI stub: ExitBootServices succeeded, firmware is gone

RustOS kernel v0.1.0: taking over the machine
GDT: loaded (5 entries), CS=0x0008 SS=0x0010 TR=0x0018
IDT: 256 entries, 48 handlers (vectors 0-47), loaded with lidt
PIC: remapped to vectors 32..47, IRQ0 unmasked (masks master=0xfe slave=0xff)
PIT: channel 0 mode 3 programmed, ~100 Hz
memory map: 114 descriptor(s), 463 MiB conventional in 11 range(s), highest end 0x1fec6000
frames: 130758 managed (510 MiB), 118424 free (462 MiB), 12334 in use
reserved: low 1 MiB, boot stack 0x1fc8e000..0x1fe9f000; kernel image, firmware page tables
          and MMIO are not conventional memory, so never allocated
heap: 0x100000..0x140000 (256 KiB) from 64 contiguous frames, 256 KiB free
FRAME TEST: OK (alloc 5, free 5, 118360 free frames restored, 0x141000 reusable)
HEAP TEST: OK (3 allocs, 4 frees, 256 KiB free in 1 coalesced block)
MEMORY TESTS: OK
interrupts enabled (RFLAGS.IF=true), waiting for PIT IRQ0 with hlt
heartbeat: 100 hardware timer ticks (~1 s at 100 Hz)
heartbeat: 200 hardware timer ticks (~2 s at 100 Hz)
heartbeat: 300 hardware timer ticks (~3 s at 100 Hz)

KERNEL SELFTEST OK
ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)
```

(OVMF also prints its own boot lines and terminal escapes before the kernel
banner; they are omitted here.)

## Exception verification

`fault-demo.sh` builds with `--features fault-demo` and triggers each required
exception for real in one boot:

- `#UD` (`ud2`), `#DE` (`div` by zero), `#GP` (`mov ds, ax` with selector
  `0x28`, outside the GDT limit): the handler prints vector, error code, RIP, CS,
  RFLAGS, then rewrites the saved RIP to a resume label and `iretq`s back.
- `#PF` (read of unmapped `0x00007000dead0000`): the handler prints the vector,
  error code and **CR2/CR3**, then resumes.
- `#DF`: the `#PF` IDT gate's code selector is deliberately corrupted and `#PF`
  is triggered again. Delivery of `#PF` then raises `#GP`, which the CPU
  escalates to `#DF`. The `#DF` handler runs on IST1 (observed handler RSP
  `0x1df3ef30`, inside the kernel image, not the boot stack
  `0x1fe8e438`), prints, and powers off.

The script asserts all markers in the serial log and QEMU exit status 0.

## Genuinely kernel-owned vs. still limited

Kernel-owned after `ExitBootServices`:

- GDT, TSS/IST, IDT, all exception stubs and IRQ dispatch.
- PIC mask/remap state and PIT programming.
- Interrupt-driven tick counter and `hlt` idle.
- Physical frame bitmap allocator and the free-list heap.
- ACPI poweroff.

Still limited (honest list):

- **No own page tables.** The kernel keeps the page tables OVMF built and runs
  on their identity mapping. It does not modify CR3 or map memory itself; the
  frame allocator tracks physical frames only. (The separate `mm/` M1 task owns
  paging.) Because of that, arbitrary allocated frames are accessible, but no
  virtual-memory protection or per-process address space exists.
- Ring 0 only: no user mode, scheduler, syscalls, filesystem, drivers or shell.
  There is no interactive serial shell in this slice; the boot self-test is the
  interface.
- Single core, no SMP, no APIC (legacy PIC/PIT only), no NMI handling beyond a
  halting handler.
- The heap is a kernel-owned arena used by the self-tests; it is not wired as
  Rust's `#[global_allocator]` (no `alloc` crate is used).
- `#DF` has IST1; other exceptions share the current kernel stack.
- The fault demo corrupts the `#PF` gate on purpose in its throwaway build.
- Verified only under QEMU 10.2.1 + OVMF on x86_64; not tested on physical
  hardware.

## Files

- `Cargo.toml`, `.cargo/config.toml` - UEFI target, release profile, features.
- `run.sh` - build, stage ESP, boot the self-test in QEMU.
- `fault-demo.sh` - build with `fault-demo`, boot, assert exception output.
- `src/main.rs` - UEFI stub, static memory map, `ExitBootServices`, panic handler.
- `src/uefi.rs` - minimal UEFI ABI with `offset_of!` assertions.
- `src/serial.rs`, `src/port.rs` - COM1 console and x86 port I/O/control registers.
- `src/gdt.rs` - GDT, TSS, IST1 for `#DF`.
- `src/idt.rs` - IDT, assembly stubs, dispatch, exception/IRQ handlers, ticks.
- `src/pic.rs` - 8259A remap/mask/EOI and 8254 PIT.
- `src/memmap.rs` - pure UEFI memory-map parsing.
- `src/frame.rs` - bitmap frame allocator (single and contiguous allocation).
- `src/heap.rs` - first-fit free-list heap with coalescing.
- `src/memory.rs` - kernel memory setup and real allocator/heap tests.
- `src/kernel.rs` - post-UEFI kernel sequence, heartbeat loop, ACPI shutdown.
- `src/fault_demo.rs` - deliberate `#UD/#DE/#GP/#PF/#DF` demo (feature-gated).
- `host-tests/` - host unit tests including the kernel's own pure modules.
