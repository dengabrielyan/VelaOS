# rustos-pe-user

Run a **real Windows PE32+ executable at CPL3 (ring 3)** on bare metal, after
`ExitBootServices`, with its `kernel32.dll` imports backed by `int 0x80`
system calls.

The crate contains a small ring 3 kernel (GDT/TSS, IDT, 4-level paging,
`int 0x80` syscalls) and a PE setup layer. The selftest is a UEFI application
(`x86_64-unknown-uefi`) that boots under OVMF, leaves boot services, maps
`fixtures/demo.exe` into user memory, patches its IAT to user-mode thunks and
`iretq`s into the PE entry point. `ExitProcess(0)` never returns to ring 3: it
restores the kernel stack saved before the ring 3 entry and resumes the
selftest, which prints `PE-USER SELFTEST OK` and powers the machine off.

Stable Rust 1.98.1, `#![no_std]`, zero external crates. The only dependency is
the sibling `rustos-pe-loader` (path dependency, `no_std` PE parser).

## Files

| Path | Purpose |
| --- | --- |
| `Cargo.toml` | Library manifest (`rustos-pe-user`) |
| `src/lib.rs` | Module list and crate documentation |
| `src/gdt.rs` | GDT with kernel/user segments, 64-bit TSS, `rsp0`/IST helpers |
| `src/idt.rs` | IDT: DPL 3 `int 0x80` gate, `#PF`/`#GP`/`#DF`/`#UD` handlers |
| `src/paging.rs` | Address math, `UserRange`, page-table builder, NX/MSR helpers |
| `src/pe_image.rs` | PE validation, mapping, position-independence check, IAT patching |
| `src/thunks.rs` | Win64-to-`int 0x80` thunk machine code |
| `src/syscall.rs` | Syscall ABI, user-pointer validation, `kernel32` handlers |
| `src/usermode.rs` | `iretq` into ring 3 and return to the ring 0 continuation |
| `src/serial.rs` | COM1 driver and port I/O |
| `selftest/` | The `x86_64-unknown-uefi` selftest application + minimal UEFI glue |
| `run.sh` | Build the selftest, stage a FAT ESP, boot QEMU+OVMF |
| `serial-output.log` | Observed serial output of the run below |

## ABI

### Win64 -> `int 0x80` thunks

The PE is called with the Microsoft x64 convention. The kernel installs three
thunks in a user-executable page and points the IAT at them:

| Import | Argument translation | Raises |
| --- | --- | --- |
| `kernel32!GetStdHandle` | `RCX` (requested handle) -> `RDI` | `get_std_handle` (3) |
| `kernel32!WriteFile` | `RCX`->`RDI` (handle), `RDX`->`RSI` (buffer), `R8`->`RDX` (count), `R9`->`R10` (bytes-written out pointer) | `write_file` (1) |
| `kernel32!ExitProcess` | `ECX` (exit code) -> `EDI` | `exit_process` (2) |

Every thunk:

1. pushes `RDI` and `RSI` (both are *callee-saved* under Win64 but clobbered by
   the syscall ABI),
2. shuffles the Win64 arguments into `RAX`/`RDI`/`RSI`/`RDX`/`R10`,
3. executes `int 0x80`,
4. pops `RSI`/`RDI` and returns (`ExitProcess` instead executes `ud2; jmp $`
   if the syscall ever came back).

The 32-byte shadow space is not touched. `RBX`, `RBP`, `R12`-`R15` are
preserved by the kernel stub (they are callee-saved in both ABIs). `RCX`,
`RDX`, `R8`-`R11`, `RDI`, `RSI` are volatile in Win64 and may be clobbered.

### `int 0x80` syscall ABI

The IDT gate is vector `0x80`, DPL 3, interrupt gate. The CPU switches to
`TSS.rsp0` on the ring 3 -> ring 0 transition.

| Register | Meaning |
| --- | --- |
| `RAX` | syscall number (in), return value (out) |
| `RDI` | argument 1 |
| `RSI` | argument 2 |
| `RDX` | argument 3 |
| `R10` | argument 4 |

Return values are non-negative on success or a small negative error in
two's-complement form: `-1` bad handle, `-2` bad user pointer, `-3` invalid
argument, `-38` unknown syscall.

| nr | Name | Arguments | Returns |
| --- | --- | --- | --- |
| 1 | `write_file` | handle, buf, count, out_ptr | Win32 `BOOL` (1/0) |
| 2 | `exit_process` | code | never returns to ring 3 |
| 3 | `get_std_handle` | nStdHandle | pseudo handle (`0xFFFFFFF5` = stdout) |

The dispatcher reads the `CS` saved by the CPU and **refuses the call unless
`CS & 3 == 3`**; it prints the syscall number, the CPL and `CS` for every call.

### Kernel32 semantics

* `GetStdHandle` returns the Windows pseudo-handle values (`-10`/`-11`/`-12`
  as `DWORD`s) for stdin/stdout/stderr, or `0` for anything else.
* `WriteFile` validates that `[buf, buf+count)` lies inside the registered
  user ranges and that the 4-byte `out_ptr` lies inside a registered
  *writable* range (only the stack is writable; image and thunk pages are
  read-only), copies the data to COM1 through a 256-byte bounce buffer, stores
  `count` at `out_ptr` and returns 1. A null `out_ptr` is allowed; a null
  buffer is allowed only with `count == 0`. stdin is accepted as a handle but
  no input exists, so it returns 0 with `*out_ptr = 0`.
* `ExitProcess` stores the code, prints it, and calls the exit trampoline. It
  never `iretq`s back to user mode.

### Returning from `ExitProcess`

`run_user` saves the kernel stack pointer and `RBX`/`RBP`/`R12`-`R15` on the
kernel stack, then executes:

```
push 0x1B   ; SS  = user data | 3
push RSP    ; user stack top
push 0x202  ; RFLAGS (IF=1)
push 0x23   ; CS  = user code | 3
push entry
iretq
```

The syscall/exception handlers run on the TSS stack. `exit_to_kernel(code)`
discards that interrupt frame, switches back to the saved kernel stack,
restores the callee-saved registers and `ret`s out of `run_user` with the exit
code. A user fault takes the same path with `code = -vector` (`-14` for `#PF`).

## Memory layout

User virtual addresses (PML4 slot 255, `U/S=1` on every level):

| Virtual address | Contents | Permissions |
| --- | --- | --- |
| `0x7FFF_0000_0000` | PE image (4 pages for demo, 16 reserved) | RX, `NX` on non-executable sections |
| `0x7FFF_0001_0000` | Thunk page (3 x 32-byte slots) | RX |
| `0x7FFF_0010_0000`-`0x7FFF_0011_0000` | User stack (64 KiB) | RW + NX |

Kernel memory is identity-mapped `0..4 GiB` with supervisor-only 2 MiB pages.
The page tables, kernel stacks and user frames all come from one 64-page UEFI
allocation (observed at `0xdf02000`):

| Pages | Use |
| --- | --- |
| 0-8 | PML4, identity PDPT + 4 PDs, user PDPT/PD/PT |
| 9-16 | `TSS.rsp0` syscall stack (32 KiB) |
| 17-20 | `IST1` double-fault stack (16 KiB) |
| 21-36 | PE image frames |
| 37 | thunk frame |
| 38-53 | user stack frames |

`CR4.SMEP`, `CR4.SMAP`, `CR4.PCIDE` and `CR4.PGE` are cleared before switching
to the kernel tables (the kernel reads user memory and uses its own CR3).
`EFER.NXE` is enabled when the CPU supports NX, so the stack and data pages are
actually non-executable.

## PE setup

`demo.exe` (the real fixture, embedded with `include_bytes!`) is:

* PE32+, `IMAGE_FILE_MACHINE_AMD64`, console subsystem, 2560 bytes,
* preferred `ImageBase` `0x140000000`, `SizeOfImage` `0x4000`, entry RVA
  `0x1000`,
* **no base relocation directory**,
* imports `kernel32.dll!GetStdHandle`, `WriteFile`, `ExitProcess` (IAT at RVAs
  `0x20d8`, `0x20e0`, `0x20d0`).

The image is mapped at `0x7FFF_0000_0000`, not at its preferred base. Because
that is a nonzero delta, the loader:

1. maps headers and sections with `map_image_with_relocations` (applying
   `DIR64`/`HIGHLOW` relocations if the image had any),
2. when there are no relocations, scans every initialized section for 8-byte
   absolute pointers into `[ImageBase, ImageBase + SizeOfImage)` and refuses to
   load if one exists. `demo.exe` contains none: its code is RIP-relative and
   its exception directory stores RVAs, so the scan passes.

Then it writes the thunks, walks the import table and patches each IAT slot
with the matching thunk's user virtual address. Only `kernel32.dll` named
imports of the three functions above are accepted; anything else fails the
load with a typed error.

After the image is populated, W^X is enforced: writable is cleared on every
image page and on the thunk page, `NX` is set on the headers page and on pages
that overlap no executable section, and the stack was mapped `NX` from the
start.

## Build, test, run

```sh
cd outputs/rustos/pe-user

# Host unit tests (pure logic: paging math, ranges, thunk encodings,
# PE mapping/IAT patching, syscall handle/pointer validation).
cargo test --offline

# Library for the UEFI target.
cargo check --offline --target x86_64-unknown-uefi

# Build the UEFI selftest, stage it on a FAT ESP and boot it in QEMU+OVMF.
./run.sh
```

`run.sh` executes:

```sh
timeout 30 qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -net none -serial stdio -display none -no-reboot
```

Results on this machine:

* `cargo test --offline`: **36 passed, 0 failed**.
* `cargo check --offline --target x86_64-unknown-uefi`: **passed**.
* `./run.sh`: QEMU exits with status **0** after the ACPI S5 shutdown, in about
  two seconds (no timeout).

## Observed serial output

Full capture in `serial-output.log` (OVMF escape sequences and empty lines
removed; the application output is verbatim):

```text
BdsDxe: loading Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
BdsDxe: starting Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
[uefi] rustos-pe-user selftest: start (PE32+ at CPL3)
[uefi] AllocatePages(64) -> 0xdf02000 (zeroed)
[uefi] memory map: 5568 bytes, 116 descriptors of 48 bytes, key 0x4c7
[uefi] ExitBootServices done: firmware is gone
[kernel] ring 0 setup: interrupts off, 8259 PIC masked
[kernel] NX (no-execute) enabled
[kernel] page tables: root=0xdf02000, identity 0..0x100000000 (supervisor 2M pages)
[kernel] CR3 loaded; running on the kernel page tables
[kernel] GDT+TSS loaded (ltr 0x28): kernel cs=0x8 ss=0x10, user cs=0x23 ss=0x1b, rsp0=0xdf13000, IST1=0xdf17000
[kernel] IDT loaded: int 0x80 gate DPL=3, #PF/#GP/#DF handlers installed
[kernel] demo.exe: 2560 bytes, SizeOfImage=0x4000, preferred ImageBase=0x140000000, relocations=none
[kernel] PE mapped at 0x7fff00000000 (entry 0x7fff00001000), IAT -> thunks at 0x7fff00010000 [true, true, true]
[kernel] W^X: image pages RX/NX per section, thunk page RX, stack RW + NX
[kernel] user range 0x7fff00000000..0x7fff00004000 (16384 bytes, read-only)
[kernel] user range 0x7fff00010000..0x7fff00011000 (4096 bytes, read-only)
[kernel] user range 0x7fff00100000..0x7fff00110000 (65536 bytes, writable)
[kernel] entering ring 3: rip=0x7fff00001000 cs=0x23 ss=0x1b rflags=0x202 rsp=0x7fff00110000
[kernel] int 0x80: syscall 3 from CPL=3 (CS=0x23)
[kernel] int 0x80: syscall 1 from CPL=3 (CS=0x23)
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[kernel] int 0x80: syscall 2 from CPL=3 (CS=0x23)
[kernel] ExitProcess(0) requested from ring 3
[kernel] back in ring 0 (saved rsp 0xfe8e3d8): PE exit code = 0
PE-USER SELFTEST OK
[kernel] shutting down
```

The CPL is not inferred: every syscall line is printed by the kernel from the
`CS` value the CPU pushed on the privilege transition (`0x23 & 3 == 3`), and
ring 3 could not have reached the PE image or thunk pages if the page tables
had not granted user access.

## Verified vs not verified

Verified in QEMU+OVMF (q35, OVMF.fd):

* `demo.exe` is parsed, mapped at `0x7FFF_0000_0000`, its IAT patched to user
  thunk addresses, and its entry point reached through `iretq` with
  `CS=0x23`, `SS=0x1B`, `RFLAGS=0x202`.
* All three imports execute as `int 0x80` calls from CPL 3, with
  `TSS.rsp0` taking the privilege transition.
* `WriteFile` validates the demo's `.rdata` buffer and stack out-pointer and
  prints the demo message through COM1.
* `ExitProcess(0)` returns to the kernel continuation with exit code 0, without
  ever `iretq`ing back to ring 3.
* The demo's image/thunk pages are user-accessible: ring 3 executed the entry
  point and the thunks. Kernel pages are mapped supervisor-only (`U/S=0` on
  the identity map); this run never attempts a ring 3 access to them, so that
  side is a property of the constructed tables, not an observed fault.
* Clean ACPI S5 shutdown; QEMU exits 0.

Verified on the host:

* 36 unit tests: paging address math and table walking, `U/S` propagation,
  `set_flags` protection, `UserRange`/syscall pointer validation, handle
  classification, thunk bytes (checked against an `objdump` disassembly),
  PE mapping and IAT patching of the real `demo.exe`, NX-per-section policy,
  and rejection of an image with an absolute pointer but no relocations.

Not verified / not covered:

* The `#PF`/`#GP`/`#DF` handlers are installed and their frame/decoding logic
  is unit-tested, but the demo does not fault, so the handlers are not
  exercised end-to-end in this QEMU run. (`#PF` at CPL3 was proven separately
  by the sibling `usermode` selftest.)
* NX is used when the CPU supports it (QEMU does); on a CPU without NX the
  loader still runs but data pages are executable.
* No SMP, no preemption (the 8259 is masked), no scheduler, one address space
  and one process at a time.

## Limitations

* Only `kernel32.dll!GetStdHandle`, `WriteFile` and `ExitProcess` are
  implemented; other DLLs, functions and ordinal imports are rejected.
* No SEH/unwinding, threads, TLS, heap APIs, filesystem, console input or
  `Overlapped` I/O. The PE runs single-threaded with the stack the loader
  gives it.
* The kernel clears SMEP/SMAP (it reads user memory) and does not implement
  KPTI; ring 3 isolation relies on page-table `U/S` bits.
* Only `int 0x80` (no `syscall`/`sysret` MSR path), only 4-level paging.
* The user address layout is fixed, and the image reserve is 16 pages
  (64 KiB); a larger image fails the load with a diagnostic.
* `WriteFile` treats stdin as a valid but empty handle; there is no input.
