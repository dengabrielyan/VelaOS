# rustos-pe-kernel

The current kernel-v3 host supplies a fresh process root, guarded stack,
separate writable data, timeout and cleanup per launch. The console subset
includes GetStdHandle, WriteFile, WriteConsoleA/W, ExitProcess, GetLastError,
SetLastError, GetTickCount/64, QueryPerformanceCounter/Frequency, GetFileType
and GetConsoleMode. See [current tests](../README.md). The Stage 1 integration
notes below describe the earlier host and its initial ABI.

`rustos-pe-kernel` is a kernel-embeddable ring 3 PE service for RustOS Stage 1.
It turns the proven `pe-user` demo into a `no_std` library that runs a Windows
PE32+ executable at CPL 3 **inside a host kernel's existing environment**:

* the host owns the one GDT/TSS, the one IDT, the one 4-level page-table root
  and the physical frame allocator/heap;
* the service never executes `lgdt`, `lidt`, `ltr`, loads `CR3`, or allocates
  from a heap of its own;
* the service maps the PE into user pages supplied by the host, patches the
  `kernel32.dll` IAT to user-mode thunks, asks the host to install one
  `int 0x80` gate in its single IDT, enters CPL 3 with `iretq`, validates user
  pointers against host-registered ranges, writes PE output through a host
  console sink and returns to the host continuation with the `ExitProcess`
  code.

Stable Rust 1.98.1, `#![no_std]` (the library only switches to `std` for its
host-side unit tests). There are no external crates; the only dependency is the
local path crate `../pe-loader` (`rustos-pe-loader`). No real Windows DLLs are
used.

The QEMU-verified selftest lives in `selftest/` and is a separate
`x86_64-unknown-uefi` crate. Its minimal host harness provides exactly one GDT,
one TSS, one IDT, one PML4 and one UEFI-owned frame bump allocator, implements
`PeKernelHost` on top of them and runs the real `fixtures/demo.exe`.

## Files

| Path | Purpose |
| --- | --- |
| `Cargo.toml`, `Cargo.lock` | Library manifest (`rustos-pe-kernel`), local `pe-loader` dependency only |
| `src/lib.rs` | Crate docs, public re-exports, `run_demo`, `run_demo_with_config`, API-level tests |
| `src/host.rs` | `PeKernelHost` host trait, `Ring3Setup`, `SyscallEntry`, `UserAccess`, `UserPageFlags`, `ConsoleSink` |
| `src/error.rs` | `PeKernelError` and `Display` |
| `src/pe_map.rs` | PE validation, mapping into host frames, W^X policy, relocation handling, position-independence scan, IAT patching, `PeRunConfig` |
| `src/memory.rs` | `UserRange`, `PageMap` (fixed-capacity VA->PA table), address alignment/canonical helpers |
| `src/thunks.rs` | Three Win64-to-`int 0x80` user thunks and their encodings |
| `src/syscall.rs` | Syscall numbers/handlers, `RegionTable`, pointer validation, `WriteFile`/`GetStdHandle`/`ExitProcess` |
| `src/usermode.rs` | `int 0x80` entry stub, `iretq` into ring 3, exit-to-host continuation trampoline, `terminate_user` |
| `src/cell.rs` | `SyncCell` for the service's single-threaded static state |
| `src/test_support.rs` | Host-side `MockHost` and 4 KiB-aligned `TestFrame` for unit tests |
| `selftest/` | `x86_64-unknown-uefi` selftest app: `main.rs`, `host.rs`, `gdt.rs`, `idt.rs`, `paging.rs`, `serial.rs`, `uefi.rs` |
| `selftest/esp/` | Staged FAT ESP used by `run.sh` (`EFI/BOOT/BOOTX64.EFI`) |
| `run.sh` | Builds the selftest, stages the ESP, boots QEMU+OVMF; exit status is QEMU's |
| `serial-output.log` | Observed serial output of the verified run |

## Host API: `PeKernelHost`

Everything privileged goes through one clearly named trait,
`pub trait PeKernelHost`, implemented by the integrating kernel. The library
uses it as `&mut dyn PeKernelHost`.

| Method | Contract |
| --- | --- |
| `alloc_user_frame(&mut self) -> Result<u64, PeKernelError>` | Allocate one **zeroed** 4 KiB physical frame for a user page. The returned physical address must be aligned to 4096, exclusively owned for this run and readable/writable from ring 0 through its physical address (identity map or physical window). |
| `map_user_page(&mut self, va: u64, pa: u64, flags: UserPageFlags) -> Result<(), PeKernelError>` | Install a 4 KiB mapping `va -> pa` in the host's current page tables with `U/S = 1` on every level. `flags.writable` controls `RW`; `!flags.executable` sets `NX` when available. The kernel's own view of `pa` must stay writable so the service can populate read-only user pages through the physical address. |
| `translate_user(&self, va: u64) -> Option<u64>` | Translate through the host's live page tables, returning `pa + page_offset`, or `None` if unmapped. The service checks every page it just mapped. |
| `unmap_user_page(&mut self, _va: u64) -> Result<(), PeKernelError>` | Optional (`NotSupported` by default); not called by `run_demo` in this version. The host reclaims pages/ranges after a run. |
| `register_user_range(&mut self, range: UserRange, access: UserAccess) -> Result<(), PeKernelError>` | Register a half-open user range and whether the PE may write through pointers into it (`ReadOnly` for image/thunks, `ReadWrite` for the stack). The service calls this for each mapped region and also keeps its own `RegionTable` for syscall pointer validation. |
| `console_sink(&self) -> ConsoleSink` | Returns a plain `fn(&[u8])` that receives bytes written by the PE's `WriteFile` (and the service's short diagnostic lines). A function pointer is used because the `int 0x80` handler cannot borrow the host object. |
| `install_syscall_gate(&mut self, entry: SyscallEntry) -> Result<(), PeKernelError>` | Install the service's `int 0x80` gate in the host's **single** IDT. `entry.vector` is `0x80` (`SYSCALL_VECTOR`), `entry.handler` is the service's `unsafe extern "sysv64" fn()` stub. The host writes a present DPL 3 64-bit interrupt gate with its kernel code selector; it does not create another IDT. |
| `prepare_ring3_entry(&mut self) -> Result<Ring3Setup, PeKernelError>` | Prepare the host's TSS by pointing `TSS.rsp0` at a valid ring 0 stack (`Ring3Setup::kernel_stack_top`), and return the ring 3 selectors and RFLAGS. The CPU uses this stack for `int 0x80` and exceptions arriving from CPL 3. |
| `process_exited(&mut self, code: u32)` | Called on the host continuation stack in ring 0 after the PE called `ExitProcess(code)`. `run_demo` immediately returns `Ok(code)` after this callback. |

`Ring3Setup::validate()` (checked by `run_demo_with_config` before entering
ring 3) requires:

* code and data selectors are distinct, nonzero GDT selectors with RPL 3
  (`selector & 3 == 3`, TI bit clear);
* `user_rflags` has bit 1 set and does not set IOPL (bits 12-13), NT (bit 14)
  or VM (bit 17);
* `kernel_stack_top` is nonzero, 16-byte aligned and the last stack byte is
  canonical for 4-level paging.

Entry points:

```rust
pub fn run_demo(
    host: &mut dyn PeKernelHost,
    image: &[u8],
) -> Result<u32, PeKernelError>;

pub fn run_demo_with_config(
    host: &mut dyn PeKernelHost,
    image: &[u8],
    config: &PeRunConfig,
) -> Result<u32, PeKernelError>;

pub fn terminate_user(vector: u32) -> !;
```

`run_demo` uses `PeRunConfig::DEFAULT` (the same user addresses as `pe-user`).
The service is single-threaded and one-run-at-a-time: per-run page/region
state lives in statics, so the host must not call it concurrently or re-enter
it. `terminate_user(vector)` is the hook the host's exception handler calls
for a fault taken with `CS & 3 == 3` while a PE is active; it abandons ring 3,
restores the host continuation stack and makes `run_demo` return
`Err(PeKernelError::UserFault { vector })`.

### What `run_demo` does

1. `prepare_image`: validates `PeRunConfig`, parses the PE with
   `rustos-pe-loader`, checks PE32+/AMD64/entry, maps the image pages W^X
   (`RX` where an executable section lives, else `R+NX`), maps the thunk page
   `RX`, maps the stack `RW+NX`, copies headers/sections through the frames'
   physical addresses, writes the three thunks, patches every `kernel32.dll`
   IAT slot to the matching thunk VA, relocates or rejects non-PIC images and
   registers the image/thunk/stack ranges with the host.
2. Installs the console sink, region table and page map in the syscall layer.
3. Calls `prepare_ring3_entry`, validates the returned `Ring3Setup`, then
   calls `install_syscall_gate` with vector `0x80` and the service's stub.
4. Calls `enter_user`: saves callee-saved registers and the host kernel stack
   pointer, builds the `iretq` frame from the host-provided selectors,
   `user_rflags` and stack top, and enters CPL 3 at the PE entry.
5. The `int 0x80` stub reads the **CPU-pushed saved CS** from the interrupt
   frame and refuses the call unless `CS & 3 == 3`. It dispatches
   `get_std_handle` (3), `write_file` (1) or `exit_process` (2).
6. `ExitProcess(code)` records the exit reason and jumps to
   `exit_to_kernel`: it discards the TSS-stack interrupt frame, switches back
   to the saved host stack, restores the callee-saved registers and returns
   from `enter_user`. `run_demo` then calls `host.process_exited(code)` and
   returns `Ok(code)` on the host continuation stack. A ring 3 fault takes the
   same path via `terminate_user` and returns `Err(UserFault { vector })`.

On any error or after a run the service leaves its mappings and registered
ranges in place for the host to tear down; it does not call `unmap_user_page`
itself.

## ABI

### Win64 -> `int 0x80` thunks

The PE uses the Microsoft x64 ABI: arguments in `RCX`, `RDX`, `R8`, `R9`,
32-byte shadow space, callee-saved `RBX`, `RBP`, `RDI`, `RSI`, `R12`-`R15`.
The thunk page contains three 32-byte slots:

| Import | Argument translation | Raises |
| --- | --- | --- |
| `kernel32!GetStdHandle(DWORD)` | `ECX -> EDI` | `get_std_handle` (3) |
| `kernel32!WriteFile(HANDLE, LPCVOID, DWORD, LPDWORD, LPOVERLAPPED)` | `RCX->RDI` (handle), `RDX->RSI` (buffer), `R8->RDX` (count), `R9->R10` (out pointer) | `write_file` (1) |
| `kernel32!ExitProcess(UINT)` | `ECX -> EDI` | `exit_process` (2) |

Each thunk pushes `RDI`/`RSI` (volatile in the syscall ABI, callee-saved in
Win64), performs the register shuffle, executes `int 0x80`, pops `RSI`/`RDI`
and returns. `ExitProcess` finishes with `ud2; jmp $` if the syscall ever
returns. `RBX`, `RBP`, `R12`-`R15` are preserved; `RCX`, `RDX`, `R8`-`R11`,
`RDI`, `RSI` may be clobbered (all Win64 volatile).

### `int 0x80` syscall ABI

The host installs vector `0x80` as a DPL 3 interrupt gate using its kernel
code selector. The CPU switches to `TSS.rsp0`; the service stub executes
`cld`, reads saved CS at `[rsp + 8]` and calls the dispatcher with the SysV
ABI. The stub returns to the PE with `iretq` for non-exit calls.

| Register | Meaning |
| --- | --- |
| `RAX` | syscall number in, return value out |
| `RDI` | argument 1 |
| `RSI` | argument 2 |
| `RDX` | argument 3 |
| `R10` | argument 4 |

Return values are non-negative on success or small negative two's-complement
errors: `-1` bad handle, `-2` bad user pointer, `-3` invalid argument, `-38`
unknown syscall.

| nr | Name | Arguments | Returns |
| --- | --- | --- | --- |
| 1 | `write_file` | handle, buf, count, out_ptr | Win32 `BOOL` (1/0) |
| 2 | `exit_process` | code | never returns to ring 3 |
| 3 | `get_std_handle` | nStdHandle | pseudo handle (`0xFFFFFFF5` = stdout) |

### `kernel32` semantics and pointer validation

* `GetStdHandle` returns the Windows pseudo-handles `(DWORD)-10/-11/-12` for
  stdin/stdout/stderr (zero-extended) and `0` for anything else.
* `WriteFile` requires `out_ptr` (when nonzero) to lie in a registered
  **writable** range with writable backing pages, `count <= u32::MAX`, and
  `[buf, buf + count)` (when `count != 0`) to lie in a registered readable
  range with every page mapped. Both checks happen before any byte reaches
  the console sink. The buffer is copied in 256-byte chunks from the frames'
  physical addresses (no dereference of user virtual addresses); output goes
  to the host console sink; `count` is stored at `out_ptr`; the call returns
  1. Bad pointers return `-2` (`ERR_FAULT`), bad handles `-1`, oversized
  counts `-3`, stdin returns 0 (valid but no input). A null `out_ptr` is
  allowed; a null buffer is allowed only with `count == 0`.
* `ExitProcess` stores the code, prints a diagnostic through the console sink
  and returns to the host continuation; it never `iretq`s back to the PE.
* The dispatcher refuses any call whose CPU-pushed `CS & 3 != 3` and logs the
  observed `CS`/CPL for every call.

### Stack usage in the `int 0x80` path

The handler runs on the host stack provided as `TSS.rsp0`. The host should
give it comfortable headroom; `>= 16 KiB` is recommended because the handler
formats short diagnostics through the console sink and copies a 256-byte
bounce buffer. The selftest lends an 8-page (32 KiB) `rsp0` stack.

## User memory layout and W^X

`PeRunConfig::DEFAULT` (identical to `pe-user`'s proven layout):

| Address | Contents | User permissions |
| --- | --- | --- |
| `0x0000_7FFF_0000_0000` | PE image (demo: 4 pages; 16 pages reserved) | `R+X` for executable sections, `R+NX` otherwise |
| `0x0000_7FFF_0001_0000` | Thunk page (13 legacy + 160 catalog thunks + DispatchMessageW special thunk) | `R+X` |
| `0x0000_7FFF_0010_0000`-`0x0000_7FFF_0011_0000` | User stack (64 KiB, 16 pages) | `RW+NX` |

Limits in this version: `MAX_USER_PAGES = 512` (image + 1 thunk + stack must fit;
default uses 33; dynamic PE layouts can use up to 256 image + 1 thunk + 128
stack pages), `MAX_USER_REGIONS = 32` (3 used for the legacy layout). The PE is mapped at
`config.image_base`, not at its preferred `ImageBase`: `DIR64`/`HIGHLOW` base
relocations are applied when present; without a relocation directory the
service scans initialized sections for 8-byte absolute pointers into the
preferred image range and refuses to load if one exists (so `demo.exe`, which
is position independent, is accepted).

## Selftest

`selftest/` is a minimal UEFI host harness and uses the library as a normal
dependency:

1. `efi_main` allocates one 128-page (512 KiB) UEFI block, prints the memory
   map and calls `ExitBootServices`.
2. `main.rs` masks the 8259, clears `CR4` SMEP/SMAP/PCIDE/PGE (and rejects
   `LA57`), enables `EFER.NXE`, builds **one** PML4 at `0x...` that
   identity-maps `0..4 GiB` with supervisor 2 MiB pages and leaves slot 255
   for user mappings, then loads `CR3` once.
3. `gdt.rs` installs **one** GDT/TSS (`ltr 0x28`) with kernel `0x08`/`0x10`,
   user data `0x1B`, user code `0x23`, `rsp0` on an 8-page kernel stack and
   `IST1` on a 4-page `#DF` stack. `idt.rs` installs **one** 256-entry IDT
   with host exception gates (`#UD`, `#DF`, `#GP`, `#PF`) and leaves vector
   `0x80` for `PeKernelHost::install_syscall_gate`.
4. `host.rs` implements `PeKernelHost`: frames from the bump allocator
   (zeroed), 4 KiB mappings via the harness PML4, `invlpg`, range recording,
   COM1 as console sink, `set_rsp0` + read-back, and `process_exited`.
5. `main.rs` calls `rustos_pe_kernel::run_demo(&mut host, DEMO_EXE)` with the
   embedded real `fixtures/demo.exe`. On `Ok(0)` it prints
   `PE-KERNEL SELFTEST OK` and writes `0x2000` to ACPI PM1a control port
   `0x604` (q35 S5 poweroff); any other result prints `... FAILED` and halts
   so the QEMU run cannot silently pass.

The host's `#PF/#GP/#DF/#UD` stub (`idt.rs`) prints the CPU frame
`vector/error/rip/cs/rflags/cpl` (and `CR2` for `#PF`), and routes a fault
with `cpl == 3` to `rustos_pe_kernel::terminate_user(vector)`.

## Build, test and run

Run from `outputs/rustos/pe-kernel`:

```sh
cargo test --offline
cargo check --offline --target x86_64-unknown-uefi
cargo check --offline --manifest-path selftest/Cargo.toml --target x86_64-unknown-uefi
./run.sh
```

`run.sh` executes:

```sh
cargo build --offline --manifest-path selftest/Cargo.toml \
    --target x86_64-unknown-uefi --release
mkdir -p selftest/esp/EFI/BOOT
cp selftest/target/x86_64-unknown-uefi/release/selftest.efi \
   selftest/esp/EFI/BOOT/BOOTX64.EFI
timeout 30 qemu-system-x86_64 -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:selftest/esp,if=ide,index=0 \
    -net none -serial stdio -display none -no-reboot
```

Results on this machine (Rust 1.98.1):

* `cargo test --offline`: **33 passed, 0 failed** (library unit tests).
* `cargo check --offline --target x86_64-unknown-uefi`: **passed**, no warnings.
* `cargo check --offline --manifest-path selftest/Cargo.toml --target x86_64-unknown-uefi`:
  **passed**, no warnings.
* `./run.sh`: **QEMU exited 0** after the guest's ACPI S5 shutdown (about two
  seconds total, no timeout).

## Observed serial output

The full capture is in `serial-output.log` (OVMF escape sequences and empty
lines removed; application lines are verbatim):

```text
BdsDxe: loading Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
BdsDxe: starting Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
[uefi] rustos-pe-kernel selftest: start (ring 3 PE via host trait)
[uefi] AllocatePages(128) -> 0xdec2000 (zeroed)
[uefi] memory map: 5568 bytes, 116 descriptors of 48 bytes, key 0x4c7
[uefi] ExitBootServices done: firmware is gone
[host] ring 0 setup: interrupts off, 8259 PIC masked
[host] NX (no-execute) enabled
[host] one page-table root 0xdec2000: identity 0..0x100000000 (supervisor 2M)
[host] one GDT/TSS (ltr 0x28): kernel cs=0x8 ss=0x10, user cs=0x23 ss=0x1b, rsp0=0xdeda000, IST1=0xdede000
[host] one IDT loaded: #PF/#GP/#DF/#UD handlers, int 0x80 reserved for the service
[host] calling rustos_pe_kernel::run_demo(demo.exe)
[host] registered user range 0x7fff00000000..0x7fff00004000 (16384 bytes, ReadOnly)
[host] registered user range 0x7fff00010000..0x7fff00011000 (4096 bytes, ReadOnly)
[host] registered user range 0x7fff00100000..0x7fff00110000 (65536 bytes, ReadWrite)
[host] installing int 0x80 gate -> 0xe6f502f (DPL 3, kernel CS 0x8)
[pe-kernel] int 0x80: syscall 3 from CPL=3 (CS=0x23)
[pe-kernel] int 0x80: syscall 1 from CPL=3 (CS=0x23)
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[pe-kernel] int 0x80: syscall 2 from CPL=3 (CS=0x23)
[pe-kernel] ExitProcess(0) requested from ring 3
[host] PE exited with code 0
PE-KERNEL SELFTEST OK
[host] shutting down
```

CPL 3 is not inferred: the `[pe-kernel]` lines print the `CS` value the CPU
pushed into the interrupt frame on the ring 3 -> ring 0 transition
(`0x23 & 3 == 3`). The PE image and thunk pages have `U/S = 1` in the user
mapping, and the host IDT gate is DPL 3.

## Verified vs not verified

Verified in QEMU+OVMF (q35, `OVMF.fd`) by `./run.sh`:

* one PML4, one GDT/TSS and one IDT are built by the host harness and used by
  the service through the trait;
* `demo.exe` is mapped through host frames/pages, its IAT is patched to the
  three user thunks, and the PE entry point is reached with `CS=0x23` at
  CPL 3;
* all three imports execute as `int 0x80` from CPL 3 (`CS=0x23` in every
  frame), `WriteFile` validates `buf`/`out_ptr` and emits the demo line
  through the host console sink (COM1), and `ExitProcess(0)` returns to the
  host continuation with code 0;
* `PE-KERNEL SELFTEST OK` is printed and ACPI S5 powers QEMU off with exit
  status 0.

Verified on the host (33 unit tests):

* address alignment/canonical helpers and `UserRange` bounds/overflow checks;
* `PageMap` insert/duplicate/alignment rejection, cross-page copies, readable
  and writable coverage;
* `PeRunConfig` validation/overlap rejection, real `demo.exe` parse/mapping
  through `MockHost`, W^X flags per page, IAT patching, thunk bytes, rejection
  of non-PIC images without relocations and of truncated input;
* `WriteFile` pointer/backing-page/count/handle validation and output;
* thunk encodings, slots, syscall numbers and Win64 register preservation
  bytes;
* `Ring3Setup::validate` cases and `run_demo` error paths before ring 3
  (`InvalidRing3Setup`, PE errors, `SyscallGateFailed`).

Not verified / not exercised:

* The ring 3 fault path (`terminate_user` + `PeKernelError::UserFault`) is
  implemented and the selftest's exception stubs route CPL 3 faults to it,
  but `demo.exe` does not fault, so this path is not exercised end-to-end in
  this QEMU run.
* A real Windows PE using any API beyond the three functions, any DLL other
  than `kernel32.dll`, ordinal imports, SEH/unwinding, TLS/TEB/PEB/GS/FS,
  threads, heap APIs, console input, filesystem or `OVERLAPPED` I/O is not
  supported (rejected or unimplemented).
* No `syscall`/`sysret` MSR path (only `int 0x80`), only 4-level paging (the
  selftest rejects `CR4.LA57`), no KPTI, no SMP, no preemption integration.
* NX is applied when the CPU supports it (QEMU does); on a CPU without NX the
  requested non-executable pages are merely non-executable by convention.

## Integration steps for kernel-v3

Integration was **not** performed in this task: ownership is limited to
`outputs/rustos/pe-kernel/**`, and `kernel-v3`/`rustos-cpu` are separate
outputs. The steps below are what the library needs from `kernel-v3` and its
`rustos-cpu` layer.

1. **Add the dependency.** In `kernel-v3/Cargo.toml`:

   ```toml
   rustos-pe-kernel = { path = "../pe-kernel" }
   ```

2. **Expose two small hooks in `rustos-cpu`** (the owner of kernel-v3's one
   IDT and exception path; neither hook creates a second table):
   * An IDT-gate install for vector `0x80`: e.g. in
     `rustos-cpu/src/interrupts.rs`, a `pub fn install_user_gate(vector: u8,
     handler: u64)` that writes `IDT[vector] = make_entry(handler,
     gdt::KERNEL_CODE, 0, 0xEE)` into the existing loaded IDT (the IDT is
     already in memory; no `lidt` or new table is needed on a single CPU).
   * A CPL 3 exception hook: in `dispatch`/`report_exception`, if
     `frame.cs & 3 == 3`, call the registered hook with the vector; the
     kernel-v3 host registers `rustos_pe_kernel::terminate_user`. Without
     this, a PE fault hits `report_exception` and halts instead of returning
     `Err(PeKernelError::UserFault { vector })`.
   * `TSS.rsp0`: use `unsafe { rustos_cpu::gdt::tss().set_rsp0(top) }` with a
     dedicated static stack owned by kernel-v3 (recommend 16 KiB or more;
     `rustos-cpu`'s default `RSP0_STACK` is only 4 KiB and the syscall path
     formats diagnostics).

3. **Implement `PeKernelHost` in kernel-v3** on top of its existing
   `AddressSpace`, `FrameAllocator`, `rustos-cpu` GDT/TSS, console sink and
   single IDT. Sketch (adapt names/borrows to `KernelSpace<'a>`):

   ```rust
   use rustos_kernel_v3::paging::{AddressSpace, PageFlags};
   use rustos_pe_kernel::{
       ConsoleSink, PeKernelError, PeKernelHost, Ring3Setup, SyscallEntry,
       UserAccess, UserPageFlags, UserRange,
   };

   struct KernelPeHost<'a, 'b> {
       space: &'a mut AddressSpace<&'b mut rustos_kernel_v3::frame::FrameAllocator<'static>>,
       rsp0_top: u64,
       regions: [(u64, u64, UserAccess); 8],
       region_count: usize,
       exit_code: Option<u32>,
   }

   impl PeKernelHost for KernelPeHost<'_, '_> {
       fn alloc_user_frame(&mut self) -> Result<u64, PeKernelError> {
           let pa = self.space.frames_mut().alloc().ok_or(PeKernelError::OutOfMemory)?;
           // FrameAllocator::alloc does not zero; the trait requires zeroed frames.
           unsafe { core::ptr::write_bytes(pa as *mut u8, 0, 4096) };
           Ok(pa)
       }

       fn map_user_page(&mut self, va: u64, pa: u64, flags: UserPageFlags) -> Result<(), PeKernelError> {
           let mut p = PageFlags::USER;
           if flags.writable { p = p | PageFlags::WRITABLE; }
           if !flags.executable { p = p.no_execute(); }
           self.space.map_page(va, pa, p).map_err(|_| PeKernelError::MapFailed(va))?;
           unsafe { crate::arch::invlpg(va) }; // same single PML4, new user VA
           Ok(())
       }

       fn translate_user(&self, va: u64) -> Option<u64> {
           self.space.translate(va)
       }

       fn register_user_range(&mut self, range: UserRange, access: UserAccess) -> Result<(), PeKernelError> {
           if self.region_count == self.regions.len() { return Err(PeKernelError::TooManyRegions); }
           self.regions[self.region_count] = (range.start(), range.end(), access);
           self.region_count += 1;
           Ok(())
       }

       fn console_sink(&self) -> ConsoleSink { crate::sink::write_bytes }

       fn install_syscall_gate(&mut self, entry: SyscallEntry) -> Result<(), PeKernelError> {
           rustos_cpu::interrupts::install_user_gate(entry.vector, entry.handler as usize as u64);
           Ok(())
       }

       fn prepare_ring3_entry(&mut self) -> Result<Ring3Setup, PeKernelError> {
           unsafe { rustos_cpu::gdt::tss().set_rsp0(self.rsp0_top) };
           Ok(Ring3Setup {
               user_code_selector: rustos_cpu::gdt::USER_CODE | 3, // 0x1B with current rustos-cpu GDT
               user_data_selector: rustos_cpu::gdt::USER_DATA | 3, // 0x23 with current rustos-cpu GDT
               user_rflags: 0x2, // IF=0 during single-shot bring-up; see step 5
               kernel_stack_top: self.rsp0_top,
           })
       }

       fn process_exited(&mut self, code: u32) { self.exit_code = Some(code); }
   }
   ```

   Notes:
   * `AddressSpace::map_page` already propagates `U/S = 1` through all levels
     and allocates intermediate tables from its frame provider. Add `USER` on
     the leaf only; the kernel identity map stays supervisor-only.
   * `kernel-v3` identity-maps physical RAM, so user frames returned by the
     allocator are directly writable by the service at `pa`; `AddressSpace::
     map_page` does not flush the TLB, hence the `arch::invlpg(va)`.
   * `console_sink` must be a `fn(&[u8])`; `sink::write_bytes` already matches
     and writes to the framebuffer console with COM1 mirror. A host whose
     console is per-instance needs a global/trampoline because the syscall
     handler cannot capture a closure.
   * The current `rustos-cpu` GDT places user **code** at selector `0x18|3 =
     0x1B` and user **data** at `0x20|3 = 0x23`. Do not hardcode `0x23` as CS
     in kernel-v3; return the selectors from the host's actual GDT. The
     service validates only RPL 3/TI 0/nonzero and prints the actual `CS`.
     (The selftest's own host GDT orders user data at `0x18` and user code at
     `0x20`, hence `CS=0x23` in its log as required for Stage 1.)

4. **Choose a free user virtual range.** The default layout occupies
   `0x0000_7FFF_0000_0000..0x0000_7FFF_0011_0000` (PML4 slot 255). Verify
   `ks.space.is_mapped` does not conflict with any identity-mapped firmware
   descriptor; in QEMU kernel-v3 maps conventional low RAM and high MMIO, so
   slot 255 is normally free. If not, build a `PeRunConfig` with a free
   canonical range (`image_max_pages + 1 + stack_pages <= 64`, at most 3
   registered regions, no overlap) and call `run_demo_with_config`.

5. **Run it single-shot with preemption disabled.** The service keeps per-run
   state in statics and assumes one CPU/one active PE. kernel-v3's PIT drives
   a preemptive scheduler from `rustos-cpu`; a timer IRQ taken from ring 3
   would save the ring 3 frame on the shared `TSS.rsp0` stack and could switch
   threads mid-session. For the demo integration wrap the call in
   `let _irq = rustos_cpu::asm::InterruptGuard::new();` and/or pass
   `user_rflags: 0x2` (IF=0 in ring 3; `int 0x80` is a software interrupt and
   still works). True preemptive ring 3 threads would need per-thread
   `TSS.rsp0` and per-thread service state, which is future work.

6. **Load and invoke.** Add e.g. a `run demo.exe` shell command or boot
   selftest in `kernel-v3/src/main.rs`/`kernel.rs`:

   ```rust
   const DEMO_EXE: &[u8] = include_bytes!("../../fixtures/demo.exe");
   // after vm::init + CR3 switch, with interrupts off:
   let mut host = KernelPeHost { /* &mut ks.space, rsp0_top, ... */ };
   match rustos_pe_kernel::run_demo(&mut host, DEMO_EXE) {
       Ok(0) => kprintln!("PE-KERNEL: demo.exe exited 0 at CPL3"),
       Ok(code) => kprintln!("PE-KERNEL: exit code {}", code),
       Err(err) => kprintln!("PE-KERNEL: failed: {:?}", err),
   }
   ```

   Expected console output is the demo line
   `Hello from a real PE32+ .exe running on bare metal (no Windows)!` followed
   by the kernel's success line; the `[pe-kernel]` log lines show the actual
   CPU-pushed `CS` and CPL for each syscall.

7. **Teardown.** `run_demo` leaves the image/thunk/stack pages mapped and
   ranges registered. Before a second run, unmap those VAs (or reset the
   address space/rebuild it) and free the frames; the current limitation is one
   PE per address space at a time.

## Limitations

* Only `kernel32.dll!GetStdHandle`, `WriteFile` and `ExitProcess` are
  implemented; other DLLs, named functions and ordinal imports are rejected.
* No real Windows DLLs, no SEH/unwinding, no TLS/TEB/PEB/GS/FS, no threads,
  no heap/VirtualAlloc, no `WriteFile` console input, no `OVERLAPPED` I/O, no
  filesystem.
* One address space, one PE at a time, single CPU, no preemption or
  concurrent/re-entrant `run_demo`; per-run state is in statics. The service
  does not unmap pages or unregister ranges after a run/error.
* Default user layout reserves 16 image pages (64 KiB) + 1 thunk page + 16
  stack pages; `MAX_USER_PAGES = 512`, `MAX_USER_REGIONS = 32`. Larger images
  need a different `PeRunConfig` within those limits.
* The PE is mapped at the configured `image_base`, not its preferred
  `ImageBase`. Images with relocations other than `ABSOLUTE`, `DIR64`,
  `HIGHLOW` are rejected; images without relocations are rejected if any
  initialized section contains an 8-byte value inside the preferred image
  range (conservative scan).
* Only `int 0x80` (no `syscall`/`sysret` MSR path) and 4-level paging.
* Ring 3 isolation relies on the host setting `U/S = 1` on user mappings and
  supervisor-only on kernel mappings; the selftest clears SMEP/SMAP/PCIDE/PGE
  and rejects `LA57`. SMAP/SMEP are not required by the service because it
  accesses user frames through their physical (supervisor) addresses, but the
  host must not enable incompatible paging modes (5-level, etc.).
* `terminate_user`/`UserFault` handling is implemented but not
  QEMU-exercised by the non-faulting demo.
* `kernel-v3` integration is documented above but not performed or tested
  here; it requires the small `rustos-cpu` IDT-gate and CPL 3 fault-hook
  additions plus a dedicated `TSS.rsp0` stack.
