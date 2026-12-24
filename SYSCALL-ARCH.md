# RustOS: neutral syscall / VM / Ring-3 architecture notes

## Решение о направлении (24.12.2026)

Выбран **вариант A: собственная чистая Rust-ОС** в духе Redox/SerenityOS.
PE32+ loader и Win32-слой остаются демонстрационным/ограниченным модулем и
не определяют дальнейшую архитектуру. Стратегическая цель — собственный
ELF64 userland на Rust, нейтральный syscall ABI, процессы в Ring 3,
выделенный оконный сервер/сервисы вне ядра и нормальная RW-ФС.

Приоритеты после текущей стабилизации:

1. Higher-half kernel + HHDM, отдельный UEFI bootloader и `x86_64-unknown-none`
   ядро, корректное сохранение FPU/SSE/XSAVE при переключении контекста.
2. Полноценный SMP-планировщик: LAPIC timer на каждом CPU, I/O APIC, MSI/MSI-X,
   per-CPU структуры через GS, IPI TLB shootdown, спящие очереди/мьютексы.
3. Собственный ELF64 userland, `syscall`/`sysret` + `swapgs`, VMA reserve/commit,
   изоляция процессов и асинхронный запуск/завершение.
4. Единая RW-ФС + VFS/block cache; постепенный вынос GUI, браузера, TLS,
   терминала, редактора и файлового менеджера из ring 0.

Разделы ниже сохранены как исходный нейтральный дизайн до выбора вектора.

Status: internal design note written before choosing the long-term ABI track
(A: Windows/NT-native, B: Linux ABI + Wine). The goal is that the lower kernel
layers stay neutral now, so the A/B choice does not require rewriting drivers,
VFS or the scheduler later.

## 0. What exists today (and what is still missing)

Present and verified in QEMU+OVMF:

- kernel v0.1: UEFI stub -> ExitBootServices -> GDT/TSS/IST -> IDT/exceptions
  -> PIC/PIT 100 Hz -> bitmap frame allocator + first-fit heap -> ACPI S5;
- `rustos-mm`: frame allocator + 4-level paging with CR3 switch, map/unmap,
  `#PF` handling; paging is not yet integrated into the main kernel;
- `rustos-usermode` selftest: ring 3 via `iretq`, TSS.rsp0, `int 0x80`,
  `write/exit/getpid/yield`, CPL=3 check, user-page `#PF` isolation;
- `rustos-cpu`: GDT/TSS/IDT, PIC/PIT, real preemptive round-robin threads
  (PIT IRQ0), 18 host tests, QEMU selftest OK;
- `rustos-kexec` + `kernel-pe`: `demo.exe` PE32+ after ExitBootServices, clean
  `ExitProcess(0)` return; PE currently runs in ring 0 with three `kernel32`
  functions (`GetStdHandle`, `WriteFile`, `ExitProcess`).

Not there yet: TEB/PEB and GS/TLS for Windows PE, a real syscall dispatch layer,
VM reserve/commit, VFS + handles, a user-mode PE loader (ring 3), own shell,
backbuffer-based GUI.

## 1. Time: monotonic nanoseconds inside, relative/absolute only at the ABI

- Kernel-internal time type: `Nanos(u64)` since boot, monotonic. Deadlines are
  absolute `Nanos`; timers/wait queues store deadlines, scheduler compares them.
- Current PIT runs at 100 Hz (10 ms per tick). For now `now()` = ticks * 10 ms;
  when finer timeouts are needed, raise PIT to 1 kHz or calibrate TSC/HPET,
  keeping the same `Nanos` API.
- POSIX frontend converts relative `timespec`/`itimerspec` timeouts into a
  deadline (`now + rel`), or absolute deadlines to `Nanos` (clock ids later).
- NT frontend converts signed 64-bit 100 ns intervals: negative = relative
  (`now + (-v)*100 ns`), positive = absolute since 1601-01-01; only the
  conversion lives at the boundary.
- No `timespec`, `LARGE_INTEGER`, `DWORD` or `NTSTATUS` types in scheduler,
  VFS or drivers.

## 2. Errors: one internal `KernelError`, ABI mapping only at the syscall edge

Internal enum (draft; used by VMM, VFS, process/handle code, drivers):

`InvalidArgument, BadHandle, AccessDenied, NoMemory, NotFound, AlreadyExists,
NameTooLong, WouldBlock, TimedOut, Interrupted, NotSupported, Busy,
NoSuchProcess, Fault, Io, PermissionDenied, Overflow, Again, Other(u32)`

Drivers/VFS/scheduler return `Result<T, KernelError>`; syscall frontends map
once at return:

| KernelError        | NTSTATUS (draft)                 | Linux errno |
|--------------------|----------------------------------|-------------|
| InvalidArgument    | STATUS_INVALID_PARAMETER         | -EINVAL     |
| BadHandle          | STATUS_INVALID_HANDLE            | -EBADF      |
| AccessDenied       | STATUS_ACCESS_DENIED             | -EACCES     |
| NoMemory           | STATUS_NO_MEMORY                 | -ENOMEM     |
| NotFound           | STATUS_OBJECT_NAME_NOT_FOUND     | -ENOENT     |
| AlreadyExists      | STATUS_OBJECT_NAME_COLLISION     | -EEXIST     |
| NameTooLong        | STATUS_NAME_TOO_LONG             | -ENAMETOOLONG |
| WouldBlock         | STATUS_DEVICE_BUSY / STATUS_RETRY| -EAGAIN     |
| TimedOut           | STATUS_TIMEOUT                   | -ETIMEDOUT  |
| Interrupted        | STATUS_ALERTED                   | -EINTR      |
| NotSupported       | STATUS_NOT_SUPPORTED             | -ENOSYS     |
| Busy               | STATUS_DEVICE_BUSY               | -EBUSY      |
| NoSuchProcess      | STATUS_INVALID_CID               | -ESRCH      |
| Fault              | STATUS_ACCESS_VIOLATION          | -EFAULT     |
| Io                 | STATUS_IO_DEVICE_ERROR           | -EIO        |
| PermissionDenied   | STATUS_ACCESS_DENIED             | -EPERM      |

Exact NTSTATUS names for a few edge cases can change when the Windows frontend
is written; the internal enum stays.

## 3. Virtual memory: separate reserve and commit from the start

Current `rustos-mm` maps pages eagerly (good for the selftest). Before running
real PE programs, add a VMA layer on top of `AddressSpace`:

- `VmArea { start: u64, len: u64, prot: Prot, state: Reserved | Committed,
  kind: Private | Image | Stack | Shared, name }`; per-process sorted list of
  VMAs plus the page tables.
- `reserve(addr_hint, len) -> start`: creates a VMA with no frames and no PTEs.
  `commit(addr, len)`: allocates frames for the range and installs PTEs (or
  marks PTEs present lazily via `#PF` demand paging when zeroed pages are
  needed). `decommit`: frees frames/PTEs, keeps the reservation.
  `release`: removes the VMA (requires decommit first).
- Page fault handler looks up the VMA: committed + not present -> demand
  allocate/zero if configured; reserved + commit-on-fault (e.g. stack growth
  or Linux `mmap` default) -> commit and map; outside VMA or protection
  violation -> `Fault` (terminate user process; kernel fault = panic/halt).
- Windows `VirtualAlloc`: `MEM_RESERVE` -> `reserve`, `MEM_COMMIT` -> `commit`,
  `MEM_DECOMMIT`/`MEM_RELEASE` map directly. PE loader: reserve whole
  `SizeOfImage`, commit image sections with right protections (`.text` RX,
  `.rdata` R, `.data` RW, NX for non-executable), commit stack with guard page.
- Linux `mmap`/`mprotect`/`munmap`/`brk` map onto the same VMA operations at the
  boundary (anonymous mmap = reserve + commit/demand; file mmap later via
  Section objects).
- Keep the kernel's own identity mapping; each process eventually gets its own
  address space, and user/supervisor bits are set per page.

## 4. Syscall layer: neutral ids/table, thin ABI frontends

- Kernel-internal syscall table = stable `SyscallId` (or typed enum) + handler
  functions taking typed args and returning `Result<u64, KernelError>`.
- Frontends (one per ABI, later):
  - `int 0x80` DPL3 gate (current usermode selftest; useful for bring-up);
  - `syscall`/`sysret` via STAR/LSTAR/FMASK/EFER.SCE (x86_64 canonical path);
  - Windows/NT frontend: maps NT syscall numbers (ntdll stubs) to internal
    operations; Linux frontend: maps Linux syscall numbers to the same table.
- User pointers are never dereferenced blindly: each process has a list of
  valid user ranges; syscalls use `copy_from_user`/`copy_to_user` returning
  `KernelError::Fault` on invalid pointers (already done in the usermode
  selftest for its embedded program).
- Initial neutral operations to implement first: `exit`, `thread_exit`,
  `yield`, `getpid`, `console_write(fd, buf, len)`, `console_read`, `clock_now`,
  `sleep_until(deadline)`, `mm_reserve/commit/decommit/release`,
  `handle_close`, `handle_wait(handle, deadline)`. File/VFS operations come
  after the AHCI+FAT32 and VFS layers.
- ABI-specific syscall number tables are data at the boundary; no ABI numbers
  inside kernel code.

## 5. Processes, threads and handles (not POSIX fds / Win32 HANDLEs internally)

- `Process { address_space, handle_table, threads, peb }`
  `Thread { kernel_stack, saved_user_ctx, user_stack, gs_base, fs_base, teb,
  state, priority, wake_deadline }`
- Kernel objects: `File`, `Dir`, `Event`, `Thread`, `Process`, `Section`
  (memory object), `Console`. Internal references are `ObjectId`/`Arc`-like
  refcounts.
- Per-process handle table: `Handle(u32)` -> object + access rights. Win32
  `HANDLE` values and Linux `fd` numbers are just ABI-level indices into this
  table (with different pseudo-handle conventions); VFS knows nothing about
  either.
- VFS: mounts, inodes, dentries, open file descriptions; FAT32 read-only first,
  then writable. Handles are views onto VFS file descriptions (and other
  objects). Directory enumeration is an object (DirHandle) with state.

## 6. Ring 3 on x86_64: Windows TEB/PEB and GS/FS bases

Already verified in the usermode selftest: GDT with user code/data DPL3 + TSS
with rsp0, `iretq` to ring 3, `int 0x80` trap, CPL=3 check, `exit` returning to
kernel, user page protection causing `#PF` with CPL=3.

Still to add for real PE programs:

- Windows x64 user `GS` base points to the thread's TEB; `FS` base is for Linux
  TLS later. Use MSRs: `IA32_GS_BASE` (0xC0000101) = user GS base,
  `IA32_KERNEL_GS_BASE` (0xC0000102) = kernel per-CPU/thread base, and
  `IA32_FS_BASE` (0xC0000100).
- `syscall`/`sysret` path: user enters with user GS (TEB); kernel executes
  `swapgs` immediately in the entry stub to get kernel GS, and `swapgs` before
  `sysretq`. For `int 0x80` and hardware interrupts from CPL3, the CPU does
  NOT swap GS automatically; the entry stub must inspect CPL (CS&3) and
  `swapgs` only for user-origin entries, symmetrically on exit.
- Per-thread MSR bases saved/restored on context switch: store `gs_base` /
  `fs_base` in the TCB; on schedule-in write IA32_GS_BASE/FS_BASE (and kernel
  GS via swapgs or direct MSR in the kernel's own convention).
- TEB/PEB: one TEB per thread, one PEB per process. Minimum TEB fields needed
  by CRT/Rust std/SEH: self pointer, StackBase/StackLimit, PEB pointer at
  offset 0x60 on x64, ClientId (PID/TID), LastErrorValue, TLS slot array and
  TLS bitmap. PEB: ImageBaseAddress, Ldr (module list), ProcessParameters
  (command line, environment), ProcessHeap, BeingDebugged flag, OS version.
  Start with the minimal fields and grow as a real compiled PE needs them.
  `demo.exe` is `no_std` and does not touch GS/TEB yet, so this is new work
  before running CRT/Rust std programs.

## 7. Calling convention isolation

- Windows x64 ABI for PE/kernel32/ntdll stubs: integer args in RCX, RDX, R8,
  R9, 32-byte shadow space on the stack, XMM6-XMM15 and RBX/RBP/RDI/RSI/R12-R15
  callee-saved. Rust PE code uses `extern "system"`/`"win64"` at the boundary.
- System V AMD64 ABI for kernel-internal Rust/assembly helpers: RDI, RSI, RDX,
  RCX, R8, R9; different callee-saved set. Use explicit `extern "sysv64"` for
  functions called from assembly stubs.
- Gotcha confirmed by `rustos-cpu`: on the UEFI target `extern "C"` is the
  Microsoft x64 ABI. Do not assume SysV for `extern "C"` in this codebase.
- Syscall entry stubs save/restore the full user register set in a fixed
  frame; kernel handler code receives a plain struct pointer; conversion
  between ABI register arrays and Rust typed args happens in one small layer.

## 8. Framebuffer: RAM backbuffer, dirty rectangles, blit to GOP

- Reading from the GOP framebuffer (MMIO/write-combining memory) is very slow.
  Never draw, alpha-blend, scroll, or read back directly from VRAM.
- Keep a normal cached-RAM backbuffer (width*height*4 bytes); all glyphs,
  backgrounds and GUI windows render there.
- Maintain a dirty-rect list; present only dirty rectangles to the GOP
  framebuffer with a fast row copy (`memcpy`/SIMD). Scrolling only marks the
  affected rectangle dirty. For the first GUI add damage tracking and optionally
  double buffering.
- The `console` crate (in progress) is being asked to use this backbuffer +
  dirty-rect design from the start so the console and a future window server
  share the same present path.

## 9. Consequences for the A/B decision

- Work above is useful under both A and B: neither side is blocked by neutral
  time/errors/VMM/VFS/handles/TEB planning.
- Track A (NT-native): syscall table gets an NT-number frontend; kernel32/ntdll
  shims and TEB/PEB are directly useful; own GUI toolkit sits on the backbuffer
  console.
- Track B (Linux ABI + Wine): Linux syscall frontend maps numbers onto the same
  internal operations; VFS/handles/VMAs already have POSIX-compatible concepts;
  GS/FS and Wayland/DRM work are additional layers on top.
- Track C (micro-VM for heavy software) is an extension later, not a reason to
  add VT-x/SVM now; finish M1.5 first.

Next-wave candidate tasks for the next development wave: mm VMA
reserve/commit + demand paging; per-thread GS/FS bases and TEB/PEB minimal
structures + swapgs syscall path; neutral `KernelError`/`Nanos`/syscall
dispatch skeleton; VFS file/dir handles over FAT32; GUI-capable backbuffer
console/present layer; ring-3 PE loader integration (`pe-user`) with the real
syscall layer.
