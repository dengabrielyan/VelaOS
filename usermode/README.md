# rustos-usermode

Ring 3 (user mode) support for RustOS, as a `no_std` library plus a UEFI
selftest that is actually booted in QEMU+OVMF.

* `rustos-usermode` (this directory): GDT/TSS, IDT, 4-level paging, ring 3
  entry/exit, and the `int 0x80` syscall layer. Zero external crates.
* `selftest/`: a UEFI application (`x86_64-unknown-uefi`) with a path
  dependency on the library. It initializes COM1, allocates private memory,
  calls `ExitBootServices`, installs its own page tables/GDT/TSS/IDT, runs two
  embedded ring 3 programs and powers the machine off.

Stable Rust 1.98.1, no nightly features.

## Syscall ABI (`int 0x80`)

RustOS uses the legacy `int 0x80` gate (IDT vector `0x80`, DPL 3) rather than
`syscall`/`sysret`. There is no `swapgs` and no MSR setup; the CPU switches to
`TSS.rsp0` on the privilege change, which keeps the entry stub simple, and the
kernel can abandon the interrupt frame on exit.

| register | meaning |
|----------|---------|
| `rax` | syscall number (in), return value (out) |
| `rdi` | argument 1 |
| `rsi` | argument 2 |
| `rdx` | argument 3 |

Return values are non-negative on success, or a small negative error code in
two's complement: `-1` bad file descriptor, `-2` bad user pointer, `-3` invalid
argument, `-38` unknown syscall.

| nr | name | arguments | returns |
|----|------|-----------|---------|
| 1 | `write` | fd, buf, len | bytes written |
| 2 | `exit` | code | does not return to ring 3 |
| 3 | `getpid` | - | 1 |
| 4 | `yield` | - | 0 |

`write` accepts fd 1 (stdout) and 2 (stderr); both go to the serial writer
callback registered with `syscall::set_writer` (the selftest registers COM1).
Buffers must lie entirely inside the user code or user stack range registered
with `syscall::set_user_memory`; the kernel copies them through a 256-byte
bounce buffer and never trusts the raw pointer. The stub clobbers `rcx`, `r8`,
`rdi`, `rsi`, `rdx`; `rbx`, `rbp`, `r12`-`r15`, `rip`, `rsp`, `rflags`, `cs`,
`ss` are preserved (`iretq`).

Every syscall prints the saved `CS` and its CPL in the kernel; the dispatcher
refuses calls whose `CS & 3 != 3` (a ring 0 caller could otherwise forge "user"
pointers).

## GDT / TSS

| index | selector | descriptor |
|-------|----------|------------|
| 0 | 0x00 | null |
| 1 | 0x08 | kernel code, DPL 0, 64-bit (`0x00AF9A000000FFFF`) |
| 2 | 0x10 | kernel data, DPL 0 (`0x00CF92000000FFFF`) |
| 3 | 0x18 | user data, DPL 3 (`0x00CFF2000000FFFF`) |
| 4 | 0x20 | user code, DPL 3, 64-bit (`0x00AFFA000000FFFF`) |
| 5-6 | 0x28 | 64-bit TSS, 16-byte system descriptor |

The TSS (104 bytes) is installed with `ltr`; `TSS.rsp0` points at the top of a
dedicated 32 KiB kernel stack that is used for every ring 3 -> ring 0
transition, and `iomap_base = 104` (no I/O bitmap, so ring 3 cannot do port
I/O).

## Ring 3 entry / exit

`usermode::run_user(entry, stack_top)`:

1. saves `rbx`, `rbp`, `r12`-`r15` and the kernel `rsp`,
2. pushes `SS=0x1B`, `RSP=stack_top`, `RFLAGS=0x202`, `CS=0x23`, `RIP=entry`
   and executes `iretq`,
3. returns the exit code when `usermode::exit_to_kernel(code)` restores the
   saved stack/registers and `ret`s into the original caller.

`exit_to_kernel` is used both by the `exit` syscall and by the exception
dispatcher, so a faulting user program is terminated exactly like one that
calls `exit`. A fault in ring 0 halts instead.

## Memory layout

The selftest builds its own 4-level tables: physical memory (`0..4 GiB`) is
identity-mapped with 2 MiB supervisor pages, while the user pages live in PML4
slot 255 with `U/S = 1` on every level:

| virtual address | contents |
|-----------------|----------|
| `0x0000_7FFF_0000_0000` | user code page (1 page) |
| `0x0000_7FFF_0010_0000` | user stack (8 pages, top `0x7FFF_0010_8000`) |

`CR4.SMEP/SMAP` are cleared when the firmware enabled them (the kernel reads
user buffers); `CR4.PCIDE` is cleared before the `CR3` switch so the TLB is
flushed. 5-level paging (`CR4.LA57`) is not supported and is reported instead
of silently misconfigured. `#PF`, `#GP`, `#DF`, `#UD` have dedicated handlers;
every other vector has a catch-all stub.

## Build, test, run

```sh
# host unit tests (address math, page-table walk, descriptor encoding, ...)
cargo test

# library for the UEFI target
cargo check --target x86_64-unknown-uefi

# selftest (builds, installs to esp/EFI/BOOT/BOOTX64.EFI, boots QEMU)
./run.sh
```

`run.sh` executes exactly:

```sh
timeout 25 qemu-system-x86_64 -machine q35 -m 256M -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 -net none -serial stdio -display none -no-reboot
```

## Observed serial output (QEMU + OVMF, q35)

See `serial-output.log` for the full capture. The relevant part:

```
[uefi] rustos-usermode selftest: start (ring 3 + int 0x80)
[uefi] AllocatePages(32) -> 0xdf22000 (zeroed)
[uefi] memory map: 5568 bytes, 116 descriptors of 48 bytes, key 0x4c7
[uefi] ExitBootServices done: firmware is gone
[kernel] ring 0 setup: interrupts off, 8259 PIC masked
[kernel] page tables: root=0xdf22000, identity 0..0x100000000 (supervisor 2M pages)
[kernel] CR3 loaded; running on the kernel page tables
[kernel] GDT+TSS loaded (ltr 0x28): kernel cs=0x8 ss=0x10, user cs=0x23 ss=0x1b, rsp0=0xdf33000
[kernel] IDT loaded: int 0x80 gate DPL=3, exception handlers installed
[kernel] user code  0x7fff00000000 -> pa 0xdf34000 (U/S=1)
[kernel] user stack 0x7fff00100000 -> pa 0xdf35000 (U/S=1, top 0x7fff00108000)
[kernel] kernel page 0x1000 -> pa 0x1000 (U/S=0)
[kernel] phase 1: 59 byte user program at 0x7fff00000000, entering ring 3
[kernel] int 0x80: syscall 1 from CPL=3 (CS=0x23)
Hello from ring 3!
[kernel] int 0x80: syscall 2 from CPL=3 (CS=0x23)
[kernel] exit(0) requested from ring 3
[kernel] back in ring 0 (saved rsp 0xfe8e548): user exit code = 0
[kernel] phase 2: faulting user program (writes kernel memory)
[kernel] exception vector=14 error=0x7 rip=0x7fff00000005 cs=0x23 rflags=0x10202 cpl=3
[kernel] page fault at cr2=0x1000 (protection write, user)
[kernel] fault in ring 3: terminating the user program
[kernel] faulting program exit code = -14 (expected -14)
USERMODE SELFTEST OK
[kernel] shutting down
```

The run ends with QEMU powering off through ACPI port `0x604`
(`SLP_TYP=S5 | SLP_EN`); no timeout is hit.

## Verified vs not verified

Verified in QEMU+OVMF:

* `iretq` into ring 3 (`CS=0x23`, `SS=0x1B`, `RFLAGS=0x202`),
* `int 0x80` from ring 3 with the CPU switching to `TSS.rsp0`, `CS&3 == 3`
  checked and printed,
* `write` goes through pointer validation to the COM1 callback
  (`Hello from ring 3!`),
* `exit(0)` returns to the kernel continuation with exit code 0,
* user pages are user-accessible while kernel pages are not: a ring 3 write
  to `0x1000` raises `#PF` (error `0x7`, `CR2=0x1000`) and the handler
  terminates the program with exit code `-14`,
* clean ACPI shutdown.

Not covered / limitations:

* `getpid` and `yield` are implemented but not exercised by the embedded
  programs (no scheduler yet; `yield` is a no-op).
* Only one user address space and one process at a time; no scheduling,
  no preemption (the 8259 is masked), no SMP.
* No `syscall`/`sysret` path (`EFER.SCE`, `STAR`, `LSTAR`, `FMASK`).
* 5-level paging is rejected, not supported.
* The user code page is writable by user mode (W^X is not enforced yet).
* No filesystem, no ELF/PE user loader: the program is embedded machine code.

## Files

- `Cargo.toml` - library manifest (no dependencies).
- `src/lib.rs` - module list and crate docs.
- `src/gdt.rs` - GDT/TSS descriptors, `lgdt`/`ltr`, selectors.
- `src/idt.rs` - IDT gates, syscall/exception stubs, dispatcher.
- `src/paging.rs` - address math, `UserRange`, page-table builder.
- `src/serial.rs` - COM1 driver and port I/O helpers.
- `src/syscall.rs` - `int 0x80` ABI, dispatcher, handlers.
- `src/usermode.rs` - ring 3 entry/exit stubs.
- `src/userprog.rs` - embedded user programs (`.utext` section).
- `selftest/Cargo.toml`, `selftest/src/main.rs`, `selftest/src/uefi.rs` -
  the UEFI selftest application and its minimal firmware glue.
- `run.sh` - build + install to `esp/` + boot in QEMU.
- `serial-output.log` - captured serial output of the run above.
