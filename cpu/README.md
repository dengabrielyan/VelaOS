# rustos-cpu - CPU, interrupts and scheduler layer

`no_std` library with zero external dependencies, plus a UEFI selftest app
that boots in QEMU + OVMF and exercises everything on real (emulated)
hardware. Stable Rust 1.98.1.

## What it provides

| module | contents |
|--------|----------|
| `gdt` | GDT in a static: null, kernel code/data, user code/data (DPL 3), 64-bit TSS descriptor; `lgdt` + full segment reload (CS via `lretq`), `ltr`; TSS with `rsp0` and IST1 for `#DF` |
| `interrupts` | 256-gate IDT (`lidt`), per-vector stubs for 0..31 and IRQ 32..47, a default stub, common register save/restore, exception reporting (vector, error, RIP, CS, RFLAGS, RSP, SS, CR2 for `#PF`), timer/IRQ/yield dispatch |
| `pic` | 8259 pair remapped to 32..47, mask/unmask/EOI; the ICW sequence is a pure function tested on the host |
| `pit` | 8254 channel 0 at ~100 Hz (mode 3), tick counter, divisor/tick math |
| `rtc` | coherent CMOS snapshots with bounded reads and validation of BCD, binary, 12-hour and 24-hour formats |
| `sched` | kernel threads (TCB with saved RSP, state, switches), per-thread stacks, preemptive round-robin on PIT ticks, cooperative `yield_now`, `exit`/dead state, interrupt-disabled critical sections |
| `serial`, `console` | COM1 115200 8N1 output; pluggable writer callback used by the exception handlers |
| `asm`, `stack`, `sync` | port I/O, `cli/sti/hlt`, `InterruptGuard`, static stacks, `SyncUnsafeCell` |

### Interrupt frame

In 64-bit mode the CPU pushes `SS:RSP:RFLAGS:CS:RIP` on every interrupt
(even ring 0 to ring 0), and `iretq` pops all five. The stub adds
`vector`/`error`, then `isr_common` saves the 15 general-purpose registers.
The resulting layout is `interrupts::InterruptFrame`:

```
r15 r14 r13 r12 r11 r10 r9 r8 rbp rdi rsi rdx rcx rbx rax
vector error rip cs rflags rsp ss
```

Immediately below each frame is a 16-byte-aligned, 512-byte FXSAVE64
area for x87, MXCSR and XMM0..15. The entry stub saves it before calling
Rust and clears DF. The return path switches to the stack chosen by
`dispatch`, restores that stack's FX image, pops the general registers
and executes `iretq`. The interrupted RFLAGS restore the original DF.

`sched::spawn` takes an exclusive static stack of at least 4 KiB. Reserve
more for nested calls and large locals. A fresh thread starts with an
empty x87 stack, default MXCSR, zeroed XMM registers and the 32-byte home
space required by the Win64 ABI. Its entry must never return.

### Two ABI details worth knowing

* The UEFI target's C ABI is the **Microsoft x64** ABI (first argument in
  `RCX`), while the naked stub passes the frame pointer in `RDI`. `dispatch`
  is therefore declared `extern "sysv64"`.
* Kernel code must not use the red zone: an interrupt uses the current
  stack. `x86_64-unknown-uefi` already disables it (checked in the emitted
  assembly).

## Build and test

```sh
cd outputs/rustos/cpu
cargo test                                   # host unit tests (pure logic)
cargo check --target x86_64-unknown-uefi      # library for the UEFI target
```

## Selftest in QEMU

`run.sh` builds `selftest/` (a UEFI app with a path dependency on this
crate), stages it as `EFI/BOOT/BOOTX64.EFI` on a FAT ESP directory and runs:

```sh
timeout 25 qemu-system-x86_64 -machine q35 -m 256M -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 -net none \
  -serial stdio -display none -no-reboot
```

The selftest:

1. prints a banner on COM1 and requires successful UEFI Boot Services exit
   before replacing the firmware's descriptor tables,
2. installs GDT/TSS/IDT, remaps the PIC, starts the PIT at 100 Hz;
3. spawns three threads on separate 8 KiB stacks. Each holds distinct
   XMM0/XMM15 and MXCSR values and sets DF across a timer preemption
   before counting fixed-size work units,
4. waits 300 PIT ticks with interrupts enabled (the threads never yield -
   every switch is timer preemption);
5. asks the threads to exit, checks that all ran, that no thread starved or
   monopolized the CPU and that ticks/switches advanced;
6. prints `CPU SELFTEST OK` and shuts down with ACPI S5 (`outw 0x604,
   0x2000` on q35), falling back to `cli; hlt`.

The launcher checks the QEMU status, all three register checks and the
final success marker. A guest panic that shuts QEMU down cleanly fails
the selftest.

Observed serial output (abridged):

```
[cpu-selftest] ExitBootServices: done, running without firmware
[cpu-selftest] GDT loaded, TSS rsp0=0xe706170, IDT loaded with 256 gates
[cpu-selftest] PIC remapped to vectors 32..47, PIT running at 100 Hz
[cpu-selftest] spawned threads A=1 B=2 C=3 on separate 8 KiB stacks
[cpu-selftest] interrupts on, waiting for 300 PIT ticks
[thread A] XMM0/XMM15, MXCSR and DF preserved across IRQ0
[thread B] XMM0/XMM15, MXCSR and DF preserved across IRQ0
[thread C] XMM0/XMM15, MXCSR and DF preserved across IRQ0
[thread C] iteration 200 at tick 183
[thread B] iteration 200 at tick 186
[thread A] iteration 200 at tick 193
[thread A] exiting after 317 iterations
[thread B] exiting after 330 iterations
[thread C] exiting after 332 iterations
[cpu-selftest] ticks=301 switches=304 exited_threads=3
[cpu-selftest] counters: A=317 B=330 C=332 (total 979)
CPU SELFTEST OK
[cpu-selftest] A=317 B=330 C=332 ticks=301 switches=304
[cpu-selftest] shutdown: ACPI S5 (port 0x604)
```

## Limitations

* The FX image excludes extended AVX and AVX-512 state. Keep those ISA
  extensions disabled for this kernel.
* Single core; the scheduler's critical sections rely on `cli`.
* The user-mode descriptors and `TSS.rsp0` are set up here. Ring-3
  virtual-memory and ELF foundations live in `process-vm/` and `elf-user/`.
* Threads and stacks are static (max 8 threads, no heap); there is no
  joining or reaping beyond the `Dead` state.
* The exception paths are implemented for every vector but are only
  verified by a deliberate `#UD` run, not by the normal selftest flow.
