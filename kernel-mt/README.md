# RustOS kernel-mt - preemptive kernel threads in the real kernel

`kernel-mt` is the RustOS kernel (based on the working `../kernel` v0.1
vertical slice) with the preemptive round-robin scheduler from
`../cpu` (`rustos-cpu`) integrated into the kernel proper. After the UEFI stub
calls `ExitBootServices`, `rustos-cpu` owns the CPU layer and three busy kernel
threads run on separate stacks, preempted only by the real 8254 PIT IRQ0. A
bounded self-test proves that every worker progressed, then powers the machine
off through ACPI S5.

- Stable Rust 1.98.1, `#![no_std]`, `#![no_main]`.
- No external crates: `core` plus one local path dependency, `rustos-cpu`.
- UEFI application `rustos-kernel-mt.efi` (target `x86_64-unknown-uefi`).
- Single core, ring 0 only.

## Build, run and test

```sh
cargo test                                  # host tests (22 passed)
cargo check --target x86_64-unknown-uefi     # UEFI type-check, no warnings
./run.sh                                    # release build + QEMU/OVMF, QEMU exits 0
./fault-demo.sh                             # optional: real #UD through the integrated IDT
```

`run.sh` builds release, stages `esp/EFI/BOOT/BOOTX64.EFI` and runs exactly:

```sh
timeout 40 qemu-system-x86_64 -machine q35 -m 512M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

Observed results on this machine (QEMU 10.2.1, OVMF):

- `cargo test`: **22 passed, 0 failed**.
- `cargo check --target x86_64-unknown-uefi`: passed with **no warnings**.
- `./run.sh`: QEMU **exited with status 0** after the kernel printed
  `KERNEL MT SELFTEST OK` and requested ACPI S5. The timeout did not fire.
- `./fault-demo.sh`: QEMU **exited with status 0** after the real `#UD`
  exception was printed by the `rustos-cpu` IDT path.

## Design and integration decisions

### One authoritative implementation per layer

Both `../kernel` and `../cpu` contain GDT/IDT/PIC/PIT and serial code. This
kernel deliberately does not link both copies of the privileged machinery:

| Layer | Authoritative implementation used here |
| --- | --- |
| GDT, TSS/IST, IDT, exception stubs, IRQ dispatch | `rustos-cpu` |
| 8259A PIC remap/mask/EOI, 8254 PIT at 100 Hz | `rustos-cpu` |
| Preemptive round-robin scheduler, thread frames/stacks | `rustos-cpu` |
| Port I/O, `cli/sti/hlt` primitives | `rustos-cpu::asm` |
| UEFI system-table ABI and UEFI stub | this kernel |
| Memory-map parsing, bitmap frame allocator, free-list heap | this kernel (v0.1 modules) |
| COM1 console and line-ending policy | this kernel (`src/serial.rs`) |
| Self-test policy, controller logic, shutdown | this kernel (`src/kernel.rs`) |

The kernel does not contain its own GDT/IDT/PIC implementation. The
`rustos-cpu` serial module is not used either: immediately after COM1 init,
`rustos_cpu::console::set_writer` redirects the CPU layer's exception console
to the kernel's COM1 writer. The kernel's own `kprintln!` expands bare LF to
CRLF, while the bridge writes `rustos-cpu` strings verbatim because that crate
already emits CRLF.

`rustos-cpu` is the only dependency:

```toml
rustos-cpu = { path = "../cpu" }
```

### Boot flow

1. **UEFI stub** (`src/main.rs`, `src/uefi.rs`): COM1 banner, watchdog off,
   `GetMemoryMap` into a static 64 KiB buffer, `ExitBootServices` with the
   v0.1 refresh/retry loop, then `cli`.
2. **CPU takeover** (`rustos_cpu::init(100)`): `rustos-cpu` loads its 7-entry
   GDT and TSS, installs the 256-gate IDT, remaps the PIC to vectors 32..47 and
   programs PIT channel 0 in mode 3 at 100 Hz. IRQ0 is unmasked only just
   before `sti`.
3. **Memory** (`src/memory.rs`, `src/frame.rs`, `src/heap.rs`): the saved UEFI
   map becomes a bitmap frame allocator, a 256 KiB heap is carved from 64
   contiguous frames, and the v0.1 frame/heap tests run **before** any thread
   starts.
4. **Scheduler** (`rustos_cpu::sched`): thread 0 is the controller context
   (the kernel main stack). Threads A, B and C are spawned on separate static
   8 KiB stacks. Quantum is one PIT tick.
5. **Preemption phase**: `sti`; for 300 PIT ticks the three workers spin for a
   fixed amount of work, increment their counters and print every 100 work
   units. They never call `yield_now`; the only source of switches is IRQ0
   entering `sched::on_timer_tick`.
6. **Controller and exit**: thread 0 waits for 300 ticks with `hlt` (idling,
   not yielding), sets `STOP`, then waits up to 100 more ticks for A/B/C to
   observe it and call `sched::exit`.
7. **Verification and shutdown**: the controller prints ticks, context
   switches, per-thread counters and states, checks fairness, prints
   `KERNEL MT SELFTEST OK`, then writes ACPI S5 (`outw(0x604, 0x2000)`) on
   q35. A `cli; hlt` loop is the fallback.

### Fairness check

`src/mt.rs` is host-tested policy, not scheduler state. A worker is considered
starved below **10%** of the total worker count and a monopolizer above
**50%**. The observed run was `min=30% max=35%`, with all three counters
non-zero, so all workers progressed and none was starved or monopolized.
These thresholds are empirical self-test guards, not real-time guarantees.

## Observed serial output (ANSI stripped, QEMU exit status 0)

Firmware control sequences are stripped. Addresses and counters vary between
boots; the markers do not.

```text
BdsDxe: loading Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
BdsDxe: starting Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)

============================================================
  RustOS-MT kernel v0.1.0 - UEFI stub, rustos-cpu scheduler
============================================================
UEFI stub: watchdog disabled (status 0x0)
UEFI stub: memory map 5472 bytes, 114 descriptor(s) of 48 bytes, version 1
UEFI stub: conventional RAM 463 MiB in 11 range(s), highest end 0x1fec6000, MMIO 0 MiB
UEFI stub: ExitBootServices succeeded, firmware is gone

RustOS-MT kernel v0.1.0: taking over the machine
GDT: rustos-cpu loaded 7 entries (kernel CS=0x0008, SS=0x0010, TSS=0x0028, rsp0=0x1df3f170)
IDT: 256 gates from rustos-cpu (exceptions 0-31, PIC IRQs 32-47, yield vector 0x30)
PIC: 8259 pair remapped to vectors 32..47; IRQ0 will be the only unmasked line
PIT: channel 0 mode 3 at 100 Hz (10 ms/tick), scheduler quantum 1 tick(s)
memory map: 114 descriptor(s), 463 MiB conventional in 11 range(s), highest end 0x1fec6000
frames: 130758 managed (510 MiB), 118416 free (462 MiB), 12342 in use
reserved: low 1 MiB, boot stack 0x1fc8e000..0x1fe9f000; kernel image, firmware page tables
          and MMIO are not conventional memory, so never allocated
heap: 0x100000..0x140000 (256 KiB) from 64 contiguous frames, 256 KiB free
FRAME TEST: OK (alloc 5, free 5, 118352 free frames restored, 0x141000 reusable)
HEAP TEST: OK (3 allocs, 4 frees, 256 KiB free in 1 coalesced block)
MEMORY TESTS: OK
scheduler: thread 0 is this controller; spawned A=1 B=2 C=3 on separate 8 KiB stacks
scheduler: round-robin, quantum 1 tick(s), 8 thread slots; workers never call yield
interrupts: enabling; PIT IRQ0 will preempt the busy workers (target 300 ticks)
[thread C] iteration 100 at tick 47
[thread B] iteration 100 at tick 50
[thread A] iteration 100 at tick 57
[thread C] iteration 200 at tick 95
[thread B] iteration 200 at tick 102
[thread A] iteration 200 at tick 117
[thread C] iteration 300 at tick 151
[thread B] iteration 300 at tick 158
[thread A] iteration 300 at tick 173
[thread C] iteration 400 at tick 195
[thread B] iteration 400 at tick 206
[thread A] iteration 400 at tick 241
[thread C] iteration 500 at tick 251
[thread B] iteration 500 at tick 266
[thread A] iteration 500 at tick 293
[thread C] iteration 600 at tick 299
controller: 300 ticks reached at tick 300, requesting worker exit
[thread A] exiting after 513 iterations
[thread B] exiting after 567 iterations
[thread C] exiting after 606 iterations
scheduler stats: ticks=301 context_switches=304 current_thread=0
thread counters: A=513 B=567 C=606 (total 1686)
thread states: A=Some(Dead) B=Some(Dead) C=Some(Dead)
fairness: min=30% max=35% starved=false monopolized=false -> PASS

KERNEL MT SELFTEST OK
ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)
```

## Exception-path check (optional)

`./fault-demo.sh` builds with `--features fault-demo`, runs the same memory
tests, installs a fatal hook and executes `ud2`. The integrated IDT reported:

```text
fault-demo: triggering #UD through the integrated rustos-cpu IDT

*** CPU EXCEPTION: #UD invalid opcode
    vector=6 error=0x0 RIP=0x1df088d3
    CS=0x8 RFLAGS=0x10002 RSP=0x1fe8e460 SS=0x10

FAULT DEMO: exception reported through the integrated IDT
```

The demo hook then powers QEMU off (exit 0). In the normal build a fatal
exception halts instead, so a broken boot cannot masquerade as success.

## Verified

- QEMU/OVMF boots the UEFI application, exits Boot Services and runs the
  kernel with no firmware services.
- `rustos-cpu` GDT/TSS, IDT, PIC and 100 Hz PIT are installed in the real
  kernel; IRQ0 is the hardware timer interrupt that preempts the threads.
- The v0.1 frame-allocator and heap tests still pass before threading.
- Three busy workers on separate stacks all made progress: A=513, B=567,
  C=606; 304 context switches over 301 ticks; no worker starved or
  monopolized the CPU.
- The controller observed the bounded run, requested exit, and all three
  workers reached `Dead`.
- `KERNEL MT SELFTEST OK` was followed by ACPI S5 and QEMU exit status 0.
- The optional `#UD` path prints a complete exception frame through the
  integrated IDT and exits QEMU with status 0.
- `cargo test` (22 host tests) and `cargo check --target x86_64-unknown-uefi`
  both pass without warnings.

## Not verified / limitations

- Single core only. The scheduler's critical sections use `cli`; there is no
  SMP, APIC, per-CPU state or cross-CPU locking.
- Legacy 8259 PIC and 8254 PIT only; no APIC timer, TSC deadline or HPET.
- Ring 0 only: no user mode, syscalls, address-space isolation or process
  model. The `rustos-cpu` user GDT entries and `TSS.rsp0` exist but are not
  exercised.
- No own page tables. The kernel keeps OVMF's identity mapping; the frame
  allocator manages physical frames only.
- Kernel threads are static: at most 8 scheduler slots, 8 KiB stacks, no join
  or reaping beyond the `Dead` state. There is no separate idle thread; the
  controller context uses `hlt` while waiting.
- The interrupt frame saves general-purpose registers, not XMM/YMM state.
  These workers use no floating point or SIMD; arbitrary preempted code with
  FPU/SIMD state is not proven safe.
- Only `#UD` is demonstrated in the fault-demo build. The other exception and
  IRQ vectors are installed by `rustos-cpu` but are not triggered here.
- Fairness is demonstrated for this run and workload, not guaranteed in a
  real-time sense.
- Verified only under QEMU 10.2.1 + OVMF on x86_64, not on physical hardware.

## Files

- `Cargo.toml`, `Cargo.lock` - UEFI binary + host-testable library, local
  `rustos-cpu` dependency, release profile.
- `src/main.rs` - UEFI stub, static memory map, `ExitBootServices`, panic
  handler.
- `src/kernel.rs` - CPU-layer integration, thread bodies, controller,
  verification, ACPI shutdown.
- `src/serial.rs` - COM1 console using `rustos-cpu` port I/O.
- `src/memory.rs` - memory setup and the v0.1 frame/heap tests.
- `src/frame.rs`, `src/heap.rs`, `src/memmap.rs`, `src/uefi.rs` - the v0.1
  kernel's memory and UEFI support modules, copied into this self-contained
  output.
- `src/lib.rs`, `src/mt.rs` - host-testable library exports and fairness
  policy.
- `run.sh` - release build, ESP staging and the required QEMU command.
- `fault-demo.sh` - optional `#UD` integration check.
- `README.md` - this document.
- `esp/`, `esp-fault/`, `target/` - generated staging and build outputs.
